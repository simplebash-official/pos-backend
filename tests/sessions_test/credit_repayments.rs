//! Paying off a credit bill is money coming in, not a second sale: a shift's sales count the
//! bill once, when it is made, while the drawer still receives the cash.

use serde_json::{Value, json};
use simplebash_pos_backend::core::constants::roles;
use simplebash_pos_backend::domain::users::Role;

use crate::common;
use crate::common::TestApp;
use crate::helpers::{mint_token_for, send_authed_with_device};

const MACHINE: &str = "term_repay";

async fn call(app: &TestApp, token: &str, method: &str, uri: &str, body: Option<Value>) -> Value {
    let (status, answer) =
        send_authed_with_device(&app.router, method, uri, body, token, Some(MACHINE)).await;
    assert!(status.is_success(), "{method} {uri}: {status} {answer}");
    answer["data"].clone()
}

fn key(data: &Value) -> String {
    data["key"].as_str().expect("there is a key").to_string()
}

async fn open_shift(app: &TestApp, token: &str) -> String {
    let body = json!({ "terminalId": MACHINE, "openingFloatCents": 1_000_000 });
    key(&call(app, token, "POST", "/api/sessions/open", Some(body)).await)
}

/// Sells one ad-hoc item and returns the invoice key.
async fn sell(app: &TestApp, token: &str, cents: i64, customer: Option<&str>) -> String {
    let is_credit = customer.is_some();
    let mut body = json!({
        "staff": { "cashierName": "Cashier" },
        "items": [{
            "sourceType": "retail", "name": "Cable", "unitPriceCents": cents,
            "quantity": 1, "discountCents": 0
        }],
        "payment": {
            "paymentMethod": if is_credit { "credit" } else { "cash" },
            "advances": [], "isCredit": is_credit,
            "amountReceivedCents": if is_credit { 0 } else { cents }
        },
        "shopProfileSnapshot": { "tradingName": "Test Shop" }
    });
    if let Some(customer_key) = customer {
        body["customer"] = json!({ "customerKey": customer_key });
    }
    let data = call(app, token, "POST", "/api/billing/sales", Some(body)).await;
    key(&data["invoice"])
}

async fn repay(app: &TestApp, token: &str, invoice: &str, cents: i64) {
    let uri = format!("/api/billing/invoices/{invoice}/payments");
    let body = json!({ "amountCents": cents, "paymentMethod": "cash" });
    call(app, token, "POST", &uri, Some(body)).await;
}

/// `(sales as the shift window adds them up, repayments, expected cash)` on every read path.
async fn check_shift(app: &TestApp, token: &str, shift: &str, expected: (i64, i64, i64)) {
    let detail = call(app, token, "GET", &format!("/api/sessions/{shift}"), None).await;
    let list = call(app, token, "GET", "/api/sessions", None).await;
    let listed = list["sessions"]
        .as_array()
        .expect("sessions is a list")
        .iter()
        .find(|s| s["key"] == shift)
        .expect("the shift is listed");
    for session in [&detail, listed] {
        let amount = |field: &str| session[field].as_i64().expect(field);
        let sales = amount("totalCashSalesCents")
            + amount("totalCardSalesCents")
            + amount("totalOnlineSalesCents")
            + amount("totalCreditSalesCents")
            - amount("creditRepaymentsCents");
        let got = (
            sales,
            amount("creditRepaymentsCents"),
            amount("expectedCashCents"),
        );
        assert_eq!(got, expected, "{session}");
    }

    let uri = format!("/api/sessions/{shift}/z-report");
    let report = call(app, token, "GET", &uri, None).await;
    assert_eq!(report["grossSalesCents"], expected.0, "{report}");
    assert_eq!(report["netSalesCents"], expected.0, "{report}");
    assert_eq!(
        report["cashReconciliation"]["expectedCashCents"], expected.2,
        "{report}"
    );
}

async fn scenario(app: &TestApp) {
    let unique = uuid::Uuid::new_v4().simple().to_string();
    let token = mint_token_for(
        &app.config,
        &unique,
        Some(Role::Admin),
        roles::default_permissions(Role::Admin),
    );
    let phone = format!("07{:08}", uuid::Uuid::new_v4().as_u128() % 100_000_000);
    let customer = json!({ "name": "Credit Buyer", "primaryPhone": phone });
    let customer = key(&call(app, &token, "POST", "/api/customers", Some(customer)).await);

    let first = open_shift(app, &token).await;
    sell(app, &token, 4_800, None).await;
    let same_shift_bill = sell(app, &token, 6_199, Some(&customer)).await;
    let later_bill = sell(app, &token, 5_000, Some(&customer)).await;
    repay(app, &token, &same_shift_bill, 6_199).await;
    check_shift(app, &token, &first, (15_999, 6_199, 1_010_999)).await;

    let close = json!({
        "countedCashCents": 1_010_999, "closingFloatCents": 1_000_000,
        "cashDropToSafeCents": 10_999
    });
    let uri = format!("/api/sessions/{first}/close");
    let closed = call(app, &token, "POST", &uri, Some(close)).await;
    assert_eq!(closed["creditRepaymentsCents"], 6_199, "{closed}");

    // A bill from an earlier shift paid now is cash in the drawer, not a sale of this shift.
    let second = open_shift(app, &token).await;
    repay(app, &token, &later_bill, 2_000).await;
    check_shift(app, &token, &second, (0, 2_000, 1_002_000)).await;
    check_shift(app, &token, &first, (15_999, 6_199, 1_010_999)).await;
}

#[tokio::test]
async fn a_repaid_credit_bill_is_counted_as_a_sale_once_sqlite() {
    scenario(&common::spawn_app_sqlite().await).await;
}

#[tokio::test]
async fn a_repaid_credit_bill_is_counted_as_a_sale_once_mongo() {
    scenario(&common::spawn_app().await).await;
}
