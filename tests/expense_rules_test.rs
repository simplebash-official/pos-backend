//! Rules an expense shares with a payment from the drawer: who must be named for each kind of
//! cost, and that a month already paid is asked about. Also that a staff member who still owes an
//! advance cannot be deleted.

mod common;

use axum::body::Body;
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE, IF_MATCH};
use axum::http::{Request, StatusCode};
use chrono::Utc;
use serde_json::{Value, json};
use simplebash_pos_backend::core::constants::roles;
use simplebash_pos_backend::core::utils::shop_day;
use simplebash_pos_backend::domain::cash_categories::category_key;
use simplebash_pos_backend::domain::sessions::CashMovementType;
use simplebash_pos_backend::domain::users::Role;
use tower::ServiceExt;

/// A shop with someone of each kind to pay.
struct Shop<'a> {
    app: &'a common::TestApp,
    admin: String,
    staff: String,
    supplier: String,
    landlord: String,
}

fn text(value: &Value) -> String {
    value.as_str().expect("the value is a string").to_string()
}

fn today() -> String {
    shop_day(Utc::now()).format("%Y-%m-%d").to_string()
}

fn expense(category: &str, more: Value) -> Value {
    let mut body = json!({ "expenseDate": today(), "itemDescription": "Test cost",
                           "categoryKey": category, "amountCents": 10_000, "paidFrom": "bank" });
    for (field, value) in more.as_object().expect("an object") {
        body[field] = value.clone();
    }
    body
}

impl<'a> Shop<'a> {
    async fn new(app: &'a common::TestApp) -> Self {
        let admin = common::mint_token(
            &app.config,
            Some(Role::Admin),
            roles::default_permissions(Role::Admin),
        );
        let mut shop = Self {
            app,
            admin,
            staff: String::new(),
            supplier: String::new(),
            landlord: String::new(),
        };
        let tag = uuid::Uuid::new_v4().simple().to_string()[..8].to_string();
        shop.staff = text(&shop.employee(&format!("Tech {tag}")).await["key"]);
        let category = json!({ "name": format!("Goods {tag}"), "icon": "Box", "color": "blue",
                               "subcategories": ["Items"] });
        let category = shop.create("/api/inventory/categories", category).await;
        let supplier = json!({ "name": format!("Supplier {tag}"), "contactPerson": "Nimal",
            "primaryPhone": "0771234567", "address": "Colombo", "suppliedCategories": [category["key"]] });
        shop.supplier = text(&shop.create("/api/suppliers", supplier).await["key"]);
        let landlord = json!({ "payeeType": "vendor", "name": format!("Landlord {tag}") });
        shop.landlord = text(&shop.create("/api/payees", landlord).await["key"]);
        shop
    }

    async fn send(&self, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
        let request = Request::builder()
            .method(method)
            .uri(uri)
            .header(CONTENT_TYPE, "application/json")
            .header(AUTHORIZATION, format!("Bearer {}", self.admin))
            // Read only by the edits, each made on a record nobody has changed yet.
            .header(IF_MATCH, "1")
            .body(body.map_or_else(Body::empty, |body| Body::from(body.to_string())))
            .expect("the request is well formed");
        let response = self
            .app
            .router
            .clone()
            .oneshot(request)
            .await
            .expect("the router answers");
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("the body reads");
        (status, serde_json::from_slice(&bytes).expect("a JSON body"))
    }

    async fn create(&self, uri: &str, body: Value) -> Value {
        let (status, answer) = self.send("POST", uri, Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{uri}: {answer}");
        answer["data"].clone()
    }

    async fn employee(&self, name: &str) -> Value {
        let body = json!({ "name": name, "phone": "0771234567", "role": "technician",
                           "defaultSplitType": "percentage", "defaultSplitValue": 20.0 });
        self.create("/api/employees", body).await
    }
}

async fn payee_scenario(app: &common::TestApp) {
    let shop = Shop::new(app).await;
    let kinds = [
        (
            category_key(CashMovementType::StaffPayment, "Advance"),
            &shop.staff,
            &shop.landlord,
            "Please pick the staff member.",
        ),
        (
            category_key(CashMovementType::SupplierPayment, "Settle credit balance"),
            &shop.supplier,
            &shop.staff,
            "Please pick the supplier.",
        ),
        (
            category_key(CashMovementType::RentAndBills, "Shop rent"),
            &shop.landlord,
            &shop.supplier,
            "Please pick who is being paid.",
        ),
    ];
    let tea = category_key(CashMovementType::PettyExpense, "Tea and refreshments");
    for (category, right, wrong, ask) in &kinds {
        let bad = [
            (json!({}), *ask),
            (json!({ "payeeName": "Somebody" }), *ask),
            (
                json!({ "payeeKey": wrong }),
                "This person cannot be paid for this kind of payment.",
            ),
        ];
        for (payee, message) in &bad {
            let body = expense(category, payee.clone());
            let (status, answer) = shop.send("POST", "/api/expenses", Some(body)).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{category}: {answer}");
            assert_eq!(answer["message"], *message, "{category}: {answer}");
        }
        let body = expense(category, json!({ "payeeKey": right }));
        let saved = shop.create("/api/expenses", body).await["expense"].clone();
        assert_eq!(saved["payeeKey"], **right);

        // A cost cannot be changed into one the entry form would refuse.
        let body = expense(&tea, json!({ "payeeName": "Corner shop" }));
        let cost = shop.create("/api/expenses", body).await["expense"].clone();
        let uri = format!("/api/expenses/{}", text(&cost["key"]));
        for (payee, message) in &bad {
            let (status, answer) = shop
                .send("PUT", &uri, Some(expense(category, payee.clone())))
                .await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{category}: {answer}");
            assert_eq!(answer["message"], *message, "{category}: {answer}");
        }
        let (status, answer) = shop
            .send(
                "PUT",
                &uri,
                // The rent saved above already covers this month.
                Some(expense(
                    category,
                    json!({ "payeeKey": right, "confirmDuplicate": true }),
                )),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{category}: {answer}");
    }

    // A regular bill that could never be paid is not saved.
    let bill = json!({ "categoryKey": kinds[2].0, "payeeKey": shop.staff, "amountCents": 10_000,
        "itemDescription": "Rent", "dueDay": 1, "remindDaysBefore": 0, "paidFrom": "bank" });
    let (status, answer) = shop
        .send("POST", "/api/recurring-expenses", Some(bill))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");

    // Other costs still take anyone, or nobody.
    for payee in [
        json!({}),
        json!({ "payeeName": "Somebody" }),
        json!({ "payeeKey": shop.landlord }),
    ] {
        shop.create("/api/expenses", expense(&tea, payee)).await;
    }
    let (_, found) = shop
        .send("GET", "/api/expenses?search=somebody", None)
        .await;
    let key = text(&found["data"]["expenses"][0]["payeeKey"]);
    assert!(
        key.starts_with("pye_other_"),
        "a typed name is saved: {key}"
    );
}

async fn paid_month_scenario(app: &common::TestApp) {
    let shop = Shop::new(app).await;
    let rent = category_key(CashMovementType::RentAndBills, "Shop rent");
    let month = &today()[..7];
    let float = json!({ "movementType": "add_cash", "amountCents": 50_000, "terminalId": "till",
        "categoryKey": category_key(CashMovementType::AddCash, "Opening float") });
    shop.create("/api/sessions/movements", float).await;
    let paid = json!({ "movementType": "rent_and_bills", "amountCents": 10_000,
        "terminalId": "till", "categoryKey": rent, "payeeKey": shop.landlord,
        "periodStart": format!("{month}-01"), "periodEnd": format!("{month}-28") });
    shop.create("/api/sessions/movements", paid).await;

    // The drawer paid this month's rent, so the same rent from the bank is asked about.
    for paid_from in ["bank", "unpaid"] {
        let again = expense(
            &rent,
            json!({ "payeeKey": shop.landlord, "paidFrom": paid_from }),
        );
        let (status, answer) = shop.send("POST", "/api/expenses", Some(again)).await;
        assert_eq!(status, StatusCode::CONFLICT, "{answer}");
        assert_eq!(answer["code"], "PERIOD_ALREADY_PAID", "{answer}");
    }
    let (_, listed) = shop.send("GET", "/api/expenses?source=ledger", None).await;
    assert_eq!(listed["data"]["total"], 0, "nothing was saved: {listed}");

    // Another month, and another payment on purpose, are saved.
    for more in [
        json!({ "payeeKey": shop.landlord, "expenseDate": "2026-01-15" }),
        json!({ "payeeKey": shop.landlord, "confirmDuplicate": true }),
    ] {
        shop.create("/api/expenses", expense(&rent, more)).await;
    }

    // A rent bill still to pay, kept on purpose: paying it is asked about too, but its own part
    // payments are not another payment.
    let kept = json!({ "payeeKey": shop.landlord, "paidFrom": "unpaid", "confirmDuplicate": true });
    let bill = shop.create("/api/expenses", expense(&rent, kept)).await["expense"].clone();
    let pay = format!("/api/expenses/{}/payments", text(&bill["key"]));
    let part = |more: Value| {
        let mut body = json!({ "amountCents": 4_000, "paidFrom": "bank", "paidOn": today() });
        for (field, value) in more.as_object().expect("an object") {
            body[field] = value.clone();
        }
        body
    };
    let (status, answer) = shop.send("POST", &pay, Some(part(json!({})))).await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert_eq!(answer["code"], "PERIOD_ALREADY_PAID", "{answer}");
    shop.create(&pay, part(json!({ "confirmDuplicate": true })))
        .await;

    let old =
        json!({ "payeeKey": shop.landlord, "paidFrom": "unpaid", "expenseDate": "2026-02-10" });
    let old = shop.create("/api/expenses", expense(&rent, old)).await["expense"].clone();
    let pay = format!("/api/expenses/{}/payments", text(&old["key"]));
    for _ in 0..2 {
        shop.create(&pay, part(json!({}))).await;
    }

    // Moving a bill to a month already paid is asked about; other changes are not.
    let waiting =
        json!({ "payeeKey": shop.landlord, "paidFrom": "unpaid", "expenseDate": "2026-03-10" });
    let waiting = shop.create("/api/expenses", expense(&rent, waiting)).await["expense"].clone();
    let uri = format!("/api/expenses/{}", text(&waiting["key"]));
    let moved = json!({ "payeeKey": shop.landlord, "expenseDate": "2026-01-20" });
    let (status, answer) = shop
        .send("PUT", &uri, Some(expense(&rent, moved.clone())))
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert_eq!(answer["code"], "PERIOD_ALREADY_PAID", "{answer}");
    let mut confirmed = moved;
    confirmed["confirmDuplicate"] = json!(true);
    let (status, answer) = shop
        .send("PUT", &uri, Some(expense(&rent, confirmed)))
        .await;
    assert_eq!(status, StatusCode::OK, "{answer}");

    // A regular bill kept for the category as a whole says what a full month comes to, so half of
    // it is not a paid month.
    let usual = json!({ "categoryKey": rent, "amountCents": 20_000, "itemDescription": "Rent",
        "dueDay": 1, "remindDaysBefore": 0, "paidFrom": "bank" });
    let (status, answer) = shop
        .send("POST", "/api/recurring-expenses", Some(usual))
        .await;
    assert!(status.is_success(), "{answer}");
    let half = json!({ "payeeKey": shop.landlord, "expenseDate": "2026-04-05" });
    for _ in 0..2 {
        shop.create("/api/expenses", expense(&rent, half.clone()))
            .await;
    }
    let (status, answer) = shop
        .send("POST", "/api/expenses", Some(expense(&rent, half)))
        .await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "now it is paid in full: {answer}"
    );
}

async fn owing_staff_scenario(app: &common::TestApp) {
    let shop = Shop::new(app).await;
    let owing = shop.employee("Owes an advance").await;
    let key = text(&owing["key"]);
    let advance = category_key(CashMovementType::StaffPayment, "Advance");
    let body = expense(&advance, json!({ "payeeKey": key }));
    shop.create("/api/expenses", body).await;

    let uri = format!("/api/employees/{}", text(&owing["id"]));
    let (status, answer) = shop.send("DELETE", &uri, None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert_eq!(answer["code"], "EMPLOYEE_OWES_ADVANCE", "{answer}");
    let batch = json!({ "ids": [owing["id"]] });
    let (status, answer) = shop
        .send("DELETE", "/api/employees/batch", Some(batch))
        .await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let (status, answer) = shop
        .send("GET", &format!("/api/balances/staff/{key}"), None)
        .await;
    assert_eq!(status, StatusCode::OK, "still on the list: {answer}");
    assert_eq!(answer["data"]["summary"]["outstandingCents"], 10_000);

    let recovery = json!({ "amountCents": 10_000, "recoveredOn": today() });
    shop.create(&format!("/api/balances/staff/{key}/recoveries"), recovery)
        .await;
    let (status, answer) = shop.send("DELETE", &uri, None).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
}

#[tokio::test]
async fn a_cost_names_the_right_payee_on_sqlite() {
    payee_scenario(&common::spawn_app_sqlite().await).await;
}

#[tokio::test]
async fn a_cost_names_the_right_payee_on_mongo() {
    let app = common::spawn_app_isolated().await;
    payee_scenario(&app).await;
    app.mongo().drop().await.ok();
}

#[tokio::test]
async fn a_month_already_paid_is_asked_about_on_sqlite() {
    paid_month_scenario(&common::spawn_app_sqlite().await).await;
}

#[tokio::test]
async fn a_month_already_paid_is_asked_about_on_mongo() {
    let app = common::spawn_app_isolated().await;
    paid_month_scenario(&app).await;
    app.mongo().drop().await.ok();
}

#[tokio::test]
async fn staff_who_owe_an_advance_stay_on_sqlite() {
    owing_staff_scenario(&common::spawn_app_sqlite().await).await;
}

#[tokio::test]
async fn staff_who_owe_an_advance_stay_on_mongo() {
    let app = common::spawn_app_isolated().await;
    owing_staff_scenario(&app).await;
    app.mongo().drop().await.ok();
}
