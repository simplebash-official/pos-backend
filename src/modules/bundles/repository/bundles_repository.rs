//! Mongo and SQLite access for `bundles`. Reads leave out deleted bundles.

use crate::clients::db::Db;
use crate::clients::sqlite::bson_to_iso;
use crate::clients::sqlite::generate_id_hex;
use crate::clients::sqlite::to_bson_datetime;
use crate::clients::tenant_db::ScopedCollection;
use crate::clients::tenant_db::TenantDatabase;
use crate::core::error::AppError;
use crate::core::error::AppResult;
use crate::modules::bundles::model::BundleDocument;
use futures_util::TryStreamExt;
use mongodb::bson::doc;
use mongodb::bson::oid::ObjectId;
use sqlx::Row;

const TABLE: &str = "bundles";

fn bundles(db: &TenantDatabase) -> ScopedCollection<BundleDocument> {
    db.collection(TABLE)
}

fn from_row(row: &sqlx::sqlite::SqliteRow) -> AppResult<BundleDocument> {
    let items: String = row.get("items");
    Ok(BundleDocument {
        id: Some(
            ObjectId::parse_str(row.get::<String, _>("id"))
                .map_err(|e| AppError::internal(format!("bundle id: {e}")))?,
        ),
        key: row.get("key"),
        name: row.get("name"),
        items: serde_json::from_str(&items).map_err(|e| {
            AppError::internal(format!("stored bundle items are not readable: {e}"))
        })?,
        version: row.get("version"),
        created_at: to_bson_datetime(&row.get::<String, _>("created_at"))?,
        updated_at: to_bson_datetime(&row.get::<String, _>("updated_at"))?,
        deleted_at: row
            .get::<Option<String>, _>("deleted_at")
            .as_deref()
            .map(to_bson_datetime)
            .transpose()?,
        updated_by_device: row.get("updated_by_device"),
    })
}

fn items_json(document: &BundleDocument) -> AppResult<String> {
    serde_json::to_string(&document.items)
        .map_err(|e| AppError::internal(format!("Could not store the bundle items: {e}")))
}

/// Every bundle in use, in no particular order; the service orders and pages them.
pub(crate) async fn list_bundles(db: &Db) -> AppResult<Vec<BundleDocument>> {
    match db {
        Db::Mongo(db) => Ok(bundles(db)
            .find(doc! { "deleted_at": { "$exists": false } })
            .await?
            .try_collect()
            .await?),
        Db::Sqlite(pool) => {
            let rows = sqlx::query("SELECT * FROM bundles WHERE deleted_at IS NULL")
                .fetch_all(pool)
                .await?;
            rows.iter().map(from_row).collect()
        }
    }
}

/// One bundle in use by its key.
pub(crate) async fn find_bundle_by_key(db: &Db, key: &str) -> AppResult<Option<BundleDocument>> {
    match db {
        Db::Mongo(db) => Ok(bundles(db)
            .find_one(doc! { "key": key, "deleted_at": { "$exists": false } })
            .await?),
        Db::Sqlite(pool) => {
            sqlx::query("SELECT * FROM bundles WHERE key = ? AND deleted_at IS NULL")
                .bind(key)
                .fetch_optional(pool)
                .await?
                .as_ref()
                .map(from_row)
                .transpose()
        }
    }
}

/// Stores a new bundle; returns it with its id.
pub(crate) async fn insert_bundle(
    db: &Db,
    mut document: BundleDocument,
) -> AppResult<BundleDocument> {
    match db {
        Db::Mongo(db) => {
            let result = bundles(db).insert_one(&document).await?;
            document.id = result.inserted_id.as_object_id();
            Ok(document)
        }
        Db::Sqlite(pool) => {
            let id = document.id.map_or_else(generate_id_hex, |oid| oid.to_hex());
            sqlx::query(
                "INSERT INTO bundles (key, id, name, items, version, created_at, updated_at, \
                 deleted_at, updated_by_device) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(&document.key)
            .bind(&id)
            .bind(&document.name)
            .bind(items_json(&document)?)
            .bind(document.version)
            .bind(bson_to_iso(&document.created_at))
            .bind(bson_to_iso(&document.updated_at))
            .bind(document.deleted_at.as_ref().map(bson_to_iso))
            .bind(&document.updated_by_device)
            .execute(pool)
            .await?;
            document.id =
                Some(ObjectId::parse_str(&id).expect("generate_id_hex returns an ObjectId hex"));
            Ok(document)
        }
    }
}

/// Writes a changed (or deleted) bundle if nobody changed it since `expected_version`. False when
/// they did.
pub(crate) async fn replace_bundle(
    db: &Db,
    document: &BundleDocument,
    expected_version: i64,
) -> AppResult<bool> {
    match db {
        Db::Mongo(db) => Ok(bundles(db)
            .replace_one(
                doc! { "key": &document.key, "version": expected_version },
                document,
            )
            .await?
            .matched_count
            == 1),
        Db::Sqlite(pool) => Ok(sqlx::query(
            "UPDATE bundles SET name = ?, items = ?, version = ?, updated_at = ?, \
             deleted_at = ?, updated_by_device = ? WHERE key = ? AND version = ?",
        )
        .bind(&document.name)
        .bind(items_json(document)?)
        .bind(document.version)
        .bind(bson_to_iso(&document.updated_at))
        .bind(document.deleted_at.as_ref().map(bson_to_iso))
        .bind(&document.updated_by_device)
        .bind(&document.key)
        .bind(expected_version)
        .execute(pool)
        .await?
        .rows_affected()
            == 1),
    }
}
