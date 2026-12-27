use crate::clients::db::Db;
use crate::clients::sqlite::bson_to_iso;
use crate::clients::sqlite::contains_pattern;
use crate::clients::sqlite::generate_id_hex;
use crate::clients::sqlite::to_bson_datetime;
use crate::clients::tenant_db::ScopedCollection;
use crate::clients::tenant_db::TenantDatabase;
use crate::clients::uow::Backend;
use crate::clients::uow::Unit;
use crate::core::error::AppError;
use crate::core::error::AppResult;
use crate::domain::sessions::SessionListQuery;
use crate::domain::sessions::SessionStatus;
use crate::modules::sessions::model::RegisterSessionDocument;
use crate::modules::sessions::model::SessionLedger;
use crate::modules::sessions::repository::shop_days::ShopDays;
use chrono::DateTime;
use chrono::Utc;
use futures_util::TryStreamExt;
use mongodb::bson::Bson;
use mongodb::bson::DateTime as BsonDateTime;
use mongodb::bson::doc;
use mongodb::bson::oid::ObjectId;
use sqlx::Row;

const ACTIVE_STATUSES: [&str; 3] = ["open", "closing", "reopened"];

/// Counts the active sessions across `open`, `closing`, and `reopened` statuses.
pub async fn count_active_sessions<'a>(unit: impl Into<Unit<'a>>) -> AppResult<i64> {
    let mut unit = unit.into();
    match unit.backend().await? {
        Backend::Mongo(mongo_db, session) => {
            let count = sessions_col(mongo_db)
                .count_documents_in(
                    doc! {
                        "status": { "$in": ACTIVE_STATUSES },
                        "deleted_at": Bson::Null,
                    },
                    session,
                )
                .await?;
            Ok(count as i64)
        }
        Backend::Sqlite(mut conn) => {
            let count: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM register_sessions WHERE status IN ('open', 'closing', 'reopened') AND deleted_at IS NULL",
            )
            .fetch_one(&mut *conn)
            .await?;
            Ok(count)
        }
    }
}

/// Finds the active session for `cashier_id`; `None` when there is none.
pub async fn find_active_session_for_cashier<'a>(
    unit: impl Into<Unit<'a>>,
    cashier_id: &str,
) -> AppResult<Option<RegisterSessionDocument>> {
    let mut unit = unit.into();
    match unit.backend().await? {
        Backend::Mongo(mongo_db, session) => Ok(crate::in_session!(
            sessions_col(mongo_db)
                .find_one(doc! {
                    "cashier_id": cashier_id,
                    "status": { "$in": ACTIVE_STATUSES },
                    "deleted_at": Bson::Null,
                })
                .sort(doc! { "opened_at": 1, "key": 1 }),
            session
        )?),
        Backend::Sqlite(mut conn) => {
            let row = sqlx::query(
                "SELECT * FROM register_sessions WHERE cashier_id = ? AND status IN ('open', 'closing', 'reopened') AND deleted_at IS NULL ORDER BY opened_at ASC, key ASC LIMIT 1",
            )
            .bind(cashier_id)
            .fetch_optional(&mut *conn)
            .await?;

            row.map(|r| session_from_sqlite_row(&r)).transpose()
        }
    }
}

/// Finds the active shop-wide session (used in `ShiftMode::SharedShop`); `None` when none exists.
pub async fn find_active_session_for_shop<'a>(
    unit: impl Into<Unit<'a>>,
) -> AppResult<Option<RegisterSessionDocument>> {
    let mut unit = unit.into();
    match unit.backend().await? {
        Backend::Mongo(mongo_db, session) => Ok(crate::in_session!(
            sessions_col(mongo_db)
                .find_one(doc! {
                    "status": { "$in": ACTIVE_STATUSES },
                    "deleted_at": Bson::Null,
                })
                .sort(doc! { "opened_at": 1, "key": 1 }),
            session
        )?),
        Backend::Sqlite(mut conn) => {
            let row = sqlx::query(
                "SELECT * FROM register_sessions WHERE status IN ('open', 'closing', 'reopened') AND deleted_at IS NULL ORDER BY opened_at ASC, key ASC LIMIT 1",
            )
            .fetch_optional(&mut *conn)
            .await?;

            row.map(|r| session_from_sqlite_row(&r)).transpose()
        }
    }
}

/// Cash put in the safe by the shifts closed from `start` up to, not including, `end`.
pub(crate) async fn safe_drops_between(
    db: &Db,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> AppResult<i64> {
    let (start, end) = (
        BsonDateTime::from_chrono(start),
        BsonDateTime::from_chrono(end),
    );
    match db {
        Db::Mongo(mongo_db) => {
            let closed: Vec<RegisterSessionDocument> = sessions_col(mongo_db)
                .find(doc! {
                    "status": "closed",
                    "closed_at": { "$gte": start, "$lt": end },
                    "deleted_at": Bson::Null,
                })
                .await?
                .try_collect()
                .await?;
            Ok(closed
                .iter()
                .filter_map(|session| session.cash_drop_to_safe_cents)
                .sum())
        }
        Db::Sqlite(pool) => Ok(sqlx::query_scalar(
            "SELECT COALESCE(SUM(cash_drop_to_safe_cents), 0) FROM register_sessions \
             WHERE status = 'closed' AND closed_at >= ? AND closed_at < ? AND deleted_at IS NULL",
        )
        .bind(bson_to_iso(&start))
        .bind(bson_to_iso(&end))
        .fetch_one(pool)
        .await?),
    }
}

/// Lists all active sessions (`open`, `closing`, `reopened`) ordered by `opened_at ASC, key ASC`.
pub async fn list_active_sessions<'a>(
    unit: impl Into<Unit<'a>>,
) -> AppResult<Vec<RegisterSessionDocument>> {
    let mut unit = unit.into();
    match unit.backend().await? {
        Backend::Mongo(mongo_db, session) => Ok(sessions_col(mongo_db)
            .find_all_in(
                doc! {
                    "status": { "$in": ACTIVE_STATUSES },
                    "deleted_at": Bson::Null,
                },
                Some(doc! { "opened_at": 1, "key": 1 }),
                session,
            )
            .await?),
        Backend::Sqlite(mut conn) => {
            let rows = sqlx::query(
                "SELECT * FROM register_sessions WHERE status IN ('open', 'closing', 'reopened') AND deleted_at IS NULL ORDER BY opened_at ASC, key ASC",
            )
            .fetch_all(&mut *conn)
            .await?;

            rows.into_iter()
                .map(|r| session_from_sqlite_row(&r))
                .collect()
        }
    }
}

/// Finds the session by id or key; `None` when there is none.
pub async fn find_session_by_id_or_key(
    db: &Db,
    id_or_key: &str,
) -> AppResult<Option<RegisterSessionDocument>> {
    if let Ok(object_id) = ObjectId::parse_str(id_or_key)
        && let Db::Mongo(mongo_db) = db
        && let Some(doc) = sessions_col(mongo_db)
            .find_one(doc! { "_id": object_id, "deleted_at": Bson::Null })
            .await?
    {
        return Ok(Some(doc));
    }
    match db {
        Db::Mongo(mongo_db) => {
            let doc = sessions_col(mongo_db)
                .find_one(doc! {
                    "$or": [
                        { "key": id_or_key },
                        { "session_number": id_or_key },
                    ],
                    "deleted_at": Bson::Null,
                })
                .await?;
            Ok(doc)
        }
        Db::Sqlite(pool) => {
            let row = sqlx::query(
                "SELECT * FROM register_sessions WHERE (key = ? OR session_number = ? OR id = ?) AND deleted_at IS NULL",
            )
            .bind(id_or_key)
            .bind(id_or_key)
            .bind(id_or_key)
            .fetch_optional(pool)
            .await?;

            row.map(|r| session_from_sqlite_row(&r)).transpose()
        }
    }
}

/// Finds the session by key; `None` when there is none.
pub async fn find_session_by_key<'a>(
    unit: impl Into<Unit<'a>>,
    key: &str,
) -> AppResult<Option<RegisterSessionDocument>> {
    let mut unit = unit.into();
    match unit.backend().await? {
        Backend::Mongo(mongo_db, session) => Ok(crate::in_session!(
            sessions_col(mongo_db).find_one(doc! { "key": key, "deleted_at": Bson::Null }),
            session
        )?),
        Backend::Sqlite(mut conn) => {
            let row =
                sqlx::query("SELECT * FROM register_sessions WHERE key = ? AND deleted_at IS NULL")
                    .bind(key)
                    .fetch_optional(&mut *conn)
                    .await?;

            row.map(|r| session_from_sqlite_row(&r)).transpose()
        }
    }
}

/// Adds what a ledger holds to the shift's totals. `None` when the shift is not taking money any
/// more (it is being counted, or was closed, since the caller looked).
pub async fn add_to_session(
    unit: impl Into<Unit<'_>>,
    session_key: &str,
    ledger: &SessionLedger,
) -> AppResult<Option<()>> {
    let now = BsonDateTime::now();
    let deltas = [
        ("total_cash_sales_cents", ledger.total_cash_sales_cents),
        ("total_card_sales_cents", ledger.total_card_sales_cents),
        ("total_online_sales_cents", ledger.total_online_sales_cents),
        ("total_credit_sales_cents", ledger.total_credit_sales_cents),
        ("total_cash_refunds_cents", ledger.total_cash_refunds_cents),
        (
            "total_cash_advances_cents",
            ledger.total_cash_advances_cents,
        ),
        (
            "total_cash_advance_refunds_cents",
            ledger.total_cash_advance_refunds_cents,
        ),
        ("total_pay_in_cents", ledger.total_pay_in_cents),
        ("total_pay_out_cents", ledger.total_pay_out_cents),
        (
            "total_owner_withdrawals_cents",
            ledger.total_owner_withdrawals_cents,
        ),
        ("total_cash_drops_cents", ledger.total_cash_drops_cents),
    ];
    let mut unit = unit.into();
    let matched = match unit.backend().await? {
        Backend::Mongo(mongo_db, session) => {
            let mut increments = doc! { "version": 1_i64 };
            for (column, cents) in deltas {
                increments.insert(column, cents);
            }
            crate::in_session!(
                sessions_col(mongo_db).update_one(
                    doc! { "key": session_key, "status": { "$in": ["open", "reopened"] } },
                    doc! { "$inc": increments, "$set": { "updated_at": now } },
                ),
                session
            )?
            .matched_count
        }
        Backend::Sqlite(mut conn) => {
            let additions = deltas.map(|(column, _)| format!("{column} = {column} + ?"));
            let sql = format!(
                "UPDATE register_sessions SET {}, version = version + 1, updated_at = ? \
                 WHERE key = ? AND status IN ('open', 'reopened')",
                additions.join(", ")
            );
            let mut query = sqlx::query(&sql);
            for (_, cents) in deltas {
                query = query.bind(cents);
            }
            query
                .bind(bson_to_iso(&now))
                .bind(session_key)
                .execute(&mut *conn)
                .await?
                .rows_affected()
        }
    };
    Ok((matched > 0).then_some(()))
}

/// Inserts the session.
pub async fn insert_session<'a>(
    unit: impl Into<Unit<'a>>,
    mut doc: RegisterSessionDocument,
) -> AppResult<RegisterSessionDocument> {
    let mut unit = unit.into();
    match unit.backend().await? {
        Backend::Mongo(mongo_db, session) => {
            let res = sessions_col(mongo_db).insert_one_in(&doc, session).await?;
            doc.id = res.inserted_id.as_object_id();
            Ok(doc)
        }
        Backend::Sqlite(mut conn) => {
            let id = doc
                .id
                .map(|oid| oid.to_hex())
                .unwrap_or_else(generate_id_hex);
            let opened_at_iso = bson_to_iso(&doc.opened_at);
            let closed_at_iso = doc.closed_at.as_ref().map(bson_to_iso);
            let reopened_at_iso = doc.reopened_at.as_ref().map(bson_to_iso);
            let created_at_iso = bson_to_iso(&doc.created_at);
            let updated_at_iso = bson_to_iso(&doc.updated_at);
            let deleted_at_iso = doc.deleted_at.as_ref().map(bson_to_iso);
            let opening_denom_json = doc
                .opening_denominations
                .as_ref()
                .map(serde_json::to_string)
                .transpose()?;
            let closing_denom_json = doc
                .closing_denominations
                .as_ref()
                .map(serde_json::to_string)
                .transpose()?;

            sqlx::query(
                r#"
                INSERT INTO register_sessions (
                    key, id, session_number, terminal_id, cashier_id, cashier_name_snapshot,
                    status, opened_at, opening_float_cents, opening_denominations, opening_note,
                    expected_opening_float_cents, opening_discrepancy_cents, opening_discrepancy_reason,
                    opening_approved_by_id, opening_approved_by_name, closed_at,
                    closing_cashier_id, closing_cashier_name_snapshot,
                    expected_cash_cents, counted_cash_cents, cash_variance_cents,
                    closing_denominations, closing_note, closing_float_cents,
                    cash_drop_to_safe_cents, variance_reason, variance_approved_by_id,
                    variance_approved_by_name, reopened_at, reopened_by_id, reopened_by_name,
                    reopened_reason, total_cash_sales_cents, total_card_sales_cents,
                    total_online_sales_cents, total_credit_sales_cents, total_cash_refunds_cents,
                    total_cash_advances_cents, total_cash_advance_refunds_cents,
                    total_pay_in_cents, total_pay_out_cents, total_owner_withdrawals_cents,
                    total_cash_drops_cents, has_late_movements, version, created_at, updated_at,
                    deleted_at, updated_by_device
                ) VALUES (
                    ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?,
                    ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?,
                    ?, ?, ?, ?, ?, ?, ?, ?, ?, ?
                )
                "#,
            )
            .bind(&doc.key)
            .bind(&id)
            .bind(&doc.session_number)
            .bind(&doc.terminal_id)
            .bind(&doc.cashier_id)
            .bind(&doc.cashier_name_snapshot)
            .bind(doc.status.as_str())
            .bind(&opened_at_iso)
            .bind(doc.opening_float_cents)
            .bind(&opening_denom_json)
            .bind(&doc.opening_note)
            .bind(doc.expected_opening_float_cents)
            .bind(doc.opening_discrepancy_cents)
            .bind(&doc.opening_discrepancy_reason)
            .bind(&doc.opening_approved_by_id)
            .bind(&doc.opening_approved_by_name)
            .bind(&closed_at_iso)
            .bind(&doc.closing_cashier_id)
            .bind(&doc.closing_cashier_name_snapshot)
            .bind(doc.expected_cash_cents)
            .bind(doc.counted_cash_cents)
            .bind(doc.cash_variance_cents)
            .bind(&closing_denom_json)
            .bind(&doc.closing_note)
            .bind(doc.closing_float_cents)
            .bind(doc.cash_drop_to_safe_cents)
            .bind(&doc.variance_reason)
            .bind(&doc.variance_approved_by_id)
            .bind(&doc.variance_approved_by_name)
            .bind(&reopened_at_iso)
            .bind(&doc.reopened_by_id)
            .bind(&doc.reopened_by_name)
            .bind(&doc.reopened_reason)
            .bind(doc.total_cash_sales_cents)
            .bind(doc.total_card_sales_cents)
            .bind(doc.total_online_sales_cents)
            .bind(doc.total_credit_sales_cents)
            .bind(doc.total_cash_refunds_cents)
            .bind(doc.total_cash_advances_cents)
            .bind(doc.total_cash_advance_refunds_cents)
            .bind(doc.total_pay_in_cents)
            .bind(doc.total_pay_out_cents)
            .bind(doc.total_owner_withdrawals_cents)
            .bind(doc.total_cash_drops_cents)
            .bind(if doc.has_late_movements { 1 } else { 0 })
            .bind(doc.version)
            .bind(&created_at_iso)
            .bind(&updated_at_iso)
            .bind(&deleted_at_iso)
            .bind(&doc.updated_by_device)
            .execute(&mut *conn)
            .await?;

            doc.id = ObjectId::parse_str(&id).ok();
            Ok(doc)
        }
    }
}

/// Lists the sessions.
pub async fn list_sessions(
    db: &Db,
    query: &SessionListQuery,
    skip: u64,
    limit: u64,
) -> AppResult<(Vec<RegisterSessionDocument>, u64)> {
    let days = ShopDays::parse(query.from.as_deref(), query.to.as_deref())?;

    match db {
        Db::Mongo(mongo_db) => {
            let mut filter = doc! { "deleted_at": Bson::Null };
            if let Some(terminal_id) = &query.terminal_id {
                filter.insert("terminal_id", terminal_id);
            }
            if let Some(cashier_id) = &query.cashier_id {
                filter.insert("cashier_id", cashier_id);
            }
            if let Some(status) = &query.status {
                filter.insert("status", status);
            }
            if let Some(search) = &query.search {
                let s = search.trim();
                if !s.is_empty() {
                    let regex = crate::core::utils::build_bson_regex(s);
                    filter.insert(
                        "$or",
                        vec![
                            doc! { "session_number": &regex },
                            doc! { "cashier_name_snapshot": &regex },
                            doc! { "opening_note": &regex },
                            doc! { "closing_note": &regex },
                        ],
                    );
                }
            }
            days.limit(&mut filter, "opened_at");

            let total = sessions_col(mongo_db)
                .count_documents(filter.clone())
                .await?;
            let mut cursor = sessions_col(mongo_db)
                .find(filter)
                .sort(doc! { "opened_at": -1 })
                .skip(skip)
                .limit(limit as i64)
                .await?;

            let mut results = Vec::new();
            while let Some(item) = cursor.try_next().await? {
                results.push(item);
            }
            Ok((results, total))
        }
        Db::Sqlite(pool) => {
            let mut conditions = vec!["deleted_at IS NULL".to_string()];
            let mut bindings: Vec<String> = Vec::new();

            if let Some(terminal_id) = &query.terminal_id {
                conditions.push("terminal_id = ?".to_string());
                bindings.push(terminal_id.clone());
            }
            if let Some(cashier_id) = &query.cashier_id {
                conditions.push("cashier_id = ?".to_string());
                bindings.push(cashier_id.clone());
            }
            if let Some(status) = &query.status {
                conditions.push("status = ?".to_string());
                bindings.push(status.clone());
            }
            if let Some(search) = &query.search {
                let s = search.trim();
                if !s.is_empty() {
                    let pattern = contains_pattern(s);
                    conditions.push(r"(session_number LIKE ? ESCAPE '\' OR cashier_name_snapshot LIKE ? ESCAPE '\' OR opening_note LIKE ? ESCAPE '\' OR closing_note LIKE ? ESCAPE '\')".to_string());
                    bindings.push(pattern.clone());
                    bindings.push(pattern.clone());
                    bindings.push(pattern.clone());
                    bindings.push(pattern);
                }
            }
            if let Some(since) = days.since {
                conditions.push("opened_at >= ?".to_string());
                bindings.push(since.to_rfc3339());
            }
            if let Some(before) = days.before {
                conditions.push("opened_at < ?".to_string());
                bindings.push(before.to_rfc3339());
            }

            let where_clause = conditions.join(" AND ");
            let count_sql =
                format!("SELECT COUNT(*) as total FROM register_sessions WHERE {where_clause}");
            let mut count_query = sqlx::query(&count_sql);
            for b in &bindings {
                count_query = count_query.bind(b);
            }
            let count_row = count_query.fetch_one(pool).await?;
            let total: i64 = count_row.get("total");

            let select_sql = format!(
                "SELECT * FROM register_sessions WHERE {where_clause} ORDER BY opened_at DESC LIMIT ? OFFSET ?"
            );
            let mut select_query = sqlx::query(&select_sql);
            for b in &bindings {
                select_query = select_query.bind(b);
            }
            select_query = select_query.bind(limit as i64).bind(skip as i64);

            let rows = select_query.fetch_all(pool).await?;
            let mut results = Vec::with_capacity(rows.len());
            for r in rows {
                results.push(session_from_sqlite_row(&r)?);
            }
            Ok((results, total as u64))
        }
    }
}

pub(crate) fn session_from_sqlite_row(
    row: &sqlx::sqlite::SqliteRow,
) -> AppResult<RegisterSessionDocument> {
    let id_str: String = row.get("id");
    let status_str: String = row.get("status");
    let status = SessionStatus::parse(&status_str).ok_or_else(|| {
        AppError::internal(format!("stored session status `{status_str}` is unknown"))
    })?;

    let opening_denominations_str: Option<String> = row.get("opening_denominations");
    let opening_denominations = opening_denominations_str
        .map(|text| serde_json::from_str(&text))
        .transpose()?;

    let closing_denominations_str: Option<String> = row.get("closing_denominations");
    let closing_denominations = closing_denominations_str
        .map(|text| serde_json::from_str(&text))
        .transpose()?;

    let opened_at_str: String = row.get("opened_at");
    let closed_at_str: Option<String> = row.get("closed_at");
    let reopened_at_str: Option<String> = row.get("reopened_at");
    let created_at_str: String = row.get("created_at");
    let updated_at_str: String = row.get("updated_at");
    let deleted_at_str: Option<String> = row.get("deleted_at");
    let has_late_movements_int: i64 = row.get("has_late_movements");

    Ok(RegisterSessionDocument {
        id: ObjectId::parse_str(&id_str).ok(),
        key: row.get("key"),
        session_number: row.get("session_number"),
        terminal_id: row.get("terminal_id"),
        cashier_id: row.get("cashier_id"),
        cashier_name_snapshot: row.get("cashier_name_snapshot"),
        status,
        opened_at: to_bson_datetime(&opened_at_str)?,
        opening_float_cents: row.get("opening_float_cents"),
        opening_denominations,
        opening_note: row.get("opening_note"),
        expected_opening_float_cents: row.get("expected_opening_float_cents"),
        opening_discrepancy_cents: row.get("opening_discrepancy_cents"),
        opening_discrepancy_reason: row.get("opening_discrepancy_reason"),
        opening_approved_by_id: row.get("opening_approved_by_id"),
        opening_approved_by_name: row.get("opening_approved_by_name"),
        closed_at: closed_at_str.as_deref().map(to_bson_datetime).transpose()?,
        closing_cashier_id: row.get("closing_cashier_id"),
        closing_cashier_name_snapshot: row.get("closing_cashier_name_snapshot"),
        expected_cash_cents: row.get("expected_cash_cents"),
        counted_cash_cents: row.get("counted_cash_cents"),
        cash_variance_cents: row.get("cash_variance_cents"),
        closing_denominations,
        closing_note: row.get("closing_note"),
        closing_float_cents: row.get("closing_float_cents"),
        cash_drop_to_safe_cents: row.get("cash_drop_to_safe_cents"),
        variance_reason: row.get("variance_reason"),
        variance_approved_by_id: row.get("variance_approved_by_id"),
        variance_approved_by_name: row.get("variance_approved_by_name"),
        reopened_at: reopened_at_str
            .as_deref()
            .map(to_bson_datetime)
            .transpose()?,
        reopened_by_id: row.get("reopened_by_id"),
        reopened_by_name: row.get("reopened_by_name"),
        reopened_reason: row.get("reopened_reason"),
        total_cash_sales_cents: row.get("total_cash_sales_cents"),
        total_card_sales_cents: row.get("total_card_sales_cents"),
        total_online_sales_cents: row.get("total_online_sales_cents"),
        total_credit_sales_cents: row.get("total_credit_sales_cents"),
        total_cash_refunds_cents: row.get("total_cash_refunds_cents"),
        total_cash_advances_cents: row.get("total_cash_advances_cents"),
        total_cash_advance_refunds_cents: row.get("total_cash_advance_refunds_cents"),
        total_pay_in_cents: row.get("total_pay_in_cents"),
        total_pay_out_cents: row.get("total_pay_out_cents"),
        total_owner_withdrawals_cents: row.get("total_owner_withdrawals_cents"),
        total_cash_drops_cents: row.get("total_cash_drops_cents"),
        has_late_movements: has_late_movements_int != 0,
        version: row.get("version"),
        created_at: to_bson_datetime(&created_at_str)?,
        updated_at: to_bson_datetime(&updated_at_str)?,
        deleted_at: deleted_at_str
            .as_deref()
            .map(to_bson_datetime)
            .transpose()?,
        updated_by_device: row.get("updated_by_device"),
    })
}

pub(super) fn sessions_col(db: &TenantDatabase) -> ScopedCollection<RegisterSessionDocument> {
    db.collection("register_sessions")
}

/// Updates the session using optimistic locking on `(key, version)`. Returns `Ok(None)` on version conflict.
pub async fn update_session<'a>(
    unit: impl Into<Unit<'a>>,
    doc: &RegisterSessionDocument,
) -> AppResult<Option<RegisterSessionDocument>> {
    let now = BsonDateTime::now();
    let mut unit = unit.into();
    match unit.backend().await? {
        Backend::Mongo(mongo_db, session) => {
            let mut update_doc = doc.clone();
            update_doc.updated_at = now;
            update_doc.version += 1;

            let filter = doc! {
                "key": &doc.key,
                "version": doc.version,
                "deleted_at": Bson::Null,
            };
            let res = sessions_col(mongo_db)
                .replace_one_in(filter, &update_doc, session)
                .await?;
            if res.matched_count == 0 {
                return Ok(None);
            }
            Ok(Some(update_doc))
        }
        Backend::Sqlite(mut conn) => {
            let opened_at_iso = bson_to_iso(&doc.opened_at);
            let closed_at_iso = doc.closed_at.as_ref().map(bson_to_iso);
            let reopened_at_iso = doc.reopened_at.as_ref().map(bson_to_iso);
            let updated_at_iso = bson_to_iso(&now);
            let opening_denom_json = doc
                .opening_denominations
                .as_ref()
                .map(serde_json::to_string)
                .transpose()?;
            let closing_denom_json = doc
                .closing_denominations
                .as_ref()
                .map(serde_json::to_string)
                .transpose()?;

            let res = sqlx::query(
                r#"
                UPDATE register_sessions SET
                    status = ?,
                    opened_at = ?,
                    opening_float_cents = ?,
                    opening_denominations = ?,
                    opening_note = ?,
                    expected_opening_float_cents = ?,
                    opening_discrepancy_cents = ?,
                    opening_discrepancy_reason = ?,
                    opening_approved_by_id = ?,
                    opening_approved_by_name = ?,
                    closed_at = ?,
                    closing_cashier_id = ?,
                    closing_cashier_name_snapshot = ?,
                    expected_cash_cents = ?,
                    counted_cash_cents = ?,
                    cash_variance_cents = ?,
                    closing_denominations = ?,
                    closing_note = ?,
                    closing_float_cents = ?,
                    cash_drop_to_safe_cents = ?,
                    variance_reason = ?,
                    variance_approved_by_id = ?,
                    variance_approved_by_name = ?,
                    reopened_at = ?,
                    reopened_by_id = ?,
                    reopened_by_name = ?,
                    reopened_reason = ?,
                    total_cash_sales_cents = ?,
                    total_card_sales_cents = ?,
                    total_online_sales_cents = ?,
                    total_credit_sales_cents = ?,
                    total_cash_refunds_cents = ?,
                    total_cash_advances_cents = ?,
                    total_cash_advance_refunds_cents = ?,
                    total_pay_in_cents = ?,
                    total_pay_out_cents = ?,
                    total_owner_withdrawals_cents = ?,
                    total_cash_drops_cents = ?,
                    has_late_movements = ?,
                    version = version + 1,
                    updated_at = ?,
                    updated_by_device = ?
                WHERE key = ? AND version = ? AND deleted_at IS NULL
                "#,
            )
            .bind(doc.status.as_str())
            .bind(&opened_at_iso)
            .bind(doc.opening_float_cents)
            .bind(&opening_denom_json)
            .bind(&doc.opening_note)
            .bind(doc.expected_opening_float_cents)
            .bind(doc.opening_discrepancy_cents)
            .bind(&doc.opening_discrepancy_reason)
            .bind(&doc.opening_approved_by_id)
            .bind(&doc.opening_approved_by_name)
            .bind(&closed_at_iso)
            .bind(&doc.closing_cashier_id)
            .bind(&doc.closing_cashier_name_snapshot)
            .bind(doc.expected_cash_cents)
            .bind(doc.counted_cash_cents)
            .bind(doc.cash_variance_cents)
            .bind(&closing_denom_json)
            .bind(&doc.closing_note)
            .bind(doc.closing_float_cents)
            .bind(doc.cash_drop_to_safe_cents)
            .bind(&doc.variance_reason)
            .bind(&doc.variance_approved_by_id)
            .bind(&doc.variance_approved_by_name)
            .bind(&reopened_at_iso)
            .bind(&doc.reopened_by_id)
            .bind(&doc.reopened_by_name)
            .bind(&doc.reopened_reason)
            .bind(doc.total_cash_sales_cents)
            .bind(doc.total_card_sales_cents)
            .bind(doc.total_online_sales_cents)
            .bind(doc.total_credit_sales_cents)
            .bind(doc.total_cash_refunds_cents)
            .bind(doc.total_cash_advances_cents)
            .bind(doc.total_cash_advance_refunds_cents)
            .bind(doc.total_pay_in_cents)
            .bind(doc.total_pay_out_cents)
            .bind(doc.total_owner_withdrawals_cents)
            .bind(doc.total_cash_drops_cents)
            .bind(if doc.has_late_movements { 1 } else { 0 })
            .bind(&updated_at_iso)
            .bind(&doc.updated_by_device)
            .bind(&doc.key)
            .bind(doc.version)
            .execute(&mut *conn)
            .await?;

            if res.rows_affected() == 0 {
                return Ok(None);
            }

            let row =
                sqlx::query("SELECT * FROM register_sessions WHERE key = ? AND deleted_at IS NULL")
                    .bind(&doc.key)
                    .fetch_optional(&mut *conn)
                    .await?;

            row.map(|r| session_from_sqlite_row(&r)).transpose()
        }
    }
}
