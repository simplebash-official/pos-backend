use crate::clients::db::Db;
use crate::clients::tenant_db::ScopedCollection;
use crate::core::error::{AppError, AppResult};
use crate::core::id::generate_id;
use crate::domain::sync_v2::{ChangeAck, NewConflict};
use mongodb::bson;
use mongodb::bson::{Bson, DateTime as BsonDateTime, Document, doc};
use mongodb::options::ReturnDocument;

/// Allocates the next per-tenant sequence number (the pull cursor). Only the
/// single change-stream consumer calls this, so seq order equals commit order.
pub(crate) async fn allocate_seq(db: &Db) -> AppResult<i64> {
    let updated = coll(db, META)?
        .find_one_and_update(
            doc! { "kind": "meta" },
            doc! { "$inc": { "last_seq": 1_i64 } },
        )
        .upsert(true)
        .return_document(ReturnDocument::After)
        .await?;
    updated
        .and_then(|d| d.get_i64("last_seq").ok())
        .ok_or_else(|| AppError::internal("failed to allocate a sync sequence number"))
}

pub(crate) const BATCHES: &str = "sync_batches";

pub(crate) const CHANGES: &str = "sync_changes";

/// The tenant-scoped collection `name` (ambient tenant of the running request).
pub(crate) fn coll(db: &Db, name: &str) -> AppResult<ScopedCollection<Document>> {
    Ok(db
        .as_mongo()
        .ok_or_else(|| AppError::internal("cloud sync requires MongoDB"))?
        .collection::<Document>(name))
}

/// Changes at or below this seq were compacted away; a puller behind it must
/// bootstrap from a snapshot.
pub(crate) async fn compacted_through(db: &Db) -> AppResult<i64> {
    meta_i64(db, "compacted_through_seq").await
}

pub(crate) const CONFLICTS: &str = "sync_conflicts";

/// Highest sequence number allocated so far for the tenant.
pub(crate) async fn current_seq(db: &Db) -> AppResult<i64> {
    meta_i64(db, "last_seq").await
}

pub(crate) const DEVICES: &str = "sync_device_state";

/// Refuses a device the shop revoked. A device seen for the first time is
/// registered on the spot (token issuance already authenticated it).
pub(crate) async fn ensure_device_active(db: &Db, device_id: &str) -> AppResult<()> {
    // A plain read on the hot path (every pull); the upsert below only runs
    // the first time a device shows up.
    if let Some(known) = coll(db, DEVICES)?
        .find_one(doc! { "device_id": device_id })
        .await?
    {
        let revoked = known.get_bool("revoked").map_err(|e| {
            AppError::internal(format!(
                "device {device_id} has no readable `revoked` flag: {e}"
            ))
        })?;
        return refuse_revoked(revoked);
    }
    let state = coll(db, DEVICES)?
        .find_one_and_update(
            doc! { "device_id": device_id },
            doc! { "$setOnInsert": {
                "device_id": device_id,
                "revoked": false,
                "last_outbox_seq": 0_i64,
                "cloud_cursor": 0_i64,
                "registered_at": BsonDateTime::now(),
            }},
        )
        .upsert(true)
        .return_document(ReturnDocument::After)
        .await?;
    let state = state.ok_or_else(|| AppError::internal("device upsert returned no document"))?;
    let revoked = state.get_bool("revoked").map_err(|e| {
        AppError::internal(format!("device {device_id} has no `revoked` flag: {e}"))
    })?;
    refuse_revoked(revoked)
}

fn refuse_revoked(revoked: bool) -> AppResult<()> {
    if revoked {
        return Err(AppError::forbidden_with_code(
            "This device has been revoked",
            "DEVICE_REVOKED",
        ));
    }
    Ok(())
}

/// Refuses a device whose registered app is older than
/// [`MIN_DESKTOP_APP_VERSION`], or that never registered a version at all
/// (every app older than the cloud's version check).
pub(crate) async fn ensure_device_app_current(db: &Db, device_id: &str) -> AppResult<()> {
    let version = coll(db, DEVICES)?
        .find_one(doc! { "device_id": device_id })
        .await?
        .and_then(|d| d.get_str("app_version").ok().and_then(parse_app_version));
    match version {
        Some(v) if v >= MIN_DESKTOP_APP_VERSION => Ok(()),
        _ => Err(update_required()),
    }
}

/// Acks recorded for an already-processed batch, if any (push retry).
pub(crate) async fn find_batch_acks(
    db: &Db,
    device_id: &str,
    batch_id: &str,
) -> AppResult<Option<Vec<ChangeAck>>> {
    let Some(stored) = coll(db, BATCHES)?
        .find_one(doc! { "device_id": device_id, "batch_id": batch_id })
        .await?
    else {
        return Ok(None);
    };
    let acks = stored
        .get("acks")
        .cloned()
        .map(bson::deserialize_from_bson::<Vec<ChangeAck>>)
        .transpose()
        .map_err(|e| AppError::internal(format!("stored batch acks are unreadable: {e}")))?;
    Ok(acks)
}

pub(crate) const META: &str = "sync_meta";

/// A counter in the tenant's meta document. No meta document, or a counter not
/// yet written, means nothing has been allocated or compacted: zero. A counter
/// of the wrong type is an error.
pub(super) async fn meta_i64(db: &Db, field: &str) -> AppResult<i64> {
    let Some(meta) = coll(db, META)?.find_one(doc! { "kind": "meta" }).await? else {
        return Ok(0);
    };
    match meta.get(field) {
        None => Ok(0),
        Some(Bson::Int64(value)) => Ok(*value),
        Some(other) => Err(AppError::internal(format!(
            "meta `{field}` is not an i64: {other}"
        ))),
    }
}

/// The oldest desktop app that may sync with this cloud: 2.8.0 is the first one that books cash,
/// stock and voids by the same rules as the cloud, sends a quotation opened again by a voided sale
/// (`reopenedCount`), and keeps the shop's choice to print a customer's other unpaid bills
/// (`printOutstandingBills`), which an older app drops when it reads the shop profile and erases on
/// the cloud when it pushes that profile back.
/// 2.2.0 carries customer advances (the
/// `advances` and `advanceSettlements` resources, the advance on a payment and an invoice, and the
/// two advance totals on a shift), none of which an older app can read or keep.
/// 2.1.0 keeps the service and item rows of
/// an itemised job line (`jobItems`), which an older app drops when it rewrites an invoice.
/// 1.47.0 keeps a login's billing screen layout (`preferences.billingLayout`); an older app drops
/// it when it reads a user and erases it on the cloud when it pushes that user back.
/// 1.43.0 is the first release that knows
/// service items and the photo copy and print out job types. An older app would erase a service
/// item's price by editing it, and cannot save those jobs, so it is held back until it updates.
/// 1.45.0 must keep how a repair or print job prints as one line (`one_line`). It must also send a
/// product's `lastDelivery` instead of `lastSellingPriceCents`, which the cloud would now store: if
/// it is published without that, raise this to the first release that has it.
/// 1.43.0 must also read expenses paid in `cash` and income received in `cash`, and keep what an
/// expense, regular bill or income was spent on or received for (`item_description`, which an
/// older app would drop on saving it): if it is published without them, raise this to the first release that has them.
/// (1.40.0 records when a repair or print job was handed back; 1.38.0 was print jobs as lists of
/// items, with print services, frame sizes, work costs and credit note customers; 1.36.0 the money
/// ledgers and shop rules; 1.31.0 shared shop sessions and drawer state; 1.24.0 lot-priced
/// purchase lines and receipt charges; 1.23.0 supplier receipts; 1.14.0 stock batches.)
pub(crate) const MIN_DESKTOP_APP_VERSION: (u64, u64, u64) = (2, 8, 0);

/// `"1.13.0"` (a `-suffix` such as `-dev` is ignored) as comparable numbers;
/// `None` for anything that is not three dot-separated numbers.
pub(super) fn parse_app_version(version: &str) -> Option<(u64, u64, u64)> {
    let core = version.trim().split('-').next()?;
    let mut parts = core.split('.').map(|p| p.parse::<u64>().ok());
    let parsed = (parts.next()??, parts.next()??, parts.next()??);
    parts.next().is_none().then_some(parsed)
}

/// Persists conflicts raised while applying a batch.
pub(crate) async fn record_conflicts(
    db: &Db,
    device_id: &str,
    conflicts: &[NewConflict],
) -> AppResult<()> {
    if conflicts.is_empty() {
        return Ok(());
    }
    let collection = coll(db, CONFLICTS)?;
    for conflict in conflicts {
        let detail = bson::serialize_to_bson(&conflict.detail)
            .map_err(|e| AppError::internal(format!("cannot store conflict detail: {e}")))?;
        collection
            .insert_one(doc! {
                "key": generate_id("scf"),
                "kind": conflict.kind.as_str(),
                "resource": &conflict.resource,
                "entity_key": &conflict.entity_key,
                "detail": detail,
                "device_id": device_id,
                "detected_at": BsonDateTime::now(),
            })
            .await?;
    }
    Ok(())
}

/// Records the app version a device registered with, refusing one too old
/// to sync (see [`MIN_DESKTOP_APP_VERSION`]).
pub(crate) async fn record_device_app_version(
    db: &Db,
    device_id: &str,
    app_version: &str,
) -> AppResult<()> {
    if parse_app_version(app_version).is_none_or(|v| v < MIN_DESKTOP_APP_VERSION) {
        return Err(update_required());
    }
    coll(db, DEVICES)?
        .update_one(
            doc! { "device_id": device_id },
            doc! { "$set": { "app_version": app_version } },
        )
        .await?;
    Ok(())
}

/// Records that rows of `table` were removed outright (not soft-deleted), so
/// the change-stream consumer can publish them as deletes: a removed document
/// leaves nothing behind for it to read. A no-op outside the multi-tenant
/// cloud (no change log there) and for an empty `keys`.
pub(crate) async fn record_hard_deletes(db: &Db, table: &str, keys: &[String]) -> AppResult<()> {
    let Some(mongo) = db.as_mongo() else {
        return Ok(());
    };
    if keys.is_empty() || !mongo.effective_tenant().is_scoped() {
        return Ok(());
    }
    let origin = crate::core::sync_origin::current_origin()
        .map(|o| o.to_string())
        .unwrap_or_else(|| crate::core::sync_origin::CLOUD_ORIGIN.to_string());
    let tombstones = mongo.collection::<Document>(TOMBSTONES);
    let now = BsonDateTime::now();
    for key in keys {
        tombstones
            .insert_one(doc! {
                "table": table,
                "key": key,
                "deleted_at": now,
                "updated_by_device": &origin,
            })
            .await?;
    }
    Ok(())
}

pub(crate) async fn set_compacted_through(db: &Db, seq: i64) -> AppResult<()> {
    coll(db, META)?
        .update_one(
            doc! { "kind": "meta" },
            doc! { "$max": { "compacted_through_seq": seq } },
        )
        .upsert(true)
        .await?;
    Ok(())
}

pub(crate) async fn store_batch_acks(
    db: &Db,
    device_id: &str,
    batch_id: &str,
    acks: &[ChangeAck],
) -> AppResult<()> {
    let acks = bson::serialize_to_bson(acks)
        .map_err(|e| AppError::internal(format!("cannot store batch acks: {e}")))?;
    // Upsert: a retry that raced the first attempt overwrites with the same acks.
    coll(db, BATCHES)?
        .update_one(
            doc! { "device_id": device_id, "batch_id": batch_id },
            doc! { "$set": { "acks": acks, "at": BsonDateTime::now() } },
        )
        .upsert(true)
        .await?;
    Ok(())
}

/// Markers for rows a cloud write removed outright (see `record_hard_deletes`).
pub(crate) const TOMBSTONES: &str = "sync_tombstones";

pub(crate) async fn touch_device(
    db: &Db,
    device_id: &str,
    outbox_seq: Option<i64>,
    batch_id: Option<&str>,
    cloud_cursor: Option<i64>,
) -> AppResult<()> {
    let mut set = doc! { "last_seen": BsonDateTime::now() };
    if let Some(batch_id) = batch_id {
        set.insert("last_batch_id", batch_id);
    }
    let mut update = doc! { "$set": set };
    let mut max = Document::new();
    if let Some(seq) = outbox_seq {
        max.insert("last_outbox_seq", seq);
    }
    if let Some(cursor) = cloud_cursor {
        max.insert("cloud_cursor", cursor);
    }
    if !max.is_empty() {
        update.insert("$max", max);
    }
    coll(db, DEVICES)?
        .update_one(doc! { "device_id": device_id }, update)
        .upsert(true)
        .await?;
    Ok(())
}

/// Refusal for a desktop older than `MIN_DESKTOP_APP_VERSION`. A 503 on
/// purpose: older apps retry a 5xx later and keep their waiting changes,
/// whereas any other 4xx makes them drop the refused change for good.
pub(super) fn update_required() -> AppError {
    AppError::custom(
        axum::http::StatusCode::SERVICE_UNAVAILABLE,
        "APP_UPDATE_REQUIRED",
        "This SimpleBash app is too old to sync. Update it under Settings > Updates. \
         Everything you do on this computer is kept and syncs after the update.",
    )
}
