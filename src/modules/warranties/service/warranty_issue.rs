use super::warranty_events::{self, NewEvent, WarrantyActor};
use crate::clients::db::Db;
use crate::clients::uow::Unit;
use crate::core::constants::{codes, prefixes};
use crate::core::error::{AppError, AppResult};
use crate::core::id::generate_id;
use crate::core::utils::{shop_day, shop_today};
use crate::domain::job_one_line::JobOneLine;
use crate::domain::print_jobs::{PrintItemSource, PrintJobItem};
use crate::domain::repairs::RepairItem;
use crate::domain::warranties::{
    ProductWarranty, WarrantyEventKind, WarrantySourceType, WarrantyStatus,
};
use crate::modules::sequences;
use crate::modules::warranties::model::WarrantyDocument;
use crate::modules::warranties::repository::{self, WarrantyFilter};
use chrono::{DateTime, Utc};
use mongodb::bson::DateTime as BsonDateTime;
use pos_calc_core::warranty::{self, WarrantyEnd};

/// Most warranties one invoice can carry: one per sold unit of a long invoice.
const INVOICE_WARRANTIES_MAX: u64 = 1000;

/// One sold invoice line, as the warranty needs it.
#[derive(Debug)]
pub(crate) struct SaleLine<'a> {
    pub invoice_key: &'a str,
    pub invoice_number: &'a str,
    pub sold_at: DateTime<Utc>,
    pub customer_key: Option<&'a str>,
    pub customer_name: Option<&'a str>,
    pub customer_phone: Option<&'a str>,
    /// Zero-based position of the line on the invoice.
    pub line_index: usize,
    pub product_key: &'a str,
    pub item_name: &'a str,
    pub quantity: i64,
    pub unit_price_cents: i64,
    /// One warranty each when the product is serialized; empty otherwise.
    pub serial_numbers: &'a [String],
    /// The product's warranty, or the cashier's override for this line.
    pub warranty: &'a ProductWarranty,
    /// Set when the goods were given in exchange on a credit note, not sold on the invoice.
    pub exchange: Option<ExchangeSource<'a>>,
    pub actor: &'a WarrantyActor,
    pub device_id: Option<String>,
}

/// The credit note that gave goods in exchange, and which of its exchange items they are.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ExchangeSource<'a> {
    pub credit_note_key: &'a str,
    pub credit_note_number: &'a str,
    /// Zero-based position in the note's exchange items.
    pub position: usize,
}

/// The key of the warranty for one unit (or whole line, `unit` 0) given in exchange. It is worked
/// out from the note, so voiding the note finds exactly the warranties it gave.
pub(super) fn exchange_warranty_key(credit_note_key: &str, position: usize, unit: usize) -> String {
    format!("{}_{credit_note_key}_{position}_{unit}", prefixes::WARRANTY)
}

/// The last nine digits of a phone number, which is what a phone lookup compares, so
/// `0771234567` and `+94 77 123 4567` are the same customer. `None` with fewer than nine.
#[must_use]
pub(crate) fn phone_tail(phone: &str) -> Option<String> {
    let digits: Vec<char> = phone.chars().filter(char::is_ascii_digit).collect();
    (digits.len() >= 9).then(|| digits[digits.len() - 9..].iter().collect())
}

/// One warranty to give: what it covers, where it came from and who gets it.
#[derive(Debug)]
struct NewWarranty<'a> {
    key: String,
    source_type: WarrantySourceType,
    invoice_key: &'a str,
    invoice_number: &'a str,
    line_index: usize,
    product_key: Option<&'a str>,
    repair_key: Option<&'a str>,
    repair_item_key: Option<&'a str>,
    print_job_key: Option<&'a str>,
    print_job_item_key: Option<&'a str>,
    item_name: String,
    serial_number: Option<&'a str>,
    quantity: i64,
    unit_price_cents: i64,
    customer_key: Option<&'a str>,
    customer_name: Option<&'a str>,
    customer_phone: Option<&'a str>,
    begins_at: DateTime<Utc>,
    warranty: &'a ProductWarranty,
    /// The first line of its log.
    note: String,
    actor: &'a WarrantyActor,
    device_id: Option<String>,
}

/// A warranty ready to be saved, with its number taken.
#[derive(Debug)]
pub(crate) struct PreparedWarranty {
    document: WarrantyDocument,
    /// The first line of its log.
    note: String,
    actor: WarrantyActor,
}

/// Prepares one warranty, starting on the shop-local day of `begins_at`, with a copy of the
/// coverage, type and terms, so a later product edit never changes it. `None` when the item is not
/// covered.
async fn prepare(db: &Db, new: NewWarranty<'_>) -> AppResult<Option<PreparedWarranty>> {
    if !new.warranty.is_covered() {
        return Ok(None);
    }
    let warranty_type = new
        .warranty
        .warranty_type
        .ok_or_else(|| AppError::internal("a covered warranty always has a warranty type"))?;
    let starts_on = shop_day(new.begins_at);
    let ends_on = match warranty::ends_on(starts_on, new.warranty.coverage)? {
        WarrantyEnd::On(day) => Some(day.to_string()),
        WarrantyEnd::Never => None,
    };
    let now = BsonDateTime::now();
    let document = WarrantyDocument {
        id: None,
        key: new.key,
        warranty_number: sequences::service::next_number(db, "warranty", new.device_id).await?,
        source_type: new.source_type,
        invoice_key: new.invoice_key.to_string(),
        invoice_number: new.invoice_number.to_string(),
        line_index: i64::try_from(new.line_index).expect("an invoice has few lines"),
        product_key: new.product_key.map(str::to_string),
        repair_key: new.repair_key.map(str::to_string),
        repair_item_key: new.repair_item_key.map(str::to_string),
        print_job_key: new.print_job_key.map(str::to_string),
        print_job_item_key: new.print_job_item_key.map(str::to_string),
        item_name: new.item_name,
        serial_number: new.serial_number.map(str::to_string),
        quantity: new.quantity,
        claimed_quantity: Some(0),
        customer_key: new.customer_key.map(str::to_string),
        customer_name: new.customer_name.map(str::to_string),
        customer_phone: new.customer_phone.map(str::to_string),
        customer_phone_tail: new.customer_phone.and_then(phone_tail),
        coverage: new.warranty.coverage,
        warranty_type,
        terms: new.warranty.terms.clone(),
        unit_price_cents: new.unit_price_cents,
        starts_on: starts_on.to_string(),
        ends_on,
        status: WarrantyStatus::Active,
        void_reason: None,
        replaces_warranty_key: None,
        replaced_by_warranty_key: None,
        claim_count: 0,
        version: 1,
        created_at: now,
        updated_at: now,
        updated_by_device: None,
    };
    Ok(Some(PreparedWarranty {
        document,
        note: new.note,
        actor: new.actor.clone(),
    }))
}

/// Prepares a warranty for every covered one of `covers`.
async fn prepare_each(db: &Db, covers: Vec<NewWarranty<'_>>) -> AppResult<Vec<PreparedWarranty>> {
    let mut prepared = Vec::with_capacity(covers.len());
    for cover in covers {
        prepared.extend(prepare(db, cover).await?);
    }
    Ok(prepared)
}

/// Saves prepared warranties, each with the first line of its log.
pub(crate) async fn save_prepared(
    unit: impl Into<Unit<'_>>,
    warranties: &[PreparedWarranty],
) -> AppResult<Vec<WarrantyDocument>> {
    let mut unit = unit.into();
    let mut saved = Vec::with_capacity(warranties.len());
    for warranty in warranties {
        let inserted = repository::insert_warranty(&mut unit, warranty.document.clone()).await?;
        warranty_events::record(
            &mut unit,
            NewEvent {
                warranty_key: &inserted.key,
                claim_key: None,
                kind: WarrantyEventKind::Created,
                from_status: None,
                to_status: Some(WarrantyStatus::Active.as_str()),
                note: Some(warranty.note.clone()),
                actor: &warranty.actor,
                approved_by: None,
            },
        )
        .await?;
        saved.push(inserted);
    }
    Ok(saved)
}

/// Gives a sold line its warranties: one per serial of a serialized product, one for the whole
/// line otherwise, none when the line is not covered.
pub(crate) async fn issue_for_sale_line(
    db: &Db,
    line: SaleLine<'_>,
) -> AppResult<Vec<WarrantyDocument>> {
    let units: Vec<(Option<&str>, i64)> = if line.serial_numbers.is_empty() {
        vec![(None, line.quantity)]
    } else {
        let serials = line.serial_numbers.iter();
        serials.map(|serial| (Some(serial.as_str()), 1)).collect()
    };
    let mut covers = Vec::with_capacity(units.len());
    for (unit, (serial_number, quantity)) in units.into_iter().enumerate() {
        let (key, note) = match line.exchange {
            None => (
                generate_id(prefixes::WARRANTY),
                format!("Sold on {}", line.invoice_number),
            ),
            Some(source) => (
                exchange_warranty_key(source.credit_note_key, source.position, unit),
                format!("Given in exchange on {}", source.credit_note_number),
            ),
        };
        covers.push(NewWarranty {
            key,
            source_type: WarrantySourceType::ProductSale,
            invoice_key: line.invoice_key,
            invoice_number: line.invoice_number,
            line_index: line.line_index,
            product_key: Some(line.product_key),
            repair_key: None,
            repair_item_key: None,
            print_job_key: None,
            print_job_item_key: None,
            item_name: line.item_name.to_string(),
            serial_number,
            quantity,
            unit_price_cents: line.unit_price_cents,
            customer_key: line.customer_key,
            customer_name: line.customer_name,
            customer_phone: line.customer_phone,
            begins_at: line.sold_at,
            warranty: line.warranty,
            note,
            actor: line.actor,
            device_id: line.device_id.clone(),
        });
    }
    save_prepared(db, &prepare_each(db, covers).await?).await
}

/// The customer a repair or print job is for: who holds its warranties, whoever paid the bill.
#[derive(Debug, Clone, Copy)]
pub(crate) struct JobCustomer<'a> {
    pub key: &'a str,
    pub name: &'a str,
    pub phone: &'a str,
}

/// A handed-back repair job, as its items' warranties need it.
#[derive(Debug)]
pub(crate) struct RepairLine<'a> {
    pub invoice_key: &'a str,
    pub invoice_number: &'a str,
    pub delivered_at: DateTime<Utc>,
    pub customer: JobCustomer<'a>,
    /// Zero-based position of the job's line on the invoice.
    pub line_index: usize,
    pub repair_key: &'a str,
    pub ticket_number: &'a str,
    pub device_model: &'a str,
    /// The customer's device, which is what staff scan when it comes back.
    pub device_serial: Option<&'a str>,
    pub items: &'a [RepairItem],
    /// "Print as one line": one warranty for the whole job instead of one per item.
    pub one_line: Option<&'a JobOneLine>,
    pub actor: &'a WarrantyActor,
    pub device_id: Option<String>,
}

/// Prepares for each covered item of a handed-back repair job its own warranty, starting on the
/// shop-local day it was handed back, against the customer's device serial. An uncovered item
/// gets none. The item's description and device name it, so one job can carry a screen under
/// six months and a cleaning under none. A one-line job gets a single warranty, named and
/// covered as it prints.
pub(crate) async fn prepare_for_repair(
    db: &Db,
    line: RepairLine<'_>,
) -> AppResult<Vec<PreparedWarranty>> {
    let cover = |item_key, work: &str, warranty, unit_price_cents| NewWarranty {
        key: generate_id(prefixes::WARRANTY),
        source_type: WarrantySourceType::Repair,
        invoice_key: line.invoice_key,
        invoice_number: line.invoice_number,
        line_index: line.line_index,
        product_key: None,
        repair_key: Some(line.repair_key),
        repair_item_key: item_key,
        print_job_key: None,
        print_job_item_key: None,
        item_name: format!("{work} ({})", line.device_model),
        serial_number: line.device_serial,
        quantity: 1,
        unit_price_cents,
        customer_key: Some(line.customer.key),
        customer_name: Some(line.customer.name),
        customer_phone: Some(line.customer.phone),
        begins_at: line.delivered_at,
        warranty,
        note: format!(
            "Repair {} handed back on {}",
            line.ticket_number, line.invoice_number
        ),
        actor: line.actor,
        device_id: line.device_id.clone(),
    };
    let covers: Vec<NewWarranty<'_>> = match line.one_line {
        Some(one_line) => {
            let price_cents = line.items.iter().map(RepairItem::net_cents).sum();
            vec![cover(None, &one_line.name, &one_line.warranty, price_cents)]
        }
        None => line
            .items
            .iter()
            .map(|item| {
                cover(
                    Some(item.key.as_str()),
                    &item.description,
                    &item.warranty,
                    item.net_cents(),
                )
            })
            .collect(),
    };
    prepare_each(db, covers).await
}

/// Gives a job handed back at the till the warranties of [`prepare_for_repair`].
pub(crate) async fn issue_for_repair(
    db: &Db,
    line: RepairLine<'_>,
) -> AppResult<Vec<WarrantyDocument>> {
    save_prepared(db, &prepare_for_repair(db, line).await?).await
}

/// A handed-back print job, as its lines' warranties need it.
#[derive(Debug)]
pub(crate) struct PrintJobLine<'a> {
    pub invoice_key: &'a str,
    pub invoice_number: &'a str,
    pub delivered_at: DateTime<Utc>,
    pub customer: JobCustomer<'a>,
    /// Zero-based position of the job's line on the invoice.
    pub line_index: usize,
    pub print_job_key: &'a str,
    pub ticket_number: &'a str,
    pub items: &'a [PrintJobItem],
    /// "Print as one line": one warranty for the whole job instead of one per item.
    pub one_line: Option<&'a JobOneLine>,
    pub actor: &'a WarrantyActor,
    pub device_id: Option<String>,
}

/// Prepares for each covered line of a handed-back print job its own warranty, starting on the
/// shop-local day it was handed back. One warranty covers the whole line, so it is a single unit
/// whatever the line's quantity, which its name states. A serialized stock part is found by its
/// serial number; other lines have none. An uncovered line gets no warranty.
pub(crate) async fn prepare_for_print_job(
    db: &Db,
    line: PrintJobLine<'_>,
) -> AppResult<Vec<PreparedWarranty>> {
    let cover = |item_key, item_name, serial_number, warranty, unit_price_cents| NewWarranty {
        key: generate_id(prefixes::WARRANTY),
        source_type: WarrantySourceType::Print,
        invoice_key: line.invoice_key,
        invoice_number: line.invoice_number,
        line_index: line.line_index,
        product_key: None,
        repair_key: None,
        repair_item_key: None,
        print_job_key: Some(line.print_job_key),
        print_job_item_key: item_key,
        item_name,
        serial_number,
        quantity: 1,
        unit_price_cents,
        customer_key: Some(line.customer.key),
        customer_name: Some(line.customer.name),
        customer_phone: Some(line.customer.phone),
        begins_at: line.delivered_at,
        warranty,
        note: format!(
            "Print job {} handed back on {}",
            line.ticket_number, line.invoice_number
        ),
        actor: line.actor,
        device_id: line.device_id.clone(),
    };
    let covers: Vec<NewWarranty<'_>> = match line.one_line {
        // shortcut: a one-line print job is not found by a part's serial, add it if shops ask.
        Some(one_line) => {
            let name = format!("{} ({})", one_line.name, line.ticket_number);
            let price_cents = line.items.iter().map(PrintJobItem::net_cents).sum();
            vec![cover(None, name, None, &one_line.warranty, price_cents)]
        }
        None => line
            .items
            .iter()
            .map(|item| {
                let name = format!(
                    "{} x {} ({})",
                    item.description, item.quantity, line.ticket_number
                );
                let serial_number = match &item.source {
                    PrintItemSource::Stock { serial_number, .. } => serial_number.as_deref(),
                    PrintItemSource::Service { .. } | PrintItemSource::Outside { .. } => None,
                };
                cover(
                    Some(item.key.as_str()),
                    name,
                    serial_number,
                    &item.warranty,
                    item.net_cents(),
                )
            })
            .collect(),
    };
    prepare_each(db, covers).await
}

/// Gives a job handed back at the till the warranties of [`prepare_for_print_job`].
pub(crate) async fn issue_for_print_job(
    db: &Db,
    line: PrintJobLine<'_>,
) -> AppResult<Vec<WarrantyDocument>> {
    save_prepared(db, &prepare_for_print_job(db, line).await?).await
}

/// Starts the reason of every warranty cancelled because its goods came back.
pub(super) const RETURNED_PREFIX: &str = "Returned on ";

/// Why a warranty was cancelled when a credit note took its goods back. Voiding the note reads
/// it to find what to put back in force.
pub(super) fn returned_reason(credit_note_number: &str) -> String {
    format!("{RETURNED_PREFIX}{credit_note_number}")
}

/// Cancels one warranty (unless it already is) and logs why. Rereads and tries again, up to
/// three times, when another write changed it in between.
pub(super) async fn void_one(
    db: &Db,
    mut warranty: WarrantyDocument,
    reason: &str,
    actor: &WarrantyActor,
) -> AppResult<()> {
    for _ in 0..3 {
        if warranty.status == WarrantyStatus::Void {
            return Ok(());
        }
        let from = warranty.status;
        let expected = warranty.version;
        warranty.status = WarrantyStatus::Void;
        warranty.void_reason = Some(reason.to_string());
        warranty.version += 1;
        warranty.updated_at = BsonDateTime::now();
        if repository::replace_warranty(db, &warranty, expected).await? {
            return warranty_events::record(
                db,
                NewEvent {
                    warranty_key: &warranty.key,
                    claim_key: None,
                    kind: WarrantyEventKind::Voided,
                    from_status: Some(from.as_str()),
                    to_status: Some(WarrantyStatus::Void.as_str()),
                    note: Some(reason.to_string()),
                    actor,
                    approved_by: None,
                },
            )
            .await;
        }
        warranty = repository::find_by_key(db, &warranty.key)
            .await?
            .ok_or_else(|| {
                AppError::not_found_with_code("Warranty not found", codes::WARRANTY_NOT_FOUND)
            })?;
    }
    Err(AppError::conflict(
        codes::VERSION_CONFLICT,
        "The warranty kept changing while it was being cancelled. Try again.",
    ))
}

pub(super) async fn invoice_warranties(
    db: &Db,
    invoice_key: &str,
) -> AppResult<Vec<WarrantyDocument>> {
    let (items, _) = repository::list(
        db,
        &WarrantyFilter::InvoiceKey(invoice_key),
        0,
        INVOICE_WARRANTIES_MAX,
    )
    .await?;
    Ok(items)
}

/// Cancels every warranty of a voided invoice.
pub(crate) async fn void_for_invoice(
    db: &Db,
    invoice_key: &str,
    invoice_number: &str,
    actor: &WarrantyActor,
) -> AppResult<()> {
    let reason = format!("Invoice {invoice_number} was voided");
    for warranty in invoice_warranties(db, invoice_key).await? {
        void_one(db, warranty, &reason, actor).await?;
    }
    Ok(())
}

/// Cancels the warranty of a serialized unit returned on a credit note.
pub(crate) async fn void_for_returned_serial(
    db: &Db,
    invoice_key: &str,
    serial_number: &str,
    credit_note_number: &str,
    actor: &WarrantyActor,
) -> AppResult<()> {
    let reason = returned_reason(credit_note_number);
    for warranty in invoice_warranties(db, invoice_key).await? {
        if warranty.serial_number.as_deref() == Some(serial_number) {
            void_one(db, warranty, &reason, actor).await?;
        }
    }
    Ok(())
}

/// Cancels the warranty of a non-serialized line once all of it has come back.
pub(crate) async fn void_for_returned_line(
    db: &Db,
    invoice_key: &str,
    line_index: usize,
    credit_note_number: &str,
    actor: &WarrantyActor,
) -> AppResult<()> {
    let reason = returned_reason(credit_note_number);
    let line_index = i64::try_from(line_index).expect("an invoice has few lines");
    for warranty in invoice_warranties(db, invoice_key).await? {
        if warranty.line_index == line_index && warranty.serial_number.is_none() {
            void_one(db, warranty, &reason, actor).await?;
        }
    }
    Ok(())
}

/// Cancels every warranty of a job's invoice line once the job's price has come back, whether or
/// not a warranty names a serial: the serial is the device's or a part's, not a unit the credit
/// note can list.
pub(crate) async fn void_for_returned_job(
    db: &Db,
    invoice_key: &str,
    line_index: usize,
    credit_note_number: &str,
    actor: &WarrantyActor,
) -> AppResult<()> {
    let reason = returned_reason(credit_note_number);
    let line_index = i64::try_from(line_index).expect("an invoice has few lines");
    for warranty in invoice_warranties(db, invoice_key).await? {
        if warranty.line_index == line_index {
            void_one(db, warranty, &reason, actor).await?;
        }
    }
    Ok(())
}

/// Whether the unit sold on `invoice_key` with this serial is still covered today: `None` when
/// it never had a warranty.
pub(crate) async fn serial_within_warranty(
    db: &Db,
    invoice_key: &str,
    serial_number: &str,
) -> AppResult<Option<bool>> {
    let today = shop_today();
    for warranty in invoice_warranties(db, invoice_key).await? {
        if warranty.serial_number.as_deref() != Some(serial_number) {
            continue;
        }
        if warranty.status == WarrantyStatus::Void {
            return Ok(Some(false));
        }
        let ends_on = warranty
            .ends_on
            .as_deref()
            .map(|text| crate::modules::warranties::model::stored_day("ends_on", text))
            .transpose()?;
        return Ok(Some(
            warranty::clock(ends_on, today) != warranty::WarrantyClock::Expired,
        ));
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::phone_tail;

    #[test]
    fn phone_numbers_match_on_their_last_nine_digits() {
        assert_eq!(phone_tail("0771234567").as_deref(), Some("771234567"));
        assert_eq!(phone_tail("+94 77 123 4567").as_deref(), Some("771234567"));
        assert_eq!(phone_tail("077-123-4567").as_deref(), Some("771234567"));
        assert_eq!(phone_tail("12345"), None);
    }
}
