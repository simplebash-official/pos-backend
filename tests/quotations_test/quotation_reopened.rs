//! Voiding the sale made from a quotation opens the quotation again, so it can be billed again.

use axum::http::StatusCode;
use serde_json::{Value, json};
use simplebash_pos_backend::core::config::Config;
use simplebash_pos_backend::domain::users::Role;

use crate::common;
use crate::helpers::{call, create, setup, token, valid_body};

struct Counter<'a> {
    router: &'a axum::Router,
    admin: String,
}

impl Counter<'_> {
    async fn post(&self, uri: &str, body: Value) -> Value {
        let (status, answer) = call(self.router, "POST", uri, Some(body), &self.admin).await;
        assert_eq!(status, StatusCode::OK, "{uri}: {answer}");
        answer["data"].clone()
    }

    /// The key of the invoice that bills `quotation`.
    async fn bill(&self, quotation: &str) -> String {
        let sale = json!({
            "staff": { "cashierName": "Alice" },
            "items": [{ "name": "Fitting", "sourceType": "charge", "unitPriceCents": 500,
                        "unitCostCents": 0, "quantity": 1, "discountCents": 0 }],
            "payment": { "paymentMethod": "cash", "advances": [], "isCredit": false,
                         "amountReceivedCents": 500 },
            "quotationKey": quotation,
            "shopProfileSnapshot": { "tradingName": "TechFix Repairs" }
        });
        let sold = self.post("/api/billing/sales", sale).await;
        let key = sold["invoice"]["key"].as_str();
        key.expect("the invoice has a key").to_string()
    }

    async fn void(&self, invoice: &str) {
        let uri = format!("/api/billing/invoices/{invoice}/void");
        self.post(&uri, json!({ "reason": "Mistake" })).await;
    }

    async fn quotation(&self, key: &str) -> Value {
        let uri = format!("/api/quotations/{key}");
        let (status, answer) = call(self.router, "GET", &uri, None, &self.admin).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        answer["data"].clone()
    }
}

async fn scenario(router: &axum::Router, config: &Config) {
    let counter = Counter {
        router,
        admin: token(config, Role::Admin),
    };
    common::open_shift_as(router, &counter.admin).await;
    let (status, made) = create(router, &counter.admin, valid_body()).await;
    assert_eq!(status, StatusCode::OK, "{made}");
    let key = made["data"]["key"].as_str().expect("a key").to_string();

    // Each void opens it again, however often it is billed.
    for _ in 0..2 {
        let invoice = counter.bill(&key).await;
        let billed = counter.quotation(&key).await;
        assert_eq!(billed["status"], "fulfilled");
        assert_eq!(billed["fulfilledByInvoiceKey"], invoice.as_str());
        counter.void(&invoice).await;
        let open = counter.quotation(&key).await;
        assert_eq!(open["status"], "active", "{open}");
        assert_eq!(open["fulfilledByInvoiceKey"], Value::Null);
        assert_eq!(open["fulfilledAt"], Value::Null);
    }

    // Only the bill that fulfilled it opens it again.
    let first = counter.bill(&key).await;
    let second = counter.bill(&key).await;
    counter.void(&second).await;
    let billed = counter.quotation(&key).await;
    assert_eq!(billed["status"], "fulfilled");
    assert_eq!(billed["fulfilledByInvoiceKey"], first.as_str());

    // One cancelled after the void stays cancelled.
    counter.void(&first).await;
    let uri = format!("/api/quotations/{key}/cancel");
    let (status, answer) = call(router, "POST", &uri, None, &counter.admin).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(counter.quotation(&key).await["status"], "cancelled");
}

#[tokio::test]
async fn voiding_the_sale_opens_the_quotation_again_on_sqlite() {
    let ctx = setup().await;
    scenario(&ctx.router, &ctx.config).await;
}

#[tokio::test]
async fn voiding_the_sale_opens_the_quotation_again_on_mongo() {
    let app = common::spawn_app_isolated().await;
    scenario(&app.router, &app.config).await;
    app.mongo().drop().await.ok();
}
