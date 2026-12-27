use crate::clients::db::Db;
use crate::clients::sqlite::map_sqlite_row_to_document;
use crate::clients::tenant_db::{ScopedCollection, TenantDatabase};
use crate::core::error::{AppError, AppResult};
use crate::core::utils::shop_day;
use crate::domain::reports::{DailySalesReportSummary, PaymentMethodBreakdown};
use crate::modules::reports::service::dates::REPORT_TZ_MONGO;
use chrono::{DateTime, Utc};
use futures_util::TryStreamExt;
use mongodb::bson::{Bson, DateTime as BsonDateTime, Document, doc};

fn accumulate_daily_sales_doc(
    doc: &Document,
    date: String,
    map: &mut std::collections::BTreeMap<String, DailySalesReportSummary>,
) -> AppResult<()> {
    let subtotal = get_i64_flexible(doc, "subtotal_cents")?;
    let discount = get_i64_flexible(doc, "discount_cents")?;
    let total = get_i64_flexible(doc, "total_cents")?;

    let entry = map
        .entry(date.clone())
        .or_insert_with(|| DailySalesReportSummary {
            date,
            gross_sales_cents: 0,
            discount_cents: 0,
            total_sales_cents: 0,
            total_invoices: 0,
            repair_revenue_cents: 0,
            print_revenue_cents: 0,
            charge_revenue_cents: 0,
            retail_revenue_cents: 0,
            payment_methods: PaymentMethodBreakdown::default(),
        });

    entry.gross_sales_cents += subtotal;
    entry.discount_cents += discount;
    entry.total_sales_cents += total;
    entry.total_invoices += 1;

    if let Ok(items) = doc.get_array("items") {
        for item in items {
            if let Some(idoc) = item.as_document() {
                let source_type = idoc
                    .get_str("sourceType")
                    .or_else(|_| idoc.get_str("source_type"))
                    .unwrap_or("");
                let item_total = if idoc.contains_key("totalCents") {
                    get_i64_flexible(idoc, "totalCents")?
                } else {
                    get_i64_flexible(idoc, "total_cents")?
                };
                match source_type {
                    "retail" => entry.retail_revenue_cents += item_total,
                    "repair" => entry.repair_revenue_cents += item_total,
                    "print" => entry.print_revenue_cents += item_total,
                    "charge" => entry.charge_revenue_cents += item_total,
                    _ => {}
                }
            }
        }
    }

    accumulate_payment_doc(doc, &mut entry.payment_methods)
}

/// Sales in `[start, end)`, one row per day of the shop.
pub(crate) async fn aggregate_daily_sales(
    db: &Db,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> AppResult<Vec<DailySalesReportSummary>> {
    match db {
        Db::Mongo(db) => {
            let pipeline = vec![
                doc! {
                    "$match": {
                        "status": { "$ne": "voided" },
                        "created_at": {
                            "$gte": BsonDateTime::from_chrono(start),
                            "$lt": BsonDateTime::from_chrono(end),
                        }
                    }
                },
                doc! {
                    "$project": {
                        "date": {
                            "$dateToString": {
                                "format": "%Y-%m-%d",
                                "date": "$created_at",
                                "timezone": REPORT_TZ_MONGO,
                            }
                        },
                        "subtotal_cents": 1,
                        "discount_cents": 1,
                        "total_cents": 1,
                        "items": 1,
                        "payment_method": 1,
                        "is_credit": 1,
                        "amount_received_cents": 1,
                        "advance_cents": 1,
                        "split_payments": 1,
                    }
                },
                doc! {
                    "$sort": { "created_at": 1 }
                },
            ];

            let mut cursor = invoices(db).aggregate(pipeline).await?;
            let mut map: std::collections::BTreeMap<String, DailySalesReportSummary> =
                std::collections::BTreeMap::new();

            while let Some(doc) = cursor.try_next().await? {
                let date = doc.get_str("date").unwrap_or("").to_string();
                accumulate_daily_sales_doc(&doc, date, &mut map)?;
            }

            Ok(map.into_values().collect())
        }
        Db::Sqlite(pool) => {
            let start_iso = start.to_rfc3339();
            let end_iso = end.to_rfc3339();
            let rows = sqlx::query(
                "SELECT * FROM invoices WHERE status != 'voided' AND created_at >= ? AND created_at < ? ORDER BY created_at ASC"
            )
            .bind(&start_iso)
            .bind(&end_iso)
            .fetch_all(pool)
            .await?;

            let mut map: std::collections::BTreeMap<String, DailySalesReportSummary> =
                std::collections::BTreeMap::new();

            for row in &rows {
                let doc = map_sqlite_row_to_document(row);
                let created_at = doc.get_datetime("created_at").map_err(|err| {
                    AppError::internal(format!("an invoice has no valid `created_at`: {err}"))
                })?;
                let date = shop_day(created_at.to_chrono()).to_string();
                accumulate_daily_sales_doc(&doc, date, &mut map)?;
            }

            Ok(map.into_values().collect())
        }
    }
}

fn accumulate_payment_doc(doc: &Document, breakdown: &mut PaymentMethodBreakdown) -> AppResult<()> {
    let payment_method = required_text(doc, "payment_method")?;
    let is_credit = required_bool(doc, "is_credit")?;
    let total_cents = get_i64_flexible(doc, "total_cents")?;
    let amount_received_cents = recorded_cents(doc, "amount_received_cents")?;
    let advance_cents = get_i64_flexible(doc, "advance_cents")?;
    let payable_cents = total_cents - advance_cents;
    breakdown.advance_cents += advance_cents;

    if is_credit {
        let upfront = amount_received_cents;
        let balance = (payable_cents - upfront).max(0);
        breakdown.credit_cents += balance;
        if upfront > 0 {
            match payment_method {
                "card" => breakdown.card_cents += upfront,
                "online" => breakdown.online_cents += upfront,
                _ => breakdown.cash_cents += upfront,
            }
        }
    } else if payment_method == "split" {
        if let Ok(splits) = doc.get_array("split_payments") {
            for split in splits {
                if let Some(sdoc) = split.as_document() {
                    let method = required_text(sdoc, "method")?;
                    let amt = get_i64_flexible(sdoc, "amountCents")?;
                    match method {
                        "card" => breakdown.card_cents += amt,
                        "online" => breakdown.online_cents += amt,
                        _ => breakdown.cash_cents += amt,
                    }
                }
            }
        }
    } else {
        match payment_method {
            "card" => breakdown.card_cents += payable_cents,
            "online" => breakdown.online_cents += payable_cents,
            "credit" => breakdown.credit_cents += payable_cents,
            "advance" => {}
            _ => breakdown.cash_cents += payable_cents,
        }
    }

    Ok(())
}

/// Helper to accurately compute payment breakdown across cash, card, online, credit, and split payments.
/// Reused by `repository::analytics` for the range-scoped payment-methods endpoint.
pub(crate) async fn compute_payment_methods(
    db: &Db,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> AppResult<PaymentMethodBreakdown> {
    match db {
        Db::Mongo(db) => {
            let pipeline = vec![
                doc! {
                    "$match": {
                        "status": { "$ne": "voided" },
                        "created_at": {
                            "$gte": BsonDateTime::from_chrono(start),
                            "$lt": BsonDateTime::from_chrono(end),
                        }
                    }
                },
                doc! {
                    "$project": {
                        "payment_method": 1,
                        "is_credit": 1,
                        "total_cents": 1,
                        "amount_received_cents": 1,
                        "advance_cents": 1,
                        "split_payments": 1,
                    }
                },
            ];

            let mut cursor = invoices(db).aggregate(pipeline).await?;
            let mut breakdown = PaymentMethodBreakdown::default();

            while let Some(doc) = cursor.try_next().await? {
                accumulate_payment_doc(&doc, &mut breakdown)?;
            }

            Ok(breakdown)
        }
        Db::Sqlite(pool) => {
            let start_iso = start.to_rfc3339();
            let end_iso = end.to_rfc3339();
            let rows = sqlx::query(
                "SELECT payment_method, is_credit, total_cents, advance_cents, amount_received_cents, split_payments FROM invoices WHERE status != 'voided' AND created_at >= ? AND created_at < ?"
            )
            .bind(&start_iso)
            .bind(&end_iso)
            .fetch_all(pool)
            .await?;

            let mut breakdown = PaymentMethodBreakdown::default();
            for row in &rows {
                let doc = map_sqlite_row_to_document(row);
                accumulate_payment_doc(&doc, &mut breakdown)?;
            }

            Ok(breakdown)
        }
    }
}

/// The string field `key` of a stored invoice or line; a missing one is an error.
pub(crate) fn required_text<'a>(doc: &'a Document, key: &str) -> AppResult<&'a str> {
    doc.get_str(key)
        .map_err(|_| AppError::internal(format!("stored document has no text `{key}`")))
}

/// The boolean field `key` of a stored document; a missing one is an error.
pub(crate) fn required_bool(doc: &Document, key: &str) -> AppResult<bool> {
    doc.get_bool(key)
        .map_err(|_| AppError::internal(format!("stored document has no flag `{key}`")))
}

/// An amount the document may legitimately not carry (no tender on a credit sale, no estimate on
/// a repair): an absent field counts as nothing recorded, i.e. zero in a sum. A field that is
/// present but not numeric is still an error.
pub(crate) fn recorded_cents(doc: &Document, key: &str) -> AppResult<i64> {
    match doc.get(key) {
        None | Some(Bson::Null) => Ok(0),
        Some(_) => get_i64_flexible(doc, key),
    }
}

/// The numeric field `key` of an aggregation row as an integer; a missing or non-numeric
/// field is an error, not zero.
pub(crate) fn get_i64_flexible(doc: &Document, key: &str) -> AppResult<i64> {
    match doc.get(key) {
        Some(Bson::Int64(v)) => Ok(*v),
        Some(Bson::Int32(v)) => Ok(i64::from(*v)),
        Some(Bson::Double(v)) => Ok(*v as i64),
        _ => Err(AppError::internal(format!(
            "aggregation row has no numeric `{key}`"
        ))),
    }
}

pub(super) fn invoices(db: &TenantDatabase) -> ScopedCollection<Document> {
    db.collection("invoices")
}
