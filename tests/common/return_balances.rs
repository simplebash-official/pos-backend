//! What a customer owes after returns on credit bills, checked on every screen that shows it. One
//! scenario list, run on SQLite (`sqlite_integration_test`) and MongoDB (`credit_notes_test`).

use axum::Router;
use axum::body::Body;
use axum::http::Request;
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use serde_json::{Value, json};
use tower::ServiceExt;

/// Long past, so every unpaid bill here is overdue and shows in the reminders.
const DUE_DATE: &str = "2026-01-05";

/// One shop with one customer; the database must hold no other bills.
#[allow(dead_code)]
pub struct ReturnBalances<'a> {
    router: &'a Router,
    token: &'a str,
    customer_key: String,
}

/// A credit bill of this scenario.
#[allow(dead_code)]
pub struct CreditBill {
    pub key: String,
}

#[allow(dead_code)]
impl<'a> ReturnBalances<'a> {
    pub async fn new(router: &'a Router, token: &'a str) -> Self {
        super::open_shift_as(router, token).await;
        let customer = json!({ "name": "Nimal Perera", "primaryPhone": "0771234567" });
        let created = send(router, token, "POST", "/api/customers", Some(customer)).await;
        Self {
            router,
            token,
            customer_key: text(&created["key"]),
        }
    }

    pub fn customer_key(&self) -> &str {
        &self.customer_key
    }

    async fn post(&self, uri: &str, body: Value) -> Value {
        send(self.router, self.token, "POST", uri, Some(body)).await
    }

    async fn get(&self, uri: &str) -> Value {
        send(self.router, self.token, "GET", uri, None).await
    }

    /// Sells `quantity` units of 1,000 cents on credit.
    pub async fn credit_bill(&self, quantity: i64) -> CreditBill {
        let sold = self
            .post("/api/billing/sales", self.sale(quantity, true))
            .await;
        CreditBill {
            key: text(&sold["invoice"]["key"]),
        }
    }

    /// Sells `quantity` units of 1,000 cents, paid in cash at the till.
    pub async fn till_sale(&self, quantity: i64) -> CreditBill {
        let sold = self
            .post("/api/billing/sales", self.sale(quantity, false))
            .await;
        CreditBill {
            key: text(&sold["invoice"]["key"]),
        }
    }

    fn sale(&self, quantity: i64, is_credit: bool) -> Value {
        let mut payment = json!({ "paymentMethod": "cash", "advances": [], "isCredit": is_credit });
        if is_credit {
            payment["dueDate"] = json!(DUE_DATE);
        } else {
            payment["amountReceivedCents"] = json!(quantity * 1_000);
        }
        json!({
            "staff": { "cashierName": "Cashier Alice" },
            "customer": { "customerKey": self.customer_key },
            "items": [{ "name": "Cable", "unitPriceCents": 1_000, "quantity": quantity,
                        "discountCents": 0, "sourceType": "retail" }],
            "payment": payment,
            "shopProfileSnapshot": { "tradingName": "Tech Shop" },
        })
    }

    pub async fn pay(&self, bill: &CreditBill, cents: i64) {
        self.post(
            &format!("/api/billing/invoices/{}/payments", bill.key),
            json!({ "amountCents": cents, "paymentMethod": "cash" }),
        )
        .await;
    }

    /// Returns `quantity` units, giving goods worth `exchange_cents` in their place when it is not
    /// zero. Gives back the credit note's key.
    pub async fn give_back(&self, bill: &CreditBill, quantity: i64, exchange_cents: i64) -> String {
        let mut body = json!({
            "invoiceKey": bill.key,
            "returnedItems": [{ "name": "Cable", "quantity": quantity,
                                "condition": "resalable", "reason": "defective" }],
            "paymentMethod": "cash",
        });
        if exchange_cents != 0 {
            body["exchangeItems"] = json!([{ "name": "Charger", "unitPriceCents": exchange_cents,
                                             "quantity": 1, "discountCents": 0,
                                             "sourceType": "retail" }]);
        }
        text(&self.post("/api/billing/credit-notes", body).await["key"])
    }

    pub async fn cancel_return(&self, credit_note_key: &str) {
        self.post(
            &format!("/api/billing/credit-notes/{credit_note_key}/void"),
            json!({ "reason": "Entered by mistake" }),
        )
        .await;
    }

    /// Asserts what the customer owes and has bought, and the bill's status, on every screen.
    pub async fn assert_owed(
        &self,
        step: &str,
        bill: &CreditBill,
        owed_cents: i64,
        bought_cents: i64,
        status: &str,
    ) {
        let customer = self
            .get(&format!("/api/customers/{}", self.customer_key))
            .await;
        assert_eq!(
            customer["outstandingBalanceCents"], owed_cents,
            "{step}: customer"
        );
        assert_eq!(
            customer["totalPurchasesCents"], bought_cents,
            "{step}: purchases"
        );

        let invoice = self
            .get(&format!("/api/billing/invoices/{}", bill.key))
            .await;
        assert_eq!(invoice["status"], status, "{step}: bill status");

        let balance = self
            .post(
                "/api/calc/invoice-balance",
                json!({ "invoiceKey": bill.key }),
            )
            .await;
        assert_eq!(
            balance["balanceDueCents"], owed_cents,
            "{step}: bill balance"
        );

        let ledger = format!("/api/customers/{}/ledger", self.customer_key);
        assert_eq!(
            self.get(&ledger).await["balanceDueCents"],
            owed_cents,
            "{step}: ledger"
        );
        let activity = self.get(&format!("{ledger}/activity")).await;
        assert_eq!(
            activity["items"][0]["balanceAfterCents"], owed_cents,
            "{step}: newest activity"
        );

        let stats = self.get("/api/billing/invoices/stats").await;
        assert_eq!(
            stats["outstandingCreditCents"], owed_cents,
            "{step}: billing stats"
        );

        let outstanding = self.get("/api/reports/outstanding").await;
        assert_eq!(
            outstanding["totalOutstandingCents"], owed_cents,
            "{step}: outstanding"
        );
        assert_eq!(
            outstanding["overdueAmountCents"], owed_cents,
            "{step}: overdue"
        );
        let listed: i64 = outstanding["invoices"]
            .as_array()
            .expect("the bills are listed")
            .iter()
            .map(|row| {
                row["balanceDueCents"]
                    .as_i64()
                    .expect("a bill has a balance")
            })
            .sum();
        assert_eq!(listed, owed_cents, "{step}: outstanding list");

        let aging = self.get("/api/reports/analytics/receivables-aging").await;
        assert_eq!(aging["totalOutstandingCents"], owed_cents, "{step}: aging");

        let reminders = self.get("/api/reports/reminders").await;
        assert_eq!(
            reminders["creditOverdueAmountCents"], owed_cents,
            "{step}: reminders"
        );
    }

    /// Every case in turn, each settled before the next so the totals stay those of one bill.
    pub async fn run(&self) {
        // Nothing paid: a return only takes goods off the bill.
        let bill = self.credit_bill(12).await;
        self.assert_owed("sold", &bill, 12_000, 12_000, "pending")
            .await;
        let note = self.give_back(&bill, 2, 0).await;
        self.assert_owed("returned 2", &bill, 10_000, 12_000, "pending")
            .await;
        self.pay(&bill, 4_000).await;
        self.assert_owed("paid 4", &bill, 6_000, 12_000, "partially_paid")
            .await;
        self.cancel_return(&note).await;
        self.assert_owed("return cancelled", &bill, 8_000, 12_000, "partially_paid")
            .await;
        self.give_back(&bill, 2, 0).await;
        // Part paid: the return pays back what was paid first, then takes the rest off the bill.
        self.assert_owed(
            "returned 2 after paying",
            &bill,
            8_000,
            10_000,
            "partially_paid",
        )
        .await;
        self.pay(&bill, 8_000).await;
        self.assert_owed("settled", &bill, 0, 10_000, "paid").await;

        // Fully paid: money is handed back and nothing is owed.
        let note = self.give_back(&bill, 1, 0).await;
        self.assert_owed("returned 1 when settled", &bill, 0, 9_000, "paid")
            .await;
        self.cancel_return(&note).await;
        self.assert_owed("that return cancelled", &bill, 0, 10_000, "paid")
            .await;

        // Goods worth more given in exchange: the difference is paid on the spot, so the bill is
        // owed exactly as before.
        let bill = self.credit_bill(5).await;
        let note = self.give_back(&bill, 1, 1_500).await;
        self.assert_owed("exchanged", &bill, 5_000, 15_500, "partially_paid")
            .await;
        self.cancel_return(&note).await;
        self.assert_owed("exchange cancelled", &bill, 5_000, 15_000, "pending")
            .await;

        // Everything brought back unpaid settles the bill.
        self.give_back(&bill, 5, 0).await;
        self.assert_owed("all returned", &bill, 0, 15_000, "paid")
            .await;

        // A till sale never owes anything.
        let sale = self.till_sale(3).await;
        let note = self.give_back(&sale, 1, 0).await;
        self.assert_owed("till return", &sale, 0, 17_000, "paid")
            .await;
        self.cancel_return(&note).await;
        self.assert_owed("till return cancelled", &sale, 0, 18_000, "paid")
            .await;
    }
}

fn text(value: &Value) -> String {
    value.as_str().expect("the value is a string").to_string()
}

/// Sends one request that must succeed and gives back its `data`.
async fn send(router: &Router, token: &str, method: &str, uri: &str, body: Option<Value>) -> Value {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header(CONTENT_TYPE, "application/json")
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .body(body.map_or_else(Body::empty, |value| Body::from(value.to_string())))
        .expect("the request is well formed");
    let response = router
        .clone()
        .oneshot(request)
        .await
        .expect("the app answers");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("the answer is read");
    let reply: Value = serde_json::from_slice(&bytes).expect("the answer is JSON");
    assert!(status.is_success(), "{method} {uri}: {reply}");
    reply["data"].clone()
}
