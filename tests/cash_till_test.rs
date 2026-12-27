// Money taken and paid back at the counter: every sale, repayment, refund, exchange and void moves
// the payment rows, the shift and the drawer together, cash without a shift is refused, and what
// sync works out from the rows is what the live writes left. Runs unchanged on SQLite (the
// desktop) and on MongoDB (the cloud).

mod common;

use std::collections::BTreeSet;

use axum::body::Body;
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use simplebash_pos_backend::clients::db::Db;
use simplebash_pos_backend::core::constants::roles;
use simplebash_pos_backend::domain::cash_categories::category_key;
use simplebash_pos_backend::domain::sessions::CashMovementType;
use simplebash_pos_backend::domain::sync_v2::DerivedScope;
use simplebash_pos_backend::domain::users::Role;
use simplebash_pos_backend::modules::sync::derived_sqlite;
use tower::ServiceExt;

const FLOAT_CENTS: i64 = 50_000;

struct Till<'a> {
    app: &'a common::TestApp,
    admin: String,
    customer_key: String,
    product_key: String,
    session_key: String,
}

impl Till<'_> {
    async fn send(&self, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
        send(self.app, &self.admin, method, uri, body).await
    }

    async fn post(&self, uri: &str, body: Value) -> Value {
        let (status, reply) = self.send("POST", uri, Some(body)).await;
        assert!(status.is_success(), "{uri}: {status} {reply}");
        reply["data"].clone()
    }

    async fn refused(&self, uri: &str, body: Value, status: StatusCode, code: &str) {
        let (got, reply) = self.send("POST", uri, Some(body)).await;
        assert_eq!(got, status, "{uri}: {reply}");
        assert_eq!(reply["code"], code, "{uri}: {reply}");
    }

    async fn drawer(&self) -> i64 {
        let (_, reply) = self.send("GET", "/api/sessions/drawer-state", None).await;
        cents(&reply["data"]["currentBalanceCents"])
    }

    async fn shift(&self) -> Value {
        let uri = format!("/api/sessions/{}", self.session_key);
        let (status, reply) = self.send("GET", &uri, None).await;
        assert_eq!(status, StatusCode::OK, "{reply}");
        reply["data"].clone()
    }

    /// The drawer and the shift both hold `cash_cents`, and so does the drawer sync would work out.
    async fn holds(&self, cash_cents: i64, after: &str) {
        let shift = self.shift().await;
        assert_eq!(
            cents(&shift["expectedCashCents"]),
            cash_cents,
            "shift after {after}"
        );
        assert_eq!(self.drawer().await, cash_cents, "drawer after {after}");
        if let Db::Sqlite(pool) = &self.app.db_handle {
            let scope = DerivedScope {
                session_keys: BTreeSet::from([self.session_key.clone()]),
                ..DerivedScope::default()
            };
            let mut conn = pool.acquire().await.expect("a connection is free");
            derived_sqlite::recompute(&mut conn, &scope)
                .await
                .expect("the shift is recomputed");
            drop(conn);
            let recomputed = self.shift().await;
            for field in [
                "totalCashSalesCents",
                "totalCardSalesCents",
                "totalOnlineSalesCents",
                "totalCreditSalesCents",
                "totalCashRefundsCents",
                "expectedCashCents",
            ] {
                assert_eq!(
                    recomputed[field], shift[field],
                    "{field} recomputed after {after}"
                );
            }
            assert_eq!(
                self.drawer().await,
                cash_cents,
                "drawer recomputed after {after}"
            );
        }
    }

    fn sale(&self, quantity: i64, payment: Value) -> Value {
        json!({
            "staff": { "cashierName": "Nimal" },
            "customer": { "customerKey": self.customer_key },
            "items": [{ "productKey": self.product_key, "sellingPriceCents": 1_000,
                        "quantity": quantity, "discountCents": 0, "sourceType": "retail" }],
            "payment": payment,
            "shopProfileSnapshot": { "tradingName": "Till Shop" },
        })
    }

    /// Sells `quantity` units of 1,000 cents by `method` and gives back the bill's key.
    async fn sell(&self, quantity: i64, method: &str) -> String {
        let payment = json!({ "paymentMethod": method, "advances": [], "isCredit": false,
                              "amountReceivedCents": quantity * 1_000 });
        let sold = self
            .post("/api/billing/sales", self.sale(quantity, payment))
            .await;
        text(&sold["invoice"]["key"])
    }

    async fn sell_on_credit(&self, quantity: i64) -> String {
        let payment = json!({ "paymentMethod": "credit", "advances": [], "isCredit": true,
                              "dueDate": "2099-12-31" });
        let sold = self
            .post("/api/billing/sales", self.sale(quantity, payment))
            .await;
        text(&sold["invoice"]["key"])
    }

    fn returned(&self, quantity: i64) -> Value {
        json!([{ "productKey": self.product_key, "quantity": quantity,
                 "condition": "resalable", "reason": "defective" }])
    }

    async fn payments(&self, bill: &str) -> Vec<(String, i64)> {
        let uri = format!("/api/billing/invoices/{bill}/payments");
        let (_, reply) = self.send("GET", &uri, None).await;
        reply["data"]["payments"]
            .as_array()
            .expect("the payments are a list")
            .iter()
            .map(|row| (text(&row["paymentMethod"]), cents(&row["amountCents"])))
            .collect()
    }
}

fn cents(value: &Value) -> i64 {
    value
        .as_i64()
        .unwrap_or_else(|| panic!("not a whole number: {value}"))
}

fn text(value: &Value) -> String {
    value
        .as_str()
        .unwrap_or_else(|| panic!("not a text: {value}"))
        .to_string()
}

async fn send(
    app: &common::TestApp,
    token: &str,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .header(CONTENT_TYPE, "application/json")
        .body(body.map_or_else(Body::empty, |b| Body::from(b.to_string())))
        .expect("the request is well formed");
    let response = app
        .router
        .clone()
        .oneshot(request)
        .await
        .expect("the router answers");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("the body is read");
    (
        status,
        serde_json::from_slice(&bytes).expect("the reply is JSON"),
    )
}

async fn set_up(app: &common::TestApp) -> Till<'_> {
    let admin = common::mint_token(
        &app.config,
        Some(Role::Admin),
        roles::default_permissions(Role::Admin),
    );
    let mut till = Till {
        app,
        admin,
        customer_key: String::new(),
        product_key: String::new(),
        session_key: String::new(),
    };
    let customer = till
        .post(
            "/api/customers",
            json!({ "name": "Till Customer", "primaryPhone": "0771234567" }),
        )
        .await;
    till.customer_key = text(&customer["key"]);
    let category = till
        .post(
            "/api/inventory/categories",
            json!({ "name": "Till goods", "icon": "box", "color": "blue" }),
        )
        .await;
    let category_key = text(&category["key"]);
    let category = till
        .post(
            &format!("/api/inventory/categories/{category_key}/subcategories"),
            json!({ "name": "Cables" }),
        )
        .await;
    let product = till
        .post(
            "/api/inventory/products",
            json!({
                "name": "Cable", "categoryKey": category_key,
                "subcategoryKey": category["subcategories"][0]["key"],
                "warranty": { "coverage": { "kind": "none" } }, "minStockThreshold": 1,
                "openingStock": { "quantity": 200, "unitCostCents": 400, "sellingPriceCents": 1_000 },
            }),
        )
        .await;
    till.product_key = text(&product["key"]);
    till
}

/// Cash needs an open shift; a card payment does not.
async fn cash_needs_a_shift(till: &Till<'_>) {
    let cash = json!({ "paymentMethod": "cash", "advances": [], "isCredit": false,
                       "amountReceivedCents": 1_000 });
    till.refused(
        "/api/billing/sales",
        till.sale(1, cash),
        StatusCode::CONFLICT,
        "NO_ACTIVE_SESSION",
    )
    .await;
    let by_card = till.sell(1, "card").await;
    let on_credit = till.sell_on_credit(2).await;
    till.refused(
        &format!("/api/billing/invoices/{on_credit}/payments"),
        json!({ "amountCents": 500, "paymentMethod": "cash" }),
        StatusCode::CONFLICT,
        "NO_ACTIVE_SESSION",
    )
    .await;
    till.refused(
        "/api/billing/credit-notes",
        json!({ "invoiceKey": by_card, "returnedItems": till.returned(1), "paymentMethod": "cash" }),
        StatusCode::CONFLICT,
        "NO_ACTIVE_SESSION",
    )
    .await;
    // The refused return claimed nothing on the bill: it can still be returned in full.
    till.post(
        "/api/billing/credit-notes",
        json!({ "invoiceKey": by_card, "returnedItems": till.returned(1) }),
    )
    .await;
    assert_eq!(
        till.payments(&by_card).await,
        [("card".to_string(), 1_000), ("card".to_string(), -1_000)]
    );
}

async fn scenario(app: &common::TestApp) {
    let mut till = set_up(app).await;
    cash_needs_a_shift(&till).await;

    let shift = till
        .post(
            "/api/sessions/open",
            json!({ "terminalId": "term_till", "openingFloatCents": FLOAT_CENTS }),
        )
        .await;
    till.session_key = text(&shift["key"]);
    let till = till;
    let mut cash = FLOAT_CENTS;
    till.holds(cash, "opening").await;

    // ---- A sale that says two things about how it is paid, or names no real day, is refused. ----
    for payment in [
        json!({ "paymentMethod": "credit", "advances": [], "isCredit": false,
                "amountReceivedCents": 1_000 }),
        json!({ "paymentMethod": "split", "advances": [], "isCredit": true, "dueDate": "2099-12-31",
                "splitPayments": [{ "method": "cash", "amountCents": 1_000 }] }),
        json!({ "paymentMethod": "credit", "advances": [], "isCredit": true,
                "dueDate": "31/12/2099" }),
    ] {
        till.refused(
            "/api/billing/sales",
            till.sale(1, payment),
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
        )
        .await;
    }

    // ---- An exchange for dearer goods: the customer pays the difference in cash. ----
    let bill = till.sell(1, "cash").await;
    cash += 1_000;
    let exchange = |extra: Value| {
        let mut body = json!({
            "invoiceKey": bill, "returnedItems": till.returned(1),
            "exchangeItems": [{ "productKey": till.product_key, "sellingPriceCents": 1_000,
                                "quantity": 3, "discountCents": 0, "sourceType": "retail" }],
        });
        if !extra.is_null() {
            body["paymentMethod"] = extra;
        }
        body
    };
    // How the difference was paid is never guessed.
    till.refused(
        "/api/billing/credit-notes",
        exchange(Value::Null),
        StatusCode::BAD_REQUEST,
        "VALIDATION_ERROR",
    )
    .await;
    // Neither is money given back on one leg of what the customer pays.
    let mut both_ways = exchange(Value::Null);
    both_ways["refundBreakdown"] = json!([{ "method": "cash", "amountCents": -3_000 },
                                          { "method": "card", "amountCents": 1_000 }]);
    till.refused(
        "/api/billing/credit-notes",
        both_ways,
        StatusCode::BAD_REQUEST,
        "VALIDATION_ERROR",
    )
    .await;
    let exchanged = till
        .post("/api/billing/credit-notes", exchange(json!("cash")))
        .await;
    cash += 2_000;
    till.holds(cash, "an exchange paid in cash").await;
    till.post(
        &format!("/api/billing/credit-notes/{}/void", text(&exchanged["key"])),
        json!({ "reason": "Entered by mistake" }),
    )
    .await;
    cash -= 2_000;
    till.holds(cash, "voiding that exchange").await;

    // ---- A cash refund, then the return is voided: the money is back in the drawer. ----
    let bill = till.sell(2, "cash").await;
    cash += 2_000;
    let note = till
        .post(
            "/api/billing/credit-notes",
            json!({ "invoiceKey": bill, "returnedItems": till.returned(1) }),
        )
        .await;
    cash -= 1_000;
    till.holds(cash, "a cash refund").await;
    let void = format!("/api/billing/credit-notes/{}/void", text(&note["key"]));
    till.post(&void, json!({ "reason": "Entered by mistake" }))
        .await;
    cash += 1_000;
    till.holds(cash, "voiding that refund").await;
    till.refused(
        &void,
        json!({ "reason": "Again" }),
        StatusCode::CONFLICT,
        "CREDIT_NOTE_ALREADY_VOIDED",
    )
    .await;

    // ---- A refund with no receipt has a payment row of its own. ----
    let no_receipt = |method: Value| {
        let mut body = json!({
            "noReceipt": true, "overrideReason": "Regular customer",
            "returnedItems": [{ "productKey": till.product_key, "quantity": 1, "sellingPriceCents": 1_000,
                                "condition": "resalable", "reason": "defective" }],
        });
        if !method.is_null() {
            body["paymentMethod"] = method;
        }
        body
    };
    till.refused(
        "/api/billing/credit-notes",
        no_receipt(Value::Null),
        StatusCode::BAD_REQUEST,
        "VALIDATION_ERROR",
    )
    .await;
    let note = till
        .post("/api/billing/credit-notes", no_receipt(json!("cash")))
        .await;
    assert_eq!(note["refundPaymentKeys"].as_array().map(Vec::len), Some(1));
    cash -= 1_000;
    till.holds(cash, "a refund with no receipt").await;

    // ---- A credit bill with one cash payment is refunded in cash without being told so. ----
    let bill = till.sell_on_credit(2).await;
    let pay = format!("/api/billing/invoices/{bill}/payments");
    for method in ["credit", "split", "Cash", "cheque"] {
        till.refused(
            &pay,
            json!({ "amountCents": 500, "paymentMethod": method }),
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
        )
        .await;
    }
    till.post(&pay, json!({ "amountCents": 500, "paymentMethod": "cash" }))
        .await;
    cash += 500;
    till.holds(cash, "a repayment").await;
    till.post(
        "/api/billing/credit-notes",
        json!({ "invoiceKey": bill, "returnedItems": till.returned(2) }),
    )
    .await;
    cash -= 500;
    till.holds(cash, "returning a part-paid credit bill").await;
    assert_eq!(
        till.payments(&bill).await,
        [("cash".to_string(), 500), ("cash".to_string(), -500)]
    );

    // ---- Voiding a cash sale hands the cash back; voiding a card sale leaves the drawer. ----
    let bill = till.sell(3, "cash").await;
    till.post(
        &format!("/api/billing/invoices/{bill}/void"),
        json!({ "reason": "Wrong item" }),
    )
    .await;
    till.holds(cash, "voiding a cash sale").await;
    assert_eq!(
        till.payments(&bill).await,
        [("cash".to_string(), 3_000), ("cash".to_string(), -3_000)]
    );
    let bill = till.sell(1, "card").await;
    till.post(
        &format!("/api/billing/invoices/{bill}/void"),
        json!({ "reason": "Wrong item" }),
    )
    .await;
    till.holds(cash, "voiding a card sale").await;

    // ---- Split legs must add up to the bill, in real money. ----
    for legs in [
        json!([{ "method": "cash", "amountCents": 600 }]),
        json!([{ "method": "cash", "amountCents": 600 }, { "method": "cheque", "amountCents": 400 }]),
    ] {
        let split = json!({ "paymentMethod": "split", "advances": [], "isCredit": false,
                            "splitPayments": legs });
        till.refused(
            "/api/billing/sales",
            till.sale(1, split),
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
        )
        .await;
    }

    // ---- A drawer payment sent without the shift belongs to the shift that is open. ----
    till.post(
        "/api/sessions/movements",
        json!({ "movementType": "petty_expense", "amountCents": 700, "terminalId": "term_till",
                "categoryKey": category_key(CashMovementType::PettyExpense, "Tea and refreshments") }),
    )
    .await;
    cash -= 700;
    till.holds(cash, "a drawer payment without the shift key")
        .await;

    // ---- A shortage put down to the owner during the count, and the count then cancelled. ----
    let shift = format!("/api/sessions/{}", till.session_key);
    till.post(
        &format!("{shift}/blind-count"),
        json!({ "countedCashCents": cash - 300 }),
    )
    .await;
    till.post(
        &format!("{shift}/convert-variance"),
        json!({ "reason": "Owner took it", "recipient": "Owner" }),
    )
    .await;
    cash -= 300;
    assert_eq!(till.drawer().await, cash, "drawer after the conversion");
    till.post(&format!("{shift}/cancel-close"), json!({})).await;
    till.holds(cash, "cancelling the count").await;

    // ---- Cash put in the safe at close is in the cash flow. ----
    let today = simplebash_pos_backend::core::utils::shop_day(chrono::Utc::now()).to_string();
    let flow = format!("/api/finance-reports/cash-flow?from={today}&to={today}");
    till.post(
        &format!("{shift}/close"),
        json!({ "countedCashCents": cash, "closingFloatCents": 5_000,
                "cashDropToSafeCents": cash - 5_000 }),
    )
    .await;
    let (status, reply) = till.send("GET", &flow, None).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    let drawer = &reply["data"]["accounts"][0];
    let safe = drawer["lines"]
        .as_array()
        .expect("the lines are a list")
        .iter()
        .find(|line| line["code"] == "cash_to_bank_or_safe")
        .unwrap_or_else(|| panic!("no safe line: {drawer}"));
    assert_eq!(cents(&safe["outCents"]), cash - 5_000);

    // A shift that is closed answers a drawer payment the way it answers a sale.
    till.refused(
        "/api/sessions/movements",
        json!({ "movementType": "petty_expense", "amountCents": 100, "terminalId": "term_till",
                "sessionKey": till.session_key,
                "categoryKey": category_key(CashMovementType::PettyExpense, "Tea and refreshments") }),
        StatusCode::CONFLICT,
        "SESSION_ALREADY_CLOSED",
    )
    .await;

    between_shifts(till).await;
}

/// What happens to money paid out between shifts, and to bills undone during a count.
async fn between_shifts(mut till: Till<'_>) {
    let paid = till
        .post(
            "/api/sessions/movements",
            json!({ "movementType": "petty_expense", "amountCents": 400, "terminalId": "term_till",
                    "categoryKey": category_key(CashMovementType::PettyExpense, "Tea and refreshments") }),
        )
        .await;
    assert_eq!(till.drawer().await, 4_600);
    let shift = till
        .post(
            "/api/sessions/open",
            json!({ "terminalId": "term_till", "openingFloatCents": 4_600 }),
        )
        .await;
    till.session_key = text(&shift["key"]);
    till.holds(4_600, "opening again").await;
    // The money is back in a drawer the new shift counts, so the shift takes it too.
    till.post(
        &format!("/api/sessions/movements/{}/reverse", text(&paid["key"])),
        json!({ "reason": "Entered by mistake" }),
    )
    .await;
    till.holds(5_000, "undoing a payment made before the shift")
        .await;

    // ---- A voided bill is owed by nobody. ----
    let deposit = json!({ "paymentMethod": "credit", "advances": [], "isCredit": true,
                          "amountReceivedCents": 500, "depositMethod": "cash", "dueDate": "2099-12-31" });
    let sold = till.post("/api/billing/sales", till.sale(2, deposit)).await;
    till.holds(5_500, "a deposit").await;
    let bill = text(&sold["invoice"]["key"]);
    till.post(
        &format!("/api/billing/invoices/{bill}/void"),
        json!({ "reason": "Wrong item" }),
    )
    .await;
    till.holds(5_000, "voiding a bill with a deposit").await;
    let owed = till
        .post("/api/calc/invoice-balance", json!({ "invoiceKey": bill }))
        .await;
    assert_eq!(cents(&owed["balanceDueCents"]), 0);

    // ---- A bill nobody paid moves no money, so a count in progress does not stop its void. ----
    let unpaid = till.sell_on_credit(1).await;
    let shift = format!("/api/sessions/{}", till.session_key);
    till.post(
        &format!("{shift}/blind-count"),
        json!({ "countedCashCents": 5_000 }),
    )
    .await;
    till.post(
        &format!("/api/billing/invoices/{unpaid}/void"),
        json!({ "reason": "Wrong item" }),
    )
    .await;

    // ---- The reminders still load with a refund that belongs to no bill. ----
    let (status, reply) = till.send("GET", "/api/reports/reminders", None).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
}

#[tokio::test]
async fn cash_moves_together_on_sqlite() {
    scenario(&common::spawn_app_sqlite().await).await;
}

#[tokio::test]
async fn cash_moves_together_on_mongo() {
    let app = common::spawn_app_isolated().await;
    scenario(&app).await;
    app.mongo().drop().await.ok();
}
