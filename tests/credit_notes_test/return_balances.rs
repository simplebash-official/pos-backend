//! What customers owe after returns, on MongoDB.

use crate::common::{self, ReturnBalances};
use crate::helpers::admin_token;
use mongodb::bson::{Document, doc};
use simplebash_pos_backend::modules::billing::migration::{
    CustomerCorrection, repair_return_balances_mongo,
};
use simplebash_pos_backend::modules::inventory::service::stock_batch_migration::Mode;

#[tokio::test]
async fn mongo_returns_lower_what_a_customer_owes_on_every_screen() {
    let app = common::spawn_app_isolated().await;
    let token = admin_token(&app.config);
    ReturnBalances::new(&app.router, &token).await.run().await;
    app.mongo()
        .drop()
        .await
        .expect("the test database is dropped");
}

#[tokio::test]
async fn mongo_repair_corrects_what_customers_owe_after_old_returns() {
    let app = common::spawn_app_isolated().await;
    let token = admin_token(&app.config);
    let shop = ReturnBalances::new(&app.router, &token).await;
    let bill = shop.credit_bill(12).await;
    shop.give_back(&bill, 2, 0).await;
    shop.pay(&bill, 10_000).await;

    // Make the database look like one written before returns lowered what is owed.
    let db = app.mongo();
    let set = async |collection: &str, old: Document| {
        db.collection::<Document>(collection)
            .update_many(doc! {}, doc! { "$set": old })
            .await
            .expect("the old figures are written");
    };
    set("customers", doc! { "outstanding_balance_cents": 2_000_i64 }).await;
    set("invoices", doc! { "status": "partially_paid" }).await;

    let expected = vec![CustomerCorrection {
        customer_key: shop.customer_key().to_string(),
        name: "Nimal Perera".to_string(),
        old_owed_cents: 2_000,
        new_owed_cents: 0,
        old_purchases_cents: 12_000,
        new_purchases_cents: 12_000,
    }];
    let run = async |mode: Mode| {
        repair_return_balances_mongo(db, mode)
            .await
            .expect("the repair runs")
    };
    assert_eq!(run(Mode::DryRun).await.corrections, expected);
    // The dry run changed nothing, so applying finds the same.
    let applied = run(Mode::Apply).await;
    assert_eq!((applied.bills, applied.corrections), (1, expected));
    shop.assert_owed("corrected", &bill, 0, 12_000, "paid")
        .await;
    assert_eq!(run(Mode::Apply).await.corrections, Vec::new());
    db.drop().await.expect("the test database is dropped");
}
