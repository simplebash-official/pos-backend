//! Goods given in exchange on a credit note leave the shop as goods sold on a bill do, and
//! voiding a credit note puts back everything it did to stock, serials, warranties and claims.

mod common;

use axum::body::Body;
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use simplebash_pos_backend::core::constants::roles;
use simplebash_pos_backend::domain::users::Role;
use tower::ServiceExt;

/// A shop with a cable (no warranty), a charger (six months) and a phone (serialized, a year).
struct Shop<'a> {
    app: &'a common::TestApp,
    admin: String,
    cable: String,
    charger: String,
    phone: String,
    serials: Vec<String>,
}

fn text(value: &Value) -> String {
    value.as_str().expect("the value is a string").to_string()
}

fn list(value: &Value) -> Vec<Value> {
    value.as_array().expect("the value is a list").clone()
}

fn line(product: &str, price_cents: i64, quantity: i64) -> Value {
    json!({ "productKey": product, "sellingPriceCents": price_cents, "quantity": quantity,
            "discountCents": 0, "sourceType": "retail" })
}

fn unit_line(product: &str, serial: &str) -> Value {
    json!({ "productKey": product, "quantity": 1, "discountCents": 0, "sourceType": "retail",
            "serialNumbers": [serial] })
}

fn returned(product: &str, quantity: i64) -> Value {
    json!({ "productKey": product, "quantity": quantity, "reason": "defective",
            "condition": "resalable" })
}

impl<'a> Shop<'a> {
    async fn new(app: &'a common::TestApp) -> Self {
        common::open_shift(&app.router, &app.config).await;
        let admin = common::mint_token(
            &app.config,
            Some(Role::Admin),
            roles::default_permissions(Role::Admin),
        );
        let mut shop = Self {
            app,
            admin,
            cable: String::new(),
            charger: String::new(),
            phone: String::new(),
            serials: Vec::new(),
        };
        let tag = uuid::Uuid::new_v4().simple().to_string()[..8].to_string();
        let category = json!({ "name": format!("Exchange {tag}"), "icon": "Box", "color": "blue",
                               "subcategories": ["Items"] });
        let category = shop.create("/api/inventory/categories", category).await;
        let item = |name: &str, more: Value| {
            let mut body = json!({
                "name": format!("{name} {tag}"), "minStockThreshold": 1,
                "categoryKey": category["key"],
                "subcategoryKey": category["subcategories"][0]["key"],
            });
            for (field, value) in more.as_object().expect("an object") {
                body[field] = value.clone();
            }
            body
        };
        let covered = |months: i64| {
            json!({ "coverage": { "kind": "limited", "value": months, "unit": "months" },
                    "warrantyType": "shop" })
        };
        let stock = |price: i64| json!({ "quantity": 10, "unitCostCents": 100, "sellingPriceCents": price });
        let products = "/api/inventory/products";
        let none = json!({ "coverage": { "kind": "none" } });
        let cable = item(
            "Cable",
            json!({ "warranty": none, "openingStock": stock(500) }),
        );
        shop.cable = text(&shop.create(products, cable).await["key"]);
        let charger = item(
            "Charger",
            json!({ "warranty": covered(6), "openingStock": stock(1_500) }),
        );
        shop.charger = text(&shop.create(products, charger).await["key"]);
        let phone = item(
            "Phone",
            json!({ "warranty": covered(12), "isSerialized": true }),
        );
        shop.phone = text(&shop.create(products, phone).await["key"]);
        let supplier = json!({ "name": format!("Supplier {tag}"), "contactPerson": "Nimal",
            "primaryPhone": "0771234567", "address": "Colombo",
            "suppliedCategories": [category["key"]] });
        let supplier = shop.create("/api/suppliers", supplier).await;
        shop.serials = (0..3).map(|i| format!("SN{tag}{i}")).collect();
        let receipt = json!({
            "supplierKey": supplier["key"], "date": chrono::Utc::now().to_rfc3339(),
            "lines": [{ "productKey": shop.phone, "quantity": 3, "lineTotalCents": 150_000,
                        "sellingPriceCents": 90_000, "serialNumbers": shop.serials }],
        });
        shop.create("/api/purchase-receipts", receipt).await;
        shop
    }

    async fn send(&self, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, String) {
        let request = Request::builder()
            .method(method)
            .uri(uri)
            .header(CONTENT_TYPE, "application/json")
            .header(AUTHORIZATION, format!("Bearer {}", self.admin))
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
        (status, String::from_utf8_lossy(&bytes).into_owned())
    }

    async fn post(&self, uri: &str, body: Value) -> (StatusCode, Value) {
        let (status, answer) = self.send("POST", uri, Some(body)).await;
        (
            status,
            serde_json::from_str(&answer).expect("the body is JSON"),
        )
    }

    async fn create(&self, uri: &str, body: Value) -> Value {
        let (status, answer) = self.post(uri, body).await;
        assert!(status.is_success(), "{uri}: {status} {answer}");
        answer["data"].clone()
    }

    async fn get(&self, uri: &str) -> Value {
        let (status, answer) = self.send("GET", uri, None).await;
        assert_eq!(status, StatusCode::OK, "{uri}: {answer}");
        let answer: Value = serde_json::from_str(&answer).expect("the body is JSON");
        answer["data"].clone()
    }

    async fn refused(&self, uri: &str, body: Value, status: StatusCode, code: &str) {
        let (answered, answer) = self.post(uri, body).await;
        assert_eq!(answered, status, "{uri}: {answer}");
        assert_eq!(answer["code"], code, "{uri}: {answer}");
    }

    fn sale(lines: Value) -> Value {
        json!({
            "staff": { "cashierName": "Cashier" },
            "customer": { "customerName": "Nimal", "customerPhone": "077 123 4567" },
            "items": lines,
            "payment": { "paymentMethod": "cash", "advances": [], "isCredit": false,
                         "amountReceivedCents": 10_000_000 },
            "shopProfileSnapshot": { "tradingName": "Exchange Shop" },
        })
    }

    /// Sells the lines and answers the invoice's key.
    async fn sell(&self, lines: Value) -> String {
        let sold = self.create("/api/billing/sales", Self::sale(lines)).await;
        text(&sold["invoice"]["key"])
    }

    fn note(invoice: &str, returned: Value, exchange: Value) -> Value {
        json!({ "invoiceKey": invoice, "returnedItems": [returned], "exchangeItems": exchange,
                "paymentMethod": "card" })
    }

    async fn credit(&self, body: Value) -> Value {
        self.create("/api/billing/credit-notes", body).await
    }

    async fn void_note(&self, note: &Value) -> Value {
        self.create(
            &Self::void_uri(note),
            json!({ "reason": "Entered by mistake" }),
        )
        .await
    }

    fn void_uri(note: &Value) -> String {
        format!("/api/billing/credit-notes/{}/void", text(&note["key"]))
    }

    async fn stock(&self, product: &str) -> i64 {
        let batches = self
            .get(&format!("/api/inventory/products/{product}/batches"))
            .await;
        list(&batches["items"])
            .iter()
            .map(|batch| batch["remainingQuantity"].as_i64().expect("a count"))
            .sum()
    }

    async fn serial(&self, serial: &str) -> Value {
        let uri = format!("/api/inventory/products/{}/serials", self.phone);
        list(&self.get(&uri).await["items"])
            .into_iter()
            .find(|unit| unit["serialNumber"] == serial)
            .expect("the unit is tracked")
    }

    async fn warranties(&self, invoice: &str) -> Vec<Value> {
        let uri = format!("/api/warranties?invoiceKey={invoice}");
        list(&self.get(&uri).await["items"])
    }

    async fn warranty(&self, warranty: &str) -> Value {
        self.get(&format!("/api/warranties/{warranty}")).await
    }

    async fn returned_quantity(&self, invoice: &str) -> Value {
        let invoice = self.get(&format!("/api/billing/invoices/{invoice}")).await;
        invoice["items"][0]["returnedQuantity"].clone()
    }

    /// Opens a claim on one unit of a warranty and inspects it.
    async fn inspected_claim(&self, warranty: &str) -> String {
        let claim = json!({
            "warrantyKey": warranty, "issueDescription": "Does not charge",
            "voidChecks": { "screenCracked": false, "liquidDamage": false,
                            "sealBroken": false, "tampered": false },
        });
        let claim = text(&self.create("/api/warranty-claims", claim).await["key"]);
        self.create(
            &format!("/api/warranty-claims/{claim}/inspect"),
            json!({ "inspectionNotes": "Burnt" }),
        )
        .await;
        claim
    }

    async fn decide(&self, claim: &str, decision: &str) {
        let uri = format!("/api/warranty-claims/{claim}/decide");
        self.create(&uri, json!({ "decision": decision })).await;
    }
}

async fn exchange_scenario(app: &common::TestApp) {
    let shop = Shop::new(app).await;
    let (cable, charger, phone) = (&shop.cable, &shop.charger, &shop.phone);
    let notes = "/api/billing/credit-notes";

    // A covered replacement has a warranty of its own, on the bill but on none of its lines.
    let invoice = shop.sell(json!([line(cable, 500, 1)])).await;
    let swap = Shop::note(
        &invoice,
        returned(cable, 1),
        json!([line(charger, 1_500, 1)]),
    );
    let note = shop.credit(swap).await;
    assert_eq!(note["netRefundCents"], -1_000, "{note}");
    assert_eq!(shop.stock(charger).await, 9);
    let given = shop.warranties(&invoice).await;
    assert_eq!(given.len(), 1, "{given:?}");
    assert_eq!(given[0]["productKey"], charger.as_str());
    assert_eq!(given[0]["lineIndex"], 1);
    assert_eq!(given[0]["quantity"], 1);
    assert_eq!(given[0]["unitPriceCents"], 1_500);
    assert_eq!(given[0]["customerPhone"], "077 123 4567");
    assert_eq!(given[0]["state"], "active", "{}", given[0]);
    let print = format!("/api/billing/invoices/{invoice}/documents/a4-invoice?design=current");
    let (status, pdf) = shop.send("GET", &print, None).await;
    assert_eq!(status, StatusCode::OK, "{pdf}");
    assert!(!pdf.contains(&text(&given[0]["warrantyNumber"])), "{pdf}");

    // It is not on the bill, so a claim on it cannot end in a refund from the bill.
    let charger_warranty = text(&given[0]["key"]);
    let process = json!({
        "warrantyKey": charger_warranty, "issueDescription": "Dead", "inspectionNotes": "Burnt",
        "voidChecks": { "screenCracked": false, "liquidDamage": false,
                        "sealBroken": false, "tampered": false },
        "outcome": { "decision": "refund" },
    });
    let conflict = StatusCode::CONFLICT;
    let not_allowed = "CLAIM_STEP_NOT_ALLOWED";
    shop.refused(
        "/api/warranty-claims/process",
        process,
        conflict,
        not_allowed,
    )
    .await;
    let claims = "/api/warranty-claims?status=all&warrantyKey=";
    let claims = shop.get(&format!("{claims}{charger_warranty}")).await;
    assert!(list(&claims["items"]).is_empty(), "{claims}");
    let claim = shop.inspected_claim(&charger_warranty).await;
    let decide = format!("/api/warranty-claims/{claim}/decide");
    shop.refused(
        &decide,
        json!({ "decision": "refund" }),
        conflict,
        not_allowed,
    )
    .await;
    shop.decide(&claim, "replace").await;
    shop.create(
        &format!("/api/warranty-claims/{claim}/resolve"),
        json!({ "replacement": { "sellingPriceCents": 1_500 } }),
    )
    .await;

    // The customer holds another charger now, so the exchange cannot be undone.
    let reason = json!({ "reason": "Entered by mistake" });
    let replaced = "CREDIT_NOTE_EXCHANGE_REPLACED";
    shop.refused(&Shop::void_uri(&note), reason, conflict, replaced)
        .await;
    assert_eq!(shop.stock(charger).await, 8);
    assert_eq!(shop.returned_quantity(&invoice).await, 1);

    // A serialized replacement is sold: nobody else can buy it.
    let sn = shop.serials[0].as_str();
    let invoice = shop.sell(json!([line(cable, 500, 1)])).await;
    let swap = Shop::note(&invoice, returned(cable, 1), json!([unit_line(phone, sn)]));
    let phone_note = shop.credit(swap).await;
    let unit = shop.serial(sn).await;
    assert_eq!(unit["status"], "sold", "{unit}");
    assert_eq!(unit["invoiceKey"], invoice.as_str(), "{unit}");
    let again = Shop::sale(json!([unit_line(phone, sn)]));
    shop.refused("/api/billing/sales", again, conflict, "SERIAL_ALREADY_SOLD")
        .await;

    // Voiding the exchange takes the unit back and cancels its warranty.
    assert_eq!((shop.stock(cable).await, shop.stock(phone).await), (10, 2));
    shop.void_note(&phone_note).await;
    assert_eq!((shop.stock(cable).await, shop.stock(phone).await), (9, 3));
    let unit = shop.serial(sn).await;
    assert_eq!(unit["status"], "in_stock", "{unit}");
    assert!(unit.get("invoiceKey").is_none(), "{unit}");
    let cancelled = shop.warranties(&invoice).await;
    assert_eq!(cancelled.len(), 1, "{cancelled:?}");
    assert_eq!(cancelled[0]["state"], "void");
    let number = text(&phone_note["creditNoteNumber"]);
    let why = format!("Credit note {number} was voided");
    assert_eq!(cancelled[0]["voidReason"], why);
    shop.sell(json!([unit_line(phone, sn)])).await;

    // A replacement always carries its own product's warranty.
    let bad = StatusCode::BAD_REQUEST;
    let mut changed = line(charger, 1_500, 1);
    changed["warrantyOverride"] = json!({ "coverage": { "kind": "none" } });
    let swap = Shop::note(&invoice, returned(cable, 1), json!([changed]));
    shop.refused(notes, swap, bad, "VALIDATION_ERROR").await;

    // With no bill there is nothing for a warranty or a sold serial to belong to.
    let no_bill = |exchange: Value| {
        let mut back = returned(cable, 1);
        back["sellingPriceCents"] = json!(500);
        json!({ "noReceipt": true, "overrideReason": "Known customer", "returnedItems": [back],
                "exchangeItems": [exchange], "paymentMethod": "card" })
    };
    for covered in [line(charger, 1_500, 1), unit_line(phone, &shop.serials[1])] {
        shop.refused(notes, no_bill(covered), bad, "VALIDATION_ERROR")
            .await;
    }
    assert_eq!((shop.stock(charger).await, shop.stock(phone).await), (8, 2));
    shop.credit(no_bill(line(cable, 500, 1))).await;
}

async fn void_scenario(app: &common::TestApp) {
    let shop = Shop::new(app).await;
    let (charger, phone) = (&shop.charger, &shop.phone);
    let nothing = || json!([]);

    // A returned unit is the customer's again, whatever state it came back in.
    let sn = shop.serials[0].as_str();
    let invoice = shop.sell(json!([unit_line(phone, sn)])).await;
    let mut resalable = returned(phone, 1);
    resalable["serialNumber"] = json!(sn);
    let mut damaged = resalable.clone();
    damaged["condition"] = json!("damaged");
    damaged["disposition"] = json!("write_off_scrap");
    for back in [&resalable, &damaged] {
        let note = shop
            .credit(Shop::note(&invoice, back.clone(), nothing()))
            .await;
        assert_eq!(note["returnedItems"][0]["withinWarranty"], true, "{note}");
        assert_eq!(shop.warranties(&invoice).await[0]["state"], "void");
        shop.void_note(&note).await;
        assert_eq!(shop.stock(phone).await, 2);
        let unit = shop.serial(sn).await;
        assert_eq!(unit["status"], "sold", "{unit}");
        let warranty = shop.warranties(&invoice).await[0].clone();
        assert_eq!(warranty["state"], "active", "{warranty}");
        assert!(warranty.get("voidReason").is_none(), "{warranty}");
        let log = list(&shop.warranty(&text(&warranty["key"])).await["events"]);
        let last = log.last().expect("the void is logged");
        assert_eq!(last["kind"], "reinstated", "{last}");
    }

    // Two notes return one line between them; voiding either gives the customer cover again.
    let invoice = shop.sell(json!([line(charger, 1_500, 2)])).await;
    let one = Shop::note(&invoice, returned(charger, 1), nothing());
    let first = shop.credit(one.clone()).await;
    let second = shop.credit(one).await;
    assert_eq!(shop.warranties(&invoice).await[0]["state"], "void");
    for (note, still_returned) in [(&first, 1), (&second, 0)] {
        shop.void_note(note).await;
        assert_eq!(shop.warranties(&invoice).await[0]["state"], "active");
        assert_eq!(shop.returned_quantity(&invoice).await, still_returned);
    }

    // A claim's refund can be given again once its credit note is voided.
    let invoice = shop.sell(json!([line(charger, 1_500, 3)])).await;
    let warranty = text(&shop.warranties(&invoice).await[0]["key"]);
    let claim = shop.inspected_claim(&warranty).await;
    shop.decide(&claim, "refund").await;
    let mut refund = Shop::note(&invoice, returned(charger, 1), nothing());
    refund["warrantyClaimKey"] = json!(claim);
    let note = shop.credit(refund.clone()).await;
    let cover = shop.warranty(&warranty).await["warranty"].clone();
    assert_eq!(
        (&cover["quantity"], &cover["claimedQuantity"]),
        (&json!(2), &json!(0))
    );
    shop.void_note(&note).await;
    let reopened = shop.get(&format!("/api/warranty-claims/{claim}")).await;
    assert_eq!(reopened["status"], "decided", "{reopened}");
    assert!(reopened.get("creditNoteKey").is_none(), "{reopened}");
    assert!(reopened.get("resolvedOn").is_none(), "{reopened}");
    let cover = shop.warranty(&warranty).await["warranty"].clone();
    assert_eq!(
        (&cover["quantity"], &cover["claimedQuantity"]),
        (&json!(3), &json!(1))
    );
    assert_eq!(cover["state"], "active", "{cover}");
    shop.credit(refund).await;

    // A warranty a manager cancelled before the refund lost no units to it, and stays cancelled.
    let invoice = shop.sell(json!([line(charger, 1_500, 3)])).await;
    let warranty = text(&shop.warranties(&invoice).await[0]["key"]);
    let claim = shop.inspected_claim(&warranty).await;
    shop.decide(&claim, "refund").await;
    shop.create(&format!("/api/warranties/{warranty}/void"), json!({}))
        .await;
    let cancelled = shop.warranty(&warranty).await["warranty"].clone();
    let mut refund = Shop::note(&invoice, returned(charger, 1), nothing());
    refund["warrantyClaimKey"] = json!(claim);
    let note = shop.credit(refund).await;
    shop.void_note(&note).await;
    let cover = shop.warranty(&warranty).await["warranty"].clone();
    for field in ["state", "voidReason", "quantity", "claimedQuantity"] {
        assert_eq!(cover[field], cancelled[field], "{field}: {cover}");
    }
}

#[tokio::test]
async fn exchange_goods_leave_like_sold_goods_on_sqlite() {
    exchange_scenario(&common::spawn_app_sqlite().await).await;
}

#[tokio::test]
async fn exchange_goods_leave_like_sold_goods_on_mongo() {
    let app = common::spawn_app_isolated().await;
    exchange_scenario(&app).await;
    app.mongo().drop().await.ok();
}

#[tokio::test]
async fn voiding_a_credit_note_undoes_all_of_it_on_sqlite() {
    void_scenario(&common::spawn_app_sqlite().await).await;
}

#[tokio::test]
async fn voiding_a_credit_note_undoes_all_of_it_on_mongo() {
    let app = common::spawn_app_isolated().await;
    void_scenario(&app).await;
    app.mongo().drop().await.ok();
}
