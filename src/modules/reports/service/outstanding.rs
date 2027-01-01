use crate::clients::db::Db;
use crate::core::error::AppResult;
use crate::core::utils::{calculate_pagination, shop_today};
use crate::domain::reports::{
    OutstandingInvoiceEntry, OutstandingReceivablesQuery, OutstandingReceivablesResponse,
};
use crate::modules::billing;
use pos_calc_core::phone::{phone_search_digits, plain_phone};

/// Retrieves the total uncollected credit, overdue amounts, and paginated unpaid invoices.
pub(crate) async fn get_outstanding_report(
    db: &Db,
    query: OutstandingReceivablesQuery,
) -> AppResult<OutstandingReceivablesResponse> {
    let (page, limit, skip) = calculate_pagination(query.page, query.limit, 20, 200);
    let bills = billing::service::open_credit_bills(db).await?;
    let today = shop_today();
    let overdue = || bills.iter().filter(|bill| bill.is_overdue_on(today));

    let search = query
        .search
        .map(|text| text.trim().to_lowercase())
        .filter(|text| !text.is_empty());
    let searched_phone = search.as_deref().and_then(phone_search_digits);
    let found: Vec<_> = bills
        .iter()
        .filter(|bill| {
            search.as_ref().is_none_or(|search| {
                let in_phone = searched_phone
                    .as_ref()
                    .zip(bill.customer_phone.as_ref())
                    .is_some_and(|(digits, phone)| plain_phone(phone).contains(digits));
                let in_text = [Some(&bill.invoice_number), bill.customer_name.as_ref()]
                    .into_iter()
                    .flatten()
                    .any(|text| text.to_lowercase().contains(search));
                in_phone || in_text
            })
        })
        .collect();
    let total = found.len() as u64;

    Ok(OutstandingReceivablesResponse {
        total_outstanding_cents: bills.iter().map(|bill| bill.balance_due_cents).sum(),
        total_credit_invoices_count: bills.len() as u64,
        overdue_invoices_count: overdue().count() as u64,
        overdue_amount_cents: overdue().map(|bill| bill.balance_due_cents).sum(),
        invoices: found
            .into_iter()
            .skip(skip as usize)
            .take(limit as usize)
            .map(|bill| OutstandingInvoiceEntry {
                id: bill.id.clone(),
                key: bill.key.clone(),
                invoice_number: bill.invoice_number.clone(),
                customer_key: bill.customer_key.clone(),
                customer_name: bill.customer_name.clone(),
                customer_phone: bill.customer_phone.clone(),
                total_cents: bill.total_cents,
                amount_paid_cents: bill.paid_cents,
                balance_due_cents: bill.balance_due_cents,
                due_date: bill.due_date.map(|day| day.to_string()),
                is_overdue: bill.is_overdue_on(today),
                created_at: bill.created_at,
            })
            .collect(),
        total,
        page,
        limit,
        total_pages: total.div_ceil(limit),
    })
}
