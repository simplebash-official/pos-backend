//! `GET /reports/home/warranty`: claims waiting on the shop and claims waiting on a supplier.

use crate::clients::db::Db;
use crate::core::error::{AppError, AppResult};
use crate::domain::reports::{HomeClaim, HomeSupplierClaim, HomeWarrantyResponse};
use crate::domain::warranties::{ClaimListQuery, ClaimListStatus, ClaimStatus, WarrantyClaim};
use crate::modules::warranties;
use chrono::Utc;

/// Rows in each of the two lists.
const ROWS_LIMIT: u64 = 50;

/// Statuses a claim holds while the shop itself is the one to act.
const SHOP_STATUSES: [ClaimListStatus; 3] = [
    ClaimListStatus::Received,
    ClaimListStatus::Inspected,
    ClaimListStatus::Decided,
];

pub(crate) async fn get_home_warranty(db: &Db) -> AppResult<HomeWarrantyResponse> {
    let mut open: Vec<WarrantyClaim> = Vec::new();
    let mut open_total = 0;
    for status in SHOP_STATUSES {
        let list = claims_with(db, status).await?;
        open_total += list.total;
        open.extend(list.items);
    }
    open.sort_by(|a, b| {
        b.age_days
            .cmp(&a.age_days)
            .then_with(|| a.claim_number.cmp(&b.claim_number))
    });
    open.truncate(ROWS_LIMIT as usize);

    let away = claims_with(db, ClaimListStatus::AtSupplier).await?;
    Ok(HomeWarrantyResponse {
        server_time: Utc::now(),
        open_claims: open.into_iter().map(open_claim).collect(),
        open_total,
        at_supplier: away
            .items
            .into_iter()
            .map(supplier_claim)
            .collect::<AppResult<_>>()?,
        at_supplier_total: away.total,
        rows_limit: ROWS_LIMIT,
    })
}

/// The oldest claims in one status, at most `ROWS_LIMIT`.
pub(super) async fn claims_with(
    db: &Db,
    status: ClaimListStatus,
) -> AppResult<crate::domain::warranties::ClaimListResponse> {
    warranties::service::list_claims(
        db,
        ClaimListQuery {
            status,
            customer_key: None,
            warranty_key: None,
            invoice_key: None,
            supplier_key: None,
            assigned_employee_key: None,
            q: None,
            page: Some(1),
            limit: Some(ROWS_LIMIT),
        },
    )
    .await
}

fn open_claim(claim: WarrantyClaim) -> HomeClaim {
    HomeClaim {
        key: claim.key,
        claim_number: claim.claim_number,
        item_name: claim.item_name,
        customer_name: claim.customer_name,
        status: claim.status,
        age_days: claim.age_days,
    }
}

/// A claim read at the `at_supplier` status must carry its supplier trip.
pub(super) fn supplier_claim(claim: WarrantyClaim) -> AppResult<HomeSupplierClaim> {
    debug_assert_eq!(claim.status, ClaimStatus::AtSupplier);
    let trip = claim.supplier.ok_or_else(|| {
        AppError::internal(format!(
            "{} is at a supplier but has no supplier trip",
            claim.claim_number
        ))
    })?;
    Ok(HomeSupplierClaim {
        key: claim.key,
        claim_number: claim.claim_number,
        item_name: claim.item_name,
        supplier_name: trip.supplier_name,
        sent_on: trip.sent_on,
        expected_back_on: trip.expected_back_on,
        overdue: claim.supplier_overdue,
    })
}
