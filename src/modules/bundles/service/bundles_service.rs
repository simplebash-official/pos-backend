//! Bundle rules. A bundle names products and quantities and nothing else, so every product it
//! names must exist now and must be sellable by quantity (a serial-tracked product needs a serial
//! number per unit at the till, which a saved list cannot give).

use crate::clients::db::Db;
use crate::core::constants::{codes, prefixes};
use crate::core::error::{AppError, AppResult};
use crate::core::id::generate_id;
use crate::core::utils::calculate_pagination;
use crate::domain::bundles::{
    Bundle, BundleItem, BundleListQuery, BundleListResponse, BundleRequest,
};
use crate::domain::inventory::Product;
use crate::modules::bundles::model::BundleDocument;
use crate::modules::bundles::repository;
use crate::modules::inventory;
use mongodb::bson::DateTime as BsonDateTime;
use std::collections::{HashMap, HashSet};

const MAX_NAME_LEN: usize = 100;
const MAX_ITEMS: usize = 100;
const MAX_QUANTITY: u32 = 10_000;
const DEFAULT_PAGE_LIMIT: u64 = 50;
const MAX_PAGE_LIMIT: u64 = 200;

/// Checks a request and returns the trimmed name and the items, or the first rule it breaks.
async fn validate(db: &Db, body: BundleRequest) -> AppResult<(String, Vec<BundleItem>)> {
    let name = body.name.trim().to_string();
    if name.is_empty() {
        return Err(AppError::validation("Give the bundle a name"));
    }
    if name.chars().count() > MAX_NAME_LEN {
        return Err(AppError::validation(format!(
            "A bundle name can be at most {MAX_NAME_LEN} characters"
        )));
    }
    if body.items.is_empty() {
        return Err(AppError::validation("A bundle needs at least one item"));
    }
    if body.items.len() > MAX_ITEMS {
        return Err(AppError::validation(format!(
            "A bundle can hold at most {MAX_ITEMS} items"
        )));
    }
    let mut seen = HashSet::new();
    for item in &body.items {
        if item.quantity == 0 || item.quantity > MAX_QUANTITY {
            return Err(AppError::validation(format!(
                "Each quantity must be between 1 and {MAX_QUANTITY}"
            )));
        }
        if !seen.insert(item.product_key.as_str()) {
            return Err(AppError::validation(format!(
                "Product {} is listed twice; add its quantities together",
                item.product_key
            )));
        }
    }

    let keys: Vec<String> = body.items.iter().map(|i| i.product_key.clone()).collect();
    let products: HashMap<String, Product> =
        inventory::service::product::get_products_by_keys(db, &keys)
            .await?
            .into_iter()
            .map(|p| (p.key.clone(), p))
            .collect();
    for item in &body.items {
        let product = products.get(&item.product_key).ok_or_else(|| {
            AppError::validation_with_code(
                format!("Product {} no longer exists", item.product_key),
                codes::BUNDLE_PRODUCT_NOT_FOUND,
            )
        })?;
        if product.is_serialized {
            return Err(AppError::validation_with_code(
                format!(
                    "{} is tracked by serial number, so it cannot be in a bundle",
                    product.name
                ),
                codes::BUNDLE_SERIAL_PRODUCT,
            ));
        }
    }
    Ok((name, body.items))
}

fn not_found() -> AppError {
    AppError::not_found_with_code("Bundle not found", codes::BUNDLE_NOT_FOUND)
}

/// The 409 sent when the caller's copy is out of date, carrying the stored bundle.
fn version_conflict(expected: i64, current: BundleDocument) -> AppError {
    let server_version = current.version;
    let updated_by_device = current.updated_by_device.clone();
    AppError::conflict_with_details(
        codes::VERSION_CONFLICT,
        "This bundle was changed on another device.",
        serde_json::json!({
            "expectedVersion": expected,
            "serverVersion": server_version,
            "updatedByDevice": updated_by_device,
            "server": current.into_bundle(),
        }),
    )
}

/// Bundles by name, one page, filtered by the search text.
// shortcut: reads every live bundle and pages in memory; a shop has tens of bundles, so move the
// filter and page into the queries if one ever holds thousands.
pub(crate) async fn list_bundles(db: &Db, query: BundleListQuery) -> AppResult<BundleListResponse> {
    let mut documents = repository::list_bundles(db).await?;
    if let Some(search) = query
        .search
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let needle = search.to_lowercase();
        documents.retain(|d| d.name.to_lowercase().contains(&needle));
    }
    documents.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.key.cmp(&b.key))
    });

    let (page, limit, skip) =
        calculate_pagination(query.page, query.limit, DEFAULT_PAGE_LIMIT, MAX_PAGE_LIMIT);
    let total = documents.len() as u64;
    let bundles = documents
        .into_iter()
        .skip(skip as usize)
        .take(limit as usize)
        .map(BundleDocument::into_bundle)
        .collect();
    Ok(BundleListResponse {
        bundles,
        total,
        page,
        limit,
        total_pages: total.div_ceil(limit),
    })
}

/// Saves a new bundle.
pub(crate) async fn create_bundle(
    db: &Db,
    body: BundleRequest,
    device_id: Option<String>,
) -> AppResult<Bundle> {
    crate::core::logging::domain::tracked("bundles.created", async move {
        let (name, items) = validate(db, body).await?;
        let now = BsonDateTime::now();
        let document = BundleDocument {
            id: None,
            key: generate_id(prefixes::BUNDLE),
            name,
            items,
            version: 1,
            created_at: now,
            updated_at: now,
            deleted_at: None,
            updated_by_device: device_id,
        };
        Ok(repository::insert_bundle(db, document).await?.into_bundle())
    })
    .await
}

/// Replaces a bundle's name and items, if it is still at `expected_version`.
pub(crate) async fn replace_bundle(
    db: &Db,
    key: &str,
    body: BundleRequest,
    expected_version: i64,
    device_id: Option<String>,
) -> AppResult<Bundle> {
    crate::core::logging::domain::tracked("bundles.updated", async move {
        let (name, items) = validate(db, body).await?;
        let existing = repository::find_bundle_by_key(db, key)
            .await?
            .ok_or_else(not_found)?;
        if existing.version != expected_version {
            return Err(version_conflict(expected_version, existing));
        }
        let mut changed = existing;
        changed.name = name;
        changed.items = items;
        changed.version = expected_version + 1;
        changed.updated_at = BsonDateTime::now();
        changed.updated_by_device = device_id;
        write_checked(db, changed, expected_version).await
    })
    .await
}

/// Deletes a bundle (it stays stored with `deleted_at`, so the deletion reaches other devices),
/// if it is still at `expected_version`.
pub(crate) async fn delete_bundle(
    db: &Db,
    key: &str,
    expected_version: i64,
    device_id: Option<String>,
) -> AppResult<Bundle> {
    crate::core::logging::domain::tracked("bundles.deleted", async move {
        let existing = repository::find_bundle_by_key(db, key)
            .await?
            .ok_or_else(not_found)?;
        if existing.version != expected_version {
            return Err(version_conflict(expected_version, existing));
        }
        let now = BsonDateTime::now();
        let mut deleted = existing;
        deleted.version = expected_version + 1;
        deleted.updated_at = now;
        deleted.deleted_at = Some(now);
        deleted.updated_by_device = device_id;
        write_checked(db, deleted, expected_version).await
    })
    .await
}

/// Writes `document` over the stored bundle at `expected_version`. When someone changed or deleted
/// it between our read and this write, answers like the version check does.
async fn write_checked(
    db: &Db,
    document: BundleDocument,
    expected_version: i64,
) -> AppResult<Bundle> {
    if repository::replace_bundle(db, &document, expected_version).await? {
        return Ok(document.into_bundle());
    }
    let current = repository::find_bundle_by_key(db, &document.key)
        .await?
        .ok_or_else(not_found)?;
    Err(version_conflict(expected_version, current))
}
