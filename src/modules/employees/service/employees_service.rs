use crate::clients::db::Db;
use crate::core::constants::{codes, prefixes};
use crate::core::error::{AppError, AppResult};
use crate::core::id::generate_id;
use crate::core::utils::{build_bson_regex, money};
use crate::core::utils::{parse_object_id, validate_phone};
use crate::domain::bulk_delete::BulkDeleteResponse;
use crate::domain::employees::{
    CreateEmployeeRequest, CreateOwnerProfileRequest, Employee, EmployeeListQuery, EmployeeRole,
    EmployeeStatus, EmployeesResponse, SplitType, UpdateEmployeeRequest,
};
use crate::domain::users::Role;
use crate::modules::balances;
use crate::modules::employees::model::EmployeeDocument;
use crate::modules::employees::repository;
use crate::modules::users;
use mongodb::bson::oid::ObjectId;
use mongodb::bson::{DateTime as BsonDateTime, Document, doc};

/// Creates the employee.
pub async fn create_employee(db: &Db, body: CreateEmployeeRequest) -> AppResult<Employee> {
    crate::core::logging::domain::tracked("employees.created", async move {
        validate_required_fields(&body.name, &body.phone, body.default_split_value)?;

        let now = BsonDateTime::now();
        let document = EmployeeDocument {
            id: None,
            key: generate_id(prefixes::EMPLOYEE),
            name: body.name,
            phone: body.phone,
            nic_or_id: body.nic_or_id,
            role: body.role,
            default_split_type: body.default_split_type,
            default_split_value: body.default_split_value,
            status: body.status.unwrap_or(EmployeeStatus::Active),
            notes: body.notes,
            version: 1,
            created_at: now,
            updated_at: now,
            deleted_at: None,
            updated_by_device: None,
        };

        let inserted = repository::insert_employee(db, document).await?;
        Ok(inserted.into_employee(None))
    })
    .await
}

/// Gives the shop's Admin their own employee profile (role Owner) so they can be chosen as the
/// person who does a repair or print job, and links it to their login.
///
/// There is one Admin per shop, so no user id is needed. 409 `OWNER_PROFILE_EXISTS` when the
/// Admin already has a profile. The profile schema requires a default split, so one is stored
/// (percentage, 0), but it is never read: an owner's jobs carry no commission
/// (`resolve_assignment` refuses one). If linking fails after the profile was made, the profile
/// stays unlinked and the next attempt makes a new one.
pub(crate) async fn create_owner_profile(
    db: &Db,
    body: CreateOwnerProfileRequest,
) -> AppResult<Employee> {
    crate::core::logging::domain::tracked("employees.owner_profile_created", async move {
        let admin = users::service::find_admin_document(db)
            .await?
            .ok_or_else(|| AppError::internal("the shop has no Admin account"))?;
        if admin.employee_key.is_some() {
            return Err(AppError::conflict(
                codes::OWNER_PROFILE_EXISTS,
                "You already have an employee profile.",
            ));
        }
        let admin_id = admin
            .id
            .ok_or_else(|| AppError::internal("the Admin document has no id"))?;

        let created = create_employee(
            db,
            CreateEmployeeRequest {
                name: admin.name,
                phone: body.phone,
                nic_or_id: None,
                role: EmployeeRole::Owner,
                default_split_type: SplitType::Percentage,
                default_split_value: 0.0,
                status: None,
                notes: None,
            },
        )
        .await?;
        users::service::link_employee(db, admin_id, &created.key).await?;
        get_employee_by_key(db, &created.key).await
    })
    .await
}

/// Who a repair or print job is assigned to, as the job stores it.
#[derive(Debug, Clone)]
pub(crate) struct ResolvedAssignee {
    /// The employee's name, taken from their profile (never a client-sent copy).
    pub(crate) name: String,
    /// Owners take no commission, so their jobs carry no split.
    pub(crate) is_owner: bool,
}

/// The technician and split of a job: as the job stores them, or as an update sends them.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Assignment<'a> {
    /// The assigned employee's key.
    pub(crate) employee_key: Option<&'a str>,
    /// `percentage` or `fixed`.
    pub(crate) split_type: Option<&'a str>,
    /// The rate or the amount in cents, as `split_type` says.
    pub(crate) split_value: Option<f64>,
}

/// Whether an update only repeats what a job already stores about an employee whose profile has
/// since been deleted. There is nobody to look up then, so the caller leaves the stored
/// assignment as it is; otherwise such a job could never be saved again. An update that sends
/// anything different (another person, another split) is not a repeat and must go through
/// `resolve_assignment`.
pub(crate) async fn repeats_deleted_assignment(
    db: &Db,
    stored: Assignment<'_>,
    sent: Assignment<'_>,
) -> AppResult<bool> {
    let Some(stored_key) = stored.employee_key else {
        return Ok(false);
    };
    let repeats = sent.employee_key.is_none_or(|key| key == stored_key)
        && sent
            .split_type
            .is_none_or(|split| stored.split_type == Some(split))
        && sent
            .split_value
            .is_none_or(|value| stored.split_value == Some(value));
    if !repeats {
        return Ok(false);
    }
    Ok(repository::find_employee_by_key(db, stored_key)
        .await?
        .is_none())
}

/// Looks the employee up by key (404 `EMPLOYEE_NOT_FOUND`) and refuses a commission split for
/// an owner (422 `OWNER_HAS_NO_COMMISSION`). Called by repairs and print jobs on every create and
/// update that names an employee or a split.
pub(crate) async fn resolve_assignment(
    db: &Db,
    employee_key: &str,
    split_type: Option<&str>,
    split_value: Option<f64>,
) -> AppResult<ResolvedAssignee> {
    let employee = get_employee_by_key(db, employee_key).await?;
    let is_owner = employee.role == EmployeeRole::Owner;
    if is_owner && (split_type.is_some() || split_value.is_some()) {
        return Err(AppError::unprocessable_entity(
            codes::OWNER_HAS_NO_COMMISSION,
            "The owner does not take a commission.",
        ));
    }
    Ok(ResolvedAssignee {
        name: employee.name,
        is_owner,
    })
}

/// Soft-deletes an employee. A Manager or Staff login linked to the profile refuses it (409
/// `EMPLOYEE_HAS_LOGIN`): that login must be removed first. The owner's own profile is linked to
/// the Admin login, which cannot be removed, so only the Admin may delete it (403
/// `ADMIN_REQUIRED` for anyone else) and the link is cleared in the same transaction. An advance
/// still owed refuses it too (409 `EMPLOYEE_OWES_ADVANCE`): the debt is listed under the employee.
pub(crate) async fn delete_employee(
    db: &Db,
    id: ObjectId,
    caller_role: Option<Role>,
    device_id: Option<String>,
) -> AppResult<Employee> {
    crate::core::logging::domain::tracked("employees.deleted", async move {
        let existing = repository::find_employee_by_id(db, id)
            .await?
            .ok_or_else(|| {
                AppError::not_found_with_code("Employee not found", codes::EMPLOYEE_NOT_FOUND)
            })?;

        let login = users::service::find_user_summary_by_employee_key(db, &existing.key).await?;
        let unlinks_admin = match login {
            None => false,
            Some(login) if login.role == Role::Admin => {
                if caller_role != Some(Role::Admin) {
                    return Err(AppError::forbidden_with_code(
                        "Only the owner can delete the owner's profile.",
                        codes::ADMIN_REQUIRED,
                    ));
                }
                true
            }
            Some(_) => {
                return Err(AppError::conflict(
                    codes::EMPLOYEE_HAS_LOGIN,
                    "This employee still has a login account. Remove their login first.",
                ));
            }
        };

        let advance = balances::service::get_staff_advance(db, &existing.key).await?;
        if advance.summary.outstanding_cents > 0 {
            return Err(AppError::conflict(
                codes::EMPLOYEE_OWES_ADVANCE,
                format!(
                    "This employee still owes {} of an advance. Record it as taken back first.",
                    money(advance.summary.outstanding_cents)
                ),
            ));
        }

        // One transaction: an Admin left pointing at a deleted profile could never make a new one.
        let mut tx = db.begin().await?;
        if unlinks_admin {
            users::service::unlink_admin_employee(&mut tx, &existing.key).await?;
        }
        let deleted = repository::delete_employee(&mut tx, id, device_id)
            .await?
            .ok_or_else(|| {
                AppError::not_found_with_code("Employee not found", codes::EMPLOYEE_NOT_FOUND)
            })?;
        tx.commit().await?;

        Ok(deleted.into_employee(None))
    })
    .await
}

/// Deletes the employees that may be deleted and names the others with the reason.
pub(crate) async fn delete_employees(
    db: &Db,
    ids: Vec<String>,
    caller_role: Option<Role>,
    device_id: Option<String>,
) -> AppResult<BulkDeleteResponse> {
    crate::core::logging::domain::tracked("employees.bulk_deleted", async move {
        let mut done = BulkDeleteResponse::default();
        for id in ids {
            let outcome = match parse_object_id(&id, "Employee") {
                Ok(object_id) => {
                    delete_employee(db, object_id, caller_role, device_id.clone()).await
                }
                Err(unknown) => Err(unknown),
            };
            done.record(id, outcome)?;
        }
        Ok(done)
    })
    .await
}

/// Fetch by id, 404ing with the module-specific `EMPLOYEE_NOT_FOUND` code
/// rather than the generic `NOT_FOUND`.
pub(crate) async fn get_employee(db: &Db, id: ObjectId) -> AppResult<Employee> {
    let document = repository::find_employee_by_id(db, id)
        .await?
        .ok_or_else(|| {
            AppError::not_found_with_code("Employee not found", codes::EMPLOYEE_NOT_FOUND)
        })?;
    let login = users::service::find_user_summary_by_employee_key(db, &document.key).await?;

    Ok(document.into_employee(login))
}

/// Same as `get_employee`, looked up by `key` instead of `ObjectId` — the
/// cross-module entry point `repairs`/`print_jobs` call to resolve an
/// `assignedEmployeeId` and derive its display name server-side.
pub(crate) async fn get_employee_by_key(db: &Db, key: &str) -> AppResult<Employee> {
    let document = repository::find_employee_by_key(db, key)
        .await?
        .ok_or_else(|| {
            AppError::not_found_with_code("Employee not found", codes::EMPLOYEE_NOT_FOUND)
        })?;
    let login = users::service::find_user_summary_by_employee_key(db, &document.key).await?;

    Ok(document.into_employee(login))
}

/// Cross-module batch lookup — `reports::repository::commissions`' aggregation
/// calls this to resolve display name/role for a page of commission entries
/// keyed by `assignedEmployeeId`, in one query instead of one lookup per row
/// (the "reach another module through its service, never $lookup across a
/// module boundary" pattern `purchases`/`supplier_products` already use).
pub(crate) async fn get_employees_by_keys(db: &Db, keys: &[String]) -> AppResult<Vec<Employee>> {
    let documents = repository::find_employees_by_keys(db, keys).await?;
    let doc_keys: Vec<String> = documents.iter().map(|d| d.key.clone()).collect();
    let mut logins = users::service::find_user_summaries_by_employee_keys(db, &doc_keys).await?;

    Ok(documents
        .into_iter()
        .map(|document| {
            let login = logins.remove(&document.key);
            document.into_employee(login)
        })
        .collect())
}

/// Converts a page of raw `employees` documents — as read by the sync
/// module's cursor scan — into the `Employee` shape the REST reads return.
/// Unlike every other module's `hydrate_sync_documents`, this one is `async`
/// and takes `db`: the `login` field needs the same cross-module lookup a
/// REST read performs, which a pure deserialize-and-convert can't do. See
/// `suppliers::service::hydrate_sync_documents` for why the delta and
/// snapshot feeds must otherwise produce identical rows.
pub(crate) async fn hydrate_sync_documents(
    db: &Db,
    documents: Vec<Document>,
) -> AppResult<Vec<Employee>> {
    let docs: Vec<EmployeeDocument> = documents
        .into_iter()
        .map(|document| {
            Ok(bson::deserialize_from_document::<EmployeeDocument>(
                document,
            )?)
        })
        .collect::<AppResult<Vec<_>>>()?;

    let keys: Vec<String> = docs.iter().map(|d| d.key.clone()).collect();
    let mut logins = users::service::find_user_summaries_by_employee_keys(db, &keys).await?;

    Ok(docs
        .into_iter()
        .map(|document| {
            let login = logins.remove(&document.key);
            document.into_employee(login)
        })
        .collect())
}

/// Builds the Mongo filter from query params (free-text search across
/// name/phone/nicOrId, plus exact role/status filters) — same construction
/// style as `suppliers::service::list_suppliers`. Not paginated: a shop's
/// staff roster is small enough to return in full.
pub async fn list_employees(db: &Db, query: EmployeeListQuery) -> AppResult<EmployeesResponse> {
    let mut and_clauses: Vec<Document> = Vec::new();

    if let Some(search) = query.search.filter(|s| !s.is_empty()) {
        let pattern = build_bson_regex(&search);
        and_clauses.push(doc! {
            "$or": [
                { "name": { "$regex": pattern.clone() } },
                { "phone": { "$regex": pattern.clone() } },
                { "nic_or_id": { "$regex": pattern } },
            ]
        });
    }
    if let Some(role) = query.role {
        and_clauses.push(doc! { "role": role.as_str() });
    }
    if let Some(status) = query.status {
        and_clauses.push(doc! { "status": status.as_str() });
    }

    let filter = if and_clauses.is_empty() {
        Document::new()
    } else {
        doc! { "$and": and_clauses }
    };

    let documents = repository::list_employees(db, filter).await?;
    let keys: Vec<String> = documents.iter().map(|d| d.key.clone()).collect();
    let mut logins = users::service::find_user_summaries_by_employee_keys(db, &keys).await?;

    let employees = documents
        .into_iter()
        .map(|document| {
            let login = logins.remove(&document.key);
            document.into_employee(login)
        })
        .collect();

    Ok(EmployeesResponse { employees })
}

/// Cross-module entry point `users::service` calls after linking/unlinking
/// an `employeeKey` on a login (create, update, or delete) — see
/// `repository::touch_employee_by_key` for why this is necessary at all.
/// Silently does nothing if `key` no longer resolves to a live employee
/// (e.g. the employee was deleted between the two operations); that's not
/// this caller's problem to raise.
pub(crate) async fn touch_by_key(db: &Db, key: &str) -> AppResult<()> {
    repository::touch_employee_by_key(db, key).await
}

/// Partial update for `PATCH /employees/{id}` — every field in `body` is
/// optional; required fields (name/phone/defaultSplitValue) fall back to the
/// existing document's value before re-validation, while genuinely-optional
/// fields (nicOrId/notes) are only touched when explicitly provided (same
/// convention as `suppliers::service::update_supplier`).
pub(crate) async fn update_employee(
    db: &Db,
    id: ObjectId,
    body: UpdateEmployeeRequest,
    expected_version: Option<i64>,
    device_id: Option<String>,
) -> AppResult<Employee> {
    crate::core::logging::domain::tracked("employees.updated", async move {
        let existing = repository::find_employee_by_id(db, id)
            .await?
            .ok_or_else(|| {
                AppError::not_found_with_code("Employee not found", codes::EMPLOYEE_NOT_FOUND)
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
            if let Some(ref phone) = body.phone
                && phone != &existing.phone
            {
                conflicting.push("phone");
            }
            if let Some(ref split_value) = body.default_split_value
                && *split_value != existing.default_split_value
            {
                conflicting.push("defaultSplitValue");
            }

            let login =
                users::service::find_user_summary_by_employee_key(db, &existing.key).await?;
            return Err(AppError::conflict_with_details(
                codes::VERSION_CONFLICT,
                "This employee was changed on another device.",
                serde_json::json!({
                    "expectedVersion": expected,
                    "serverVersion": existing.version,
                    "updatedByDevice": existing.updated_by_device,
                    "server": existing.into_employee(login),
                    "conflictingFields": conflicting,
                }),
            ));
        }

        let name = body.name.unwrap_or(existing.name);
        let phone = body.phone.unwrap_or(existing.phone);
        let default_split_value = body
            .default_split_value
            .unwrap_or(existing.default_split_value);

        validate_required_fields(&name, &phone, default_split_value)?;

        let mut set_doc = doc! {
            "name": &name,
            "phone": &phone,
            "default_split_value": default_split_value,
            "updated_at": BsonDateTime::now(),
        };
        if let Some(nic_or_id) = body.nic_or_id {
            set_doc.insert("nic_or_id", nic_or_id);
        }
        if let Some(role) = body.role {
            set_doc.insert("role", role.as_str());
        }
        if let Some(split_type) = body.default_split_type {
            set_doc.insert("default_split_type", split_type.as_str());
        }
        if let Some(status) = body.status {
            set_doc.insert("status", status.as_str());
        }
        if let Some(notes) = body.notes {
            set_doc.insert("notes", notes);
        }
        if let Some(device) = device_id {
            set_doc.insert("updated_by_device", device);
        }

        let updated = repository::update_employee(db, id, set_doc)
            .await?
            .ok_or_else(|| {
                AppError::not_found_with_code("Employee not found", codes::EMPLOYEE_NOT_FOUND)
            })?;
        let login = users::service::find_user_summary_by_employee_key(db, &updated.key).await?;

        Ok(updated.into_employee(login))
    })
    .await
}

/// Name/phone/commission-split invariants shared by create and update.
pub(super) fn validate_required_fields(
    name: &str,
    phone: &str,
    default_split_value: f64,
) -> AppResult<()> {
    if name.trim().chars().count() < 2 {
        return Err(AppError::validation(
            "Employee name must be at least 2 characters",
        ));
    }
    if phone.trim().is_empty() {
        return Err(AppError::validation("Phone is required"));
    }
    validate_phone("Phone", phone)?;
    if default_split_value < 0.0 {
        return Err(AppError::validation(
            "Default commission split value cannot be negative",
        ));
    }
    Ok(())
}
