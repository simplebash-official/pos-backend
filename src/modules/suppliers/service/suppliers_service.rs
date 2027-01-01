use crate::clients::db::Db;
use crate::core::constants::{codes, prefixes};
use crate::core::error::{AppError, AppResult};
use crate::core::id::generate_id;
use crate::core::utils::parse_object_id;
use crate::core::utils::{build_bson_regex, build_phone_regex, validate_email, validate_phone};
use crate::domain::bulk_delete::BulkDeleteResponse;
use crate::domain::suppliers::{
    ContactPerson, CreateSupplierRequest, Supplier, SupplierCategoriesResponse, SupplierListQuery,
    SupplierStats, SuppliersResponse,
};
use crate::modules::suppliers::model::SupplierDocument;
use crate::modules::suppliers::repository;
use axum::http::StatusCode;
use mongodb::bson::oid::ObjectId;
use mongodb::bson::{DateTime as BsonDateTime, Document, doc};

/// Creates the supplier.
pub async fn create_supplier(db: &Db, body: CreateSupplierRequest) -> AppResult<Supplier> {
    crate::core::logging::domain::tracked("suppliers.created", async move {
        let (contact_persons, contact_person, primary_phone, secondary_phone) =
            resolve_and_validate_contacts(
                body.contact_persons,
                body.contact_person,
                body.primary_phone,
                body.secondary_phone,
            )?;

        validate_required_fields(
            &body.name,
            &contact_person,
            &primary_phone,
            &body.address,
            &body.supplied_categories,
        )?;

        let email = sanitize_string(body.email);
        if let Some(ref e) = email {
            validate_email(e)?;
        }

        let notes = sanitize_string(body.notes);

        let now = BsonDateTime::now();
        let document = SupplierDocument {
            id: None,
            key: generate_id(prefixes::SUPPLIER),
            name: body.name.trim().to_string(),
            contact_person,
            primary_phone,
            secondary_phone,
            contact_persons,
            address: body.address.trim().to_string(),
            supplied_categories: body.supplied_categories,
            email,
            notes,
            version: 1,
            created_at: now,
            updated_at: now,
            deleted_at: None,
            updated_by_device: None,
        };

        let inserted = repository::insert_supplier(db, document).await?;
        Ok(inserted.into_supplier())
    })
    .await
}

/// Refuses to delete (409 `SUPPLIER_HAS_PURCHASES`) while any purchase
/// record still references this supplier by `key` — purchase history is
/// financial/audit data, so it's blocked from ever pointing at nothing
/// (mirrors `inventory::service::category::delete_category`'s
/// `CATEGORY_IN_USE` guard). Once the guard passes, cascades a delete of
/// every `supplier_products` link for this supplier — those are pure
/// linking metadata, not audit history, so no data of lasting value is lost.
pub(crate) async fn delete_supplier(
    db: &Db,
    id: ObjectId,
    expected_version: Option<i64>,
    device_id: Option<String>,
) -> AppResult<Supplier> {
    crate::core::logging::domain::tracked("suppliers.deleted", async move {
        let existing = repository::find_supplier_by_id(db, id)
            .await?
            .ok_or_else(|| {
                AppError::not_found_with_code("Supplier not found", codes::SUPPLIER_NOT_FOUND)
            })?;

        if let Some(expected) = expected_version
            && existing.version != expected
        {
            return Err(AppError::conflict_with_details(
                codes::VERSION_CONFLICT,
                "This supplier was changed on another device.",
                serde_json::json!({
                    "expectedVersion": expected,
                    "serverVersion": existing.version,
                    "updatedByDevice": existing.updated_by_device,
                    "server": existing.into_supplier(),
                    "conflictingFields": Vec::<String>::new(),
                }),
            ));
        }

        let purchase_count =
            crate::modules::purchases::service::purchase::count_purchases_for_supplier(
                db,
                &existing.key,
            )
            .await?;
        if purchase_count > 0 {
            return Err(AppError::custom(
                StatusCode::CONFLICT,
                codes::SUPPLIER_HAS_PURCHASES,
                format!(
                    "{purchase_count} purchase record(s) still reference supplier '{}'",
                    existing.name
                ),
            ));
        }

        crate::modules::supplier_products::service::link::delete_links_for_supplier(
            db,
            &existing.key,
        )
        .await?;

        let deleted = repository::delete_supplier(db, id, device_id)
            .await?
            .ok_or_else(|| {
                AppError::not_found_with_code("Supplier not found", codes::SUPPLIER_NOT_FOUND)
            })?;

        Ok(deleted.into_supplier())
    })
    .await
}

/// Deletes the suppliers that may be deleted and names the others with the reason.
pub(crate) async fn delete_suppliers(
    db: &Db,
    ids: Vec<String>,
    device_id: Option<String>,
) -> AppResult<BulkDeleteResponse> {
    crate::core::logging::domain::tracked("suppliers.bulk_deleted", async move {
        let mut done = BulkDeleteResponse::default();
        for id in ids {
            let outcome = match parse_object_id(&id, "Supplier") {
                Ok(object_id) => delete_supplier(db, object_id, None, device_id.clone()).await,
                Err(unknown) => Err(unknown),
            };
            done.record(id, outcome)?;
        }
        Ok(done)
    })
    .await
}

/// Fetch by id, 404ing with the module-specific `SUPPLIER_NOT_FOUND` code
/// rather than the generic `NOT_FOUND`.
pub(crate) async fn get_supplier(db: &Db, id: ObjectId) -> AppResult<Supplier> {
    let document = repository::find_supplier_by_id(db, id)
        .await?
        .ok_or_else(|| {
            AppError::not_found_with_code("Supplier not found", codes::SUPPLIER_NOT_FOUND)
        })?;

    Ok(document.into_supplier())
}

/// Same as `get_supplier`, looked up by `key` instead of `ObjectId` — the
/// cross-module entry point `supplier_products`/`purchases` call to
/// validate a `supplierKey` and enrich their own responses.
pub(crate) async fn get_supplier_by_key(db: &Db, key: &str) -> AppResult<Supplier> {
    let document = repository::find_supplier_by_key(db, key)
        .await?
        .ok_or_else(|| {
            AppError::not_found_with_code("Supplier not found", codes::SUPPLIER_NOT_FOUND)
        })?;

    Ok(document.into_supplier())
}

/// Every distinct tag currently in use across all suppliers'
/// `suppliedCategories`, sorted for stable output — backs
/// `GET /suppliers/categories`.
pub(crate) async fn get_supplier_categories(db: &Db) -> AppResult<SupplierCategoriesResponse> {
    let mut categories = repository::distinct_supplied_categories(db).await?;
    categories.sort();
    categories.dedup();
    Ok(SupplierCategoriesResponse { categories })
}

/// Computes the KPI cards for the Suppliers screen.
pub async fn get_supplier_stats(db: &Db) -> AppResult<SupplierStats> {
    let (total_suppliers, direct_contacts_count) = repository::count_stats(db).await?;
    let supply_categories_count = repository::distinct_supplied_categories(db).await?.len() as u64;

    Ok(SupplierStats {
        total_suppliers,
        supply_categories_count,
        direct_contacts_count,
    })
}

/// Cross-module batch lookup — `purchases::service::purchase::list_purchases`
/// calls this to enrich a page of purchase history with supplier display
/// data in one query instead of one `get_supplier_by_key` call per row.
pub(crate) async fn get_suppliers_by_keys(db: &Db, keys: &[String]) -> AppResult<Vec<Supplier>> {
    let documents = repository::find_suppliers_by_keys(db, keys).await?;
    Ok(documents
        .into_iter()
        .map(SupplierDocument::into_supplier)
        .collect())
}

/// Converts a page of raw `suppliers` documents — as read by the sync
/// module's cursor scan — into the `Supplier` shape the REST reads return.
/// See `inventory::service::product::hydrate_sync_documents` for why the
/// delta and snapshot feeds must produce identical rows.
pub(crate) fn hydrate_sync_documents(documents: Vec<Document>) -> AppResult<Vec<Supplier>> {
    documents
        .into_iter()
        .map(|document| {
            Ok(bson::deserialize_from_document::<SupplierDocument>(document)?.into_supplier())
        })
        .collect()
}

/// Builds the Mongo filter from query params (free-text search across
/// name/contactPerson/primaryPhone/address, plus a `suppliedCategories`
/// membership filter) — same construction style as
/// `inventory::service::product::list_products`. Not paginated: a shop's
/// supplier list is small enough to return in full.
pub async fn list_suppliers(db: &Db, query: SupplierListQuery) -> AppResult<SuppliersResponse> {
    let mut and_clauses: Vec<Document> = Vec::new();

    if let Some(search) = query.search.filter(|s| !s.is_empty()) {
        let pattern = build_bson_regex(&search);
        let phone = build_phone_regex(&search);
        and_clauses.push(doc! {
            "$or": [
                { "name": { "$regex": pattern.clone() } },
                { "contact_person": { "$regex": pattern.clone() } },
                { "primary_phone": { "$regex": phone.clone() } },
                { "contact_persons.name": { "$regex": pattern.clone() } },
                { "contact_persons.phoneNumbers": { "$regex": phone.clone() } },
                { "contact_persons.phone_numbers": { "$regex": phone } },
                { "address": { "$regex": pattern } },
            ]
        });
    }
    if let Some(category) = query.category.filter(|s| !s.is_empty()) {
        and_clauses.push(doc! { "supplied_categories": category });
    }

    let filter = if and_clauses.is_empty() {
        Document::new()
    } else {
        doc! { "$and": and_clauses }
    };

    let documents = repository::list_suppliers(db, filter).await?;
    let suppliers = documents
        .into_iter()
        .map(SupplierDocument::into_supplier)
        .collect();

    Ok(SuppliersResponse { suppliers })
}

/// Full replace for `PUT /suppliers/{id}` — every field in `body` is
/// authoritative (including the genuinely-optional ones), so an omitted
/// `secondaryPhone`/`email`/`notes` clears that field rather than leaving
/// the previous value in place.
pub(crate) async fn replace_supplier(
    db: &Db,
    id: ObjectId,
    body: CreateSupplierRequest,
    expected_version: Option<i64>,
    device_id: Option<String>,
) -> AppResult<Supplier> {
    crate::core::logging::domain::tracked("suppliers.replaced", async move {
        let existing = repository::find_supplier_by_id(db, id)
            .await?
            .ok_or_else(|| {
                AppError::not_found_with_code("Supplier not found", codes::SUPPLIER_NOT_FOUND)
            })?;

        let (contact_persons, contact_person, primary_phone, secondary_phone) =
            resolve_and_validate_contacts(
                body.contact_persons,
                body.contact_person,
                body.primary_phone,
                body.secondary_phone,
            )?;

        let email = sanitize_string(body.email);
        let notes = sanitize_string(body.notes);

        if let Some(expected) = expected_version
            && existing.version != expected
        {
            let mut conflicting = Vec::new();
            if body.name.trim() != existing.name {
                conflicting.push("name");
            }
            if contact_person != existing.contact_person {
                conflicting.push("contactPerson");
            }
            if primary_phone != existing.primary_phone {
                conflicting.push("primaryPhone");
            }
            if secondary_phone != existing.secondary_phone {
                conflicting.push("secondaryPhone");
            }
            if contact_persons != existing.contact_persons {
                conflicting.push("contactPersons");
            }
            if body.address.trim() != existing.address {
                conflicting.push("address");
            }
            if email != existing.email {
                conflicting.push("email");
            }
            if body.supplied_categories != existing.supplied_categories {
                conflicting.push("suppliedCategories");
            }
            if notes != existing.notes {
                conflicting.push("notes");
            }

            return Err(AppError::conflict_with_details(
                codes::VERSION_CONFLICT,
                "This supplier was changed on another device.",
                serde_json::json!({
                    "expectedVersion": expected,
                    "serverVersion": existing.version,
                    "updatedByDevice": existing.updated_by_device,
                    "server": existing.into_supplier(),
                    "conflictingFields": conflicting,
                }),
            ));
        }

        validate_required_fields(
            &body.name,
            &contact_person,
            &primary_phone,
            &body.address,
            &body.supplied_categories,
        )?;
        if let Some(ref e) = email {
            validate_email(e)?;
        }

        let mut set_doc = doc! {
            "name": body.name.trim(),
            "contact_person": &contact_person,
            "primary_phone": &primary_phone,
            "address": body.address.trim(),
            "supplied_categories": &body.supplied_categories,
            "updated_at": BsonDateTime::now(),
        };
        if let Ok(cp_bson) = mongodb::bson::serialize_to_bson(&contact_persons) {
            set_doc.insert("contact_persons", cp_bson);
        }
        if let Some(ref sp) = secondary_phone {
            set_doc.insert("secondary_phone", sp);
        } else {
            set_doc.insert("secondary_phone", mongodb::bson::Bson::Null);
        }
        if let Some(e) = email {
            set_doc.insert("email", e);
        } else {
            set_doc.insert("email", mongodb::bson::Bson::Null);
        }
        if let Some(n) = notes {
            set_doc.insert("notes", n);
        } else {
            set_doc.insert("notes", mongodb::bson::Bson::Null);
        }
        if let Some(device) = device_id {
            set_doc.insert("updated_by_device", device);
        }

        let updated = repository::update_supplier(db, id, set_doc)
            .await?
            .ok_or_else(|| {
                AppError::not_found_with_code("Supplier not found", codes::SUPPLIER_NOT_FOUND)
            })?;

        Ok(updated.into_supplier())
    })
    .await
}

pub(super) fn resolve_and_validate_contacts(
    contact_persons: Option<Vec<ContactPerson>>,
    legacy_contact: Option<String>,
    legacy_primary: Option<String>,
    legacy_secondary: Option<String>,
) -> AppResult<(Vec<ContactPerson>, String, String, Option<String>)> {
    let resolved = if let Some(cps) = contact_persons {
        cps
    } else if let (Some(cp), Some(pp)) = (legacy_contact, legacy_primary) {
        if cp.trim().is_empty() || pp.trim().is_empty() {
            return Err(AppError::validation(
                "Contact person and primary phone are required",
            ));
        }
        let mut phones = vec![pp.trim().to_string()];
        if let Some(sec) = legacy_secondary.and_then(|s| sanitize_string(Some(s))) {
            phones.push(sec);
        }
        vec![ContactPerson {
            name: cp.trim().to_string(),
            phone_numbers: phones,
        }]
    } else {
        return Err(AppError::validation(
            "At least one contact person is required",
        ));
    };

    validate_contact_persons(&resolved)?;

    let primary_cp = &resolved[0];
    let contact_person = primary_cp.name.trim().to_string();
    let primary_phone = primary_cp.phone_numbers[0].trim().to_string();
    let secondary_phone = primary_cp
        .phone_numbers
        .get(1)
        .map(|p| p.trim().to_string());

    Ok((resolved, contact_person, primary_phone, secondary_phone))
}

pub(super) fn sanitize_string(value: Option<String>) -> Option<String> {
    value
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Invariants for contact persons: at least one contact person is required,
/// each person must have a non-empty name, between 1 and 2 telephone numbers (maximum 2),
/// and all telephone numbers must contain valid phone characters.
pub(super) fn validate_contact_persons(contact_persons: &[ContactPerson]) -> AppResult<()> {
    if contact_persons.is_empty() {
        return Err(AppError::validation(
            "At least one contact person is required",
        ));
    }
    for (idx, cp) in contact_persons.iter().enumerate() {
        let num = idx + 1;
        if cp.name.trim().is_empty() {
            return Err(AppError::validation(format!(
                "Contact person {num} name is required"
            )));
        }
        if cp.phone_numbers.is_empty() {
            return Err(AppError::validation(format!(
                "Contact person '{}' must have at least one phone number",
                cp.name.trim()
            )));
        }
        if cp.phone_numbers.len() > 2 {
            return Err(AppError::validation(format!(
                "Contact person '{}' can have at most 2 phone numbers",
                cp.name.trim()
            )));
        }
        for (p_idx, phone) in cp.phone_numbers.iter().enumerate() {
            let label = if p_idx == 0 {
                format!("Phone number for {}", cp.name.trim())
            } else {
                format!("Secondary phone for {}", cp.name.trim())
            };
            validate_phone(&label, phone)?;
        }
    }
    Ok(())
}

/// Name/contact-person/phone/address/category invariants shared by create,
/// full replace, and (on the merged result) partial update — kept separate
/// from `validate_email` since the latter only applies to a field that's
/// genuinely optional on the entity, not one that's always present.
pub(super) fn validate_required_fields(
    name: &str,
    contact_person: &str,
    primary_phone: &str,
    address: &str,
    supplied_categories: &[String],
) -> AppResult<()> {
    if name.trim().chars().count() < 2 {
        return Err(AppError::validation(
            "Supplier name must be at least 2 characters",
        ));
    }
    if contact_person.trim().is_empty() {
        return Err(AppError::validation("Contact person is required"));
    }
    if primary_phone.trim().is_empty() {
        return Err(AppError::validation("Primary phone is required"));
    }
    validate_phone("Primary phone", primary_phone)?;
    if address.trim().is_empty() {
        return Err(AppError::validation("Address is required"));
    }
    if supplied_categories.is_empty() {
        return Err(AppError::validation(
            "At least one supplied category is required",
        ));
    }
    Ok(())
}
