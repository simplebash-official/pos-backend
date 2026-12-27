use super::inventory_import_result::InventoryImportResult;
use crate::clients::db::Db;
use crate::core::error::AppResult;
use crate::domain::imports::{ImportOptions, ImportRowError};
use crate::domain::inventory::{
    BatchSource, CategoryInfo, CreateCategoryRequest, CreateProductRequest, StockMovementType,
};
use crate::modules::inventory::service;
use mongodb::bson::DateTime as BsonDateTime;
use mongodb::bson::oid::ObjectId;
use serde_json::Value;
use std::collections::HashSet;

fn get_first_string(row: &Value, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(val) = row.get(*key) {
            match val {
                Value::String(s) => {
                    let trimmed = s.trim();
                    if !trimmed.is_empty() {
                        return Some(trimmed.to_string());
                    }
                }
                Value::Number(n) => {
                    return Some(n.to_string());
                }
                _ => {}
            }
        }
    }
    None
}

fn get_money_cents(
    row: &Value,
    cents_keys: &[&str],
    currency_keys: &[&str],
) -> Result<Option<i64>, String> {
    for key in cents_keys {
        if let Some(n) = row.get(*key).and_then(|val| val.as_i64()) {
            return Ok(Some(n));
        }
    }

    for key in currency_keys {
        if let Some(val) = row.get(*key) {
            match val {
                Value::Number(n) => {
                    if let Some(f) = n.as_f64() {
                        let cents = (f * 100.0).round() as i64;
                        return Ok(Some(cents));
                    }
                }
                Value::String(s) => {
                    let cleaned: String = s
                        .chars()
                        .filter(|c| c.is_ascii_digit() || *c == '.')
                        .collect();
                    if !cleaned.is_empty() {
                        match cleaned.parse::<f64>() {
                            Ok(f) => {
                                let cents = (f * 100.0).round() as i64;
                                return Ok(Some(cents));
                            }
                            Err(_) => return Err(format!("Invalid price format '{s}'")),
                        }
                    }
                }
                _ => {}
            }
        }
    }

    Ok(None)
}

fn get_i64(row: &Value, keys: &[&str], default: i64) -> Result<i64, String> {
    Ok(find_i64(row, keys)?.unwrap_or(default))
}

/// The first of `keys` that holds a number, or `None` when every one is absent or blank.
fn find_i64(row: &Value, keys: &[&str]) -> Result<Option<i64>, String> {
    for key in keys {
        if let Some(val) = row.get(*key) {
            match val {
                Value::Number(n) => {
                    if let Some(i) = n.as_i64() {
                        return Ok(Some(i));
                    }
                    if let Some(f) = n.as_f64() {
                        return Ok(Some(f.round() as i64));
                    }
                }
                Value::String(s) => {
                    let trimmed = s.trim();
                    if !trimmed.is_empty() {
                        match trimmed.parse::<i64>() {
                            Ok(i) => return Ok(Some(i)),
                            Err(_) => {
                                return Err(format!(
                                    "Expected an integer for '{key}', found '{s}'"
                                ));
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
    Ok(None)
}

fn get_bool(row: &Value, keys: &[&str], default: bool) -> bool {
    for key in keys {
        if let Some(val) = row.get(*key) {
            match val {
                Value::Bool(b) => return *b,
                Value::String(s) => {
                    let lower = s.trim().to_lowercase();
                    if lower == "true" || lower == "yes" || lower == "1" {
                        return true;
                    }
                    if lower == "false" || lower == "no" || lower == "0" {
                        return false;
                    }
                }
                Value::Number(n) => {
                    if let Some(i) = n.as_i64() {
                        return i != 0;
                    }
                }
                _ => {}
            }
        }
    }
    default
}

pub(crate) async fn process_inventory_import(
    db: &Db,
    rows: &[Value],
    options: &ImportOptions,
    file_name: &str,
    batch_key: &str,
) -> AppResult<InventoryImportResult> {
    let mut categories_cache: Vec<CategoryInfo> =
        service::category::list_categories(db).await?.categories;
    let mut seen_barcodes: HashSet<String> = HashSet::new();

    let mut successful_count: u64 = 0;
    let mut failed_count: u64 = 0;
    let mut errors: Vec<ImportRowError> = Vec::new();

    for (idx, row) in rows.iter().enumerate() {
        let row_number = (idx + 1) as u64;

        // 1. Name
        let name = match get_first_string(
            row,
            &[
                "name",
                "productName",
                "product_name",
                "itemName",
                "item_name",
                "title",
            ],
        ) {
            Some(n) if !n.is_empty() => n,
            _ => {
                errors.push(ImportRowError {
                    row_number,
                    field: Some("name".to_string()),
                    message: "Product name is required and cannot be blank".to_string(),
                    raw_value: None,
                });
                failed_count += 1;
                continue;
            }
        };

        // 2. Category & Subcategory Resolution
        let cat_input = match get_first_string(
            row,
            &[
                "category",
                "categoryName",
                "category_name",
                "categoryKey",
                "category_key",
            ],
        ) {
            Some(c) if !c.is_empty() => c,
            _ => {
                errors.push(ImportRowError {
                    row_number,
                    field: Some("category".to_string()),
                    message: "Category is required".to_string(),
                    raw_value: None,
                });
                failed_count += 1;
                continue;
            }
        };

        let subcat_input = match get_first_string(
            row,
            &[
                "subcategory",
                "subCategory",
                "sub_category",
                "subcategoryName",
                "subcategory_name",
                "subcategoryKey",
                "subcategory_key",
            ],
        ) {
            Some(sc) if !sc.is_empty() => sc,
            _ => {
                errors.push(ImportRowError {
                    row_number,
                    field: Some("subcategory".to_string()),
                    message: "Subcategory is required".to_string(),
                    raw_value: None,
                });
                failed_count += 1;
                continue;
            }
        };

        // Match category
        let mut matched_cat = categories_cache
            .iter()
            .find(|cat| cat.key == cat_input || cat.name.eq_ignore_ascii_case(&cat_input))
            .cloned();

        if matched_cat.is_none() && options.auto_create_categories {
            let create_cat_req = CreateCategoryRequest {
                name: cat_input.clone(),
                icon: "package".to_string(),
                color: "blue".to_string(),
                warranty_template: None,
                subcategories: vec![subcat_input.clone()],
            };
            match service::category::create_category(db, create_cat_req).await {
                Ok(created_cat) => {
                    categories_cache.push(created_cat.clone());
                    matched_cat = Some(created_cat);
                }
                Err(e) => {
                    errors.push(ImportRowError {
                        row_number,
                        field: Some("category".to_string()),
                        message: format!("Failed to create category '{cat_input}': {e}"),
                        raw_value: Some(cat_input),
                    });
                    failed_count += 1;
                    continue;
                }
            }
        }

        let cat_info = match matched_cat {
            Some(c) => c,
            None => {
                errors.push(ImportRowError {
                    row_number,
                    field: Some("category".to_string()),
                    message: format!("Category '{cat_input}' does not exist in the catalog"),
                    raw_value: Some(cat_input),
                });
                failed_count += 1;
                continue;
            }
        };

        // Match subcategory
        let mut matched_subcat = cat_info
            .subcategories
            .iter()
            .find(|sc| sc.key == subcat_input || sc.name.eq_ignore_ascii_case(&subcat_input))
            .cloned();

        if matched_subcat.is_none() && options.auto_create_categories {
            match service::category::add_subcategory(db, cat_info.key.clone(), subcat_input.clone())
                .await
            {
                Ok(updated_cat) => {
                    let created_subcat = updated_cat
                        .subcategories
                        .iter()
                        .find(|sc| sc.name.eq_ignore_ascii_case(&subcat_input))
                        .cloned();
                    if let Some(pos) = categories_cache
                        .iter_mut()
                        .position(|c| c.key == cat_info.key)
                    {
                        categories_cache[pos] = updated_cat;
                    }
                    matched_subcat = created_subcat;
                }
                Err(e) => {
                    errors.push(ImportRowError {
                        row_number,
                        field: Some("subcategory".to_string()),
                        message: format!("Failed to create subcategory '{subcat_input}': {e}"),
                        raw_value: Some(subcat_input),
                    });
                    failed_count += 1;
                    continue;
                }
            }
        }

        let subcat_info = match matched_subcat {
            Some(sc) => sc,
            None => {
                errors.push(ImportRowError {
                    row_number,
                    field: Some("subcategory".to_string()),
                    message: format!(
                        "Subcategory '{subcat_input}' does not exist under category '{}'",
                        cat_info.name
                    ),
                    raw_value: Some(subcat_input),
                });
                failed_count += 1;
                continue;
            }
        };

        // 3. Selling Price
        let selling_price_cents = match get_money_cents(
            row,
            &["sellingPriceCents", "selling_price_cents"],
            &[
                "sellingPrice",
                "selling_price",
                "price",
                "retailPrice",
                "retail_price",
            ],
        ) {
            Ok(Some(cents)) if cents >= 0 => cents,
            Ok(Some(cents)) => {
                errors.push(ImportRowError {
                    row_number,
                    field: Some("sellingPrice".to_string()),
                    message: "Selling price cannot be negative".to_string(),
                    raw_value: Some(cents.to_string()),
                });
                failed_count += 1;
                continue;
            }
            Ok(None) => {
                errors.push(ImportRowError {
                    row_number,
                    field: Some("sellingPrice".to_string()),
                    message: "Selling price is required".to_string(),
                    raw_value: None,
                });
                failed_count += 1;
                continue;
            }
            Err(msg) => {
                errors.push(ImportRowError {
                    row_number,
                    field: Some("sellingPrice".to_string()),
                    message: msg,
                    raw_value: None,
                });
                failed_count += 1;
                continue;
            }
        };

        // 4. Cost Price
        let cost_price_cents = match get_money_cents(
            row,
            &["costPriceCents", "cost_price_cents"],
            &[
                "costPrice",
                "cost_price",
                "cost",
                "wholesalePrice",
                "wholesale_price",
                "buyPrice",
                "buy_price",
            ],
        ) {
            Ok(Some(cents)) if cents >= 0 => cents,
            Ok(Some(cents)) => {
                errors.push(ImportRowError {
                    row_number,
                    field: Some("costPrice".to_string()),
                    message: "Cost price cannot be negative".to_string(),
                    raw_value: Some(cents.to_string()),
                });
                failed_count += 1;
                continue;
            }
            Ok(None) => -1,
            Err(msg) => {
                errors.push(ImportRowError {
                    row_number,
                    field: Some("costPrice".to_string()),
                    message: msg,
                    raw_value: None,
                });
                failed_count += 1;
                continue;
            }
        };

        // 5. Stock Quantity & Threshold
        let stock_quantity = match get_i64(
            row,
            &[
                "stockQuantity",
                "stock_quantity",
                "stock",
                "quantity",
                "qty",
                "initialStock",
                "initial_stock",
            ],
            0,
        ) {
            Ok(qty) if qty >= 0 => qty,
            Ok(qty) => {
                errors.push(ImportRowError {
                    row_number,
                    field: Some("stockQuantity".to_string()),
                    message: "Stock quantity cannot be negative".to_string(),
                    raw_value: Some(qty.to_string()),
                });
                failed_count += 1;
                continue;
            }
            Err(msg) => {
                errors.push(ImportRowError {
                    row_number,
                    field: Some("stockQuantity".to_string()),
                    message: msg,
                    raw_value: None,
                });
                failed_count += 1;
                continue;
            }
        };

        // Units on hand come in as a stock batch, which needs its real cost —
        // a missing cost would read as free stock in every profit figure.
        if stock_quantity > 0 && cost_price_cents < 0 {
            errors.push(ImportRowError {
                row_number,
                field: Some("costPrice".to_string()),
                message: "Cost price is required for a row with stock".to_string(),
                raw_value: None,
            });
            failed_count += 1;
            continue;
        }

        let min_stock_threshold = match find_i64(
            row,
            &[
                "minStockThreshold",
                "min_stock_threshold",
                "minStock",
                "min_stock",
                "alertThreshold",
                "alert_threshold",
            ],
        ) {
            Ok(None) => None,
            Ok(Some(th)) if th >= 0 => Some(th),
            Ok(Some(th)) => {
                errors.push(ImportRowError {
                    row_number,
                    field: Some("minStockThreshold".to_string()),
                    message: "Minimum stock threshold cannot be negative".to_string(),
                    raw_value: Some(th.to_string()),
                });
                failed_count += 1;
                continue;
            }
            Err(msg) => {
                errors.push(ImportRowError {
                    row_number,
                    field: Some("minStockThreshold".to_string()),
                    message: msg,
                    raw_value: None,
                });
                failed_count += 1;
                continue;
            }
        };

        // 6. Barcode
        let raw_barcode = get_first_string(
            row,
            &["barcode", "barcodeNumber", "barcode_number", "ean", "upc"],
        );
        let (barcode_to_use, auto_gen_barcode) = match raw_barcode {
            Some(bc) => {
                let trimmed = bc.trim();
                if trimmed.is_empty() {
                    (None, options.auto_generate_barcodes)
                } else if let Err(refusal) = service::product::validate_manual_barcode(trimmed) {
                    errors.push(ImportRowError {
                        row_number,
                        field: Some("barcode".to_string()),
                        message: refusal.to_string(),
                        raw_value: Some(trimmed.to_string()),
                    });
                    failed_count += 1;
                    continue;
                } else if !seen_barcodes.insert(trimmed.to_string()) {
                    errors.push(ImportRowError {
                        row_number,
                        field: Some("barcode".to_string()),
                        message: format!(
                            "Duplicate barcode '{trimmed}' appears multiple times in file"
                        ),
                        raw_value: Some(trimmed.to_string()),
                    });
                    failed_count += 1;
                    continue;
                } else {
                    // Check against DB via service::product::get_product_by_barcode
                    match service::product::get_product_by_barcode(db, trimmed).await {
                        Ok(_) => {
                            errors.push(ImportRowError {
                                row_number,
                                field: Some("barcode".to_string()),
                                message: format!(
                                    "A product with barcode '{trimmed}' already exists in the catalog"
                                ),
                                raw_value: Some(trimmed.to_string()),
                            });
                            failed_count += 1;
                            continue;
                        }
                        Err(crate::core::error::AppError::NotFound { .. }) => {
                            (Some(trimmed.to_string()), false)
                        }
                        Err(e) => {
                            errors.push(ImportRowError {
                                row_number,
                                field: Some("barcode".to_string()),
                                message: format!("Database lookup failed for barcode: {e}"),
                                raw_value: Some(trimmed.to_string()),
                            });
                            failed_count += 1;
                            continue;
                        }
                    }
                }
            }
            None => (None, options.auto_generate_barcodes),
        };

        // 7. Optional serial & warranty
        let is_serialized = get_bool(
            row,
            &[
                "isSerialized",
                "is_serialized",
                "serialized",
                "trackSerials",
                "track_serials",
            ],
            false,
        );
        if is_serialized && stock_quantity > 0 {
            errors.push(ImportRowError {
                row_number,
                field: Some("stockQuantity".to_string()),
                message: "An item with serial numbers is imported without stock; receive its \
                          units with their serial numbers"
                    .to_string(),
                raw_value: Some(stock_quantity.to_string()),
            });
            failed_count += 1;
            continue;
        }
        let warranty_cell = get_first_string(row, &["warranty"]);
        let warranty = match super::import_warranty::parse_row_warranty(
            warranty_cell.as_deref(),
            get_first_string(row, &["warrantyType", "warranty_type"]).as_deref(),
            get_first_string(row, &["warrantyTerms", "warranty_terms"]).as_deref(),
        ) {
            Ok(warranty) => warranty,
            Err(message) => {
                errors.push(ImportRowError {
                    row_number,
                    field: Some("warranty".to_string()),
                    message,
                    raw_value: warranty_cell,
                });
                failed_count += 1;
                continue;
            }
        };

        // The product is created empty; the row's units then come in as an
        // `import` batch at the row's cost and selling price.
        let create_req = CreateProductRequest {
            barcode: barcode_to_use,
            auto_generate_barcode: auto_gen_barcode,
            name,
            category_key: cat_info.key.clone(),
            subcategory_key: subcat_info.key.clone(),
            opening_stock: None,
            min_stock_threshold,
            suppliers: Vec::new(),
            is_serialized,
            warranty,
            is_service: false,
            service_price_cents: None,
        };

        match service::product::create_product(db, create_req, None).await {
            Ok(product) => {
                if stock_quantity > 0 {
                    let product_id = ObjectId::parse_str(&product.id)
                        .expect("Product.id returned from create_product is a valid ObjectId hex");
                    if let Err(e) = service::stock_batch::create_batch(
                        db,
                        service::stock_batch::NewBatch {
                            product_id,
                            product_key: product.key.clone(),
                            source: BatchSource::Import,
                            purchase_key: None,
                            supplier_key: None,
                            quantity: stock_quantity,
                            unit_cost_cents: cost_price_cents,
                            selling_price_cents,
                            received_at: BsonDateTime::now(),
                            movement_type: StockMovementType::OpeningBalance,
                            reference_id: Some(batch_key.to_string()),
                            note: Some(format!("Initial batch import from {file_name}")),
                            serial_numbers: Vec::new(),
                        },
                    )
                    .await
                    {
                        errors.push(ImportRowError {
                            row_number,
                            field: Some("stockQuantity".to_string()),
                            message: format!("Product created but its stock was not: {e}"),
                            raw_value: None,
                        });
                        failed_count += 1;
                        continue;
                    }
                }
                successful_count += 1;
            }
            Err(e) => {
                errors.push(ImportRowError {
                    row_number,
                    field: None,
                    message: e.to_string(),
                    raw_value: None,
                });
                failed_count += 1;
            }
        }
    }

    Ok(InventoryImportResult {
        successful_count,
        failed_count,
        errors,
    })
}
