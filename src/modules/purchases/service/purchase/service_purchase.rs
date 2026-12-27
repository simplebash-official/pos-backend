use crate::clients::db::Db;
use crate::core::error::{AppError, AppResult};
use crate::core::utils::calculate_pagination;
use crate::core::utils::shop_day;
use crate::domain::inventory::PaginationMeta;
use crate::domain::purchases::{
    ProductSummary, Purchase, PurchaseListQuery, PurchaseListResponse, SupplierSummary,
};
use crate::modules::inventory::service::product as inventory_product;
use crate::modules::purchases::model::PurchaseDocument;
use crate::modules::purchases::repository;
use crate::modules::suppliers::service as supplier_service;
use mongodb::bson::doc;
use pos_calc_core::receipt::charges;
use std::collections::HashMap;

/// What was bought from a supplier, as `(YYYY-MM-DD, cents)` per entry: each purchase line's
/// price, and each charge the supplier put on a bill (a discount is negative). The charges a
/// receipt paid to someone else are not owed to the supplier and are left out. This and the
/// receipt total share `charges::owed_total`'s definition, so the balance and the payables agree.
pub(crate) async fn costs_of_supplier(
    db: &Db,
    supplier_key: &str,
) -> AppResult<Vec<(String, i64)>> {
    // The shop's day, not the UTC day: balances compare it with a shop-day opening date.
    let day =
        |date: mongodb::bson::DateTime| shop_day(date.to_chrono()).format("%Y-%m-%d").to_string();
    let mut costs: Vec<(String, i64)> = repository::list_purchases_by_supplier(db, supplier_key)
        .await?
        .into_iter()
        .map(|p| (day(p.date), p.line_total_cents))
        .collect();
    costs.extend(
        repository::charge::list_supplier_billed_charges(db, supplier_key)
            .await?
            .into_iter()
            .map(|c| (day(c.date), charges::signed_amount(c.kind, c.amount_cents))),
    );
    Ok(costs)
}

/// Used by `suppliers::service::delete_supplier`'s `SUPPLIER_HAS_PURCHASES`
/// guard.
pub(crate) async fn count_purchases_for_supplier(db: &Db, supplier_key: &str) -> AppResult<u64> {
    repository::count_purchases_for_supplier(db, supplier_key).await
}

/// The suppliers of `keys` as purchases show them, by key.
pub(crate) async fn supplier_summaries(
    db: &Db,
    keys: &[String],
) -> AppResult<HashMap<String, SupplierSummary>> {
    let suppliers = supplier_service::get_suppliers_by_keys(db, keys).await?;
    Ok(suppliers
        .into_iter()
        .map(|supplier| {
            let summary = SupplierSummary {
                id: supplier.id,
                key: supplier.key.clone(),
                name: supplier.name,
                contact_person: supplier.contact_person,
                primary_phone: supplier.primary_phone,
            };
            (supplier.key, summary)
        })
        .collect())
}

/// Attaches the live supplier and product summaries to purchase lines, with the same two batch
/// lookups for every caller (list, receipt, sync), so a line carries the same display data
/// however it is delivered. A reference that no longer resolves is left off, never faked.
pub(crate) async fn enrich_purchases(
    db: &Db,
    documents: Vec<PurchaseDocument>,
) -> AppResult<Vec<Purchase>> {
    if documents.is_empty() {
        return Ok(Vec::new());
    }

    let supplier_keys: Vec<String> = documents
        .iter()
        .map(|document| document.supplier_key.clone())
        .collect();
    let product_keys: Vec<String> = documents
        .iter()
        .map(|document| document.product_key.clone())
        .collect();

    let suppliers_by_key = supplier_summaries(db, &supplier_keys).await?;
    let products_by_key: HashMap<String, ProductSummary> =
        inventory_product::get_products_by_keys(db, &product_keys)
            .await?
            .into_iter()
            .map(|product| {
                (
                    product.key.clone(),
                    ProductSummary {
                        id: product.id,
                        key: product.key,
                        sku: product.sku,
                        name: product.name,
                        category: product.category,
                        subcategory: product.subcategory,
                    },
                )
            })
            .collect();

    Ok(documents
        .into_iter()
        .map(|document| {
            let supplier = suppliers_by_key.get(&document.supplier_key).cloned();
            let product = products_by_key.get(&document.product_key).cloned();
            document.into_purchase(supplier, product)
        })
        .collect())
}

/// Converts a page of raw `purchases` documents — as read by the sync
/// module's cursor scan — into the `Purchase` shape `GET /purchases`
/// returns, embedded supplier/product summaries included, so a row that
/// arrives by delta carries the same display data as one from a snapshot.
/// See `inventory::service::product::hydrate_sync_documents`.
pub(crate) async fn hydrate_sync_documents(
    db: &Db,
    documents: Vec<mongodb::bson::Document>,
) -> AppResult<Vec<Purchase>> {
    let purchases: Vec<PurchaseDocument> = documents
        .into_iter()
        .map(|document| {
            bson::deserialize_from_document::<PurchaseDocument>(document).map_err(AppError::from)
        })
        .collect::<AppResult<Vec<_>>>()?;
    enrich_purchases(db, purchases).await
}

/// Lists purchases scoped to a supplier, a product, their intersection, or all purchases paginated.
pub async fn list_purchases(db: &Db, query: PurchaseListQuery) -> AppResult<PurchaseListResponse> {
    let mut filter = doc! { "deleted_at": { "$exists": false } };

    if let Some(ref supplier_key) = query.supplier_key {
        filter.insert("supplier_key", supplier_key);
    }
    if let Some(ref product_key) = query.product_key {
        filter.insert("product_key", product_key);
    }

    let (page, limit, skip) = calculate_pagination(query.page, query.limit, 20, 500);

    let (documents, total) =
        repository::list_purchases_paginated(db, filter, skip, limit as i64).await?;

    let total_pages = if total == 0 {
        1
    } else {
        (total as f64 / limit as f64).ceil() as u64
    };

    let items = enrich_purchases(db, documents).await?;

    Ok(PurchaseListResponse {
        purchases: items.clone(),
        items,
        pagination: PaginationMeta {
            page,
            limit,
            total,
            total_pages,
        },
    })
}
