use crate::clients::db::Db;
use crate::core::constants::{codes, prefixes};
use crate::core::error::{AppError, AppResult};
use crate::core::id::generate_id;
use crate::core::utils::{build_bson_regex, calculate_pagination};
use crate::domain::inventory::{
    BarcodeSource, BatchSource, CreateProductRequest, PaginationMeta, Product, ProductListQuery,
    ProductListResponse, StockMovementType, UpdateProductRequest,
};
use crate::domain::warranties::ProductWarranty;
use crate::modules::inventory::model::ProductDocument;
use crate::modules::inventory::repository;
use axum::http::StatusCode;
use mongodb::bson::oid::ObjectId;
use mongodb::bson::{DateTime as BsonDateTime, Document, doc};

/// Resolves what (if anything) `create_product` should persist for
/// `barcode`/`barcode_source`, enforcing that a manual value and
/// auto-generation are mutually exclusive. A product supplying neither is fine:
/// a barcode can be added later, by hand (`update_product`) or generated
/// (`generate_barcode`).
async fn resolve_barcode(
    db: &Db,
    barcode: Option<String>,
    auto_generate_barcode: bool,
) -> AppResult<(Option<String>, Option<BarcodeSource>)> {
    match (barcode, auto_generate_barcode) {
        (Some(_), true) => Err(AppError::validation(
            "Provide either 'barcode' or 'autoGenerateBarcode', not both",
        )),
        (Some(manual), false) => {
            validate_manual_barcode(&manual)?;
            ensure_barcode_available(db, &manual).await?;
            Ok((Some(manual), Some(BarcodeSource::Manual)))
        }
        (None, true) => {
            let generated = crate::modules::barcode::service::generator::generate(
                db,
                crate::modules::barcode::service::generator::namespaces::PRODUCT,
            )
            .await?;
            // Defensive fallback only — the atomic namespaced counter plus
            // fixed reserved prefix make a collision structurally
            // impossible, same "should never actually fire" reasoning as
            // the SKU defensive check below.
            ensure_barcode_available(db, &generated).await?;
            Ok((Some(generated), Some(BarcodeSource::Generated)))
        }
        (None, false) => Ok((None, None)),
    }
}

/// Validates required fields, price/stock invariants, category
/// membership, and any optional supplier intake list, then generates the product's
/// SKU from its category/subcategory names (see `service::sku::generate_sku`) —
/// validation runs first so an invalid category/supplier never consumes a sequence number.
pub async fn create_product(db: &Db, body: CreateProductRequest) -> AppResult<Product> {
    crate::core::logging::domain::tracked("inventory.product_created", async move {
        if body.name.trim().is_empty() {
            return Err(AppError::validation("Product name is required"));
        }
        validate_min_stock_threshold(body.min_stock_threshold)?;
        let warranty = body.warranty.validated()?;
        validate_item_kind(
            body.is_service,
            body.service_price_cents,
            body.min_stock_threshold,
            body.is_serialized,
            &warranty,
        )?;
        if body.is_service && (body.opening_stock.is_some() || !body.suppliers.is_empty()) {
            return Err(AppError::validation(
                "A service item has no stock: leave out the starting stock and suppliers",
            ));
        }
        if let Some(opening) = &body.opening_stock {
            if opening.quantity < 1 {
                return Err(AppError::validation(
                    "Opening stock quantity must be at least 1",
                ));
            }
            super::super::stock_batch::validate_batch_prices(
                opening.unit_cost_cents,
                opening.selling_price_cents,
            )?;
        }
        let (category_name, subcategory_name) =
            ensure_valid_category(db, &body.category_key, &body.subcategory_key).await?;

        // Fail fast: validate suppliers list upfront
        if !body.suppliers.is_empty() {
            let mut seen_keys = std::collections::HashSet::new();
            for intake in &body.suppliers {
                if !seen_keys.insert(&intake.supplier_key) {
                    return Err(AppError::validation(format!(
                        "Duplicate supplierKey '{}' in suppliers list",
                        intake.supplier_key
                    )));
                }
                if intake.quantity < 1 {
                    return Err(AppError::validation(
                        "Supplier intake quantity must be at least 1",
                    ));
                }
                super::super::stock_batch::validate_batch_prices(
                    intake.cost_price_cents,
                    intake.selling_price_cents,
                )?;
                crate::modules::suppliers::service::get_supplier_by_key(db, &intake.supplier_key)
                    .await?;
            }
        }

        let (barcode, barcode_source) =
            resolve_barcode(db, body.barcode, body.auto_generate_barcode).await?;

        let sku = super::super::sku::generate_sku(db, &category_name, &subcategory_name).await?;

        // Defensive fallback only — `generate_sku`'s atomic per-prefix counter
        // already guarantees uniqueness, so this should never actually fire.
        if repository::product::find_product_by_sku(db, &sku)
            .await?
            .is_some()
        {
            return Err(AppError::custom(
                StatusCode::CONFLICT,
                codes::SKU_ALREADY_EXISTS,
                format!("A product with SKU '{sku}' already exists"),
            ));
        }

        let now = BsonDateTime::now();
        let document = ProductDocument {
            id: None,
            key: generate_id(prefixes::PRODUCT),
            sku,
            barcode,
            barcode_source,
            name: body.name,
            category_key: body.category_key,
            subcategory_key: body.subcategory_key,
            stock_quantity: 0,
            min_stock_threshold: body.min_stock_threshold,
            is_serialized: body.is_serialized,
            warranty,
            is_service: body.is_service,
            service_price_cents: body.service_price_cents,
            version: 1,
            created_at: now,
            updated_at: now,
            deleted_at: None,
            updated_by_device: None,
        };

        let inserted = repository::product::insert_product(db, document).await?;
        let product_object_id = inserted.id.expect("inserted product must have an id");

        // Units on hand come in as an `opening` batch with their own prices;
        // supplier intakes below each become a purchase batch.
        if let Some(opening) = body.opening_stock {
            super::super::stock_batch::create_batch(
                db,
                super::super::stock_batch::NewBatch {
                    product_id: product_object_id,
                    product_key: inserted.key.clone(),
                    source: BatchSource::Opening,
                    purchase_key: None,
                    supplier_key: None,
                    quantity: opening.quantity,
                    unit_cost_cents: opening.unit_cost_cents,
                    selling_price_cents: opening.selling_price_cents,
                    received_at: now,
                    movement_type: StockMovementType::OpeningBalance,
                    reference_id: Some(inserted.key.clone()),
                    note: Some("Opening balance".to_string()),
                },
            )
            .await?;
        }

        // Process each supplier intake
        for intake in body.suppliers {
            crate::modules::supplier_products::service::link::upsert_link(
                db,
                crate::domain::supplier_products::UpsertSupplierProductLinkRequest {
                    supplier_key: intake.supplier_key.clone(),
                    product_key: inserted.key.clone(),
                    cost_price_cents: Some(intake.cost_price_cents),
                    notes: intake.notes.clone(),
                },
            )
            .await?;

            // Each supplier's intake is its own one-line receipt. A brand-new serialized
            // product's first intake has no way to supply serials here, so it is refused by
            // the receipt's serial check; receive a serialized product's first stock through
            // a receipt after creating it.
            crate::modules::purchases::service::receipt::record_receipt(
                db,
                None,
                crate::domain::purchase_receipts::CreateReceiptRequest {
                    supplier_key: intake.supplier_key,
                    reference_no: intake.reference_no,
                    date: chrono::Utc::now(),
                    notes: intake.notes,
                    lines: vec![crate::domain::purchase_receipts::ReceiptLineRequest {
                        product_key: inserted.key.clone(),
                        quantity: intake.quantity,
                        line_total_cents: intake.quantity * intake.cost_price_cents,
                        selling_price_cents: intake.selling_price_cents,
                        serial_numbers: None,
                    }],
                    payment: None,
                    charges: Vec::new(),
                    charges_payment: None,
                    approval: None,
                    confirm_duplicate: true,
                },
                None,
            )
            .await?;
        }

        let final_product = repository::product::find_product_by_id(db, product_object_id)
            .await?
            .expect("product was just created and must exist");

        super::super::stock_batch::with_price_tiers(
            db,
            final_product.into_product(category_name, subcategory_name),
        )
        .await
    })
    .await
}

/// Deletes and returns the deleted document (so the handler can echo back
/// what was removed), 404ing if it never existed. Also cascades the delete
/// onto any `supplier_products` links pointing at this product's `key` —
/// mirrors the category/subcategory cascade in `service::category`, just
/// across a module boundary rather than within one.
pub(crate) async fn delete_product(
    db: &Db,
    id: ObjectId,
    expected_version: Option<i64>,
    device_id: Option<String>,
) -> AppResult<Product> {
    crate::core::logging::domain::tracked("inventory.product_deleted", async move {
        let existing = repository::product::find_product_by_id(db, id)
            .await?
            .ok_or_else(|| {
                AppError::not_found_with_code("Product not found", codes::PRODUCT_NOT_FOUND)
            })?;

        if let Some(expected) = expected_version
            && existing.version != expected
        {
            let (category_name, subcategory_name) =
                resolve_display_names(db, &existing.category_key, &existing.subcategory_key)
                    .await?;
            let server_doc = super::super::stock_batch::with_price_tiers(
                db,
                existing
                    .clone()
                    .into_product(category_name, subcategory_name),
            )
            .await?;

            return Err(AppError::conflict_with_details(
                codes::VERSION_CONFLICT,
                "This product was changed on another device.",
                serde_json::json!({
                    "expectedVersion": expected,
                    "serverVersion": existing.version,
                    "updatedByDevice": existing.updated_by_device,
                    "server": server_doc,
                    "conflictingFields": Vec::<String>::new(),
                }),
            ));
        }

        let deleted = repository::product::delete_product(db, id, device_id)
            .await?
            .ok_or_else(|| {
                AppError::not_found_with_code("Product not found", codes::PRODUCT_NOT_FOUND)
            })?;

        crate::modules::supplier_products::service::link::delete_links_for_product(
            db,
            &deleted.key,
        )
        .await?;

        let (category_name, subcategory_name) =
            resolve_display_names(db, &deleted.category_key, &deleted.subcategory_key).await?;

        super::super::stock_batch::with_price_tiers(
            db,
            deleted.into_product(category_name, subcategory_name),
        )
        .await
    })
    .await
}

/// Batch delete. Ids that aren't valid `ObjectId`s are silently dropped
/// rather than failing the whole request — a client sending a mixed batch
/// (some stale/malformed ids alongside valid ones) still gets the valid
/// ones deleted instead of an all-or-nothing rejection. Cascades
/// `supplier_products` link cleanup for every product actually deleted,
/// same as the single-delete path.
pub(crate) async fn delete_products(db: &Db, product_ids: Vec<String>) -> AppResult<u64> {
    crate::core::logging::domain::tracked("inventory.products_bulk_deleted", async move {
        let object_ids = product_ids
            .iter()
            .map(|id| {
                ObjectId::parse_str(id)
                    .map_err(|_| AppError::validation(format!("`{id}` is not a valid product id")))
            })
            .collect::<AppResult<Vec<ObjectId>>>()?;

        // Keys are needed for the `supplier_products` cascade below, so they
        // must be read before the delete removes the documents they came from.
        let keys: Vec<String> = repository::product::find_products_by_ids(db, &object_ids)
            .await?
            .into_iter()
            .map(|document| document.key)
            .collect();

        let deleted_count = repository::product::delete_products(db, object_ids).await?;

        for key in keys {
            crate::modules::supplier_products::service::link::delete_links_for_product(db, &key)
                .await?;
        }

        Ok(deleted_count)
    })
    .await
}

/// 409s with `BARCODE_ALREADY_EXISTS` if another product already carries
/// `barcode`. Used both for a real, expected-to-sometimes-fire manual-entry
/// collision and as a defensive check after generation (which should never
/// actually fire, mirroring the SKU defensive check below).
pub(super) async fn ensure_barcode_available(db: &Db, barcode: &str) -> AppResult<()> {
    if repository::product::find_product_by_barcode(db, barcode)
        .await?
        .is_some()
    {
        return Err(AppError::custom(
            StatusCode::CONFLICT,
            codes::BARCODE_ALREADY_EXISTS,
            format!("A product with barcode '{barcode}' already exists"),
        ));
    }
    Ok(())
}

/// Checks `subcategory_key` names a subcategory that both exists and
/// belongs to `category_key` — the DB-backed single source of truth for
/// both the category API and this validation. Returns the resolved
/// category/subcategory names (needed for SKU generation) so callers don't
/// have to look them up a second time. Like the rest of this codebase,
/// there's no transaction wrapping this check and the subsequent product
/// write — a category/subcategory deleted in between is an accepted,
/// pre-existing class of risk here, not one this validation newly guards
/// against.
pub(super) async fn ensure_valid_category(
    db: &Db,
    category_key: &str,
    subcategory_key: &str,
) -> AppResult<(String, String)> {
    let category = repository::category::find_category_by_key(db, category_key)
        .await?
        .ok_or_else(|| AppError::validation(format!("'{category_key}' is not a valid category")))?;

    let subcategory = repository::subcategory::find_subcategory_by_key(db, subcategory_key)
        .await?
        .filter(|document| document.category_key == category_key)
        .ok_or_else(|| {
            AppError::validation(format!(
                "'{subcategory_key}' is not a valid subcategory of '{category_key}'"
            ))
        })?;

    Ok((category.name, subcategory.name))
}

/// Gives a product that has no barcode a generated shop barcode, numbered
/// exactly like `autoGenerateBarcode` on create. Refused (409
/// `PRODUCT_HAS_BARCODE`) when the product already has one, so a barcode that
/// may already be printed on stickers can never change underneath them.
pub(crate) async fn generate_barcode(
    db: &Db,
    id: ObjectId,
    device_id: Option<String>,
) -> AppResult<Product> {
    crate::core::logging::domain::tracked("inventory.product_barcode_generated", async move {
        let existing = repository::product::find_product_by_id(db, id)
            .await?
            .ok_or_else(|| {
                AppError::not_found_with_code("Product not found", codes::PRODUCT_NOT_FOUND)
            })?;
        if existing.barcode.is_some() {
            return Err(AppError::custom(
                StatusCode::CONFLICT,
                codes::PRODUCT_HAS_BARCODE,
                format!("'{}' already has a barcode", existing.name),
            ));
        }

        let generated = crate::modules::barcode::service::generator::generate(
            db,
            crate::modules::barcode::service::generator::namespaces::PRODUCT,
        )
        .await?;
        ensure_barcode_available(db, &generated).await?;

        let source = mongodb::bson::serialize_to_bson(&BarcodeSource::Generated)
            .expect("BarcodeSource serializes to a plain string");
        let mut set_doc = doc! {
            "barcode": &generated,
            "barcode_source": source,
            "updated_at": BsonDateTime::now(),
        };
        if let Some(device) = device_id {
            set_doc.insert("updated_by_device", device);
        }

        let updated = repository::product::update_product(db, id, set_doc)
            .await?
            .ok_or_else(|| {
                AppError::not_found_with_code("Product not found", codes::PRODUCT_NOT_FOUND)
            })?;
        let (category_name, subcategory_name) =
            resolve_display_names(db, &updated.category_key, &updated.subcategory_key).await?;
        super::super::stock_batch::with_price_tiers(
            db,
            updated.into_product(category_name, subcategory_name),
        )
        .await
    })
    .await
}

/// Fetch by id, 404ing with the module-specific `PRODUCT_NOT_FOUND` code
/// rather than the generic `NOT_FOUND`.
pub(crate) async fn get_product(db: &Db, id: ObjectId) -> AppResult<Product> {
    let document = repository::product::find_product_by_id(db, id)
        .await?
        .ok_or_else(|| {
            AppError::not_found_with_code("Product not found", codes::PRODUCT_NOT_FOUND)
        })?;

    let (category_name, subcategory_name) =
        resolve_display_names(db, &document.category_key, &document.subcategory_key).await?;

    super::super::stock_batch::with_price_tiers(
        db,
        document.into_product(category_name, subcategory_name),
    )
    .await
}

/// Exact barcode lookup for a scan — resolves the one product carrying
/// `barcode`, 404ing with `PRODUCT_NOT_FOUND` when none does. Unlike the
/// `search` list param (a substring regex that can return several rows) this
/// is an anchored equality match, so a scanner gets an unambiguous result.
pub(crate) async fn get_product_by_barcode(db: &Db, barcode: &str) -> AppResult<Product> {
    let document = repository::product::find_product_by_barcode(db, barcode)
        .await?
        .ok_or_else(|| {
            AppError::not_found_with_code("Product not found", codes::PRODUCT_NOT_FOUND)
        })?;

    let (category_name, subcategory_name) =
        resolve_display_names(db, &document.category_key, &document.subcategory_key).await?;

    super::super::stock_batch::with_price_tiers(
        db,
        document.into_product(category_name, subcategory_name),
    )
    .await
}

/// Same as `get_product`, looked up by `key` instead of `ObjectId` — the
/// cross-module entry point `supplier_products`/`purchases` call to validate
/// a `productKey` and to enrich their own responses with product display
/// data, since those modules can't reach `inventory::repository` directly
/// (only `inventory::service` is `pub`).
pub(crate) async fn get_product_by_key(db: &Db, key: &str) -> AppResult<Product> {
    let document = repository::product::find_product_by_key(db, key)
        .await?
        .ok_or_else(|| {
            AppError::not_found_with_code("Product not found", codes::PRODUCT_NOT_FOUND)
        })?;

    let (category_name, subcategory_name) =
        resolve_display_names(db, &document.category_key, &document.subcategory_key).await?;

    super::super::stock_batch::with_price_tiers(
        db,
        document.into_product(category_name, subcategory_name),
    )
    .await
}

/// Cross-module batch lookup — `purchases::service::purchase::list_purchases`
/// calls this (never `inventory::repository` directly, which is private to
/// this module) to enrich a page of purchase history with product display
/// data in one query instead of one `get_product_by_key` call per row.
pub(crate) async fn get_products_by_keys(db: &Db, keys: &[String]) -> AppResult<Vec<Product>> {
    if keys.is_empty() {
        return Ok(Vec::new());
    }
    let filter = doc! { "key": { "$in": keys } };
    let (items, _total) = repository::product::list_products_with_display_names(
        db,
        filter,
        doc! {},
        0,
        keys.len() as i64,
    )
    .await?;
    let mut items = items;
    super::super::stock_batch::attach_price_tiers(db, &mut items).await?;
    Ok(items)
}

/// Converts a page of raw `products` documents — as read by the sync
/// module's cursor scan — into the exact `Product` shape `GET /products`
/// returns. The sync delta feed and the REST snapshot feed have to be
/// byte-identical: the client mirrors both into the same local table, so a
/// row that arrives by delta must not be missing the `category`/
/// `subcategory` display names the read path resolves.
///
/// Names are resolved with two collection reads for the whole page (the
/// category/subcategory collections are small reference data) rather than
/// the per-row `resolve_display_names` used by single-document reads.
pub(crate) async fn hydrate_sync_documents(
    db: &Db,
    documents: Vec<Document>,
) -> AppResult<Vec<Product>> {
    if documents.is_empty() {
        return Ok(Vec::new());
    }

    let categories = repository::category::list_categories_with_subcategories(db).await?;

    let mut category_names: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();
    let mut subcategory_names: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();

    for (category, subcategories) in categories {
        category_names.insert(category.key.clone(), category.name);
        for subcategory in subcategories {
            subcategory_names.insert(subcategory.key, subcategory.name);
        }
    }

    let mut products = Vec::with_capacity(documents.len());
    for document in documents {
        let product = bson::deserialize_from_document::<ProductDocument>(document)?;

        // A key that no longer resolves falls back to displaying the key
        // itself — same rule as `resolve_display_names`, so a stale
        // reference degrades identically on both feeds.
        let category_name = category_names
            .get(&product.category_key)
            .cloned()
            .unwrap_or_else(|| product.category_key.clone());
        let subcategory_name = subcategory_names
            .get(&product.subcategory_key)
            .cloned()
            .unwrap_or_else(|| product.subcategory_key.clone());

        products.push(product.into_product(category_name, subcategory_name));
    }

    super::super::stock_batch::attach_price_tiers(db, &mut products).await?;
    Ok(products)
}

/// Builds the Mongo filter/sort from query params (category, subcategory,
/// free-text search across name/sku/barcode/category/subcategory, and the low-stock flag) and
/// delegates execution + pagination math to `repository::product::list_products_with_display_names`.
/// Joining categories and subcategories happens inside MongoDB via `$lookup` in a single query.
pub async fn list_products(db: &Db, query: ProductListQuery) -> AppResult<ProductListResponse> {
    let mut and_clauses: Vec<Document> = Vec::new();

    if let Some(category_key) = query.category_key.filter(|s| !s.is_empty()) {
        and_clauses.push(doc! { "category_key": category_key });
    }
    if let Some(subcategory_key) = query.subcategory_key.filter(|s| !s.is_empty()) {
        and_clauses.push(doc! { "subcategory_key": subcategory_key });
    }
    if let Some(search) = query.search.filter(|s| !s.is_empty()) {
        let pattern = build_bson_regex(&search);
        let matched_cat_keys =
            repository::category::find_category_keys_by_name_pattern(db, &pattern).await?;
        let matched_subcat_keys =
            repository::subcategory::find_subcategory_keys_by_name_pattern(db, &pattern).await?;

        let mut or_clauses = vec![
            doc! { "name": { "$regex": pattern.clone() } },
            doc! { "sku": { "$regex": pattern.clone() } },
            doc! { "barcode": { "$regex": pattern } },
        ];
        if !matched_cat_keys.is_empty() {
            or_clauses.push(doc! { "category_key": { "$in": matched_cat_keys } });
        }
        if !matched_subcat_keys.is_empty() {
            or_clauses.push(doc! { "subcategory_key": { "$in": matched_subcat_keys } });
        }
        and_clauses.push(doc! { "$or": or_clauses });
    }
    if query.low_stock == Some(true) {
        and_clauses.push(doc! {
            "$expr": { "$lte": ["$stock_quantity", "$min_stock_threshold"] }
        });
    }

    let filter = if and_clauses.is_empty() {
        Document::new()
    } else {
        doc! { "$and": and_clauses }
    };

    let (page, limit, skip) = calculate_pagination(query.page, query.limit, 20, 200);

    let sort = list_sort_for(query.sort_by.as_deref(), query.sort_order.as_deref());

    let (mut items, total) =
        repository::product::list_products_with_display_names(db, filter, sort, skip, limit as i64)
            .await?;
    super::super::stock_batch::attach_price_tiers(db, &mut items).await?;

    let pagination = PaginationMeta {
        page,
        limit,
        total,
        total_pages: total.div_ceil(limit),
    };

    Ok(ProductListResponse { items, pagination })
}

/// Sort document for `GET /products`. With no `sortBy` the list is ordered by
/// name A-Z so it stays put when products are edited or sold (the old default,
/// `updated_at DESC`, made rows jump around). An explicit `sortBy` keeps the
/// historical "desc unless `sortOrder=asc`" rule. Ties always fall back to
/// name then `_id`, so equal values never swap between requests.
pub(crate) fn list_sort_for(sort_by: Option<&str>, sort_order: Option<&str>) -> Document {
    let (field, ascending) = match sort_by {
        None => ("name", sort_order != Some("desc")),
        Some(_) => (sort_field_for(sort_by), sort_order == Some("asc")),
    };
    let mut sort = Document::new();
    sort.insert(field, if ascending { 1 } else { -1 });
    if field != "name" {
        sort.insert("name", 1);
    }
    sort.insert("_id", 1);
    sort
}

/// Resolves display names for a single product's `category_key`/
/// `subcategory_key` for a read-only response — unlike `ensure_valid_category`,
/// this never fails; a key that no longer resolves (e.g. stale data) just
/// falls back to displaying the key itself rather than 500ing a read.
pub(super) async fn resolve_display_names(
    db: &Db,
    category_key: &str,
    subcategory_key: &str,
) -> AppResult<(String, String)> {
    let category_name = repository::category::find_category_by_key(db, category_key)
        .await?
        .map(|document| document.name)
        .unwrap_or_else(|| category_key.to_string());
    let subcategory_name = repository::subcategory::find_subcategory_by_key(db, subcategory_key)
        .await?
        .map(|document| document.name)
        .unwrap_or_else(|| subcategory_key.to_string());

    Ok((category_name, subcategory_name))
}

/// Maps a client-supplied `sortBy` value to the corresponding document field.
/// Whitelisted rather than passed straight through, since sort keys end up
/// directly in a Mongo `sort` document.
pub(crate) fn sort_field_for(sort_by: Option<&str>) -> &'static str {
    match sort_by {
        Some("name") => "name",
        Some("sku") => "sku",
        Some("category") => "category_key",
        Some("subcategory") => "subcategory_key",
        // Computed per row from the in-stock batches (see
        // `repository::product::list_products_with_display_names`).
        Some("sellingPriceCents") => repository::product::MIN_SELLING_PRICE,
        Some("stockQuantity") => "stock_quantity",
        Some("minStockThreshold") => "min_stock_threshold",
        Some("createdAt") => "created_at",
        Some("updatedAt") => "updated_at",
        _ => "updated_at",
    }
}

/// Partial update — every field in `body` is optional, so each one falls
/// back to the existing document's value before the merged result is
/// re-validated (numbers, category) as if it were a fresh `create`.
pub(crate) async fn update_product(
    db: &Db,
    id: ObjectId,
    body: UpdateProductRequest,
    expected_version: Option<i64>,
    device_id: Option<String>,
) -> AppResult<Product> {
    crate::core::logging::domain::tracked("inventory.product_updated", async move {
        let existing = repository::product::find_product_by_id(db, id)
            .await?
            .ok_or_else(|| {
                AppError::not_found_with_code("Product not found", codes::PRODUCT_NOT_FOUND)
            })?;

        if let Some(expected) = expected_version
            && existing.version != expected
        {
            let mut conflicting = Vec::new();
            if let Some(ref name) = body.name
                && name != &existing.name
            {
                conflicting.push("name");
            }
            if let Some(ref cat) = body.category_key
                && cat != &existing.category_key
            {
                conflicting.push("categoryKey");
            }
            if let Some(ref subcat) = body.subcategory_key
                && subcat != &existing.subcategory_key
            {
                conflicting.push("subcategoryKey");
            }
            if let Some(requested) = body.min_stock_threshold
                && requested != existing.min_stock_threshold
            {
                conflicting.push("minStockThreshold");
            }
            if let Some(ref barcode) = body.barcode
                && Some(barcode) != existing.barcode.as_ref()
            {
                conflicting.push("barcode");
            }
            if let Some(price) = body.service_price_cents
                && Some(price) != existing.service_price_cents
            {
                conflicting.push("servicePriceCents");
            }

            let (category_name, subcategory_name) =
                resolve_display_names(db, &existing.category_key, &existing.subcategory_key)
                    .await?;
            let server_doc = super::super::stock_batch::with_price_tiers(
                db,
                existing
                    .clone()
                    .into_product(category_name, subcategory_name),
            )
            .await?;

            return Err(AppError::conflict_with_details(
                codes::VERSION_CONFLICT,
                "This product was changed on another device.",
                serde_json::json!({
                    "expectedVersion": expected,
                    "serverVersion": existing.version,
                    "updatedByDevice": existing.updated_by_device,
                    "server": server_doc,
                    "conflictingFields": conflicting,
                }),
            ));
        }

        if let Some(name) = &body.name
            && name.trim().is_empty()
        {
            return Err(AppError::validation("Product name cannot be empty"));
        }

        // Resolve a barcode edit before `existing` is partially moved below. A
        // value equal to the current one is a no-op (no needless write, no
        // `barcode_source` flip); a new value is validated and checked for a
        // collision against every *other* product.
        let barcode_change: Option<String> = match body.barcode {
            Some(ref candidate) if existing.barcode.as_deref() == Some(candidate.as_str()) => None,
            Some(candidate) => {
                validate_manual_barcode(&candidate)?;
                if repository::product::find_product_by_barcode_excluding(db, &candidate, id)
                    .await?
                    .is_some()
                {
                    return Err(AppError::custom(
                        StatusCode::CONFLICT,
                        codes::BARCODE_ALREADY_EXISTS,
                        format!("A product with barcode '{candidate}' already exists"),
                    ));
                }
                Some(candidate)
            }
            None => None,
        };

        let category_key = body.category_key.unwrap_or(existing.category_key);
        let subcategory_key = body.subcategory_key.unwrap_or(existing.subcategory_key);
        let min_stock_threshold = match body.min_stock_threshold {
            Some(requested) => requested,
            None => existing.min_stock_threshold,
        };

        validate_min_stock_threshold(min_stock_threshold)?;
        let warranty = body.warranty.map(ProductWarranty::validated).transpose()?;
        validate_item_kind(
            existing.is_service,
            body.service_price_cents.or(existing.service_price_cents),
            min_stock_threshold,
            body.is_serialized == Some(true) || existing.is_serialized,
            warranty
                .as_ref()
                .map_or(&existing.warranty, |changed| changed),
        )?;
        let (category_name, subcategory_name) =
            ensure_valid_category(db, &category_key, &subcategory_key).await?;

        let mut set_doc = doc! {
            "category_key": &category_key,
            "subcategory_key": &subcategory_key,
            "min_stock_threshold": min_stock_threshold,
            "updated_at": BsonDateTime::now(),
        };
        if let Some(name) = body.name {
            set_doc.insert("name", name);
        }
        if let Some(is_serialized) = body.is_serialized {
            set_doc.insert("is_serialized", is_serialized);
        }
        if let Some(price) = body.service_price_cents {
            set_doc.insert("service_price_cents", price);
        }
        if let Some(warranty) = warranty {
            set_doc.insert(
                "warranty",
                mongodb::bson::serialize_to_document(&warranty)
                    .expect("a product warranty serializes to BSON"),
            );
        }
        if let Some(barcode) = barcode_change {
            set_doc.insert("barcode", barcode);
            // A staff-entered barcode is always "manual", even if the product
            // previously carried a system-generated one. Serialize through serde
            // so it stays in sync with `BarcodeSource`'s wire form.
            let source = mongodb::bson::serialize_to_bson(&BarcodeSource::Manual)
                .expect("BarcodeSource serializes to a plain string");
            set_doc.insert("barcode_source", source);
        }
        if let Some(device) = device_id {
            set_doc.insert("updated_by_device", device);
        }

        let updated = repository::product::update_product(db, id, set_doc)
            .await?
            .ok_or_else(|| {
                AppError::not_found_with_code("Product not found", codes::PRODUCT_NOT_FOUND)
            })?;

        super::super::stock_batch::with_price_tiers(
            db,
            updated.into_product(category_name, subcategory_name),
        )
        .await
    })
    .await
}

/// Loose validation for a staff-entered manual barcode: numeric digits
/// only, 8-14 characters — spans common real-world formats (EAN-8/UPC-A/
/// EAN-13/GTIN-14) a scanned product might already carry. Deliberately does
/// not require the EAN-13 checksum to be valid — that check only applies to
/// codes this system generates itself (see `barcode::service::ean13`).
pub(super) fn validate_manual_barcode(value: &str) -> AppResult<()> {
    let trimmed = value.trim();
    if trimmed.is_empty()
        || !trimmed.chars().all(|c| c.is_ascii_digit())
        || !(8..=14).contains(&trimmed.len())
    {
        return Err(AppError::validation("Barcode must be 8-14 numeric digits"));
    }
    Ok(())
}

/// A service item has one price and nothing that belongs to counted stock; a stocked product
/// has no price of its own.
fn validate_item_kind(
    is_service: bool,
    service_price_cents: Option<i64>,
    min_stock_threshold: Option<i64>,
    is_serialized: bool,
    warranty: &ProductWarranty,
) -> AppResult<()> {
    if !is_service {
        return match service_price_cents {
            Some(_) => Err(AppError::validation(
                "Only a service item has its own selling price; stock is priced per delivery",
            )),
            None => Ok(()),
        };
    }
    if !service_price_cents.is_some_and(|price| price > 0) {
        return Err(AppError::validation(
            "A service item needs a selling price greater than 0",
        ));
    }
    if min_stock_threshold.is_some() || is_serialized || warranty.is_covered() {
        return Err(AppError::validation(
            "A service item cannot have a low-stock alert, serial numbers or a warranty",
        ));
    }
    Ok(())
}

/// A product may have no alert level; one that has it cannot be negative.
pub(super) fn validate_min_stock_threshold(min_stock_threshold: Option<i64>) -> AppResult<()> {
    if min_stock_threshold.is_some_and(|alert_level| alert_level < 0) {
        return Err(AppError::validation(
            "Minimum stock threshold cannot be negative",
        ));
    }
    Ok(())
}
