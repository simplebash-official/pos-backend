use crate::clients::db::Db;
use crate::clients::sqlite::{bson_to_iso, generate_id_hex, to_bson_datetime};
use crate::clients::tenant_db::{ScopedCollection, TenantDatabase};
use crate::clients::uow::{Backend, Unit};
use crate::core::error::{AppError, AppResult};
use crate::domain::expenses::PaidFrom;
use crate::modules::expenses::model::{ExpenseDocument, ExpensePaymentDocument};
use futures_util::TryStreamExt;
use mongodb::bson::doc;
use mongodb::bson::oid::ObjectId;
use sqlx::Row;

pub(super) fn expense_from_row(row: &sqlx::sqlite::SqliteRow) -> AppResult<ExpenseDocument> {
    Ok(ExpenseDocument {
        id: ObjectId::parse_str(row.get::<String, _>("id")).ok(),
        key: row.get("key"),
        expense_number: row.get("expense_number"),
        expense_date: row.get("expense_date"),
        category_key: row.get("category_key"),
        item_description: row.get("item_description"),
        payee_key: row.get("payee_key"),
        payee_name: row.get("payee_name"),
        amount_cents: row.get("amount_cents"),
        due_date: row.get("due_date"),
        reference_no: row.get("reference_no"),
        note: row.get("note"),
        recorded_by_user_id: row.get("recorded_by_user_id"),
        recorded_by_name_snapshot: row.get("recorded_by_name_snapshot"),
        version: row.get("version"),
        created_at: to_bson_datetime(&row.get::<String, _>("created_at"))?,
        updated_at: to_bson_datetime(&row.get::<String, _>("updated_at"))?,
        updated_by_device: row.get("updated_by_device"),
        deleted_at: deleted_at_of(row)?,
        deleted_by_name_snapshot: row.get("deleted_by_name_snapshot"),
        delete_reason: row.get("delete_reason"),
    })
}

/// The day a row was deleted, when it was.
pub(super) fn deleted_at_of(
    row: &sqlx::sqlite::SqliteRow,
) -> AppResult<Option<mongodb::bson::DateTime>> {
    row.get::<Option<String>, _>("deleted_at")
        .map(|text| to_bson_datetime(&text))
        .transpose()
}

pub(super) fn expenses(db: &TenantDatabase) -> ScopedCollection<ExpenseDocument> {
    db.collection("expenses")
}

/// One expense by key; a deleted one is not found.
pub(crate) async fn find_expense_by_key(db: &Db, key: &str) -> AppResult<Option<ExpenseDocument>> {
    match db {
        Db::Mongo(db) => Ok(expenses(db)
            .find_one(doc! { "key": key, "deleted_at": { "$exists": false } })
            .await?),
        Db::Sqlite(pool) => {
            let row = sqlx::query("SELECT * FROM expenses WHERE key = ? AND deleted_at IS NULL")
                .bind(key)
                .fetch_optional(pool)
                .await?;
            row.as_ref().map(expense_from_row).transpose()
        }
    }
}

/// One payment by key; a deleted one is not found.
pub(crate) async fn find_payment_by_key(
    db: &Db,
    key: &str,
) -> AppResult<Option<ExpensePaymentDocument>> {
    match db {
        Db::Mongo(db) => Ok(payments(db)
            .find_one(doc! { "key": key, "deleted_at": { "$exists": false } })
            .await?),
        Db::Sqlite(pool) => {
            let row =
                sqlx::query("SELECT * FROM expense_payments WHERE key = ? AND deleted_at IS NULL")
                    .bind(key)
                    .fetch_optional(pool)
                    .await?;
            row.as_ref().map(payment_from_row).transpose()
        }
    }
}

/// Inserts a new expense.
pub(crate) async fn insert_expense(
    unit: impl Into<Unit<'_>>,
    mut document: ExpenseDocument,
) -> AppResult<ExpenseDocument> {
    let mut unit = unit.into();
    match unit.backend().await? {
        Backend::Mongo(db, session) => {
            let res = expenses(db).insert_one_in(&document, session).await?;
            document.id = res.inserted_id.as_object_id();
            Ok(document)
        }
        Backend::Sqlite(mut conn) => {
            let id = document
                .id
                .map(|o| o.to_hex())
                .unwrap_or_else(generate_id_hex);
            sqlx::query(
                "INSERT INTO expenses (
                    key, id, expense_number, expense_date, category_key, payee_key, payee_name,
                    amount_cents, due_date, reference_no, note, recorded_by_user_id,
                    recorded_by_name_snapshot, version, created_at, updated_at, item_description
                 ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(&document.key)
            .bind(&id)
            .bind(&document.expense_number)
            .bind(&document.expense_date)
            .bind(&document.category_key)
            .bind(&document.payee_key)
            .bind(&document.payee_name)
            .bind(document.amount_cents)
            .bind(&document.due_date)
            .bind(&document.reference_no)
            .bind(&document.note)
            .bind(&document.recorded_by_user_id)
            .bind(&document.recorded_by_name_snapshot)
            .bind(document.version)
            .bind(bson_to_iso(&document.created_at))
            .bind(bson_to_iso(&document.updated_at))
            .bind(&document.item_description)
            .execute(&mut *conn)
            .await?;
            document.id = ObjectId::parse_str(&id).ok();
            Ok(document)
        }
    }
}

/// Inserts a payment against an expense.
pub(crate) async fn insert_payment(
    unit: impl Into<Unit<'_>>,
    mut document: ExpensePaymentDocument,
) -> AppResult<ExpensePaymentDocument> {
    let mut unit = unit.into();
    match unit.backend().await? {
        Backend::Mongo(db, session) => {
            let res = payments(db).insert_one_in(&document, session).await?;
            document.id = res.inserted_id.as_object_id();
            Ok(document)
        }
        Backend::Sqlite(mut conn) => {
            let id = document
                .id
                .map(|o| o.to_hex())
                .unwrap_or_else(generate_id_hex);
            sqlx::query(
                "INSERT INTO expense_payments (
                    key, id, expense_key, amount_cents, paid_from, paid_on, reference_no, note,
                    recorded_by_user_id, recorded_by_name_snapshot, version, created_at, updated_at
                 ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(&document.key)
            .bind(&id)
            .bind(&document.expense_key)
            .bind(document.amount_cents)
            .bind(document.paid_from.as_str())
            .bind(&document.paid_on)
            .bind(&document.reference_no)
            .bind(&document.note)
            .bind(&document.recorded_by_user_id)
            .bind(&document.recorded_by_name_snapshot)
            .bind(document.version)
            .bind(bson_to_iso(&document.created_at))
            .bind(bson_to_iso(&document.updated_at))
            .execute(&mut *conn)
            .await?;
            document.id = ObjectId::parse_str(&id).ok();
            Ok(document)
        }
    }
}

/// Every live payment, oldest first. The ledger is shop-sized, so the service groups them in memory.
pub(crate) async fn list_all_payments(db: &Db) -> AppResult<Vec<ExpensePaymentDocument>> {
    match db {
        Db::Mongo(db) => {
            let mut cursor = payments(db)
                .find(doc! { "deleted_at": { "$exists": false } })
                .sort(doc! { "created_at": 1 })
                .await?;
            let mut out = Vec::new();
            while let Some(d) = cursor.try_next().await? {
                out.push(d);
            }
            Ok(out)
        }
        Db::Sqlite(pool) => {
            let rows = sqlx::query(
                "SELECT * FROM expense_payments WHERE deleted_at IS NULL ORDER BY created_at ASC",
            )
            .fetch_all(pool)
            .await?;
            rows.iter().map(payment_from_row).collect()
        }
    }
}

/// Every live expense dated between two days (`YYYY-MM-DD`, inclusive; `None` is open-ended).
pub(crate) async fn list_expenses(
    db: &Db,
    from: Option<&str>,
    to: Option<&str>,
) -> AppResult<Vec<ExpenseDocument>> {
    match db {
        Db::Mongo(db) => {
            let mut range = doc! {};
            if let Some(from) = from {
                range.insert("$gte", from);
            }
            if let Some(to) = to {
                range.insert("$lte", to);
            }
            let mut filter = doc! { "deleted_at": { "$exists": false } };
            if !range.is_empty() {
                filter.insert("expense_date", range);
            }
            let mut cursor = expenses(db).find(filter).await?;
            let mut out = Vec::new();
            while let Some(d) = cursor.try_next().await? {
                out.push(d);
            }
            Ok(out)
        }
        Db::Sqlite(pool) => {
            let mut sql = String::from("SELECT * FROM expenses WHERE deleted_at IS NULL");
            if from.is_some() {
                sql.push_str(" AND expense_date >= ?");
            }
            if to.is_some() {
                sql.push_str(" AND expense_date <= ?");
            }
            let mut query = sqlx::query(&sql);
            if let Some(from) = from {
                query = query.bind(from);
            }
            if let Some(to) = to {
                query = query.bind(to);
            }
            query
                .fetch_all(pool)
                .await?
                .iter()
                .map(expense_from_row)
                .collect::<AppResult<Vec<_>>>()
        }
    }
}

/// The live payments of one expense, oldest first.
pub(crate) async fn list_payments_for(
    db: &Db,
    expense_key: &str,
) -> AppResult<Vec<ExpensePaymentDocument>> {
    match db {
        Db::Mongo(db) => {
            let mut cursor = payments(db)
                .find(doc! { "expense_key": expense_key, "deleted_at": { "$exists": false } })
                .sort(doc! { "created_at": 1 })
                .await?;
            let mut out = Vec::new();
            while let Some(d) = cursor.try_next().await? {
                out.push(d);
            }
            Ok(out)
        }
        Db::Sqlite(pool) => {
            let rows = sqlx::query(
                "SELECT * FROM expense_payments WHERE expense_key = ? AND deleted_at IS NULL ORDER BY created_at ASC",
            )
            .bind(expense_key)
            .fetch_all(pool)
            .await?;
            rows.iter().map(payment_from_row).collect()
        }
    }
}

pub(super) fn payment_from_row(row: &sqlx::sqlite::SqliteRow) -> AppResult<ExpensePaymentDocument> {
    let from: String = row.get("paid_from");
    Ok(ExpensePaymentDocument {
        id: ObjectId::parse_str(row.get::<String, _>("id")).ok(),
        key: row.get("key"),
        expense_key: row.get("expense_key"),
        amount_cents: row.get("amount_cents"),
        paid_from: PaidFrom::parse(&from).ok_or_else(|| {
            AppError::internal(format!("Unknown payment account '{from}' in database"))
        })?,
        paid_on: row.get("paid_on"),
        reference_no: row.get("reference_no"),
        note: row.get("note"),
        recorded_by_user_id: row.get("recorded_by_user_id"),
        recorded_by_name_snapshot: row.get("recorded_by_name_snapshot"),
        version: row.get("version"),
        created_at: to_bson_datetime(&row.get::<String, _>("created_at"))?,
        updated_at: to_bson_datetime(&row.get::<String, _>("updated_at"))?,
        updated_by_device: row.get("updated_by_device"),
        deleted_at: deleted_at_of(row)?,
        deleted_by_name_snapshot: row.get("deleted_by_name_snapshot"),
        delete_reason: row.get("delete_reason"),
    })
}

pub(super) fn payments(db: &TenantDatabase) -> ScopedCollection<ExpensePaymentDocument> {
    db.collection("expense_payments")
}
