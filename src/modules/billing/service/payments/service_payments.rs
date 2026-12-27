use crate::clients::db::Db;
use crate::clients::uow::{Tx, retry_conflicts};
use crate::core::constants::{codes, prefixes};
use crate::core::error::{AppError, AppResult};
use crate::core::id::generate_id;
use crate::domain::billing::{InvoiceStatus, MONEY_METHODS, PaymentRecord, RecordPaymentRequest};
use crate::modules::billing::model::PaymentDocument;
use crate::modules::billing::repository;
use crate::modules::sessions::model::SessionLedger;
use crate::modules::sessions::service::till::{self, Till};
use mongodb::bson::{DateTime as BsonDateTime, Document, doc};

/// Payments are append-only, same posture as invoices — see
/// `service::hydrate_sync_documents`'s doc comment.
pub(crate) fn hydrate_sync_documents(documents: Vec<Document>) -> AppResult<Vec<PaymentRecord>> {
    documents
        .into_iter()
        .map(|document| {
            Ok(bson::deserialize_from_document::<PaymentDocument>(document)?.into_payment_record())
        })
        .collect()
}

/// Lists the payments.
pub async fn list_payments(db: &Db, invoice_key: &str) -> AppResult<Vec<PaymentRecord>> {
    // 404s if the invoice itself doesn't exist, so a typo'd key is
    // distinguishable from a real invoice with no payments yet — same
    // convention as `inventory::service::stock::product_movements`.
    repository::find_invoice_by_key(db, invoice_key)
        .await?
        .ok_or_else(|| {
            AppError::not_found_with_code("Invoice not found", codes::INVOICE_NOT_FOUND)
        })?;

    let documents = repository::list_payments_for_invoice(db, invoice_key).await?;
    Ok(documents
        .into_iter()
        .map(|d| d.into_payment_record())
        .collect())
}

/// Refuses a payment method that is not real money changing hands.
pub(crate) fn check_money_method(method: &str) -> AppResult<()> {
    if MONEY_METHODS.contains(&method) {
        return Ok(());
    }
    Err(AppError::validation(format!(
        "Invalid payment method '{method}'. Must be one of: {}",
        MONEY_METHODS.join(", ")
    )))
}

/// The bill was written to by someone else between reading it and saving this change to it.
pub(crate) fn invoice_changed() -> AppError {
    AppError::conflict(
        codes::VERSION_CONFLICT,
        "This bill was changed by someone else just now. Please try again.",
    )
}

/// Writes one payment row and books it on the shift and the drawer. The only way a payment is
/// written, so the three never disagree.
pub(crate) async fn save_payment(
    tx: &mut Tx,
    till: Option<&Till>,
    document: PaymentDocument,
) -> AppResult<PaymentDocument> {
    if let Some(till) = till {
        let mut ledger = SessionLedger::default();
        ledger.record_payment(
            document.amount_cents,
            &document.payment_method,
            document.notes.as_deref(),
        );
        till.book(tx, &ledger).await?;
    }
    repository::insert_payment(tx, document).await
}

/// The till that hands back or takes back these payments: none when there is nothing to move, so
/// undoing a bill nobody paid does not depend on a shift.
pub(crate) async fn till_to_reverse(
    db: &Db,
    payments: &[PaymentDocument],
    user_id: &str,
) -> AppResult<Option<Till>> {
    if payments.is_empty() {
        return Ok(None);
    }
    let moves_cash = payments.iter().any(|p| p.payment_method == "cash");
    till::open_till(db, None, user_id, moves_cash).await
}

/// The row that takes back a payment, on the shift `till` belongs to. Its key comes from the payment,
/// so two devices that both void a bill while offline take the money back once.
pub(crate) fn reversal_of(
    original: &PaymentDocument,
    till: Option<&Till>,
    notes: String,
    user_id: &str,
    user_name: &str,
) -> PaymentDocument {
    let now = BsonDateTime::now();
    PaymentDocument {
        id: None,
        key: format!("{}_rev", original.key),
        invoice_key: original.invoice_key.clone(),
        amount_cents: -original.amount_cents,
        payment_method: original.payment_method.clone(),
        notes: Some(notes),
        session_key: till.map(|till| till.session_key.clone()),
        recorded_by_user_id: user_id.to_string(),
        recorded_by_name_snapshot: user_name.to_string(),
        recorded_at: now,
        version: 1,
        created_at: now,
        updated_at: now,
        advance_key: None,
    }
}

/// Records the payment.
pub async fn record_payment(
    db: &Db,
    invoice_key: &str,
    body: RecordPaymentRequest,
    recorded_by_user_id: String,
    recorded_by_name: String,
) -> AppResult<PaymentRecord> {
    crate::core::logging::domain::tracked("billing.payment_recorded", async move {
        if body.amount_cents <= 0 {
            return Err(AppError::validation("Payment amount must be positive"));
        }
        // An advance is applied to a bill only by the sale that names it; a later payment is
        // real money handed over now.
        check_money_method(&body.payment_method)?;

        let invoice = repository::find_invoice_by_key(db, invoice_key)
            .await?
            .ok_or_else(|| {
                AppError::not_found_with_code("Invoice not found", codes::INVOICE_NOT_FOUND)
            })?;

        if invoice.status == InvoiceStatus::Voided {
            return Err(AppError::conflict(
                codes::INVOICE_ALREADY_VOIDED,
                "Cannot record a payment against a voided invoice",
            ));
        }

        let existing_payments = repository::list_payments_for_invoice(db, invoice_key).await?;
        let already_paid: i64 = existing_payments.iter().map(|p| p.amount_cents).sum();
        // A payment is only taken against what is owed (total less paid less returned).
        let (_, outstanding) = crate::core::calculations::invoice_paid_and_balance(
            true,
            invoice.total_cents,
            already_paid,
            invoice.refunded_cents,
        );
        if body.amount_cents > outstanding {
            return Err(AppError::conflict_with_details(
                codes::PAYMENT_EXCEEDS_BALANCE,
                format!(
                    "This payment ({} cents) exceeds the outstanding balance ({} cents)",
                    body.amount_cents, outstanding
                ),
                serde_json::json!({ "outstandingCents": outstanding }),
            ));
        }

        let till = till::open_till(
            db,
            body.session_key.as_deref(),
            &recorded_by_user_id,
            body.payment_method == "cash",
        )
        .await?;

        let now = BsonDateTime::now();
        let payment_document = PaymentDocument {
            id: None,
            key: generate_id(prefixes::PAYMENT),
            invoice_key: Some(invoice_key.to_string()),
            amount_cents: body.amount_cents,
            payment_method: body.payment_method,
            notes: body.notes,
            session_key: till.as_ref().map(|till| till.session_key.clone()),
            recorded_by_user_id,
            recorded_by_name_snapshot: recorded_by_name,
            recorded_at: now,
            version: 1,
            created_at: now,
            updated_at: now,
            advance_key: None,
        };
        let new_status = InvoiceStatus::from_progress(
            invoice.total_cents,
            already_paid + body.amount_cents,
            invoice.refunded_cents,
        );

        let inserted = retry_conflicts(|| async {
let mut tx = db.begin().await?;
        // The balance above was read at this version: a bill paid, returned or voided since then
        // is not paid a second time.
        repository::update_invoice_status(
            &mut tx,
            invoice.id.expect("persisted invoice document must have an _id"),
            invoice.version,
            doc! { "status": new_status.as_str(), "updated_at": now },
        )
        .await?
        .ok_or_else(invoice_changed)?;
        let inserted = save_payment(&mut tx, till.as_ref(), payment_document.clone()).await?;
tx.commit().await?;
Ok(inserted)
})
.await?;

        if let Some(customer_key) = &invoice.customer_key
            && let Err(err) = crate::modules::customers::service::apply_financial_delta(
                db,
                customer_key,
                0,
                -inserted.amount_cents,
            )
            .await
        {
            tracing::error!(invoice_key, customer_key, error = %err, "payment recorded but customer balance update failed");
        }

        Ok(inserted.into_payment_record())

    })

    .await
}

/// What customers paid and were refunded by method from `since` (`YYYY-MM-DD`) on, as `(method, received, refunded)`.
pub(crate) async fn totals_by_method_since(
    db: &Db,
    since: &str,
) -> AppResult<Vec<(String, i64, i64)>> {
    repository::payment_totals_by_method(db, since).await
}

/// What bills took of each advance (payment rows on invoices that are not voided).
pub(crate) async fn applied_by_advance(
    db: &Db,
    advance_keys: &[String],
) -> AppResult<std::collections::HashMap<String, i64>> {
    repository::applied_by_advance(db, advance_keys).await
}

/// The payments through which bills took money from one advance, oldest first (rows on voided
/// invoices are left out).
pub(crate) async fn payments_applying_advance(
    db: &Db,
    advance_key: &str,
) -> AppResult<Vec<PaymentRecord>> {
    Ok(repository::payments_applying_advance(db, advance_key)
        .await?
        .into_iter()
        .map(|d| d.into_payment_record())
        .collect())
}
