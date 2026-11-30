use super::dates;
use crate::clients::db::Db;
use crate::core::error::AppResult;
use crate::domain::employees::EmployeeEarningsResponse;
use crate::domain::reports::EmployeeCommissionsQuery;
use crate::modules::employees;
use crate::modules::reports::repository;

/// Retrieves the itemized (non-aggregated) commission line items for one
/// employee. 404s via `employees::service::get_employee_by_key` if the key
/// doesn't resolve, before doing any repair/print-job lookups.
pub(crate) async fn get_employee_earnings(
    db: &Db,
    employee_key: &str,
    query: EmployeeCommissionsQuery,
) -> AppResult<EmployeeEarningsResponse> {
    employees::service::get_employee_by_key(db, employee_key).await?;

    let (start, end) = dates::parse_date_range_tz(
        query.preset.as_deref(),
        query.from.as_deref(),
        query.to.as_deref(),
    )?;

    let records =
        repository::employee_earnings::list_employee_earnings(db, employee_key, start, end).await?;

    Ok(EmployeeEarningsResponse { records })
}
