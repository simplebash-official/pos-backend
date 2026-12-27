use crate::clients::db::Db;
use crate::core::constants::{codes, prefixes};
use crate::core::error::{AppError, AppResult};
use crate::core::logging::domain::tracked;
use crate::core::utils::validate_phone;
use crate::domain::cash_categories::{
    CreatePayeeRequest, Payee, PayeeListQuery, PayeeType, UpdatePayeeRequest, normalize_name,
    payee_key,
};
use crate::domain::employees::{EmployeeListQuery, EmployeeStatus};
use crate::domain::sessions::CashMovementType;
use crate::domain::suppliers::SupplierListQuery;
use crate::modules::payees::model::PayeeDocument;
use crate::modules::payees::repository;
use crate::modules::{employees, sessions, suppliers};
use mongodb::bson::DateTime as BsonDateTime;

const NAME_MIN: usize = 2;

const NAME_MAX: usize = 60;

pub(super) fn clean_name(raw: &str) -> AppResult<String> {
    let name = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let len = name.chars().count();
    if !(NAME_MIN..=NAME_MAX).contains(&len) {
        return Err(AppError::validation(format!(
            "A name needs {NAME_MIN} to {NAME_MAX} letters."
        )));
    }
    Ok(name)
}

/// A phone as typed, trimmed; blank means none.
pub(super) fn clean_phone(raw: Option<&str>) -> AppResult<Option<String>> {
    let Some(phone) = raw.map(str::trim).filter(|phone| !phone.is_empty()) else {
        return Ok(None);
    };
    validate_phone("Phone", phone)?;
    Ok(Some(phone.to_string()))
}

/// Adds a landlord, utility company or other payee on purpose (a manager's job).
pub async fn create_payee(db: &Db, body: CreatePayeeRequest) -> AppResult<Payee> {
    tracked("payees.created", async move {
        if !matches!(body.payee_type, PayeeType::Vendor | PayeeType::Other) {
            return Err(AppError::validation(
                "Suppliers and staff are added on their own pages.",
            ));
        }
        let name = clean_name(&body.name)?;
        let phone = clean_phone(body.phone.as_deref())?;
        let document = new_document(body.payee_type, name, phone);
        if let Some(existing) = repository::list_all(db)
            .await?
            .iter()
            .find(|p| p.payee_type == document.payee_type && p.normalized_name == document.normalized_name)
        {
            return Err(if existing.active {
                AppError::conflict(codes::PAYEE_NAME_TAKEN, "Someone with this name is already in the list.")
            } else {
                AppError::conflict(
                    codes::PAYEE_HIDDEN,
                    "Someone with this name exists but is hidden. Show them again instead of adding them.",
                )
            });
        }
        // The key is derived from the name at creation and never changes, so a renamed payee
        // still owns its old key.
        if repository::find_by_key(db, &document.key).await?.is_some() {
            return Err(AppError::conflict(
                codes::PAYEE_NAME_TAKEN,
                "This name was used by someone who has since been renamed. Please choose a different name.",
            ));
        }
        let inserted = repository::insert(db, document).await?;
        Ok(Payee {
            key: inserted.key,
            payee_type: inserted.payee_type,
            name: inserted.name,
            phone: inserted.phone,
            usage_count: 0,
            active: inserted.active,
        })
    })
    .await
}

/// A name typed once while paying a small expense: found if already saved, else saved for next time.
pub(crate) async fn ensure_other_payee(db: &Db, raw_name: &str) -> AppResult<PayeeDocument> {
    let name = clean_name(raw_name)?;
    let document = new_document(PayeeType::Other, name, None);
    if let Some(existing) = repository::find_by_key(db, &document.key).await? {
        return Ok(existing);
    }
    repository::insert(db, document).await
}

/// The shared directory, frequent payees first. Suppliers and active staff are read live from
/// their own modules, so a renamed supplier or a new hire shows here at once.
pub async fn list_payees(db: &Db, query: PayeeListQuery) -> AppResult<Vec<Payee>> {
    let wanted = query
        .payee_type
        .as_deref()
        .map(|t| PayeeType::parse(t).ok_or_else(|| AppError::validation("Unknown payee type.")))
        .transpose()?;
    let include_hidden = query.include_hidden.unwrap_or(false);
    let search = query
        .search
        .as_deref()
        .map(normalize_name)
        .filter(|s| !s.is_empty());
    let usage: std::collections::HashMap<String, i64> =
        sessions::service::movement_counts_by_payee(db)
            .await?
            .into_iter()
            .collect();
    let used = |key: &str| usage.get(key).copied().unwrap_or(0);

    let mut out: Vec<Payee> = Vec::new();
    if wanted.is_none_or(|t| t == PayeeType::Supplier) {
        for s in suppliers::service::list_suppliers(db, SupplierListQuery::default())
            .await?
            .suppliers
        {
            out.push(Payee {
                usage_count: used(&s.key),
                key: s.key,
                payee_type: PayeeType::Supplier,
                name: s.name,
                phone: Some(s.primary_phone),
                active: true,
            });
        }
    }
    if wanted.is_none_or(|t| t == PayeeType::Staff) {
        let staff = employees::service::list_employees(
            db,
            EmployeeListQuery {
                status: Some(EmployeeStatus::Active),
                ..Default::default()
            },
        )
        .await?
        .employees;
        for e in staff {
            out.push(Payee {
                usage_count: used(&e.key),
                key: e.key,
                payee_type: PayeeType::Staff,
                name: e.name,
                phone: Some(e.phone),
                active: true,
            });
        }
    }
    for p in repository::list_all(db).await? {
        if wanted.is_none_or(|t| t == p.payee_type) && (include_hidden || p.active) {
            out.push(Payee {
                usage_count: used(&p.key),
                key: p.key,
                payee_type: p.payee_type,
                name: p.name,
                phone: p.phone,
                active: p.active,
            });
        }
    }
    if let Some(q) = &search {
        out.retain(|p| {
            normalize_name(&p.name).contains(q.as_str())
                || p.phone
                    .as_deref()
                    .is_some_and(|ph| normalize_name(ph).contains(q.as_str()))
        });
    }
    out.sort_by(|a, b| b.usage_count.cmp(&a.usage_count).then(a.name.cmp(&b.name)));
    Ok(out)
}

pub(super) fn new_document(
    payee_type: PayeeType,
    name: String,
    phone: Option<String>,
) -> PayeeDocument {
    let now = BsonDateTime::now();
    PayeeDocument {
        id: None,
        key: payee_key(payee_type, &name),
        payee_type,
        normalized_name: normalize_name(&name),
        name,
        phone,
        active: true,
        version: 1,
        created_at: now,
        updated_at: now,
        updated_by_device: None,
    }
}

/// Looks a payee key up: `sup_…` in suppliers, `emp_…` in staff, `pye_…` in stored payees.
pub(crate) async fn resolve_payee(db: &Db, key: &str) -> AppResult<ResolvedPayee> {
    let not_found = || AppError::not_found_with_code("Payee not found.", codes::PAYEE_NOT_FOUND);
    if key.starts_with(&format!("{}_", prefixes::SUPPLIER)) {
        let supplier = suppliers::service::get_supplier_by_key(db, key).await?;
        return Ok(ResolvedPayee {
            payee_type: PayeeType::Supplier,
            name: supplier.name,
        });
    }
    if key.starts_with(&format!("{}_", prefixes::EMPLOYEE)) {
        let employee = employees::service::get_employee_by_key(db, key).await?;
        return Ok(ResolvedPayee {
            payee_type: PayeeType::Staff,
            name: employee.name,
        });
    }
    if key.starts_with(&format!("{}_", prefixes::PAYEE)) {
        let payee = repository::find_by_key(db, key)
            .await?
            .ok_or_else(not_found)?;
        if !payee.active {
            return Err(AppError::conflict(
                codes::PAYEE_HIDDEN,
                "This payee is hidden. Show it again in Settings before using it.",
            ));
        }
        return Ok(ResolvedPayee {
            payee_type: payee.payee_type,
            name: payee.name,
        });
    }
    Err(not_found())
}

/// Who a payee key refers to, resolved from the module that owns it.
#[derive(Debug)]
pub(crate) struct ResolvedPayee {
    pub payee_type: PayeeType,
    pub name: String,
}

/// Who a payment is recorded as going to; both are absent when nobody was named.
#[derive(Debug, Default)]
pub(crate) struct PaidTo {
    pub key: Option<String>,
    pub name: Option<String>,
}

/// The kind of payee a payment must name, and what to say when it does not. `None` when the
/// payment may go to anyone, or to nobody.
fn required_payee(movement_type: CashMovementType) -> Option<(PayeeType, &'static str)> {
    match movement_type {
        CashMovementType::StaffPayment => Some((PayeeType::Staff, "Please pick the staff member.")),
        CashMovementType::SupplierPayment => {
            Some((PayeeType::Supplier, "Please pick the supplier."))
        }
        CashMovementType::RentAndBills => {
            Some((PayeeType::Vendor, "Please pick who is being paid."))
        }
        CashMovementType::AddCash
        | CashMovementType::PettyExpense
        | CashMovementType::ShopSupplies
        | CashMovementType::OwnerWithdrawal
        | CashMovementType::CashDrop
        | CashMovementType::NoSale => None,
    }
}

/// Who a payment of this kind goes to, the same whether the drawer or an account pays. Staff,
/// supplier, and rent and bill payments must pick a saved payee of that kind. Any other kind also
/// takes a typed name, which is saved so it is offered next time; the name of who took an owner's
/// withdrawal is only kept on the payment.
pub(crate) async fn paid_to(
    db: &Db,
    movement_type: CashMovementType,
    key: Option<&str>,
    typed_name: Option<String>,
) -> AppResult<PaidTo> {
    let required = required_payee(movement_type);
    if let Some(key) = key {
        let resolved = resolve_payee(db, key).await?;
        if required.is_some_and(|(payee_type, _)| payee_type != resolved.payee_type) {
            return Err(AppError::validation(
                "This person cannot be paid for this kind of payment.",
            ));
        }
        return Ok(PaidTo {
            key: Some(key.to_string()),
            name: Some(resolved.name),
        });
    }
    if let Some((_, ask)) = required {
        return Err(AppError::validation(ask));
    }
    let Some(name) = typed_name else {
        return Ok(PaidTo::default());
    };
    if movement_type == CashMovementType::OwnerWithdrawal {
        return Ok(PaidTo {
            key: None,
            name: Some(name),
        });
    }
    let saved = ensure_other_payee(db, &name).await?;
    Ok(PaidTo {
        key: Some(saved.key),
        name: Some(saved.name),
    })
}

async fn require_payee(db: &Db, key: &str) -> AppResult<PayeeDocument> {
    repository::find_by_key(db, key)
        .await?
        .ok_or_else(|| AppError::not_found_with_code("Payee not found.", codes::PAYEE_NOT_FOUND))
}

/// Renames, edits the phone of, or hides/shows a landlord, company or saved name. Suppliers and
/// staff are changed on their own pages, so only stored payees (`pye_…`) are found here.
pub async fn update_payee(db: &Db, key: &str, body: UpdatePayeeRequest) -> AppResult<Payee> {
    tracked("payees.updated", async move {
        if key.starts_with(&format!("{}_", prefixes::SUPPLIER))
            || key.starts_with(&format!("{}_", prefixes::EMPLOYEE))
        {
            return Err(AppError::validation(
                "Suppliers and staff are changed on their own pages.",
            ));
        }
        let mut doc = require_payee(db, key).await?;

        if let Some(raw) = &body.name {
            let name = clean_name(raw)?;
            let normalized = normalize_name(&name);
            if repository::list_all(db).await?.iter().any(|p| {
                p.key != doc.key
                    && p.payee_type == doc.payee_type
                    && p.normalized_name == normalized
            }) {
                return Err(AppError::conflict(
                    codes::PAYEE_NAME_TAKEN,
                    "Someone with this name is already in the list.",
                ));
            }
            doc.name = name;
            doc.normalized_name = normalized;
        }
        if let Some(raw) = &body.phone {
            doc.phone = clean_phone(Some(raw))?;
        }
        if let Some(active) = body.active {
            doc.active = active;
        }

        doc.version += 1;
        doc.updated_at = BsonDateTime::now();
        repository::save(db, &doc).await?;
        let usage = sessions::service::movement_counts_by_payee(db)
            .await?
            .into_iter()
            .find(|(k, _)| *k == doc.key)
            .map_or(0, |(_, n)| n);
        Ok(Payee {
            key: doc.key,
            payee_type: doc.payee_type,
            name: doc.name,
            phone: doc.phone,
            usage_count: usage,
            active: doc.active,
        })
    })
    .await
}
