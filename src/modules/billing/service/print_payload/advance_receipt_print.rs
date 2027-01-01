//! The payload of the "Advance Receipt" template: the slip a customer gets for money paid before
//! a bill exists, with what has happened to it since. Only builds data; reading the advance and
//! rendering are the callers' job.

use crate::core::utils::shop_local;
use crate::domain::advances::{AdvanceDetail, AdvanceMethod, AdvanceSettlement, SettlementKind};
use crate::domain::job_receipts::JobReceiptPaper;
use crate::domain::settings::ShopProfileResponse;
use pos_calc_core::phone::format_phone;
use serde_json::{Value, json};

fn method_label(method: AdvanceMethod) -> &'static str {
    match method {
        AdvanceMethod::Cash => "Cash",
        AdvanceMethod::Card => "Card",
        AdvanceMethod::Online => "Online",
    }
}

fn kind_label(kind: SettlementKind) -> &'static str {
    match kind {
        SettlementKind::Refunded => "Refunded",
        SettlementKind::Forfeited => "Kept by the shop",
        SettlementKind::Reversed => "Cancelled (entered by mistake)",
    }
}

fn settlement_row(settlement: &AdvanceSettlement) -> Value {
    let at = shop_local(settlement.recorded_at);
    json!({
        "kindLabel": kind_label(settlement.kind),
        "date": at.format("%d %b %Y").to_string(),
        "time": at.format("%H:%M").to_string(),
        "amountCents": settlement.amount_cents,
        "reason": settlement.reason,
    })
}

/// Builds `data` for the "Advance Receipt" template. Times are the shop's own; the amounts are
/// the advance as it stands now, so a refund or a bill that used it prints a different slip.
#[must_use]
pub(crate) fn build_advance_receipt_data(
    detail: &AdvanceDetail,
    shop: &ShopProfileResponse,
    paper: JobReceiptPaper,
) -> Value {
    let advance = &detail.advance;
    let received = shop_local(advance.received_at);
    let (job_ticket, job_kind) = match &advance.job {
        Some(job) => (job.ticket_number.as_str(), job.kind.as_str()),
        None => ("", ""),
    };
    let settlements: Vec<Value> = detail.settlements.iter().map(settlement_row).collect();
    json!({
        "paper": paper.as_str(),
        "logoUrl": shop.logo_base64,
        "advanceNumber": advance.advance_number,
        "receivedOn": received.format("%d %b %Y").to_string(),
        "receivedAt": received.format("%H:%M").to_string(),
        "customerName": advance.customer_name_snapshot,
        "jobTicketNumber": job_ticket,
        "jobKind": job_kind,
        "methodLabel": method_label(advance.payment_method),
        "reference": advance.reference.clone().unwrap_or_default(),
        "note": advance.note.clone().unwrap_or_default(),
        "receivedByName": advance.received_by_name_snapshot,
        "amountCents": advance.amount_cents,
        "usedCents": advance.applied_cents,
        "refundedCents": advance.refunded_cents,
        "forfeitedCents": advance.forfeited_cents,
        "heldCents": advance.remaining_cents.max(0),
        "settlements": settlements,
        "shopTradingName": shop.trading_name,
        "shopLegalName": shop.legal_name,
        "shopAddressLines": shop.address_lines,
        "shopPrimaryPhone": format_phone(&shop.primary_phone),
        "shopSecondaryPhone": format_phone(&shop.secondary_phone),
        "shopEmail": shop.email,
        "shopWebsite": shop.website,
    })
}

#[cfg(test)]
mod tests {
    use super::super::schema_drift_tests::load_schemas_of_kind;
    use super::*;
    use crate::domain::advances::{Advance, AdvanceJob, AdvanceJobKind, AdvanceStatus};
    use chrono::{TimeZone, Utc};

    fn shop() -> ShopProfileResponse {
        serde_json::from_value(json!({
            "id": "1", "version": 1, "legalName": "TechFix (Pvt) Ltd", "tradingName": "TechFix",
            "addressLines": ["123 Galle Road"], "primaryPhone": "011 234 5678",
            "secondaryPhone": "", "email": "", "website": "", "businessRegNo": "",
            "logoBase64": "", "bankName": "", "bankBranch": "", "accountName": "",
            "accountNumber": "", "defaultWarrantyText": "", "defaultFooterText": "",
            "receiptFooterText": "", "jobReceiptTermsText": "", "uncollectedAfterDays": null,
            "dailySalesGoalCents": null, "allowSharedUserSessions": false,
            "allowStaffMultiDeviceSessions": false, "printOutstandingBills": false
        }))
        .expect("shop profile fixture deserializes")
    }

    fn detail(with_job: bool) -> AdvanceDetail {
        let at = Utc.with_ymd_and_hms(2026, 12, 1, 4, 30, 0).unwrap();
        let advance = Advance {
            id: "1".into(),
            key: "adv_1".into(),
            advance_number: "ADV-000007".into(),
            customer_key: "cus_1".into(),
            customer_name_snapshot: "Nimal Perera".into(),
            job: with_job.then(|| AdvanceJob {
                kind: AdvanceJobKind::Repair,
                key: "rep_1".into(),
                ticket_number: "REP-000123".into(),
            }),
            amount_cents: 500_000,
            payment_method: AdvanceMethod::Online,
            card_last4: None,
            reference: Some("TRF-9".into()),
            note: None,
            session_key: None,
            received_by_name_snapshot: "Kasun".into(),
            received_at: at,
            applied_cents: 0,
            refunded_cents: 100_000,
            forfeited_cents: 0,
            reversed_cents: 0,
            remaining_cents: 400_000,
            status: AdvanceStatus::PartlyUsed,
            version: 1,
            created_at: at,
        };
        let settlement = AdvanceSettlement {
            id: "2".into(),
            key: "ads_1".into(),
            advance_key: "adv_1".into(),
            kind: SettlementKind::Refunded,
            amount_cents: 100_000,
            payment_method: Some(AdvanceMethod::Online),
            reference: None,
            reason: "Reduced the work".into(),
            session_key: None,
            recorded_by_name_snapshot: "Kasun".into(),
            approved_by_name_snapshot: None,
            recorded_at: at,
        };
        AdvanceDetail {
            advance,
            settlements: vec![settlement],
            applications: Vec::new(),
        }
    }

    #[test]
    fn the_receipt_prints_shop_time_and_what_is_still_held() {
        let data = build_advance_receipt_data(&detail(true), &shop(), JobReceiptPaper::A5);
        assert_eq!(data["receivedOn"], "01 Dec 2026");
        assert_eq!(data["receivedAt"], "10:00");
        assert_eq!(data["heldCents"], 400_000);
        assert_eq!(data["jobTicketNumber"], "REP-000123");
        assert_eq!(data["settlements"][0]["kindLabel"], "Refunded");
    }

    #[test]
    fn the_receipt_prints_spaced_phone_numbers() {
        let mut shop = shop();
        shop.primary_phone = "0112345678".to_string();
        shop.secondary_phone = "0763500804".to_string();
        let data = build_advance_receipt_data(&detail(true), &shop, JobReceiptPaper::A5);
        assert_eq!(data["shopPrimaryPhone"], "011 234 5678");
        assert_eq!(data["shopSecondaryPhone"], "076 350 0804");
    }

    #[test]
    fn the_payload_fits_every_published_advance_receipt_design() {
        for with_job in [true, false] {
            for paper in [
                JobReceiptPaper::A5,
                JobReceiptPaper::Thermal58,
                JobReceiptPaper::Thermal80,
            ] {
                let data = build_advance_receipt_data(&detail(with_job), &shop(), paper);
                for (title, schema) in load_schemas_of_kind("advance-receipt") {
                    let validator = jsonschema::validator_for(&schema).expect("schema compiles");
                    let violations: Vec<String> = validator
                        .iter_errors(&data)
                        .map(|e| e.to_string())
                        .collect();
                    assert!(violations.is_empty(), "{title}: {violations:?}");
                }
            }
        }
    }
}
