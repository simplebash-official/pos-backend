use crate::clients::db::Db;
use crate::core::constants::codes;
use crate::core::error::{AppError, AppResult};
use crate::core::logging::domain::tracked;
use crate::core::utils::{clean_text, money, shop_day, shop_today};
use crate::domain::cash_categories::{PayeeListQuery, recurring_expense_key};
use crate::domain::expenses::PaidFrom;
use crate::domain::recurring_expenses::{
    BillStatus, CreateRecurringExpenseRequest, PeriodStatus, PeriodStatusQuery, RecurringBill,
    RecurringExpense, RecurringExpenseListQuery, UpdateRecurringExpenseRequest,
};
use crate::domain::sessions::CashMovementType;
use crate::modules::recurring_expenses::model::RecurringExpenseDocument;
use crate::modules::recurring_expenses::repository;
use crate::modules::{cash_categories, expenses, payees};
use chrono::{Datelike, NaiveDate};
use mongodb::bson::DateTime as BsonDateTime;
use std::collections::HashMap;

/// Rent and bills paid from the drawer are always paid to someone (the cash form asks who), so a
/// regular bill that will be paid that way must name them or it could never be paid.
pub(super) fn check_payee(
    movement_type: CashMovementType,
    paid_from: PaidFrom,
    payee_key: Option<&str>,
) -> AppResult<()> {
    if movement_type == CashMovementType::RentAndBills
        && paid_from == PaidFrom::Drawer
        && payee_key.is_none()
    {
        return Err(AppError::validation("Pick who is being paid."));
    }
    Ok(())
}

const REMIND_MAX_DAYS: i64 = 30;

pub(super) fn check_schedule(
    amount_cents: i64,
    due_day: i64,
    remind_days_before: i64,
    paid_from: PaidFrom,
) -> AppResult<()> {
    if amount_cents <= 0 {
        return Err(AppError::validation(
            "Please enter an amount greater than zero.",
        ));
    }
    if !(1..=31).contains(&due_day) {
        return Err(AppError::validation(
            "The due day must be between 1 and 31.",
        ));
    }
    if !(0..=REMIND_MAX_DAYS).contains(&remind_days_before) {
        return Err(AppError::validation(format!(
            "Reminders can start 0 to {REMIND_MAX_DAYS} days before the due day."
        )));
    }
    if paid_from == PaidFrom::Unpaid {
        return Err(AppError::validation("Pick where it is usually paid from."));
    }
    Ok(())
}

const NOTE_MAX: usize = 200;

/// Adds a regular bill. The category must count as a business cost; one bill per category and payee.
pub async fn create_template(
    db: &Db,
    body: CreateRecurringExpenseRequest,
) -> AppResult<RecurringExpense> {
    tracked("recurring_expenses.created", async move {
        check_schedule(
            body.amount_cents,
            body.due_day,
            body.remind_days_before,
            body.paid_from,
        )?;
        let category =
            cash_categories::service::category_for_expense(db, &body.category_key).await?;
        check_payee(
            category.movement_type,
            body.paid_from,
            body.payee_key.as_deref(),
        )?;
        if let Some(payee_key) = &body.payee_key {
            // One that could not be paid for this kind of cost could never be recorded as paid.
            payees::service::paid_to(db, category.movement_type, Some(payee_key), None).await?;
        }
        let key = recurring_expense_key(&category.key, body.payee_key.as_deref());
        if repository::find_by_key(db, &key).await?.is_some() {
            return Err(AppError::conflict(
                codes::RECURRING_EXPENSE_EXISTS,
                "There is already a regular bill for this. Change that one instead.",
            ));
        }
        let item_description =
            expenses::service::item_description_for(&category, body.item_description.as_deref())?;
        let now = BsonDateTime::now();
        let inserted = repository::insert(
            db,
            RecurringExpenseDocument {
                id: None,
                key,
                category_key: category.key,
                item_description,
                payee_key: body.payee_key,
                amount_cents: body.amount_cents,
                due_day: body.due_day,
                remind_days_before: body.remind_days_before,
                paid_from: body.paid_from,
                note: clean_text("The note", body.note.as_deref(), NOTE_MAX)?,
                active: true,
                version: 1,
                created_at: now,
                updated_at: now,
                updated_by_device: None,
            },
        )
        .await?;
        Ok(dtos(db, std::slice::from_ref(&inserted)).await?.remove(0))
    })
    .await
}

/// Names for every payee including hidden ones: a bill keeps working after its payee is hidden.
async fn payee_names(db: &Db) -> AppResult<HashMap<String, String>> {
    Ok(payees::service::list_payees(
        db,
        PayeeListQuery {
            include_hidden: Some(true),
            ..Default::default()
        },
    )
    .await?
    .into_iter()
    .map(|p| (p.key, p.name))
    .collect())
}

fn to_dto(
    doc: &RecurringExpenseDocument,
    category_name: String,
    payee_name: Option<String>,
) -> RecurringExpense {
    RecurringExpense {
        id: doc
            .id
            .map(|o| o.to_hex())
            .unwrap_or_else(|| doc.key.clone()),
        key: doc.key.clone(),
        category_key: doc.category_key.clone(),
        category_name,
        item_description: doc.item_description.clone(),
        payee_key: doc.payee_key.clone(),
        payee_name,
        amount_cents: doc.amount_cents,
        due_day: doc.due_day,
        remind_days_before: doc.remind_days_before,
        paid_from: doc.paid_from,
        note: doc.note.clone(),
        active: doc.active,
        version: doc.version,
        created_at: doc.created_at.to_chrono(),
        updated_at: doc.updated_at.to_chrono(),
    }
}

pub(super) async fn dtos(
    db: &Db,
    docs: &[RecurringExpenseDocument],
) -> AppResult<Vec<RecurringExpense>> {
    let mut keys: Vec<String> = docs.iter().map(|d| d.category_key.clone()).collect();
    keys.sort_unstable();
    keys.dedup();
    let categories = cash_categories::service::display_names(db, &keys).await?;
    let names = payee_names(db).await?;
    Ok(docs
        .iter()
        .map(|d| {
            to_dto(
                d,
                categories[&d.category_key].clone(),
                d.payee_key.as_ref().and_then(|k| names.get(k).cloned()),
            )
        })
        .collect())
}

/// The day a bill falls due in a month: the due day, or the month's last day when it has fewer days.
pub(super) fn due_date_in(first_day: NaiveDate, due_day: i64) -> NaiveDate {
    let next_month = if first_day.month() == 12 {
        NaiveDate::from_ymd_opt(first_day.year() + 1, 1, 1)
    } else {
        NaiveDate::from_ymd_opt(first_day.year(), first_day.month() + 1, 1)
    }
    .expect("a valid first of month");
    let last_day = i64::from(next_month.pred_opt().expect("a day before exists").day());
    first_day
        .with_day(due_day.min(last_day) as u32)
        .expect("a valid day of month")
}

/// Every regular bill with where it stands for the month that needs attention: the earliest month of
/// last month and this month that is not paid in full, else this month. Most urgent first.
///
/// shortcut: each template reads the whole expense list for its payments; a shop has a handful of
/// regular bills, so this stays cheap. Upgrade to one shared read if a shop keeps dozens.
pub async fn list_bills(
    db: &Db,
    query: RecurringExpenseListQuery,
) -> AppResult<Vec<RecurringBill>> {
    let include_inactive = query.include_inactive.unwrap_or(false);
    let docs: Vec<RecurringExpenseDocument> = repository::list_all(db)
        .await?
        .into_iter()
        .filter(|d| include_inactive || d.active)
        .collect();
    let templates = dtos(db, &docs).await?;
    let today = shop_today();
    let this_month = today.with_day(1).expect("day 1 exists");

    let mut bills = Vec::with_capacity(templates.len());
    for template in templates {
        let created = shop_day(template.created_at)
            .with_day(1)
            .expect("day 1 exists");
        // A bill added this month has nothing owed for last month.
        let candidates: Vec<NaiveDate> = [previous_month(this_month), this_month]
            .into_iter()
            .filter(|m| *m >= created)
            .collect();

        let mut chosen = None;
        for month in &candidates {
            let payments = expenses::service::period_payments(
                db,
                &template.category_key,
                template.payee_key.as_deref(),
                &month_string(*month),
            )
            .await?;
            let paid: i64 = payments.iter().map(|p| p.amount_cents).sum();
            if paid < template.amount_cents || chosen.is_none() {
                let unpaid = paid < template.amount_cents;
                chosen = Some((*month, payments, paid));
                if unpaid {
                    break;
                }
            }
        }
        let (month, payments, paid) = chosen.unwrap_or_else(|| (this_month, Vec::new(), 0));
        let due = due_date_in(month, template.due_day);
        bills.push(RecurringBill {
            status: status_for(
                today,
                due,
                template.remind_days_before,
                template.amount_cents,
                paid,
            ),
            period: month_string(month),
            due_date: due.format("%Y-%m-%d").to_string(),
            days_until_due: (due - today).num_days(),
            paid_cents: paid,
            balance_cents: (template.amount_cents - paid).max(0),
            payments,
            template,
        });
    }
    bills.sort_by_key(|b| b.days_until_due);
    Ok(bills)
}

pub(super) fn month_string(first_day: NaiveDate) -> String {
    first_day.format("%Y-%m").to_string()
}

/// A month (`YYYY-MM`) as its first day.
pub(super) fn parse_month(period: &str) -> AppResult<NaiveDate> {
    NaiveDate::parse_from_str(&format!("{period}-01"), "%Y-%m-%d")
        .map_err(|_| AppError::validation("Please pick a valid month."))
}

/// What is already recorded for a category and payee in a month, for the "already paid" warning.
pub async fn period_status(db: &Db, query: PeriodStatusQuery) -> AppResult<PeriodStatus> {
    status_without(db, query, None).await
}

/// The month's status, with what is paid on the expense numbered `own_number` left out: a bill paid
/// in parts is not another payment.
async fn status_without(
    db: &Db,
    query: PeriodStatusQuery,
    own_number: Option<&str>,
) -> AppResult<PeriodStatus> {
    let month = parse_month(&query.period)?;
    let period = month_string(month);
    let mut payments = expenses::service::period_payments(
        db,
        &query.category_key,
        query.payee_key.as_deref(),
        &period,
    )
    .await?;
    payments.retain(|payment| Some(payment.number.as_str()) != own_number);
    let paid_cents: i64 = payments.iter().map(|p| p.amount_cents).sum();
    let expected_cents =
        expected_cents(db, &query.category_key, query.payee_key.as_deref()).await?;
    Ok(PeriodStatus {
        period,
        paid_cents,
        expected_cents,
        already_paid: match expected_cents {
            Some(expected) => paid_cents >= expected,
            None => paid_cents > 0,
        },
        payments,
    })
}

/// What the shop's regular bill for this category and payee usually comes to: the one naming the
/// payee, else the one kept for the category as a whole.
async fn expected_cents(
    db: &Db,
    category_key: &str,
    payee_key: Option<&str>,
) -> AppResult<Option<i64>> {
    let bills = repository::list_all(db).await?;
    let usual = |payee: Option<&str>| {
        let key = recurring_expense_key(category_key, payee);
        bills
            .iter()
            .find(|bill| bill.active && bill.key == key)
            .map(|bill| bill.amount_cents)
    };
    Ok(usual(payee_key).or_else(|| usual(None)))
}

/// A rent or bill payment about to be recorded, as the "already paid" question needs it.
#[derive(Debug)]
pub(crate) struct MonthPayment<'a> {
    pub category_key: &'a str,
    pub category_name: &'a str,
    pub payee_key: Option<&'a str>,
    /// `YYYY-MM`.
    pub month: &'a str,
    /// The saved expense being paid or changed.
    pub own_number: Option<&'a str>,
}

/// Refuses (409 `PERIOD_ALREADY_PAID`) a rent or bill payment for a month that is already paid,
/// from the drawer or an account, so it is asked about and not silently doubled.
pub(crate) async fn refuse_paid_month(db: &Db, payment: MonthPayment<'_>) -> AppResult<()> {
    let status = status_without(
        db,
        PeriodStatusQuery {
            category_key: payment.category_key.to_string(),
            payee_key: payment.payee_key.map(str::to_string),
            period: payment.month.to_string(),
        },
        payment.own_number,
    )
    .await?;
    let Some(last) = status.payments.last().filter(|_| status.already_paid) else {
        return Ok(());
    };
    Err(AppError::conflict(
        codes::PERIOD_ALREADY_PAID,
        format!(
            "{} for {} already has {} recorded (last on {}). Confirm if this is another payment.",
            payment.category_name,
            payment.month,
            money(status.paid_cents),
            last.date
        ),
    ))
}

pub(super) fn previous_month(first_day: NaiveDate) -> NaiveDate {
    first_day
        .pred_opt()
        .expect("a day before exists")
        .with_day(1)
        .expect("day 1 exists")
}

/// How a bill stands for a month, given today and what has been paid.
pub(super) fn status_for(
    today: NaiveDate,
    due: NaiveDate,
    remind_days_before: i64,
    amount_cents: i64,
    paid_cents: i64,
) -> BillStatus {
    if paid_cents >= amount_cents {
        BillStatus::Paid
    } else if today > due {
        BillStatus::Overdue
    } else if (due - today).num_days() <= remind_days_before {
        BillStatus::Due
    } else {
        BillStatus::Upcoming
    }
}

/// Changes what a regular bill pays for, its amount, schedule, usual account or note, or stops or
/// restarts it.
pub async fn update_template(
    db: &Db,
    key: &str,
    body: UpdateRecurringExpenseRequest,
) -> AppResult<RecurringExpense> {
    tracked("recurring_expenses.updated", async move {
        let mut doc = repository::find_by_key(db, key).await?.ok_or_else(|| {
            AppError::not_found_with_code(
                "Regular bill not found.",
                codes::RECURRING_EXPENSE_NOT_FOUND,
            )
        })?;
        doc.amount_cents = body.amount_cents.unwrap_or(doc.amount_cents);
        doc.due_day = body.due_day.unwrap_or(doc.due_day);
        doc.remind_days_before = body.remind_days_before.unwrap_or(doc.remind_days_before);
        doc.paid_from = body.paid_from.unwrap_or(doc.paid_from);
        check_schedule(
            doc.amount_cents,
            doc.due_day,
            doc.remind_days_before,
            doc.paid_from,
        )?;
        // Only a change of account is checked, so a bill can always be stopped.
        if body.paid_from.is_some() {
            let category =
                cash_categories::service::category_for_expense(db, &doc.category_key).await?;
            check_payee(
                category.movement_type,
                doc.paid_from,
                doc.payee_key.as_deref(),
            )?;
        }
        // Only when sent, so a bill entered before this was asked can still be stopped.
        if let Some(text) = &body.item_description {
            let category =
                cash_categories::service::category_for_expense(db, &doc.category_key).await?;
            doc.item_description = expenses::service::item_description_for(&category, Some(text))?;
        }
        if let Some(note) = &body.note {
            doc.note = clean_text("The note", Some(note), NOTE_MAX)?;
        }
        if let Some(active) = body.active {
            doc.active = active;
        }
        doc.version += 1;
        doc.updated_at = BsonDateTime::now();
        repository::save(db, &doc).await?;
        Ok(dtos(db, std::slice::from_ref(&doc)).await?.remove(0))
    })
    .await
}
