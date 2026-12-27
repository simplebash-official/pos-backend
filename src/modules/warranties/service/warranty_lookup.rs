use super::warranty_issue::phone_tail;
use crate::clients::db::Db;
use crate::core::constants::codes;
use crate::core::error::{AppError, AppResult};
use crate::core::utils::calculate_pagination;
use crate::core::utils::shop_today;
use crate::domain::warranties::{
    Warranty, WarrantyDetail, WarrantyEvent, WarrantyGroup, WarrantyInvoiceLink, WarrantyListQuery,
    WarrantyListResponse, WarrantyListState, WarrantyLookupMatch, WarrantyLookupResponse,
    WarrantyStatus,
};
use crate::modules::billing;
use crate::modules::warranties::model::{WarrantyDocument, WarrantyEventDocument};
use crate::modules::warranties::repository::{self, WarrantyFilter};
use chrono::NaiveDate;
use mongodb::bson::Document;
use pos_calc_core::warranty;

/// Most warranties one lookup returns.
const LOOKUP_MAX: u64 = 200;
/// The shortest text a serial-prefix lookup accepts, so two characters do not list the shop.
const SERIAL_PREFIX_MIN: usize = 4;
const LIST_LIMIT_DEFAULT: u64 = 50;
const LIST_LIMIT_MAX: u64 = 200;

fn today() -> NaiveDate {
    shop_today()
}

fn to_api(documents: Vec<WarrantyDocument>, today: NaiveDate) -> AppResult<Vec<Warranty>> {
    documents
        .into_iter()
        .map(|document| document.into_warranty(today))
        .collect()
}

async fn find(db: &Db, filter: WarrantyFilter<'_>) -> AppResult<Vec<WarrantyDocument>> {
    Ok(repository::list(db, &filter, 0, LOOKUP_MAX).await?.0)
}

/// Whether the text could only be a phone number: digits with the usual separators, and at
/// least nine digits.
fn looks_like_phone(text: &str) -> bool {
    text.chars()
        .all(|c| c.is_ascii_digit() || matches!(c, ' ' | '+' | '-' | '(' | ')'))
        && text.chars().filter(char::is_ascii_digit).count() >= 9
}

/// Groups warranties by device: every warranty of one serial together, and each
/// non-serialized warranty on its own. Groups are newest first, as are their warranties.
fn group(warranties: Vec<Warranty>) -> Vec<WarrantyGroup> {
    let mut groups: Vec<WarrantyGroup> = Vec::new();
    for warranty in warranties {
        let existing = warranty.serial_number.as_ref().and_then(|serial| {
            groups
                .iter_mut()
                .find(|g| g.serial_number.as_ref() == Some(serial))
        });
        match existing {
            Some(group) => group.warranties.push(warranty),
            None => groups.push(WarrantyGroup {
                serial_number: warranty.serial_number.clone(),
                item_name: warranty.item_name.clone(),
                customer_name: warranty.customer_name.clone(),
                customer_phone: warranty.customer_phone.clone(),
                warranties: vec![warranty],
            }),
        }
    }
    groups
}

/// Finds warranties from whatever was scanned or typed. The server decides what the text is:
/// a warranty number (`WTY-`), an invoice number (`INV-`), an exact serial or IMEI, a phone
/// number (matched on its last nine digits), and last a serial that starts with the text.
pub(crate) async fn lookup(db: &Db, q: &str) -> AppResult<WarrantyLookupResponse> {
    let text = q.trim();
    if text.is_empty() {
        return Err(AppError::validation(
            "Scan or type a serial, invoice, warranty number or phone number.",
        ));
    }
    let upper = text.to_uppercase();
    let mut matched_by = WarrantyLookupMatch::Nothing;
    let mut found = Vec::new();
    if upper.starts_with("WTY-") {
        found = find(db, WarrantyFilter::Number(&upper)).await?;
        matched_by = WarrantyLookupMatch::WarrantyNumber;
    } else if upper.starts_with("INV-") {
        found = find(db, WarrantyFilter::InvoiceNumber(&upper)).await?;
        matched_by = WarrantyLookupMatch::InvoiceNumber;
    } else {
        let exact = find(db, WarrantyFilter::Serial(text)).await?;
        if !exact.is_empty() {
            found = exact;
            matched_by = WarrantyLookupMatch::Serial;
        } else if looks_like_phone(text)
            && let Some(tail) = phone_tail(text)
        {
            found = find(db, WarrantyFilter::PhoneTail(&tail)).await?;
            matched_by = WarrantyLookupMatch::Phone;
        }
        if found.is_empty() && text.chars().count() >= SERIAL_PREFIX_MIN {
            found = find(db, WarrantyFilter::SerialPrefix(text)).await?;
            matched_by = WarrantyLookupMatch::Serial;
        }
    }
    if found.is_empty() {
        matched_by = WarrantyLookupMatch::Nothing;
    }
    Ok(WarrantyLookupResponse {
        matched_by,
        groups: group(to_api(found, today())?),
    })
}

/// A page of warranties for one customer, invoice, repair job or print job (newest first), or
/// those ending within the week (ending soonest first), or all of them.
pub(crate) async fn list(db: &Db, query: WarrantyListQuery) -> AppResult<WarrantyListResponse> {
    let today = today();
    let from = today.format("%Y-%m-%d").to_string();
    let until = warranty::expiring_soon_until(today)
        .format("%Y-%m-%d")
        .to_string();
    let filter = match (
        &query.customer_key,
        &query.invoice_key,
        &query.repair_key,
        &query.print_job_key,
        query.state,
    ) {
        (Some(customer), None, None, None, None) => WarrantyFilter::Customer(customer),
        (None, Some(invoice), None, None, None) => WarrantyFilter::InvoiceKey(invoice),
        (None, None, Some(repair), None, None) => WarrantyFilter::Repair(repair),
        (None, None, None, Some(job), None) => WarrantyFilter::PrintJob(job),
        (None, None, None, None, Some(WarrantyListState::ExpiringSoon)) => {
            WarrantyFilter::EndingBetween {
                from: &from,
                until: &until,
            }
        }
        (None, None, None, None, None) => WarrantyFilter::All,
        _ => {
            return Err(AppError::validation(
                "Filter by one of a customer, an invoice, a repair job, a print job or a state.",
            ));
        }
    };
    let (page, limit, skip) =
        calculate_pagination(query.page, query.limit, LIST_LIMIT_DEFAULT, LIST_LIMIT_MAX);
    let (items, total) = repository::list(db, &filter, skip, limit).await?;
    Ok(WarrantyListResponse {
        items: to_api(items, today)?,
        total,
        page,
        limit,
    })
}

/// Whether the items of one repair job already have a warranty (void or not) from one invoice.
/// Handing a billed job back issues its warranties only when none were issued yet, so a job that
/// is reopened and handed back again never gets them twice.
pub(crate) async fn exist_for_repair_on_invoice(
    db: &Db,
    repair_key: &str,
    invoice_key: &str,
) -> AppResult<bool> {
    any_from_invoice(db, WarrantyFilter::Repair(repair_key), invoice_key).await
}

/// The same question as [`exist_for_repair_on_invoice`], for one print job.
pub(crate) async fn exist_for_print_job_on_invoice(
    db: &Db,
    print_job_key: &str,
    invoice_key: &str,
) -> AppResult<bool> {
    any_from_invoice(db, WarrantyFilter::PrintJob(print_job_key), invoice_key).await
}

/// Whether any warranty the filter matches came from this invoice.
async fn any_from_invoice(
    db: &Db,
    filter: WarrantyFilter<'_>,
    invoice_key: &str,
) -> AppResult<bool> {
    let mut seen = 0_u64;
    loop {
        let (page, total) = repository::list(db, &filter, seen, LIST_LIMIT_MAX).await?;
        if page
            .iter()
            .any(|warranty| warranty.invoice_key == invoice_key)
        {
            return Ok(true);
        }
        seen += u64::try_from(page.len()).expect("a page count fits in u64");
        if page.is_empty() || seen >= total {
            return Ok(false);
        }
    }
}

/// Every warranty of an invoice that is not void, in line order (then by number), for the
/// notes printed under its lines. Goods given in exchange have no line on the bill to print
/// under, so a warranty past the bill's `line_count` lines is left out.
pub(crate) async fn for_invoice_print(
    db: &Db,
    invoice_key: &str,
    line_count: usize,
) -> AppResult<Vec<Warranty>> {
    let line_count = i64::try_from(line_count).expect("an invoice has few lines");
    let filter = WarrantyFilter::InvoiceKey(invoice_key);
    let mut documents = Vec::new();
    loop {
        let skip = u64::try_from(documents.len()).expect("a page count fits in u64");
        let (page, total) = repository::list(db, &filter, skip, LIST_LIMIT_MAX).await?;
        let last = page.is_empty();
        documents.extend(page);
        if last || u64::try_from(documents.len()).expect("a page count fits in u64") >= total {
            break;
        }
    }
    let mut warranties = to_api(documents, today())?;
    warranties.retain(|warranty| {
        warranty.status != WarrantyStatus::Void && warranty.line_index < line_count
    });
    warranties.sort_by(|a, b| {
        a.line_index
            .cmp(&b.line_index)
            .then_with(|| a.warranty_number.cmp(&b.warranty_number))
    });
    Ok(warranties)
}

/// The stored warranty with this key, or 404 `WARRANTY_NOT_FOUND`.
pub(crate) async fn require(db: &Db, key: &str) -> AppResult<WarrantyDocument> {
    repository::find_by_key(db, key).await?.ok_or_else(|| {
        AppError::not_found_with_code("Warranty not found", codes::WARRANTY_NOT_FOUND)
    })
}

async fn linked(db: &Db, key: Option<&str>, today: NaiveDate) -> AppResult<Option<Warranty>> {
    match key {
        None => Ok(None),
        Some(key) => Ok(Some(require(db, key).await?.into_warranty(today)?)),
    }
}

/// One warranty with its activity log, its invoice and its replacement chain.
pub(crate) async fn detail(db: &Db, key: &str) -> AppResult<WarrantyDetail> {
    let today = today();
    let document = require(db, key).await?;
    let events = repository::list_events(db, &document.key)
        .await?
        .into_iter()
        .map(WarrantyEventDocument::into_event)
        .collect::<AppResult<Vec<WarrantyEvent>>>()?;
    let invoice = billing::service::get_invoice(db, &document.invoice_key).await?;
    let replaces = linked(db, document.replaces_warranty_key.as_deref(), today).await?;
    let replaced_by = linked(db, document.replaced_by_warranty_key.as_deref(), today).await?;
    let claims = super::claim_steps::claims_for_warranty(db, &document.key).await?;
    Ok(WarrantyDetail {
        warranty: document.into_warranty(today)?,
        events,
        invoice: WarrantyInvoiceLink {
            key: invoice.key,
            invoice_number: invoice.invoice_number,
            status: invoice.status.as_str().to_string(),
            total_cents: invoice.total_cents,
            created_at: invoice.created_at,
        },
        replaces,
        replaced_by,
        claims,
    })
}

/// Turns raw `warranties` documents read by the sync scan into the REST shape.
pub(crate) fn hydrate_sync_documents(documents: Vec<Document>) -> AppResult<Vec<Warranty>> {
    let today = today();
    documents
        .into_iter()
        .map(|document| {
            mongodb::bson::deserialize_from_document::<WarrantyDocument>(document)?
                .into_warranty(today)
        })
        .collect()
}

/// Turns raw `warranty_events` documents read by the sync scan into the REST shape.
pub(crate) fn hydrate_sync_events(documents: Vec<Document>) -> AppResult<Vec<WarrantyEvent>> {
    documents
        .into_iter()
        .map(|document| {
            mongodb::bson::deserialize_from_document::<WarrantyEventDocument>(document)?
                .into_event()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::looks_like_phone;

    #[test]
    fn only_phone_shaped_text_is_read_as_a_phone() {
        assert!(looks_like_phone("0771234567"));
        assert!(looks_like_phone("+94 77 123-4567"));
        assert!(!looks_like_phone("35761234567890A"));
        assert!(!looks_like_phone("12345"));
    }
}
