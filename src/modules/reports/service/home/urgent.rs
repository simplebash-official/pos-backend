//! `GET /reports/home/urgent`: what needs the owner's attention today, with stable ids.

use super::job_board::{self, Job};
use super::warranty::claims_with;
use crate::clients::db::Db;
use crate::core::error::{AppError, AppResult};
use crate::core::utils::shop_day;
use crate::domain::inventory::{LowStockItem, Product, ProductListQuery};
use crate::domain::quotations::{Quotation, QuotationListQuery};
use crate::domain::repairs::Repair;
use crate::domain::reports::{
    HomeJobKind, HomeUrgentItem, HomeUrgentKind, HomeUrgentQuery, HomeUrgentResponse,
    HomeUrgentScope, HomeUrgentTotals, ReminderEntry, ReminderKind, RemindersQuery,
};
use crate::domain::warranties::{ClaimListStatus, WarrantyClaim, WarrantyStats};
use crate::modules::reports::service::pulse;
use crate::modules::reports::service::reminders::get_reminders;
use crate::modules::{inventory, quotations, warranties};
use chrono::{DateTime, NaiveDate, Utc};
use std::collections::HashMap;

/// Rows listed of each kind; the totals still count them all.
const ROWS_PER_KIND: usize = 20;

/// Most reminders read in one page by the service.
const REMINDERS_PAGE: u64 = 100;

/// Lookahead window for due-soon reminders and jobs in `scope=all`, matching POS Web.
const DUE_WITHIN_DAYS: u32 = 7;

/// Page size when scanning active quotations and products in `scope=all`.
const ALL_SCOPE_PAGE: u64 = 200;

struct RemindersSlice {
    credit_overdue: Vec<ReminderEntry>,
    credit_due_soon: Vec<ReminderEntry>,
    claims_slow: Vec<ReminderEntry>,
}

struct AllScopeExtras {
    active_quotations: Vec<Quotation>,
    products: Vec<Product>,
    warranty_stats: WarrantyStats,
}

struct UrgentInput<'a> {
    now: DateTime<Utc>,
    scope: HomeUrgentScope,
    open_jobs: &'a [Job],
    ready_repairs: &'a [Repair],
    low_stock: &'a [LowStockItem],
    credit_overdue: &'a [ReminderEntry],
    credit_due_soon: &'a [ReminderEntry],
    claims_slow: &'a [ReminderEntry],
    at_supplier: &'a [WarrantyClaim],
    active_quotations: &'a [Quotation],
    products: &'a [Product],
    warranty_stats: Option<&'a WarrantyStats>,
}

pub(crate) async fn get_home_urgent(
    db: &Db,
    query: HomeUrgentQuery,
) -> AppResult<HomeUrgentResponse> {
    let now = Utc::now();
    let ((open_jobs, ready_repairs), low_stock, reminders, away, extras) = tokio::try_join!(
        job_board::load_open_with_ready_repairs(db),
        inventory::service::stock::low_stock(db),
        load_reminders(db, query.scope),
        claims_with(db, ClaimListStatus::AtSupplier),
        load_all_scope_extras(db, query.scope),
    )?;

    let (active_quotations, products, warranty_stats) = match &extras {
        Some(extra) => (
            extra.active_quotations.as_slice(),
            extra.products.as_slice(),
            Some(&extra.warranty_stats),
        ),
        None => (&[][..], &[][..], None),
    };

    build_urgent_response(&UrgentInput {
        now,
        scope: query.scope,
        open_jobs: &open_jobs,
        ready_repairs: &ready_repairs,
        low_stock: &low_stock.items,
        credit_overdue: &reminders.credit_overdue,
        credit_due_soon: &reminders.credit_due_soon,
        claims_slow: &reminders.claims_slow,
        at_supplier: &away.items,
        active_quotations,
        products,
        warranty_stats,
    })
}

fn build_urgent_response(input: &UrgentInput<'_>) -> AppResult<HomeUrgentResponse> {
    let today = shop_day(input.now);

    let mut jobs: Vec<HomeUrgentItem> = input
        .open_jobs
        .iter()
        .filter_map(|job| {
            let days = job.days_late(today)?;
            let mut item = blank_item(
                format!("job:{}", job.key),
                HomeUrgentKind::JobOverdue,
                format!("{} · {}", job.ticket_number, job.title),
                job.key.clone(),
            );
            item.job_kind = Some(job.kind);
            item.days_overdue = Some(days);
            item.party_name = Some(job.customer_name.clone());
            Some(item)
        })
        .collect();
    sort_by_days_overdue(&mut jobs);

    let mut balances: Vec<HomeUrgentItem> = input.credit_overdue.iter().map(balance_item).collect();
    sort_by_days_overdue(&mut balances);

    let mut returns: Vec<HomeUrgentItem> = Vec::new();
    for claim in input
        .at_supplier
        .iter()
        .filter(|claim| claim.supplier_overdue)
    {
        let trip = claim.supplier.as_ref().ok_or_else(|| {
            AppError::internal(format!(
                "{} is at a supplier but has no supplier trip",
                claim.claim_number
            ))
        })?;
        let expected = trip.expected_back_on.as_deref().ok_or_else(|| {
            AppError::internal(format!(
                "{} is overdue at a supplier without an expected day",
                claim.claim_number
            ))
        })?;
        let mut item = blank_item(
            format!("rma:{}", claim.key),
            HomeUrgentKind::SupplierReturnOverdue,
            format!("{} · {}", claim.claim_number, claim.item_name),
            claim.key.clone(),
        );
        item.days_overdue = Some(days_since(expected, today)?);
        item.party_name = Some(trip.supplier_name.clone());
        returns.push(item);
    }
    sort_by_days_overdue(&mut returns);

    let mut stock: Vec<HomeUrgentItem> = input
        .low_stock
        .iter()
        .map(|entry| {
            let mut item = blank_item(
                format!("low:{}", entry.key),
                HomeUrgentKind::LowStock,
                entry.name.clone(),
                entry.key.clone(),
            );
            item.stock_quantity = Some(entry.stock_quantity);
            item.alert_level = Some(entry.min_stock_threshold);
            item
        })
        .collect();
    stock.sort_by(|a, b| {
        let deficit = |item: &HomeUrgentItem| {
            item.alert_level
                .zip(item.stock_quantity)
                .map(|(level, qty)| level - qty)
        };
        deficit(b).cmp(&deficit(a)).then_with(|| a.id.cmp(&b.id))
    });

    let mut claims_slow: Vec<HomeUrgentItem> = Vec::new();
    let mut uncollected: Vec<HomeUrgentItem> = Vec::new();
    let mut quotations: Vec<HomeUrgentItem> = Vec::new();
    let mut jobs_due_soon: Vec<HomeUrgentItem> = Vec::new();
    let mut balances_due_soon: Vec<HomeUrgentItem> = Vec::new();
    let mut warranties_ending: Vec<HomeUrgentItem> = Vec::new();

    if input.scope == HomeUrgentScope::All {
        claims_slow = input.claims_slow.iter().map(claim_slow_item).collect();
        claims_slow.sort_by(|a, b| {
            b.days_waiting
                .cmp(&a.days_waiting)
                .then_with(|| a.id.cmp(&b.id))
        });

        let repair_keys: HashMap<&str, &str> = input
            .ready_repairs
            .iter()
            .map(|r| (r.id.as_str(), r.key.as_str()))
            .collect();
        for ready in pulse::ready_repairs_from(input.ready_repairs, input.now) {
            let key = (*repair_keys.get(ready.id.as_str()).ok_or_else(|| {
                AppError::internal(format!("ready repair `{}` has no key", ready.id))
            })?)
            .to_owned();
            let mut item = blank_item(
                format!("ready:{key}"),
                HomeUrgentKind::UncollectedRepair,
                format!("{} · {}", ready.ticket_number, ready.device_model),
                key,
            );
            item.job_kind = Some(HomeJobKind::Repair);
            item.amount_cents = Some(ready.amount_cents);
            item.days_waiting = Some(ready.days_waiting);
            item.party_name = Some(ready.customer_name);
            uncollected.push(item);
        }
        uncollected.sort_by(|a, b| {
            b.days_waiting
                .cmp(&a.days_waiting)
                .then_with(|| a.id.cmp(&b.id))
        });

        let product_map: HashMap<&str, &Product> =
            input.products.iter().map(|p| (p.key.as_str(), p)).collect();
        for q in pulse::pending_stock_quotations(input.active_quotations, &product_map) {
            let mut item = blank_item(
                format!("quot:{}", q.key),
                HomeUrgentKind::QuotationStock,
                q.quotation_number,
                q.key,
            );
            item.amount_cents = Some(q.total_cents);
            item.party_name = Some(q.customer_name);
            item.ready_to_fill = Some(q.is_ready_to_fill);
            quotations.push(item);
        }
        quotations.sort_by(|a, b| {
            b.ready_to_fill
                .cmp(&a.ready_to_fill)
                .then_with(|| b.amount_cents.cmp(&a.amount_cents))
                .then_with(|| a.id.cmp(&b.id))
        });

        jobs_due_soon = input
            .open_jobs
            .iter()
            .filter_map(|job| {
                let days = job.days_until_due(today, i64::from(DUE_WITHIN_DAYS))?;
                let mut item = blank_item(
                    format!("job_due:{}", job.key),
                    HomeUrgentKind::JobDueSoon,
                    format!("{} · {}", job.ticket_number, job.title),
                    job.key.clone(),
                );
                item.job_kind = Some(job.kind);
                item.days_until_due = Some(days);
                item.party_name = Some(job.customer_name.clone());
                Some(item)
            })
            .collect();
        jobs_due_soon.sort_by(|a, b| {
            a.days_until_due
                .cmp(&b.days_until_due)
                .then_with(|| a.id.cmp(&b.id))
        });

        balances_due_soon = input
            .credit_due_soon
            .iter()
            .map(balance_due_soon_item)
            .collect();
        balances_due_soon.sort_by(|a, b| {
            a.days_until_due
                .cmp(&b.days_until_due)
                .then_with(|| a.id.cmp(&b.id))
        });

        if let Some(stats) = input.warranty_stats
            && stats.ending_soon_count > 0
        {
            let count = stats.ending_soon_count;
            let title = if count == 1 {
                "1 warranty ends this week".to_owned()
            } else {
                format!("{count} warranties end this week")
            };
            let mut item = blank_item(
                format!("wty_ending:{}", stats.ending_soon_until),
                HomeUrgentKind::WarrantiesEnding,
                title,
                stats.ending_soon_until.clone(),
            );
            item.ending_soon_count = Some(count);
            item.ending_soon_until = Some(stats.ending_soon_until.clone());
            warranties_ending.push(item);
        }
    }

    let totals = HomeUrgentTotals {
        low_stock: stock.len() as u64,
        jobs_overdue: jobs.len() as u64,
        balances_overdue: balances.len() as u64,
        supplier_returns_overdue: returns.len() as u64,
        uncollected_repairs: uncollected.len() as u64,
        claims_slow: claims_slow.len() as u64,
        jobs_due_soon: jobs_due_soon.len() as u64,
        balances_due_soon: balances_due_soon.len() as u64,
        quotations_stock: quotations.len() as u64,
        warranties_ending: warranties_ending.len() as u64,
    };

    let mut items = Vec::new();
    for mut group in [
        jobs,
        balances,
        returns,
        claims_slow,
        uncollected,
        stock,
        quotations,
        jobs_due_soon,
        balances_due_soon,
        warranties_ending,
    ] {
        group.truncate(ROWS_PER_KIND);
        items.extend(group);
    }

    Ok(HomeUrgentResponse {
        server_time: input.now,
        items,
        totals,
        rows_per_kind: ROWS_PER_KIND as u64,
    })
}

async fn load_reminders(db: &Db, scope: HomeUrgentScope) -> AppResult<RemindersSlice> {
    let due_within_days = match scope {
        HomeUrgentScope::Urgent => 1,
        HomeUrgentScope::All => DUE_WITHIN_DAYS,
    };
    let mut credit_overdue = Vec::new();
    let mut credit_due_soon = Vec::new();
    let mut claims_slow = Vec::new();
    for page in 1.. {
        let reminders = get_reminders(
            db,
            RemindersQuery {
                due_within_days: Some(due_within_days),
                limit: Some(REMINDERS_PAGE),
                page: Some(page),
            },
        )
        .await?;
        let overdue_target = reminders.credit_overdue_count;
        for entry in reminders.reminders {
            match entry.kind {
                ReminderKind::CreditOverdue => credit_overdue.push(entry),
                ReminderKind::CreditDueSoon if scope == HomeUrgentScope::All => {
                    credit_due_soon.push(entry);
                }
                ReminderKind::ClaimSlow if scope == HomeUrgentScope::All => {
                    claims_slow.push(entry);
                }
                _ => {}
            }
        }
        let done = match scope {
            HomeUrgentScope::Urgent => {
                credit_overdue.len() as u64 >= overdue_target || page >= reminders.total_pages
            }
            HomeUrgentScope::All => page >= reminders.total_pages,
        };
        if done {
            break;
        }
    }
    Ok(RemindersSlice {
        credit_overdue,
        credit_due_soon,
        claims_slow,
    })
}

async fn load_all_scope_extras(
    db: &Db,
    scope: HomeUrgentScope,
) -> AppResult<Option<AllScopeExtras>> {
    if scope == HomeUrgentScope::Urgent {
        return Ok(None);
    }
    let (active_quotations, products, warranty_stats) = tokio::try_join!(
        load_active_quotations(db),
        load_all_products(db),
        warranties::service::stats(db),
    )?;
    Ok(Some(AllScopeExtras {
        active_quotations,
        products,
        warranty_stats,
    }))
}

async fn load_active_quotations(db: &Db) -> AppResult<Vec<Quotation>> {
    let mut rows = Vec::new();
    for page in 1.. {
        let list = quotations::service::list_quotations(
            db,
            QuotationListQuery {
                status: Some("active".to_owned()),
                page: Some(page),
                limit: Some(ALL_SCOPE_PAGE),
                ..Default::default()
            },
        )
        .await?;
        let done = page >= list.total_pages || list.quotations.is_empty();
        rows.extend(list.quotations);
        if done {
            break;
        }
    }
    Ok(rows)
}

async fn load_all_products(db: &Db) -> AppResult<Vec<Product>> {
    let mut rows = Vec::new();
    for page in 1.. {
        let list = inventory::service::product::list_products(
            db,
            ProductListQuery {
                page: Some(page),
                limit: Some(ALL_SCOPE_PAGE),
                ..Default::default()
            },
        )
        .await?;
        let done = page >= list.pagination.total_pages || list.items.is_empty();
        rows.extend(list.items);
        if done {
            break;
        }
    }
    Ok(rows)
}

fn blank_item(
    id: String,
    kind: HomeUrgentKind,
    title: String,
    target_key: String,
) -> HomeUrgentItem {
    HomeUrgentItem {
        id,
        kind,
        title,
        target_key,
        job_kind: None,
        stock_quantity: None,
        alert_level: None,
        amount_cents: None,
        days_overdue: None,
        days_until_due: None,
        days_waiting: None,
        ready_to_fill: None,
        ending_soon_count: None,
        ending_soon_until: None,
        party_name: None,
    }
}

fn sort_by_days_overdue(items: &mut [HomeUrgentItem]) {
    items.sort_by(|a, b| {
        b.days_overdue
            .cmp(&a.days_overdue)
            .then_with(|| a.id.cmp(&b.id))
    });
}

fn balance_item(entry: &ReminderEntry) -> HomeUrgentItem {
    let mut item = blank_item(
        format!("bal:{}", entry.key),
        HomeUrgentKind::BalanceOverdue,
        entry.reference_number.clone(),
        entry.key.clone(),
    );
    item.amount_cents = Some(entry.amount_cents);
    item.days_overdue = Some(entry.days_from_due);
    item.party_name = entry.customer_name.clone();
    item
}

fn balance_due_soon_item(entry: &ReminderEntry) -> HomeUrgentItem {
    let mut item = blank_item(
        format!("bal_due:{}", entry.key),
        HomeUrgentKind::BalanceDueSoon,
        entry.reference_number.clone(),
        entry.key.clone(),
    );
    item.amount_cents = Some(entry.amount_cents);
    item.days_until_due = Some(-entry.days_from_due);
    item.party_name = entry.customer_name.clone();
    item
}

fn claim_slow_item(entry: &ReminderEntry) -> HomeUrgentItem {
    let mut item = blank_item(
        format!("claim:{}", entry.key),
        HomeUrgentKind::ClaimSlow,
        format!("{} · {}", entry.reference_number, entry.title),
        entry.key.clone(),
    );
    item.days_waiting = Some(entry.days_from_due);
    item.party_name = entry.customer_name.clone();
    item
}

/// Whole days from `day` (`YYYY-MM-DD`) to `today`.
fn days_since(day: &str, today: NaiveDate) -> AppResult<i64> {
    let parsed = NaiveDate::parse_from_str(day, "%Y-%m-%d")
        .map_err(|_| AppError::internal(format!("a claim is stored with the day `{day}`")))?;
    Ok((today - parsed).num_days())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::reports::HomeJobKind;
    use chrono::TimeZone;
    use serde_json::{Value, json};

    fn from<T: serde::de::DeserializeOwned>(value: Value) -> T {
        serde_json::from_value(value).unwrap_or_else(|e| panic!("{e}"))
    }

    fn test_now() -> DateTime<Utc> {
        // Shop day in UTC+05:30 is 2026-05-10.
        Utc.with_ymd_and_hms(2026, 5, 10, 6, 30, 0).unwrap()
    }

    fn job(key: &str, status: &str, promised: Option<&str>) -> Job {
        Job {
            key: key.to_owned(),
            kind: HomeJobKind::Repair,
            ticket_number: format!("REP-{key}"),
            title: "Phone".to_owned(),
            customer_name: "Ann".to_owned(),
            technician_id: None,
            technician_name: None,
            status: status.to_owned(),
            promised_on: promised.map(|d| d.parse().expect("valid test date")),
            created_at: Utc.with_ymd_and_hms(2026, 5, 1, 0, 0, 0).unwrap(),
            delivered_at: None,
        }
    }

    fn ready_repair(id: &str, key: &str, created_at: &str) -> Repair {
        from(json!({
            "id": id,
            "key": key,
            "ticketNumber": format!("REP-{key}"),
            "customerKey": "cus_1",
            "customerName": "Kamal",
            "customerPhone": "0771234567",
            "deviceModel": "Galaxy A55",
            "issueDescription": "Screen",
            "isOverdue": false,
            "status": "ready",
            "kind": { "kind": "standard" },
            "items": [],
            "priceCents": 15_000,
            "costCents": 5_000,
            "createdAt": created_at,
            "updatedAt": created_at,
            "version": 1
        }))
    }

    fn reminder(
        kind: ReminderKind,
        key: &str,
        reference: &str,
        days_from_due: i64,
    ) -> ReminderEntry {
        ReminderEntry {
            kind,
            id: format!("id_{key}"),
            key: key.to_owned(),
            reference_number: reference.to_owned(),
            title: "Item".to_owned(),
            customer_name: Some("Nimal".to_owned()),
            customer_phone: None,
            amount_cents: 4_500,
            due_date: "2026-05-10".to_owned(),
            days_from_due,
            severity: "warning".to_owned(),
            link_to: "/test".to_owned(),
        }
    }

    fn quotation(key: &str, number: &str, product_key: &str, qty: i64) -> Quotation {
        from(json!({
            "id": format!("id_{key}"),
            "key": key,
            "quotationNumber": number,
            "customerName": "Ruwan",
            "items": [{
                "productKey": product_key,
                "name": "Screen",
                "quantity": qty,
                "unitPriceCents": 2_000,
                "discountCents": 0,
                "totalCents": 2_000 * qty
            }],
            "subtotalCents": 2_000 * qty,
            "discountType": "fixed",
            "discountValue": 0.0,
            "discountCents": 0,
            "totalCents": 2_000 * qty,
            "validUntil": "2026-06-01",
            "status": "active",
            "isExpired": false,
            "hasOutOfStockItems": true,
            "createdAt": "2026-05-01T00:00:00Z",
            "updatedAt": "2026-05-01T00:00:00Z"
        }))
    }

    fn product(key: &str, stock: i64) -> Product {
        from(json!({
            "id": format!("id_{key}"),
            "key": key,
            "sku": format!("SKU-{key}"),
            "name": "Screen",
            "categoryKey": "cat_1",
            "category": "Parts",
            "subcategoryKey": "sub_1",
            "subcategory": "Screens",
            "stockQuantity": stock,
            "minStockThreshold": 5,
            "priceTiers": [],
            "isSerialized": false,
            "isService": false,
            "warranty": { "coverage": { "kind": "none" } },
            "createdAt": "2026-05-01T00:00:00Z",
            "updatedAt": "2026-05-01T00:00:00Z",
            "version": 1
        }))
    }

    #[test]
    fn days_since_counts_whole_days_and_refuses_garbage() {
        let today: NaiveDate = "2026-05-10".parse().unwrap();
        assert_eq!(days_since("2026-05-07", today).unwrap(), 3);
        assert!(days_since("later", today).is_err());
    }

    #[test]
    fn job_kind_is_part_of_the_row_contract() {
        assert_eq!(
            serde_json::to_string(&HomeJobKind::PrintJob).unwrap(),
            "\"print_job\""
        );
    }

    #[test]
    fn urgent_scope_excludes_all_only_kinds_while_all_scope_includes_them_sorted() {
        let open_jobs = [
            job("late", "in_repair", Some("2026-05-08")),
            job("today", "in_repair", Some("2026-05-10")),
            job("day7", "in_repair", Some("2026-05-17")),
            job("day8", "in_repair", Some("2026-05-18")),
        ];
        let ready = [
            ready_repair("r1", "rep_1", "2026-05-08T00:00:00Z"),
            ready_repair("r2", "rep_2", "2026-05-04T00:00:00Z"),
        ];
        let low_stock = [LowStockItem {
            id: "ls1".to_owned(),
            key: "prod_low".to_owned(),
            sku: "SKU-1".to_owned(),
            name: "Glass".to_owned(),
            stock_quantity: 1,
            min_stock_threshold: 5,
            deficit: 4,
        }];
        let credit_overdue = [reminder(ReminderKind::CreditOverdue, "inv_1", "INV-1", 4)];
        let credit_due_soon = [reminder(ReminderKind::CreditDueSoon, "inv_2", "INV-2", -3)];
        let claims_slow = [reminder(ReminderKind::ClaimSlow, "wcl_1", "WCL-1", 12)];
        let quotations = [
            quotation("quo_wait", "QUO-1", "prod_empty", 2),
            quotation("quo_ready", "QUO-2", "prod_full", 2),
        ];
        let products = [product("prod_empty", 0), product("prod_full", 5)];
        let stats = WarrantyStats {
            in_force_count: 10,
            ending_soon_count: 3,
            ending_soon_until: "2026-05-17".to_owned(),
            open_claim_count: 1,
            late_claim_count: 1,
            rework_cost_this_month_cents: 0,
        };

        let urgent = build_urgent_response(&UrgentInput {
            now: test_now(),
            scope: HomeUrgentScope::Urgent,
            open_jobs: &open_jobs,
            ready_repairs: &ready,
            low_stock: &low_stock,
            credit_overdue: &credit_overdue,
            credit_due_soon: &credit_due_soon,
            claims_slow: &claims_slow,
            at_supplier: &[],
            active_quotations: &quotations,
            products: &products,
            warranty_stats: Some(&stats),
        })
        .unwrap();

        let urgent_ids: Vec<&str> = urgent.items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(urgent_ids, vec!["job:late", "bal:inv_1", "low:prod_low"]);
        assert_eq!(urgent.totals.jobs_overdue, 1);
        assert_eq!(urgent.totals.balances_overdue, 1);
        assert_eq!(urgent.totals.low_stock, 1);
        assert_eq!(urgent.totals.uncollected_repairs, 0);
        assert_eq!(urgent.totals.claims_slow, 0);
        assert_eq!(urgent.totals.jobs_due_soon, 0);
        assert_eq!(urgent.totals.balances_due_soon, 0);
        assert_eq!(urgent.totals.quotations_stock, 0);
        assert_eq!(urgent.totals.warranties_ending, 0);

        let all = build_urgent_response(&UrgentInput {
            now: test_now(),
            scope: HomeUrgentScope::All,
            open_jobs: &open_jobs,
            ready_repairs: &ready,
            low_stock: &low_stock,
            credit_overdue: &credit_overdue,
            credit_due_soon: &credit_due_soon,
            claims_slow: &claims_slow,
            at_supplier: &[],
            active_quotations: &quotations,
            products: &products,
            warranty_stats: Some(&stats),
        })
        .unwrap();

        let all_ids: Vec<&str> = all.items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(
            all_ids,
            vec![
                "job:late",
                "bal:inv_1",
                "claim:wcl_1",
                "ready:rep_2",
                "ready:rep_1",
                "low:prod_low",
                "quot:quo_ready",
                "quot:quo_wait",
                "job_due:today",
                "job_due:day7",
                "bal_due:inv_2",
                "wty_ending:2026-05-17",
            ]
        );
        assert_eq!(all.totals.jobs_due_soon, 2, "day 8 is outside 0..=7");
        assert_eq!(all.totals.uncollected_repairs, 2);
        assert_eq!(all.totals.claims_slow, 1);
        assert_eq!(all.totals.balances_due_soon, 1);
        assert_eq!(all.totals.quotations_stock, 2);
        assert_eq!(all.totals.warranties_ending, 1);

        let ready_q = all.items.iter().find(|i| i.id == "quot:quo_ready").unwrap();
        assert_eq!(ready_q.ready_to_fill, Some(true));
        let wait_q = all.items.iter().find(|i| i.id == "quot:quo_wait").unwrap();
        assert_eq!(wait_q.ready_to_fill, Some(false));
        let due_today = all.items.iter().find(|i| i.id == "job_due:today").unwrap();
        assert_eq!(due_today.days_until_due, Some(0));
        let ending = all
            .items
            .iter()
            .find(|i| i.kind == HomeUrgentKind::WarrantiesEnding)
            .unwrap();
        assert_eq!(ending.ending_soon_count, Some(3));
        assert_eq!(ending.ending_soon_until.as_deref(), Some("2026-05-17"));
    }
}
