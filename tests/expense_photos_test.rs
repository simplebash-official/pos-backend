//! Receipt photos saved on an expense (a kind that no longer exists) are deleted: from a live
//! SQLite database at startup and from a MongoDB database holding several shops. Photos on
//! anything else stay.

mod common;

use mongodb::bson::{Document, doc};
use simplebash_pos_backend::clients::sqlite;
use simplebash_pos_backend::core::logging::SqlLogging;
use simplebash_pos_backend::core::tenancy::TENANT_FIELD;
use simplebash_pos_backend::modules::attachments::migration::migrate_mongo;
use simplebash_pos_backend::modules::inventory::service::stock_batch_migration::Mode;
use sqlx::Executor;

fn photo_row(key: &str, hex: &str, owner_kind: &str) -> String {
    format!(
        "INSERT INTO attachments (key, id, owner_kind, owner_key, file_name, content_type, \
         size_bytes, data_base64, uploaded_by_user_id, uploaded_by_name_snapshot, version, \
         created_at, updated_at) VALUES ('{key}', '65f1a1a1a1a1a1a1a2{hex}', '{owner_kind}', \
         'own_1', 'receipt.jpg', 'image/jpeg', 3, '/9j/', 'usr_1', 'Mgr', 1, \
         '2026-03-12T05:00:00+00:00', '2026-03-12T05:00:00+00:00')"
    )
}

async fn kept_keys(pool: &sqlx::SqlitePool) -> Vec<String> {
    sqlx::query_scalar("SELECT key FROM attachments ORDER BY key")
        .fetch_all(pool)
        .await
        .expect("the photos are read")
}

#[tokio::test]
async fn an_old_sqlite_database_loses_its_expense_photos_and_keeps_the_rest() {
    let path = std::env::temp_dir().join(format!("pos_exp_photos_{}.db", uuid::Uuid::new_v4()));
    let url = format!("sqlite://{}?mode=rwc", path.display());
    let pool = sqlite::connect(&url, SqlLogging::Off)
        .await
        .expect("the database opens");
    // The first start creates the tables; the old rows go in after it, as an old database has them.
    sqlite::init_db(&pool).await.expect("the first start runs");
    for statement in [
        photo_row("att_exp", "000001", "expense"),
        photo_row("att_cash", "000002", "cash_movement"),
        photo_row("att_inc", "000003", "income"),
        photo_row("att_clm", "000004", "warranty_claim"),
    ] {
        pool.execute(statement.as_str())
            .await
            .expect("the old rows are stored");
    }

    sqlite::init_db(&pool).await.expect("the migration runs");
    assert_eq!(kept_keys(&pool).await, ["att_cash", "att_clm", "att_inc"]);

    // A second start changes nothing.
    sqlite::init_db(&pool).await.expect("the second start runs");
    assert_eq!(kept_keys(&pool).await.len(), 3);
    drop(pool);
    common::remove_sqlite_files(&path);
}

async fn raw_photo(app: &common::TestApp, key: &str, shop: &str, owner_kind: &str) {
    app.mongo()
        .collection::<Document>("attachments")
        .insert_one(doc! { "key": key, TENANT_FIELD: shop, "owner_kind": owner_kind })
        .await
        .expect("the photo is stored");
}

async fn photo_count(app: &common::TestApp) -> u64 {
    app.mongo()
        .collection::<Document>("attachments")
        .count_documents(doc! {})
        .await
        .expect("the photos are counted")
}

#[tokio::test]
async fn a_mongo_database_loses_the_expense_photos_of_every_shop() {
    let app = common::spawn_app_isolated().await;
    raw_photo(&app, "att_a", "shop_a", "expense").await;
    raw_photo(&app, "att_b", "shop_b", "expense").await;
    raw_photo(&app, "att_c", "shop_a", "income").await;
    raw_photo(&app, "att_d", "shop_b", "cash_movement").await;

    // A dry run counts and deletes nothing.
    let report = migrate_mongo(app.mongo(), Mode::DryRun)
        .await
        .expect("the dry run works");
    assert_eq!(report.photos, 2);
    assert_eq!(photo_count(&app).await, 4);

    let report = migrate_mongo(app.mongo(), Mode::Apply)
        .await
        .expect("the migration works");
    assert_eq!(report.photos, 2);
    assert_eq!(photo_count(&app).await, 2);

    // A second run finds nothing to do.
    let report = migrate_mongo(app.mongo(), Mode::Apply)
        .await
        .expect("the second run works");
    assert_eq!(report.photos, 0);
    app.mongo().drop().await.ok();
}
