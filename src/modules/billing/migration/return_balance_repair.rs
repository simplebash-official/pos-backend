//! Corrects what customers owe where a return was made before returns were taken off the bill:
//! the bill's returned amount and status, and the customer's stored totals. Every figure comes from
//! the sync recompute, so there is no second formula, and a corrected database stays as it is.

use super::ticket_billing_migration::text;
use crate::clients::db::Db;
use crate::clients::tenant_db::TenantDatabase;
use crate::core::error::{AppError, AppResult};
use crate::core::tenancy::{TENANT_FIELD, Tenant};
use crate::domain::sync_v2::DerivedScope;
use crate::modules::inventory::service::stock_batch_migration::Mode;
use crate::modules::sync::derived_mongo::{CustomerTotals, customer_totals, recompute_derived};
use crate::modules::sync::derived_sqlite;
use futures_util::TryStreamExt;
use mongodb::Database;
use mongodb::bson::{Bson, Document, doc};
use sqlx::{SqliteConnection, SqlitePool};

/// A customer whose stored totals did not match their bills.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomerCorrection {
    pub customer_key: String,
    pub name: String,
    pub old_owed_cents: i64,
    pub new_owed_cents: i64,
    pub old_purchases_cents: i64,
    pub new_purchases_cents: i64,
}

/// What a MongoDB run found (and, unless it was a dry run, did).
#[derive(Debug, Default)]
pub struct ReturnBalanceReport {
    /// Bills with a return, all of which are worked out again.
    pub bills: u64,
    pub corrections: Vec<CustomerCorrection>,
}

/// `version` and `updated_at` of every row about to be worked out again.
type Stamps = Vec<(String, i64, String)>;

async fn stamps(conn: &mut SqliteConnection, table: &str, filter: &str) -> AppResult<Stamps> {
    Ok(sqlx::query_as(&format!(
        "SELECT key, version, updated_at FROM {table} WHERE {filter}"
    ))
    .fetch_all(conn)
    .await?)
}

/// Puts the stamps back: a correction is not an edit, so it must not win over one made elsewhere.
async fn restore_stamps(
    conn: &mut SqliteConnection,
    table: &str,
    stamps: &Stamps,
) -> AppResult<()> {
    for (key, version, updated_at) in stamps {
        sqlx::query(&format!(
            "UPDATE {table} SET version = ?, updated_at = ? WHERE key = ?"
        ))
        .bind(version)
        .bind(updated_at)
        .bind(key)
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

/// Corrects a SQLite database in one transaction, at every start and after a restore. Nothing is
/// uploaded: the cloud and every other device correct themselves with the same rule.
pub async fn repair_return_balances_sqlite(pool: &SqlitePool) -> AppResult<()> {
    const BILLS: &str = "deleted_at IS NULL AND \
        key IN (SELECT invoice_key FROM credit_notes WHERE invoice_key IS NOT NULL)";
    const CUSTOMERS: &str = "deleted_at IS NULL AND key IN (SELECT i.customer_key FROM invoices i \
        JOIN credit_notes c ON c.invoice_key = i.key WHERE i.customer_key IS NOT NULL)";

    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let bills = stamps(&mut tx, "invoices", BILLS).await?;
    if bills.is_empty() {
        return Ok(());
    }
    let customers = stamps(&mut tx, "customers", CUSTOMERS).await?;
    sqlx::query("UPDATE sync_state SET applying = 1 WHERE id = 1")
        .execute(&mut *tx)
        .await?;
    let scope = DerivedScope {
        invoice_keys: bills.iter().map(|(key, ..)| key.clone()).collect(),
        customer_keys: customers.iter().map(|(key, ..)| key.clone()).collect(),
        ..DerivedScope::default()
    };
    // An over-refund found here was already reported when its records arrived.
    derived_sqlite::recompute(&mut tx, &scope).await?;
    restore_stamps(&mut tx, "invoices", &bills).await?;
    restore_stamps(&mut tx, "customers", &customers).await?;
    sqlx::query("UPDATE sync_state SET applying = 0 WHERE id = 1")
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

/// The database confined to each shop that has returns; the whole database when it holds one shop
/// and its records name none.
async fn shops_with_returns(db: &Database) -> AppResult<Vec<Db>> {
    let shops = db
        .collection::<Document>("credit_notes")
        .distinct(TENANT_FIELD, doc! {})
        .await?;
    if shops.is_empty() {
        return Ok(vec![Db::from_mongo(db.clone())]);
    }
    let every_shop = Db::Mongo(TenantDatabase::multi_tenant(db.clone()));
    shops
        .into_iter()
        .map(|shop| match shop {
            Bson::String(id) => Ok(every_shop.for_tenant(Tenant::id(id)?)),
            other => Err(AppError::internal(format!(
                "credit_notes.{TENANT_FIELD} is not a shop: {other}"
            ))),
        })
        .collect()
}

/// Corrects every shop on a MongoDB database. A dry run only reports. The writes keep each
/// record's version and time, so linked desktops do not take them as an edit.
pub async fn repair_return_balances_mongo(
    db: &Database,
    mode: Mode,
) -> AppResult<ReturnBalanceReport> {
    let mut report = ReturnBalanceReport::default();
    for shop in shops_with_returns(db).await? {
        let mut scope = DerivedScope::default();
        let mut notes = shop
            .mongo()
            .collection::<Document>("credit_notes")
            .find(doc! { "invoice_key": { "$type": "string" } })
            .await?;
        while let Some(note) = notes.try_next().await? {
            scope
                .invoice_keys
                .insert(text(&note, "credit_notes", "invoice_key")?.to_string());
        }
        report.bills += scope.invoice_keys.len() as u64;

        let mut bills = shop
            .mongo()
            .collection::<Document>("invoices")
            .find(doc! {
                "key": { "$in": scope.invoice_keys.iter().collect::<Vec<_>>() },
                "customer_key": { "$type": "string" },
            })
            .await?;
        while let Some(bill) = bills.try_next().await? {
            scope
                .customer_keys
                .insert(text(&bill, "invoices", "customer_key")?.to_string());
        }

        let mut customers = shop
            .mongo()
            .collection::<Document>("customers")
            .find(doc! {
                "key": { "$in": scope.customer_keys.iter().collect::<Vec<_>>() },
                "deleted_at": Bson::Null,
            })
            .await?;
        while let Some(customer) = customers.try_next().await? {
            let key = text(&customer, "customers", "key")?;
            let stored = CustomerTotals {
                purchases_cents: cents(&customer, "total_purchases_cents")?,
                outstanding_cents: cents(&customer, "outstanding_balance_cents")?,
            };
            let right = customer_totals(&shop, key).await?;
            if right != stored {
                report.corrections.push(CustomerCorrection {
                    customer_key: key.to_string(),
                    name: text(&customer, "customers", "name")?.to_string(),
                    old_owed_cents: stored.outstanding_cents,
                    new_owed_cents: right.outstanding_cents,
                    old_purchases_cents: stored.purchases_cents,
                    new_purchases_cents: right.purchases_cents,
                });
            }
        }
        if mode == Mode::Apply {
            // An over-refund found here was already reported when its records arrived.
            recompute_derived(&shop, &scope).await?;
        }
    }
    Ok(report)
}

fn cents(customer: &Document, field: &str) -> AppResult<i64> {
    customer
        .get_i64(field)
        .map_err(|e| AppError::internal(format!("customers.{field}: {e}")))
}
