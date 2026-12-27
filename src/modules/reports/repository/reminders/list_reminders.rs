use super::reminders_raw::RemindersRaw;
use crate::clients::db::Db;
use crate::clients::sqlite::map_sqlite_row_to_document;
use crate::clients::tenant_db::{ScopedCollection, TenantDatabase};
use crate::core::error::{AppError, AppResult};
use crate::core::utils::shop_today;
use crate::domain::print_jobs::print_job_title;
use crate::domain::reports::{ReminderEntry, ReminderKind};
use crate::modules::billing::model::OpenCreditBill;
use crate::modules::reports::repository::commissions::job_money;
use chrono::NaiveDate;
use futures_util::TryStreamExt;
use mongodb::bson::oid::ObjectId;
use mongodb::bson::{Bson, Document, doc};

fn collection(db: &TenantDatabase, name: &str) -> ScopedCollection<Document> {
    db.collection(name)
}

const CLOSED_JOB_STATUSES: [&str; 2] = ["delivered", "cancelled"];

/// `positive` = overdue by N days, `negative` = due in N days, `0` = today.
fn days_from_due(today: NaiveDate, date_str: &str) -> Option<i64> {
    let due = NaiveDate::parse_from_str(date_str, "%Y-%m-%d").ok()?;
    Some((today - due).num_days())
}

/// Which bucket a `days_from_due` value falls in, given the "due soon"
/// lookahead window. Returns `None` for dates too far in the future to care
/// about yet.
fn classify(days: i64, due_within_days: i64) -> Option<Bucket> {
    if days > 0 {
        Some(Bucket::Overdue)
    } else if days >= -due_within_days {
        Some(Bucket::DueSoon)
    } else {
        None
    }
}

#[derive(Debug)]
pub(super) enum Bucket {
    Overdue,
    DueSoon,
}

/// How many were ordered: a 32-bit number in MongoDB, a 64-bit one in a SQLite row.
fn print_quantity(doc: &Document, key: &str) -> AppResult<i64> {
    match doc.get("quantity") {
        Some(Bson::Int32(quantity)) => Ok(i64::from(*quantity)),
        Some(Bson::Int64(quantity)) => Ok(*quantity),
        _ => Err(AppError::internal(format!(
            "print job {key} has no quantity"
        ))),
    }
}

/// Merges the reminders of `credit_bills` and of the open jobs with `late_claims` (warranty claims
/// waiting too long, all overdue), sorts them and returns one page.
pub(crate) async fn list_reminders(
    db: &Db,
    credit_bills: Vec<OpenCreditBill>,
    late_claims: Vec<ReminderEntry>,
    due_within_days: u32,
    page: u64,
    limit: u64,
    skip: u64,
) -> AppResult<RemindersRaw> {
    let today = shop_today();
    let window = due_within_days as i64;

    let mut overdue: Vec<ReminderEntry> = Vec::new();
    let mut due_soon: Vec<ReminderEntry> = Vec::new();

    let mut raw = RemindersRaw {
        entries: Vec::new(),
        credit_overdue_count: 0,
        credit_overdue_amount_cents: 0,
        credit_due_soon_count: 0,
        credit_due_soon_amount_cents: 0,
        jobs_overdue_count: 0,
        jobs_due_soon_count: 0,
        claims_late_count: u64::try_from(late_claims.len()).expect("a reminder count fits in u64"),
        total: 0,
        page,
        limit,
        total_pages: 1,
    };

    let (repair_docs, print_job_docs) = match db {
        Db::Mongo(db) => {
            let mut repair_docs = Vec::new();
            let mut r_cursor = collection(db, "repairs")
                .find(doc! {
                    "promised_ready_at": { "$ne": null },
                    "status": { "$nin": CLOSED_JOB_STATUSES.to_vec() },
                    "deleted_at": { "$exists": false },
                })
                .await?;
            while let Some(doc) = r_cursor.try_next().await? {
                repair_docs.push(doc);
            }

            let mut print_job_docs = Vec::new();
            let mut pj_cursor = collection(db, "print_jobs")
                .find(doc! {
                    "promised_ready_at": { "$ne": null },
                    "status": { "$nin": CLOSED_JOB_STATUSES.to_vec() },
                    "deleted_at": { "$exists": false },
                })
                .await?;
            while let Some(doc) = pj_cursor.try_next().await? {
                print_job_docs.push(doc);
            }

            (repair_docs, print_job_docs)
        }
        Db::Sqlite(pool) => {
            let rep_rows = sqlx::query(
                "SELECT * FROM repairs WHERE promised_ready_at IS NOT NULL AND status NOT IN ('delivered', 'cancelled') AND deleted_at IS NULL",
            )
            .fetch_all(pool)
            .await?;
            let repair_docs: Vec<Document> =
                rep_rows.iter().map(map_sqlite_row_to_document).collect();

            let pj_rows = sqlx::query(
                "SELECT * FROM print_jobs WHERE promised_ready_at IS NOT NULL AND status NOT IN ('delivered', 'cancelled') AND deleted_at IS NULL",
            )
            .fetch_all(pool)
            .await?;
            let print_job_docs: Vec<Document> =
                pj_rows.iter().map(map_sqlite_row_to_document).collect();

            (repair_docs, print_job_docs)
        }
    };

    for bill in credit_bills {
        let Some((due_date, days)) = bill.due_date.zip(bill.days_past_due(today)) else {
            continue;
        };
        let Some(bucket) = classify(days, window) else {
            continue;
        };
        let balance_due = bill.balance_due_cents;
        let entry = ReminderEntry {
            kind: match bucket {
                Bucket::Overdue => ReminderKind::CreditOverdue,
                Bucket::DueSoon => ReminderKind::CreditDueSoon,
            },
            id: bill.id,
            link_to: format!("/invoices?invoiceKey={}&action=recordPayment", bill.key),
            key: bill.key,
            reference_number: bill.invoice_number,
            title: bill
                .customer_name
                .clone()
                .unwrap_or_else(|| "Customer".to_string()),
            customer_name: bill.customer_name,
            customer_phone: bill.customer_phone,
            amount_cents: balance_due,
            due_date: due_date.to_string(),
            days_from_due: days,
            severity: match bucket {
                Bucket::Overdue if days > 7 => "critical",
                Bucket::Overdue => "warning",
                Bucket::DueSoon => "info",
            }
            .to_string(),
        };
        match bucket {
            Bucket::Overdue => {
                raw.credit_overdue_count += 1;
                raw.credit_overdue_amount_cents += balance_due;
                overdue.push(entry);
            }
            Bucket::DueSoon => {
                raw.credit_due_soon_count += 1;
                raw.credit_due_soon_amount_cents += balance_due;
                due_soon.push(entry);
            }
        }
    }

    // ---- Repair & print jobs ---------------------------------------------
    for (docs, is_repair) in [(repair_docs, true), (print_job_docs, false)] {
        for doc in docs {
            let Ok(promised) = doc.get_str("promised_ready_at") else {
                continue;
            };
            let Some(days) = days_from_due(today, promised) else {
                continue;
            };
            let Some(bucket) = classify(days, window) else {
                continue;
            };
            let key = doc.get_str("key").unwrap_or_default().to_string();
            let amount_cents = job_money(&doc)?.revenue_cents;
            let title = if is_repair {
                doc.get_str("device_model").unwrap_or_default().to_string()
            } else {
                let kind = print_job_title(doc.get_str("job_type").map_err(|err| {
                    AppError::internal(format!("print job {key} has no job type: {err}"))
                })?)?;
                let qty = print_quantity(&doc, &key)?;
                format!("{kind} x{qty}")
            };
            let customer_name = doc.get_str("customer_name").ok().map(String::from);
            let entry = ReminderEntry {
                kind: match bucket {
                    Bucket::Overdue => ReminderKind::JobOverdue,
                    Bucket::DueSoon => ReminderKind::JobDueSoon,
                },
                id: doc
                    .get_object_id("_id")
                    .map(|o: ObjectId| o.to_hex())
                    .unwrap_or_default(),
                key: key.clone(),
                reference_number: doc.get_str("ticket_number").unwrap_or_default().to_string(),
                title,
                customer_name,
                customer_phone: doc.get_str("customer_phone").ok().map(String::from),
                amount_cents,
                due_date: promised.to_string(),
                days_from_due: days,
                severity: match bucket {
                    Bucket::Overdue if days >= 3 => "critical",
                    Bucket::Overdue => "warning",
                    Bucket::DueSoon => "info",
                }
                .to_string(),
                link_to: format!("/jobs?jobKey={key}"),
            };
            match bucket {
                Bucket::Overdue => {
                    raw.jobs_overdue_count += 1;
                    overdue.push(entry);
                }
                Bucket::DueSoon => {
                    raw.jobs_due_soon_count += 1;
                    due_soon.push(entry);
                }
            }
        }
    }

    overdue.extend(late_claims);

    // Payment overdues first, then most overdue at the top;
    // then due-soon (payment due soon first, then soonest first).
    overdue.sort_by(|a, b| {
        let is_a_credit = a.kind == ReminderKind::CreditOverdue;
        let is_b_credit = b.kind == ReminderKind::CreditOverdue;
        match (is_a_credit, is_b_credit) {
            (true, false) => std::cmp::Ordering::Less,
            (false, true) => std::cmp::Ordering::Greater,
            _ => b.days_from_due.cmp(&a.days_from_due),
        }
    });
    due_soon.sort_by(|a, b| {
        let is_a_credit = a.kind == ReminderKind::CreditDueSoon;
        let is_b_credit = b.kind == ReminderKind::CreditDueSoon;
        match (is_a_credit, is_b_credit) {
            (true, false) => std::cmp::Ordering::Less,
            (false, true) => std::cmp::Ordering::Greater,
            _ => b.days_from_due.cmp(&a.days_from_due),
        }
    });

    let mut all_entries = overdue;
    all_entries.extend(due_soon);

    let total = all_entries.len() as u64;
    let total_pages = if total == 0 { 1 } else { total.div_ceil(limit) };

    let paged_entries = all_entries
        .into_iter()
        .skip(skip as usize)
        .take(limit as usize)
        .collect();

    raw.entries = paged_entries;
    raw.total = total;
    raw.total_pages = total_pages;

    Ok(raw)
}
