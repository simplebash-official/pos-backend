//! The figures several screens show must agree: days are the shop's days, a chosen period is the
//! period every table uses, returned goods are not sales, and a cached report follows a change to
//! any bill in it. Each scenario runs on SQLite and MongoDB.

mod common;

use axum::body::Body;
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE, IF_MATCH};
use axum::http::{Request, StatusCode};
use chrono::{DateTime, Datelike, Duration, NaiveDate, Utc};
use mongodb::bson::{DateTime as BsonDateTime, Document, doc};
use serde_json::{Value, json};
use simplebash_pos_backend::clients::db::Db;
use simplebash_pos_backend::core::constants::roles;
use simplebash_pos_backend::core::utils::{shop_day, shop_midnight};
use simplebash_pos_backend::domain::users::Role;
use tower::ServiceExt;

struct Shop<'a> {
    app: &'a common::TestApp,
    admin: String,
    customer: String,
    cable: String,
    phone_cover: String,
}

fn text(value: &Value) -> String {
    value.as_str().expect("the value is a string").to_string()
}

fn today() -> NaiveDate {
    shop_day(Utc::now())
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
            customer: String::new(),
            cable: String::new(),
            phone_cover: String::new(),
        };
        let customer = json!({ "name": "Nimal Perera", "primaryPhone": "0771234567" });
        shop.customer = text(&shop.create("/api/customers", customer).await["key"]);
        let category = json!({ "name": "Parts", "icon": "Box", "color": "blue",
                               "subcategories": ["Items"] });
        let category = shop.create("/api/inventory/categories", category).await;
        let product = |name: &str, price: i64| {
            json!({ "name": name, "minStockThreshold": 1, "categoryKey": category["key"],
                    "subcategoryKey": category["subcategories"][0]["key"],
                    "warranty": { "coverage": { "kind": "none" } },
                    "openingStock": { "quantity": 50, "unitCostCents": 100,
                                      "sellingPriceCents": price } })
        };
        let products = "/api/inventory/products";
        shop.cable = text(&shop.create(products, product("Cable", 500)).await["key"]);
        shop.phone_cover = text(&shop.create(products, product("Cover", 800)).await["key"]);
        shop
    }

    async fn send(
        &self,
        method: &str,
        uri: &str,
        version: Option<i64>,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut request = Request::builder()
            .method(method)
            .uri(uri)
            .header(CONTENT_TYPE, "application/json")
            .header(AUTHORIZATION, format!("Bearer {}", self.admin));
        if let Some(version) = version {
            request = request.header(IF_MATCH, version.to_string());
        }
        let request = request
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
        let answer = serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| panic!("{uri}: {status} {}", String::from_utf8_lossy(&bytes)));
        (status, answer)
    }

    async fn create(&self, uri: &str, body: Value) -> Value {
        let (status, answer) = self.send("POST", uri, None, Some(body)).await;
        assert!(status.is_success(), "{uri}: {status} {answer}");
        answer["data"].clone()
    }

    async fn get(&self, uri: &str) -> Value {
        let (status, answer) = self.send("GET", uri, None, None).await;
        assert_eq!(status, StatusCode::OK, "{uri}: {answer}");
        answer["data"].clone()
    }

    /// Sells `quantity` of `product`; `credit` leaves it all unpaid. Gives back the bill.
    async fn sell(&self, product: &str, price: i64, quantity: i64, credit: bool) -> Value {
        let mut payment = json!({ "paymentMethod": "cash", "advances": [], "isCredit": credit });
        if credit {
            payment["dueDate"] = json!("2099-01-01");
        } else {
            payment["amountReceivedCents"] = json!(quantity * price);
        }
        let sale = json!({
            "staff": { "cashierName": "Cashier Alice" },
            "customer": { "customerKey": self.customer },
            "items": [{ "productKey": product, "sellingPriceCents": price, "quantity": quantity,
                        "discountCents": 0, "sourceType": "retail" }],
            "payment": payment,
            "shopProfileSnapshot": { "tradingName": "Tech Shop" },
        });
        self.create("/api/billing/sales", sale).await["invoice"].clone()
    }

    /// Writes `fields` straight onto a stored bill, for a bill made or due on another day.
    async fn rewrite_bill(&self, bill: &Value, made: DateTime<Utc>, due: Option<NaiveDate>) {
        let key = bill["key"].as_str().expect("a bill has a key");
        let due = due.map(|day| day.to_string());
        match &self.app.db_handle {
            Db::Sqlite(pool) => {
                sqlx::query("UPDATE invoices SET created_at = ?, due_date = ? WHERE key = ?")
                    .bind(made.to_rfc3339())
                    .bind(due)
                    .bind(key)
                    .execute(pool)
                    .await
                    .expect("the bill is rewritten");
            }
            Db::Mongo(db) => {
                db.collection::<Document>("invoices")
                    .update_one(
                        doc! { "key": key },
                        doc! { "$set": { "created_at": BsonDateTime::from_chrono(made),
                        "due_date": due } },
                    )
                    .await
                    .expect("the bill is rewritten");
            }
        }
    }
}

/// The first day of last month, a period no bill of today falls in.
fn last_month_first() -> NaiveDate {
    let this_month = today().with_day(1).expect("a month has a first day");
    this_month
        .pred_opt()
        .and_then(|day| day.with_day(1))
        .expect("last month has a first day")
}

async fn daily_sales_scenario(app: &common::TestApp) {
    let shop = Shop::new(app).await;
    let day = last_month_first() + Duration::days(9);
    let early = shop.sell(&shop.cable, 500, 2, false).await;
    // One o'clock at night: still the day before in UTC.
    shop.rewrite_bill(&early, shop_midnight(day) + Duration::hours(1), None)
        .await;
    shop.sell(&shop.cable, 500, 1, false).await;

    for uri in [
        format!("/api/reports/daily-sales?date={day}"),
        format!("/api/reports/daily-sales?from={day}&to={day}"),
        "/api/reports/daily-sales?preset=last_month".to_string(),
    ] {
        let report = shop.get(&uri).await;
        let rows = report["summaries"].as_array().expect("a list");
        assert_eq!(rows.len(), 1, "{uri}: {report}");
        assert_eq!(rows[0]["date"], day.to_string(), "{uri}");
        assert_eq!(report["totalSalesCents"], 1_000, "{uri}");
    }

    let feed = shop
        .get("/api/reports/engine/feed?section=sales&preset=last_month")
        .await;
    assert_eq!(
        feed["sales"]["dailySales"]["totalSalesCents"], 1_000,
        "the daily table covers the chosen period: {feed}"
    );
    let today_only = shop.get("/api/reports/daily-sales").await;
    assert_eq!(today_only["totalSalesCents"], 500, "{today_only}");
}

async fn aging_scenario(app: &common::TestApp) {
    let shop = Shop::new(app).await;
    let made = Utc::now() - Duration::days(70);
    let late = shop.sell(&shop.cable, 500, 2, true).await;
    shop.rewrite_bill(&late, made, Some(today() - Duration::days(1)))
        .await;
    let not_due = shop.sell(&shop.cable, 500, 1, true).await;
    shop.rewrite_bill(&not_due, made, Some(today())).await;

    let aging = shop.get("/api/reports/analytics/receivables-aging").await;
    let amounts: Vec<i64> = aging["buckets"]
        .as_array()
        .expect("a list")
        .iter()
        .map(|bucket| bucket["amountCents"].as_i64().expect("an amount"))
        .collect();
    assert_eq!(amounts, [500, 1_000, 0, 0, 0], "{aging}");
    assert_eq!(
        aging["topDebtors"],
        json!([]),
        "one day late is no old debt"
    );

    let tomorrow = today() + Duration::days(1);
    let later = shop
        .get(&format!(
            "/api/reports/analytics/receivables-aging?asOf={tomorrow}"
        ))
        .await;
    assert_eq!(later["buckets"][0]["amountCents"], 0, "{later}");
    assert_eq!(later["buckets"][1]["amountCents"], 1_500, "{later}");

    let overdue = shop.get("/api/billing/invoices?status=overdue").await;
    assert_eq!(overdue["total"], 1, "{overdue}");
    assert_eq!(overdue["invoices"][0]["key"], late["key"]);
    assert_eq!(overdue["invoices"][0]["isOverdue"], true);

    let outstanding = shop.get("/api/reports/outstanding?limit=1&page=2").await;
    assert_eq!(outstanding["totalCreditInvoicesCount"], 2);
    assert_eq!(outstanding["overdueInvoicesCount"], 1);
    assert_eq!(outstanding["overdueAmountCents"], 1_000);
    assert_eq!(outstanding["total"], 2);
    assert_eq!(
        outstanding["invoices"].as_array().expect("a list").len(),
        1,
        "the second page: {outstanding}"
    );
    for (search, found) in [("nimal", 2), ("0771", 2), ("somebody else", 0)] {
        let search = search.replace(' ', "%20");
        let list = shop
            .get(&format!("/api/reports/outstanding?search={search}"))
            .await;
        assert_eq!(list["total"], found, "{search}: {list}");
    }
}

async fn cache_scenario(app: &common::TestApp) {
    let shop = Shop::new(app).await;
    let first = last_month_first();
    let old = shop.sell(&shop.cable, 500, 2, false).await;
    shop.rewrite_bill(&old, shop_midnight(first) + Duration::hours(12), None)
        .await;
    let revenue = |feed: &Value| {
        feed["overview"]["summary"]["current"]["totalRevenueCents"]
            .as_i64()
            .unwrap_or_else(|| panic!("no revenue in {feed}"))
    };

    let until_today = format!(
        "/api/reports/engine/feed?section=overview&preset=custom&from={first}&to={}",
        today()
    );
    let closed = "/api/reports/engine/feed?section=overview&preset=last_month";
    assert_eq!(revenue(&shop.get(&until_today).await), 1_000);
    assert_eq!(revenue(&shop.get(closed).await), 1_000);

    shop.sell(&shop.phone_cover, 800, 1, false).await;
    assert_eq!(
        revenue(&shop.get(&until_today).await),
        1_800,
        "a new sale shows in a range that ends today"
    );

    let key = text(&old["key"]);
    shop.create(
        &format!("/api/billing/invoices/{key}/void"),
        json!({ "reason": "Entered twice" }),
    )
    .await;
    assert_eq!(
        revenue(&shop.get(closed).await),
        0,
        "a voided bill leaves the closed month it was in"
    );

    let products = |limit: u32| {
        format!("/api/reports/engine/feed?section=sales&preset=today&limit={limit}&sortBy=quantity")
    };
    shop.sell(&shop.cable, 500, 1, false).await;
    for limit in [1, 2] {
        let feed = shop.get(&products(limit)).await;
        let listed = feed["sales"]["topProducts"]["products"]
            .as_array()
            .expect("a list")
            .len();
        assert_eq!(listed, limit as usize, "each limit is its own answer");
    }
}

async fn best_seller_scenario(app: &common::TestApp) {
    let shop = Shop::new(app).await;
    let bill = shop.sell(&shop.cable, 500, 5, false).await;
    let refund = json!({
        "invoiceKey": bill["key"], "paymentMethod": "cash",
        "returnedItems": [{ "productKey": shop.cable, "quantity": 4, "reason": "defective",
                            "condition": "resalable" }],
    });
    shop.create("/api/billing/credit-notes", refund).await;
    // The same product under a new name is still one product.
    let list = shop.get("/api/inventory/products?search=Cable").await;
    let product = &list["items"][0];
    let uri = format!("/api/inventory/products/{}", text(&product["id"]));
    let mut renamed = product.clone();
    renamed["name"] = json!("Cable 1m");
    let version = product["version"].as_i64();
    let (status, answer) = shop.send("PUT", &uri, version, Some(renamed)).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    shop.sell(&shop.cable, 500, 1, false).await;

    let pulse = shop.get("/api/reports/dashboard-pulse").await;
    let home = shop.get("/api/reports/home/movers").await;
    let top = shop.get("/api/reports/top-products?preset=today").await;
    assert_eq!(pulse["fastMovers"][0]["soldTodayUnits"], 2, "{pulse}");
    assert_eq!(home["movers"][0]["unitsSold"], 2, "{home}");
    assert_eq!(
        top["products"].as_array().expect("a list").len(),
        1,
        "{top}"
    );
    assert_eq!(top["products"][0]["unitsSold"], 2);
    assert_eq!(top["products"][0]["totalRevenueCents"], 1_000);
    assert_eq!(top["products"][0]["name"], "Cable 1m", "its latest name");
}

async fn payment_split_scenario(app: &common::TestApp) {
    let shop = Shop::new(app).await;
    let advance = json!({ "customerKey": shop.customer, "amountCents": 300,
                          "paymentMethod": "online", "reference": "TRF-1" });
    let advance = shop.create("/api/advances", advance).await;
    let sale = json!({
        "staff": { "cashierName": "Cashier Alice" },
        "customer": { "customerKey": shop.customer },
        "items": [{ "productKey": shop.cable, "sellingPriceCents": 500, "quantity": 2,
                    "discountCents": 0, "sourceType": "retail" }],
        "payment": { "paymentMethod": "cash", "isCredit": false, "amountReceivedCents": 700,
                     "advances": [{ "advanceKey": advance["key"], "amountCents": 300 }] },
        "shopProfileSnapshot": { "tradingName": "Tech Shop" },
    });
    shop.create("/api/billing/sales", sale).await;

    let split = shop
        .get("/api/reports/analytics/payment-methods?preset=today")
        .await;
    assert_eq!(split["breakdown"]["cashCents"], 700, "{split}");
    assert_eq!(split["breakdown"]["advanceCents"], 300);
    assert_eq!(split["totalCents"], 1_000, "the parts add up to the sales");
}

async fn shift_dates_scenario(app: &common::TestApp) {
    let shop = Shop::new(app).await;
    let category = shop.get("/api/cash-categories?movementType=add_cash").await;
    let category = category
        .as_array()
        .expect("a list")
        .iter()
        .find(|row| row["requiresCustomLabel"] != true)
        .expect("a category to file cash under");
    let session = shop.get("/api/sessions/current").await;
    let movement = json!({ "movementType": "add_cash", "amountCents": 500,
                           "categoryKey": category["key"], "sessionKey": session["key"],
                           "terminalId": session["terminalId"] });
    shop.create("/api/sessions/movements", movement).await;

    let (yesterday, tomorrow) = (today() - Duration::days(1), today() + Duration::days(1));
    let today = today();
    for (range, found) in [
        (format!("from={today}&to={today}"), true),
        (format!("from={yesterday}"), true),
        (format!("to={yesterday}"), false),
        (format!("from={tomorrow}"), false),
    ] {
        for list in ["/api/sessions", "/api/sessions/movements"] {
            let answer = shop.get(&format!("{list}?{range}")).await;
            let total = answer["total"].as_u64().expect("a count");
            assert_eq!(total > 0, found, "{list}?{range}: {answer}");
        }
    }
    let (status, _) = shop
        .send("GET", "/api/sessions?from=soon", None, None)
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

macro_rules! on_both_engines {
    ($($scenario:ident: $sqlite:ident, $mongo:ident;)*) => {$(
        #[tokio::test]
        async fn $sqlite() {
            $scenario(&common::spawn_app_sqlite().await).await;
        }

        #[tokio::test]
        async fn $mongo() {
            let app = common::spawn_app_isolated().await;
            $scenario(&app).await;
            app.mongo().drop().await.expect("the test database is dropped");
        }
    )*};
}

on_both_engines! {
    daily_sales_scenario: daily_sales_follow_the_period_on_sqlite,
        daily_sales_follow_the_period_on_mongo;
    aging_scenario: debts_age_from_their_due_date_on_sqlite,
        debts_age_from_their_due_date_on_mongo;
    cache_scenario: cached_reports_follow_every_bill_on_sqlite,
        cached_reports_follow_every_bill_on_mongo;
    best_seller_scenario: best_sellers_agree_on_sqlite, best_sellers_agree_on_mongo;
    payment_split_scenario: the_payment_split_adds_up_on_sqlite,
        the_payment_split_adds_up_on_mongo;
    shift_dates_scenario: shifts_and_movements_filter_by_shop_day_on_sqlite,
        shifts_and_movements_filter_by_shop_day_on_mongo;
}

/// "Today" is the shop's day everywhere: from midnight to 05:30 the UTC date is still yesterday.
#[test]
fn no_code_takes_today_from_the_utc_date() {
    fn visit(dir: &std::path::Path, found: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).expect("the folder reads") {
            let path = entry.expect("the entry reads").path();
            if path.is_dir() {
                visit(&path, found);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                let source = std::fs::read_to_string(&path).expect("the file reads");
                let squeezed: String = source.split_whitespace().collect();
                if squeezed.contains("Utc::now().date_naive()")
                    || squeezed.contains("Utc::now().format(\"%Y-%m-%d\")")
                {
                    found.push(path.display().to_string());
                }
            }
        }
    }
    let mut found = Vec::new();
    visit(
        std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src")),
        &mut found,
    );
    assert!(found.is_empty(), "use core::utils::shop_today: {found:?}");
}
