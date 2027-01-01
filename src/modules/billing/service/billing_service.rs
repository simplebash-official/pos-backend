use crate::clients::db::Db;
use crate::core::constants::codes;
use crate::core::error::{AppError, AppResult};
use crate::core::utils::{
    build_bson_regex, build_phone_regex, calculate_pagination, shop_today, shop_today_range,
};
use crate::domain::billing::{BillingStats, Invoice, InvoiceListQuery, InvoiceListResponse};
use crate::modules::billing::model::{InvoiceDocument, OpenCreditBill};
use crate::modules::billing::repository;
use crate::modules::billing::service::credit_notes::EXCHANGE_DIFFERENCE_PREFIX;
use crate::modules::sessions::model::CREDIT_NOTE_REVERSAL_PREFIX;
use mongodb::bson::{DateTime as BsonDateTime, Document, doc};

/// Computes the 4 dashboard KPI cards for the Sales & Invoices History
/// screen. See `shop_today_range` for how "today" is bounded.
pub async fn get_billing_stats(db: &Db) -> AppResult<BillingStats> {
    let (today_start, today_end) = shop_today_range();
    let agg = repository::aggregate_stats(db, today_start, today_end).await?;
    let owed = open_credit_bills(db).await?;

    let avg_basket_cents = if agg.today_invoice_count > 0 {
        (agg.today_sales_cents as f64 / agg.today_invoice_count as f64).round() as i64
    } else {
        0
    };

    Ok(BillingStats {
        today_sales_cents: agg.today_sales_cents,
        today_invoice_count: agg.today_invoice_count,
        outstanding_credit_cents: owed.iter().map(|bill| bill.balance_due_cents).sum(),
        avg_basket_cents,
    })
}

/// Every bill sold on credit that still has something to pay, newest first. The one source of
/// what customers owe: every total, overdue, aging and reminder figure is folded from it.
pub(crate) async fn open_credit_bills(db: &Db) -> AppResult<Vec<OpenCreditBill>> {
    repository::list_open_credit_bills(db).await
}

/// Returns the invoice.
pub async fn get_invoice(db: &Db, id_or_key: &str) -> AppResult<Invoice> {
    let document = repository::find_invoice_by_id_or_key(db, id_or_key)
        .await?
        .ok_or_else(|| {
            AppError::not_found_with_code("Invoice not found", codes::INVOICE_NOT_FOUND)
        })?;
    Ok(document.into_invoice())
}

/// What each of these sessions took against bills already made. Sessions that took none are
/// absent. Rows a credit note wrote are left out: paying more for an exchange is a new sale.
pub(crate) async fn session_repayments(
    db: &Db,
    session_keys: &[String],
) -> AppResult<std::collections::HashMap<String, i64>> {
    let mut totals = std::collections::HashMap::new();
    for payment in repository::later_payments(db, session_keys).await? {
        let by_credit_note = payment.notes.as_deref().is_some_and(|notes| {
            notes.starts_with(CREDIT_NOTE_REVERSAL_PREFIX)
                || notes.starts_with(EXCHANGE_DIFFERENCE_PREFIX)
        });
        if !by_credit_note {
            *totals.entry(payment.session_key).or_insert(0) += payment.amount_cents;
        }
    }
    Ok(totals)
}

/// Aggregates sales invoice counts, discounts, and tender transaction counts for a register session.
pub(crate) async fn get_session_billing_summary(
    db: &Db,
    session_key: &str,
) -> AppResult<SessionBillingSummary> {
    let (invoices, payments) =
        repository::find_session_invoices_and_payments(db, session_key).await?;

    let total_invoices_count = invoices.len() as u64;
    let discount_cents = invoices.iter().map(|inv| inv.discount_cents).sum();
    let credit_invoice_count = invoices
        .iter()
        .filter(|inv| inv.is_credit || inv.payment_method == "credit")
        .count() as u64;

    let mut cash_payment_count = 0u64;
    let mut card_payment_count = 0u64;
    let mut online_payment_count = 0u64;

    for payment in &payments {
        match payment.payment_method.as_str() {
            "cash" => cash_payment_count += 1,
            "card" => card_payment_count += 1,
            "online" => online_payment_count += 1,
            _ => {}
        }
    }

    Ok(SessionBillingSummary {
        total_invoices_count,
        discount_cents,
        cash_payment_count,
        card_payment_count,
        online_payment_count,
        credit_invoice_count,
    })
}

/// Invoices are append-only (no `deleted_at`, no edit/delete route — see
/// `InvoiceDocument`'s doc comment), so unlike every other synced resource
/// this hydrate never needs to worry about tombstones reaching the client.
/// See `repairs::service::hydrate_sync_documents` for why delta and snapshot
/// feeds must produce identical rows.
pub(crate) fn hydrate_sync_documents(documents: Vec<Document>) -> AppResult<Vec<Invoice>> {
    documents
        .into_iter()
        .map(|document| {
            Ok(bson::deserialize_from_document::<InvoiceDocument>(document)?.into_invoice())
        })
        .collect()
}

/// Lists the invoices.
pub async fn list_invoices(db: &Db, query: InvoiceListQuery) -> AppResult<InvoiceListResponse> {
    let mut and_clauses: Vec<Document> = Vec::new();

    if let Some(search) = query.search.filter(|s| !s.trim().is_empty()) {
        let pattern = build_bson_regex(search.trim());
        let mut or_clauses = vec![
            doc! { "invoice_number": { "$regex": pattern.clone() } },
            doc! { "customer_name_snapshot": { "$regex": pattern } },
            doc! { "customer_phone_snapshot": { "$regex": build_phone_regex(search.trim()) } },
        ];

        let digits: String = search.chars().filter(|c| c.is_ascii_digit()).collect();
        if let Ok(num) = digits.parse::<u64>() {
            let padded = format!("INV-{num:06}");
            or_clauses.push(doc! { "invoice_number": padded });
        }

        and_clauses.push(doc! { "$or": or_clauses });
    }
    if let Some(status) = query.status.filter(|s| !s.trim().is_empty()) {
        and_clauses.push(match status.trim() {
            "overdue" => doc! {
                "$or": [ { "status": "pending" }, { "status": "partially_paid" } ],
                "due_date": { "$lt": shop_today().to_string() },
            },
            status => doc! { "status": status },
        });
    }
    if let Some(customer_key) = query.customer_key.filter(|s| !s.trim().is_empty()) {
        and_clauses.push(doc! { "customer_key": customer_key.trim() });
    }
    if let Some(ticket_key) = query.ticket_key.filter(|s| !s.trim().is_empty()) {
        and_clauses.push(doc! { "items.sourceTicketKey": ticket_key.trim() });
    }
    if let Some(payment_status) = query.payment_status.filter(|s| !s.trim().is_empty()) {
        match payment_status.trim() {
            "paid" => and_clauses.push(doc! { "status": "paid", "is_credit": false }),
            "credit" => {
                and_clauses.push(doc! { "$or": [ { "is_credit": true }, { "status": "pending" } ] })
            }
            _ => {}
        }
    }
    if let Some(payment_method) = query.payment_method.filter(|s| !s.trim().is_empty()) {
        and_clauses.push(doc! { "payment_method": payment_method.trim() });
    }
    if let Some(session_key) = query.session_key.filter(|s| !s.trim().is_empty()) {
        and_clauses.push(doc! { "session_key": session_key.trim() });
    }
    if query.date_preset.as_deref() == Some("today") {
        let (today_start, today_end) = shop_today_range();
        and_clauses.push(doc! {
            "created_at": {
                "$gte": BsonDateTime::from_chrono(today_start),
                "$lt": BsonDateTime::from_chrono(today_end),
            }
        });
    }

    let filter = if and_clauses.is_empty() {
        Document::new()
    } else {
        doc! { "$and": and_clauses }
    };

    let (page, limit, skip) = calculate_pagination(query.page, query.limit, 20, 200);
    let (documents, total) = repository::list_invoices(db, filter, skip, limit).await?;
    let invoices = documents.into_iter().map(|d| d.into_invoice()).collect();
    let total_pages = total.div_ceil(limit);

    Ok(InvoiceListResponse {
        invoices,
        total,
        page,
        limit,
        total_pages,
    })
}

#[derive(Debug, Clone, Default)]
pub(crate) struct SessionBillingSummary {
    pub total_invoices_count: u64,
    pub discount_cents: i64,
    pub cash_payment_count: u64,
    pub card_payment_count: u64,
    pub online_payment_count: u64,
    pub credit_invoice_count: u64,
}
