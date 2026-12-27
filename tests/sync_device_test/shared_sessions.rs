//! Device-side (SQLite) Sync v2 tests for shared shop sessions, shop profiles,
//! drawer state, cash movements, offline blocks, capture triggers, and derived recompute.

use axum::http::StatusCode;
use serde_json::{Value, json};
use simplebash_pos_backend::domain::cash_categories::category_key;
use simplebash_pos_backend::domain::sessions::CashMovementType;
use simplebash_pos_backend::modules::settings::service::{SHOP_PROFILE_KEY, ensure_shop_profile};

use crate::helpers::{Device, as_pulled, assert_same_data, table_rows};

async fn ack_outbox(dev: &Device) {
    dev.sync(
        "POST",
        "/api/sync/outbox/ack",
        Some(json!({ "upToSeq": 1_000_000 })),
    )
    .await;
}

async fn store_block(dev: &Device, name: &str, prefix: &str, start: u64, end: u64) {
    dev.sync(
        "POST",
        "/api/sync/blocks",
        Some(json!({
            "name": name,
            "prefix": prefix,
            "padding": 6,
            "start": start,
            "end": end,
            "expiresAt": "2099-01-01T00:00:00Z"
        })),
    )
    .await;
}

#[tokio::test]
async fn session_and_cash_movement_blocks_and_offline_fallback() {
    let dev = Device::new().await;
    dev.sync(
        "POST",
        "/api/sync/enable",
        Some(json!({ "deviceId": "dev_blk001" })),
    )
    .await;
    ensure_shop_profile(&dev.app.db_handle, Some("Block Shop"))
        .await
        .expect("shop profile initializes");

    store_block(&dev, "session", "SES-", 100, 101).await;
    // Desktop agent reserves under camelCase "cashMovement"; backend uses "cash_movement".
    store_block(&dev, "cashMovement", "CSH-", 200, 201).await;

    let open1 = dev
        .api(
            "POST",
            "/api/sessions/open",
            Some(json!({ "terminalId": "term_1", "openingFloatCents": 5000 })),
        )
        .await;
    let ses1_key = open1["data"]["key"].as_str().expect("key").to_string();
    assert_eq!(open1["data"]["sessionNumber"], "SES-000100");

    let add_cat = category_key(CashMovementType::AddCash, "Change float top-up");
    let mut numbers = Vec::new();
    for amount in [1000, 500, 300] {
        let mov = dev
            .api(
                "POST",
                "/api/sessions/movements",
                Some(json!({
                    "movementType": "add_cash",
                    "amountCents": amount,
                    "sessionKey": ses1_key,
                    "terminalId": "term_1",
                    "categoryKey": add_cat,
                })),
            )
            .await;
        numbers.push(
            mov["data"]["movementNumber"]
                .as_str()
                .expect("movementNumber")
                .to_string(),
        );
    }
    assert_eq!(numbers[0], "CSH-000200");
    assert_eq!(numbers[1], "CSH-000201");
    assert_eq!(numbers[2], "CSH-Dblk0-000001");

    dev.api(
        "POST",
        &format!("/api/sessions/{ses1_key}/close"),
        Some(json!({
            "countedCashCents": 6800,
            "closingFloatCents": 0,
            "cashDropToSafeCents": 6800
        })),
    )
    .await;

    let open2 = dev
        .api(
            "POST",
            "/api/sessions/open",
            Some(json!({ "terminalId": "term_1", "openingFloatCents": 0 })),
        )
        .await;
    let ses2_key = open2["data"]["key"].as_str().expect("key").to_string();
    assert_eq!(open2["data"]["sessionNumber"], "SES-000101");

    dev.api(
        "POST",
        &format!("/api/sessions/{ses2_key}/close"),
        Some(json!({
            "countedCashCents": 0,
            "closingFloatCents": 0,
            "cashDropToSafeCents": 0
        })),
    )
    .await;

    let open3 = dev
        .api(
            "POST",
            "/api/sessions/open",
            Some(json!({ "terminalId": "term_1", "openingFloatCents": 0 })),
        )
        .await;
    assert_eq!(open3["data"]["sessionNumber"], "SES-Dblk0-000001");
}

#[tokio::test]
async fn shop_profile_drawer_session_and_movement_sync_derived_sqlite_and_late_movements() {
    let a = Device::new().await;
    let b = Device::new().await;
    for (dev, id) in [(&a, "dev_sqlite_a"), (&b, "dev_sqlite_b")] {
        dev.sync("POST", "/api/sync/enable", Some(json!({ "deviceId": id })))
            .await;
        ack_outbox(dev).await;
    }

    ensure_shop_profile(&a.app.db_handle, Some("Initial Shop"))
        .await
        .expect("shop profile initializes");
    a.api(
        "PUT",
        "/api/settings/shop-profile",
        Some(json!({
            "tradingName": "Shared SQLite Shop",
            "addressLines": ["No 5, Kings St", "Kandy"],
            "allowSharedUserSessions": true
        })),
    )
    .await;

    a.api(
        "POST",
        "/api/users",
        Some(json!({
            "name": "Manager PIN",
            "username": "mgr_pin",
            "password": "Password123!",
            "role": "manager",
        })),
    )
    .await;
    let mgr_login = a
        .api(
            "POST",
            "/api/auth/login",
            Some(json!({ "username": "mgr_pin", "password": "Password123!" })),
        )
        .await;
    let mgr_token = mgr_login["data"]["token"].as_str().expect("token");
    let (pin_status, pin_body) = a
        .call(
            "POST",
            "/api/auth/set-pin",
            Some(json!({ "pin": "1234" })),
            Some(mgr_token),
        )
        .await;
    assert_eq!(pin_status, StatusCode::OK, "set-pin: {pin_body}");

    let cat = a
        .api(
            "POST",
            "/api/inventory/categories",
            Some(json!({ "name": "Parts", "icon": "Box", "color": "blue" })),
        )
        .await;
    let cat_key = cat["data"]["key"].as_str().expect("key").to_string();
    let sub = a
        .api(
            "POST",
            &format!("/api/inventory/categories/{cat_key}/subcategories"),
            Some(json!({ "name": "Cables" })),
        )
        .await;
    let sub_key = sub["data"]["subcategories"][0]["key"]
        .as_str()
        .expect("key")
        .to_string();
    let prod = a
        .api(
            "POST",
            "/api/inventory/products",
            Some(json!({
                "name": "USB Cable",
                "categoryKey": cat_key,
                "subcategoryKey": sub_key,
                "warranty": { "coverage": { "kind": "none" } },
                "minStockThreshold": 2,
                "openingStock": { "quantity": 20, "unitCostCents": 400, "sellingPriceCents": 1000 }
            })),
        )
        .await;
    let prod_key = prod["data"]["key"].as_str().expect("key").to_string();
    let cust = a
        .api(
            "POST",
            "/api/customers",
            Some(json!({ "name": "Kamal", "primaryPhone": "0771112223" })),
        )
        .await;
    let cust_key = cust["data"]["key"].as_str().expect("key").to_string();

    let open = a
        .api(
            "POST",
            "/api/sessions/open",
            Some(json!({ "terminalId": "term_a", "openingFloatCents": 10000 })),
        )
        .await;
    let ses_key = open["data"]["key"].as_str().expect("key").to_string();

    // Cash sale qty 2 @ 1000 = 2000; later return 1 -> 1000 refund
    let cash_sale = a
        .api(
            "POST",
            "/api/billing/sales",
            Some(json!({
                "staff": { "cashierName": "A" },
                "items": [{ "productKey": prod_key, "sellingPriceCents": 1000, "quantity": 2, "discountCents": 0, "sourceType": "retail" }],
                "payment": { "paymentMethod": "cash", "advances": [], "isCredit": false, "amountReceivedCents": 2000 },
                "shopProfileSnapshot": { "tradingName": "Shared SQLite Shop" }
            })),
        )
        .await;
    let cash_inv_key = cash_sale["data"]["invoice"]["key"]
        .as_str()
        .expect("key")
        .to_string();

    a.api(
        "POST",
        "/api/billing/sales",
        Some(json!({
            "staff": { "cashierName": "A" },
            "items": [{ "productKey": prod_key, "sellingPriceCents": 1000, "quantity": 2, "discountCents": 0, "sourceType": "retail" }],
            "payment": { "paymentMethod": "card", "advances": [], "isCredit": false, "amountReceivedCents": 2000 },
            "shopProfileSnapshot": { "tradingName": "Shared SQLite Shop" }
        })),
    )
    .await;
    a.api(
        "POST",
        "/api/billing/sales",
        Some(json!({
            "staff": { "cashierName": "A" },
            "items": [{ "productKey": prod_key, "sellingPriceCents": 1000, "quantity": 1, "discountCents": 0, "sourceType": "retail" }],
            "payment": { "paymentMethod": "online", "advances": [], "isCredit": false, "amountReceivedCents": 1000 },
            "shopProfileSnapshot": { "tradingName": "Shared SQLite Shop" }
        })),
    )
    .await;
    a.api(
        "POST",
        "/api/billing/sales",
        Some(json!({
            "customer": { "customerKey": cust_key },
            "staff": { "cashierName": "A" },
            "items": [{ "productKey": prod_key, "sellingPriceCents": 1000, "quantity": 4, "discountCents": 0, "sourceType": "retail" }],
            "payment": { "paymentMethod": "cash", "advances": [], "isCredit": true, "amountReceivedCents": 1000, "depositMethod": "cash", "dueDate": "2099-01-01" },
            "shopProfileSnapshot": { "tradingName": "Shared SQLite Shop" }
        })),
    )
    .await;
    a.api(
        "POST",
        "/api/billing/credit-notes",
        Some(json!({
            "invoiceKey": cash_inv_key,
            "returnedItems": [{ "productKey": prod_key, "quantity": 1, "condition": "resalable", "reason": "defective" }],
            "paymentMethod": "cash"
        })),
    )
    .await;

    let add_mov = a
        .api(
            "POST",
            "/api/sessions/movements",
            Some(json!({
                "movementType": "add_cash",
                "amountCents": 1200,
                "sessionKey": ses_key,
                "terminalId": "term_a",
                "categoryKey": category_key(CashMovementType::AddCash, "Change float top-up")
            })),
        )
        .await;
    let add_key = add_mov["data"]["key"].as_str().expect("key").to_string();
    a.api(
        "POST",
        &format!("/api/sessions/movements/{add_key}/reverse"),
        Some(json!({ "reason": "Undo duplicate float add" })),
    )
    .await;
    a.api(
        "POST",
        "/api/sessions/movements",
        Some(json!({
            "movementType": "petty_expense",
            "amountCents": 700,
            "sessionKey": ses_key,
            "terminalId": "term_a",
            "categoryKey": category_key(CashMovementType::PettyExpense, "Tea and refreshments")
        })),
    )
    .await;
    a.api(
        "POST",
        "/api/sessions/movements",
        Some(json!({
            "movementType": "owner_withdrawal",
            "amountCents": 400,
            "sessionKey": ses_key,
            "terminalId": "term_a",
            "payeeName": "Owner",
            "categoryKey": category_key(CashMovementType::OwnerWithdrawal, "Personal use")
        })),
    )
    .await;
    a.api(
        "POST",
        "/api/sessions/movements",
        Some(json!({
            "movementType": "cash_drop",
            "amountCents": 600,
            "sessionKey": ses_key,
            "terminalId": "term_a",
            "categoryKey": category_key(CashMovementType::CashDrop, "To safe")
        })),
    )
    .await;

    let outbox1 = a.drain_outbox().await;
    ack_outbox(&a).await;
    let mut changes1 = as_pulled(&outbox1);

    // Check boolean wire fidelity from clients_sqlite allowlist
    let profile_rec = changes1
        .iter()
        .find(|c| c["resource"] == "shopProfiles")
        .expect("shopProfiles outbox record");
    assert_eq!(
        profile_rec["payload"]["allowSharedUserSessions"],
        Value::Bool(true)
    );
    assert_eq!(
        profile_rec["payload"]["allowStaffMultiDeviceSessions"],
        Value::Bool(false)
    );
    assert_eq!(
        profile_rec["payload"]["addressLines"],
        json!(["No 5, Kings St", "Kandy"])
    );
    let sess_rec = changes1
        .iter()
        .find(|c| c["resource"] == "registerSessions")
        .expect("registerSessions outbox record");
    assert_eq!(sess_rec["payload"]["hasLateMovements"], Value::Bool(false));
    let mov_rec = changes1
        .iter()
        .find(|c| c["resource"] == "cashMovements")
        .expect("cashMovements outbox record");
    assert_eq!(mov_rec["payload"]["recordedLate"], Value::Bool(false));

    // Corrupt derived values in transit to verify derived_sqlite recomputes from ledger
    for ch in &mut changes1 {
        match ch["resource"].as_str().expect("resource") {
            "registerSessions" => {
                ch["payload"]["totalCashSalesCents"] = json!(999_999);
                ch["payload"]["totalPayInCents"] = json!(888_888);
                ch["payload"]["expectedCashCents"] = json!(777_777);
            }
            "drawerState" => {
                ch["payload"]["currentBalanceCents"] = json!(1);
            }
            _ => {}
        }
    }

    b.sync(
        "POST",
        "/api/sync/apply",
        Some(json!({ "mode": "incremental", "changes": changes1 })),
    )
    .await;
    assert_eq!(b.pending_out().await, 0);
    assert_same_data(&a, &b).await;

    let b_sessions = table_rows(b.pool(), "register_sessions").await;
    assert_eq!(b_sessions.len(), 1);
    assert_eq!(b_sessions[0]["total_cash_sales_cents"], 3000);
    assert_eq!(b_sessions[0]["total_card_sales_cents"], 2000);
    assert_eq!(b_sessions[0]["total_online_sales_cents"], 1000);
    assert_eq!(b_sessions[0]["total_credit_sales_cents"], 3000);
    assert_eq!(b_sessions[0]["total_cash_refunds_cents"], 1000);
    assert_eq!(b_sessions[0]["total_pay_in_cents"], 0);
    assert_eq!(b_sessions[0]["total_pay_out_cents"], 700);
    assert_eq!(b_sessions[0]["total_owner_withdrawals_cents"], 400);
    assert_eq!(b_sessions[0]["total_cash_drops_cents"], 600);
    assert!(b_sessions[0]["expected_cash_cents"].is_null());

    let b_drawers = table_rows(b.pool(), "drawer_state").await;
    assert_eq!(b_drawers[0]["key"], "shop");
    // 10000 + 3000 - 1000 - 700 - 400 - 600 = 10300
    assert_eq!(b_drawers[0]["current_balance_cents"], 10300);

    // Phase 2: close session with variance -300 and add between-shift movement
    a.api(
        "POST",
        &format!("/api/sessions/{ses_key}/close"),
        Some(json!({
            "countedCashCents": 10000,
            "closingFloatCents": 6000,
            "cashDropToSafeCents": 4000,
            "varianceReason": "Till short 300"
        })),
    )
    .await;
    a.api(
        "POST",
        "/api/sessions/movements",
        Some(json!({
            "movementType": "petty_expense",
            "amountCents": 500,
            "sessionKey": null,
            "terminalId": "term_a",
            "categoryKey": category_key(CashMovementType::PettyExpense, "Tea and refreshments")
        })),
    )
    .await;

    let changes2 = as_pulled(&a.drain_outbox().await);
    ack_outbox(&a).await;
    b.sync(
        "POST",
        "/api/sync/apply",
        Some(json!({ "mode": "incremental", "changes": changes2 })),
    )
    .await;
    assert_same_data(&a, &b).await;

    let b_closed = &table_rows(b.pool(), "register_sessions").await[0];
    assert_eq!(b_closed["status"], "closed");
    assert_eq!(b_closed["expected_cash_cents"], 10300);
    assert_eq!(b_closed["cash_variance_cents"], -300);
    let b_drawer_closed = &table_rows(b.pool(), "drawer_state").await[0];
    assert_eq!(b_drawer_closed["current_balance_cents"], 5500);

    // Phase 3: apply a late movement recorded against the closed shift
    let mut late_mov = changes2
        .iter()
        .find(|c| c["resource"] == "cashMovements")
        .expect("movement in changes2")
        .clone();
    late_mov["key"] = json!("mov_late_sqlite");
    late_mov["payload"]["id"] = json!("mov_late_sqlite");
    late_mov["payload"]["key"] = json!("mov_late_sqlite");
    late_mov["payload"]["movementNumber"] = json!("CSH-LATE-1");
    late_mov["payload"]["movementType"] = json!("owner_withdrawal");
    late_mov["payload"]["amountCents"] = json!(300);
    late_mov["payload"]["sessionKey"] = json!(ses_key);
    late_mov["payload"]["recordedLate"] = json!(true);
    late_mov["payload"]["originalVarianceSessionKey"] = json!(ses_key);
    late_mov["seq"] = json!(999);

    b.sync(
        "POST",
        "/api/sync/apply",
        Some(json!({ "mode": "incremental", "changes": [late_mov] })),
    )
    .await;
    let b_after_late = &table_rows(b.pool(), "register_sessions").await[0];
    assert_eq!(b_after_late["has_late_movements"], Value::Bool(true));
    assert_eq!(b_after_late["total_owner_withdrawals_cents"], 700);
    assert_eq!(b_after_late["expected_cash_cents"], 10000);
    assert_eq!(b_after_late["cash_variance_cents"], 0);
}

#[tokio::test]
async fn offline_dual_open_shared_sessions_records_sqlite_conflict_and_converges() {
    let a = Device::new().await;
    let b = Device::new().await;
    for (dev, id) in [(&a, "dev_dual_a"), (&b, "dev_dual_b")] {
        dev.sync("POST", "/api/sync/enable", Some(json!({ "deviceId": id })))
            .await;
        ack_outbox(dev).await;
    }

    ensure_shop_profile(&a.app.db_handle, Some("Dual Open Shop"))
        .await
        .expect("shop profile");
    a.api(
        "PUT",
        "/api/settings/shop-profile",
        Some(json!({ "allowSharedUserSessions": true })),
    )
    .await;
    let base_changes = as_pulled(&a.drain_outbox().await);
    ack_outbox(&a).await;
    b.sync(
        "POST",
        "/api/sync/apply",
        Some(json!({ "mode": "incremental", "changes": base_changes })),
    )
    .await;

    let base = chrono::Utc::now();
    let t1 = (base + chrono::Duration::seconds(10)).to_rfc3339();
    let t2 = (base + chrono::Duration::seconds(20)).to_rfc3339();

    let sess_payload = |key: &str, num: &str, opened_at: &str, float_cents: i64, dev_id: &str| {
        json!({
            "resource": "registerSessions",
            "key": key,
            "op": "upsert",
            "version": 1,
            "updatedAt": opened_at,
            "deviceId": dev_id,
            "seq": 1,
            "payload": {
                "id": key,
                "key": key,
                "sessionNumber": num,
                "terminalId": "term_1",
                "cashierId": "admin",
                "cashierNameSnapshot": "Admin",
                "status": "open",
                "openedAt": opened_at,
                "openingFloatCents": float_cents,
                "totalCashSalesCents": 0,
                "totalCardSalesCents": 0,
                "totalOnlineSalesCents": 0,
                "totalCreditSalesCents": 0,
                "totalCashRefundsCents": 0,
                "totalPayInCents": 0,
                "totalPayOutCents": 0,
                "totalOwnerWithdrawalsCents": 0,
                "totalCashDropsCents": 0,
                "hasLateMovements": false,
                "version": 1,
                "createdAt": opened_at,
                "updatedAt": opened_at,
                "updatedByDevice": dev_id
            }
        })
    };
    let mov_payload = |key: &str, num: &str, ses: &str, ts: &str, amount: i64, dev_id: &str| {
        json!({
            "resource": "cashMovements",
            "key": key,
            "op": "upsert",
            "version": 1,
            "updatedAt": ts,
            "deviceId": dev_id,
            "seq": 2,
            "payload": {
                "id": key,
                "key": key,
                "movementNumber": num,
                "movementType": "add_cash",
                "direction": "in",
                "amountCents": amount,
                "sessionKey": ses,
                "terminalId": "term_1",
                "categoryKey": category_key(CashMovementType::AddCash, "Change float top-up"),
                "recordedByUserId": "admin",
                "recordedByNameSnapshot": "Admin",
                "recordedLate": false,
                "version": 1,
                "createdAt": ts,
                "updatedAt": ts,
                "updatedByDevice": dev_id
            }
        })
    };
    let drawer_payload = json!({
        "resource": "drawerState",
        "key": "shop",
        "op": "upsert",
        "version": 1,
        "updatedAt": t1,
        "deviceId": "dev_dual_a",
        "seq": 3,
        "payload": {
            "id": "shop",
            "key": "shop",
            "userKey": "shop",
            "currentBalanceCents": 8500,
            "lastClosingFloatCents": 0,
            "version": 1,
            "createdAt": t1,
            "updatedAt": t1,
            "updatedByDevice": "dev_dual_a"
        }
    });

    let ch_a = sess_payload("ses_sql_b", "SES-B", &t2, 8000, "dev_dual_b");
    let ch_mov_a = mov_payload("mov_sql_b", "CSH-B", "ses_sql_b", &t2, 500, "dev_dual_b");
    let ch_b = sess_payload("ses_sql_a", "SES-A", &t1, 10000, "dev_dual_a");
    let ch_mov_b = mov_payload("mov_sql_a", "CSH-A", "ses_sql_a", &t1, 1000, "dev_dual_a");

    // Apply in opposite orders on `a` and `b`
    a.sync(
        "POST",
        "/api/sync/apply",
        Some(json!({ "mode": "incremental", "changes": [drawer_payload.clone(), ch_a.clone(), ch_mov_a.clone(), ch_b.clone(), ch_mov_b.clone()] })),
    )
    .await;
    b.sync(
        "POST",
        "/api/sync/apply",
        Some(json!({ "mode": "incremental", "changes": [drawer_payload, ch_b, ch_mov_b, ch_a, ch_mov_a] })),
    )
    .await;

    assert_same_data(&a, &b).await;
    for dev in [&a, &b] {
        assert_eq!(table_rows(dev.pool(), "register_sessions").await.len(), 2);
        assert_eq!(
            table_rows(dev.pool(), "drawer_state").await[0]["current_balance_cents"],
            11000
        );
        let (status, conflicts) = dev
            .call(
                "GET",
                "/api/sync/conflicts?status=open",
                None,
                Some(&dev.agent),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "conflicts: {conflicts}");
        let list = conflicts["data"].as_array().expect("conflicts list");
        assert!(
            list.iter().any(|c| {
                c["kind"] == "UNIQUE_VIOLATION"
                    && c["detail"]["reason"] == "MULTIPLE_ACTIVE_SHARED_SESSIONS"
                    && c["detail"]["canonicalKey"] == "ses_sql_a"
                    && c["detail"]["activeSessionKeys"] == json!(["ses_sql_a", "ses_sql_b"])
            }),
            "missing MULTIPLE_ACTIVE_SHARED_SESSIONS conflict on device: {list:?}"
        );
        let profile_key = table_rows(dev.pool(), "shop_profiles").await[0]["key"]
            .as_str()
            .expect("key")
            .to_string();
        assert_eq!(profile_key, SHOP_PROFILE_KEY);
    }
}

#[tokio::test]
async fn sqlite_round_trips_allow_staff_multi_device_sessions_boolean() {
    let a = Device::new().await;
    let b = Device::new().await;
    for (dev, id) in [(&a, "dev_multi_a"), (&b, "dev_multi_b")] {
        dev.sync("POST", "/api/sync/enable", Some(json!({ "deviceId": id })))
            .await;
        ack_outbox(dev).await;
    }
    for dev in [&a, &b] {
        ensure_shop_profile(&dev.app.db_handle, Some("Initial Shop"))
            .await
            .expect("shop profile initializes");
        ack_outbox(dev).await;
    }

    a.api(
        "PUT",
        "/api/settings/shop-profile",
        Some(json!({
            "allowStaffMultiDeviceSessions": true
        })),
    )
    .await;

    let changes = as_pulled(&a.drain_outbox().await);
    ack_outbox(&a).await;
    let profile_rec = changes
        .iter()
        .find(|c| c["resource"] == "shopProfiles")
        .expect("shopProfiles outbox record");
    assert_eq!(
        profile_rec["payload"]["allowSharedUserSessions"],
        Value::Bool(false)
    );
    assert_eq!(
        profile_rec["payload"]["allowStaffMultiDeviceSessions"],
        Value::Bool(true)
    );

    b.sync(
        "POST",
        "/api/sync/apply",
        Some(json!({ "mode": "incremental", "changes": changes })),
    )
    .await;
    assert_same_data(&a, &b).await;

    let b_profile = b.api("GET", "/api/settings/shop-profile", None).await;
    assert_eq!(b_profile["data"]["allowSharedUserSessions"], false);
    assert_eq!(b_profile["data"]["allowStaffMultiDeviceSessions"], true);
}

#[tokio::test]
async fn seeded_shop_profile_tiebreak_counts_as_duplicate_not_conflict() {
    let a = Device::new().await;
    let b = Device::new().await;

    // Sender `"dev_a"` sorts before receiver `"dev_b"`, so identical seeded `shop_profiles`
    // (`SEEDED_AT_MS`, differing only in local storage `id`) hits `Decision::KeepLocal` on `b`.
    a.sync(
        "POST",
        "/api/sync/enable",
        Some(json!({ "deviceId": "dev_a" })),
    )
    .await;
    b.sync(
        "POST",
        "/api/sync/enable",
        Some(json!({ "deviceId": "dev_b" })),
    )
    .await;
    ack_outbox(&b).await;

    let changes = as_pulled(&a.drain_outbox().await);
    assert!(
        changes.iter().any(|c| c["resource"] == "shopProfiles"),
        "seeded shop_profiles must be in initial outbox: {changes:?}"
    );
    ack_outbox(&a).await;

    let applied = b
        .sync(
            "POST",
            "/api/sync/apply",
            Some(json!({ "mode": "incremental", "changes": changes })),
        )
        .await;
    assert_eq!(applied["conflicts"], 0, "expected 0 conflicts: {applied}");
    assert!(
        applied["duplicates"].as_u64().expect("duplicates count") >= 1,
        "expected tiebreak identical payload to count as duplicate: {applied}"
    );
    let open_conflicts = b.sync("GET", "/api/sync/conflicts", None).await;
    assert_eq!(open_conflicts, json!([]));
    assert_same_data(&a, &b).await;
}

/// Two devices that both know a credit sale, the first with its shift open. Gives back the sale's
/// product, customer and shift keys.
async fn two_devices_with_a_shift() -> (Device, Device, String, String, String) {
    let (a, b) = (Device::new().await, Device::new().await);
    a.sync(
        "POST",
        "/api/sync/enable",
        Some(json!({ "deviceId": "dev_a00001" })),
    )
    .await;
    b.sync(
        "POST",
        "/api/sync/enable",
        Some(json!({ "deviceId": "dev_b00001" })),
    )
    .await;
    for dev in [&a, &b] {
        ensure_shop_profile(&dev.app.db_handle, Some("Two Devices Shop"))
            .await
            .expect("shop profile initializes");
    }
    let opened = a
        .api(
            "POST",
            "/api/sessions/open",
            Some(json!({ "terminalId": "term_a", "openingFloatCents": 1000 })),
        )
        .await;
    let session = opened["data"]["key"].as_str().expect("key").to_string();
    let category = a
        .api(
            "POST",
            "/api/inventory/categories",
            Some(json!({ "name": "Goods", "icon": "box", "color": "blue", "subcategories": ["Items"] })),
        )
        .await;
    let product = a
        .api(
            "POST",
            "/api/inventory/products",
            Some(json!({
                "name": "Item", "categoryKey": category["data"]["key"],
                "subcategoryKey": category["data"]["subcategories"][0]["key"],
                "warranty": { "coverage": { "kind": "none" } }, "minStockThreshold": 1,
                "openingStock": { "quantity": 50, "unitCostCents": 400, "sellingPriceCents": 1000 }
            })),
        )
        .await;
    let customer = a
        .api(
            "POST",
            "/api/customers",
            Some(json!({ "name": "Two Devices", "primaryPhone": "0771234567" })),
        )
        .await;
    let key = |value: &Value| value["data"]["key"].as_str().expect("key").to_string();
    (a, b, key(&product), key(&customer), session)
}

/// Sends everything `from` has not sent yet to `to`; what `to` refuses is counted in the answer.
async fn hand_over(from: &Device, to: &Device) -> Value {
    let changes = as_pulled(&from.drain_outbox().await);
    ack_outbox(from).await;
    to.sync(
        "POST",
        "/api/sync/apply",
        Some(json!({ "mode": "incremental", "changes": changes })),
    )
    .await
}

async fn sell(dev: &Device, product: &str, customer: &str, payment: Value) -> String {
    let sold = dev
        .api(
            "POST",
            "/api/billing/sales",
            Some(json!({
                "customer": { "customerKey": customer },
                "staff": { "cashierName": "A" },
                "items": [{ "productKey": product, "sellingPriceCents": 1000, "quantity": 2, "discountCents": 0, "sourceType": "retail" }],
                "payment": payment,
                "shopProfileSnapshot": { "tradingName": "Two Devices Shop" }
            })),
        )
        .await;
    sold["data"]["invoice"]["key"]
        .as_str()
        .expect("key")
        .to_string()
}

/// Both devices void the same cash bill while offline. The money goes back once.
#[tokio::test]
async fn a_bill_voided_on_two_devices_gives_its_money_back_once() {
    let (a, b, product, customer, _) = two_devices_with_a_shift().await;
    let paid = json!({ "paymentMethod": "cash", "advances": [], "isCredit": false, "amountReceivedCents": 2000 });
    let bill = sell(&a, &product, &customer, paid).await;
    hand_over(&a, &b).await;

    for dev in [&a, &b] {
        dev.api(
            "POST",
            &format!("/api/billing/invoices/{bill}/void"),
            Some(json!({ "reason": "Entered by mistake" })),
        )
        .await;
    }
    hand_over(&a, &b).await;

    let payments = table_rows(b.pool(), "payments").await;
    assert_eq!(
        payments.len(),
        2,
        "the payment and one reversal: {payments:?}"
    );
    let held: i64 = payments
        .iter()
        .map(|p| p["amount_cents"].as_i64().expect("an amount"))
        .sum();
    assert_eq!(held, 0, "{payments:?}");
    let drawer = &table_rows(b.pool(), "drawer_state").await[0];
    assert_eq!(
        drawer["current_balance_cents"], 1000,
        "only the float is left"
    );
}

/// A bill paid after its shift closed changes the bill, and leaves the closed shift's figures as
/// they were counted.
#[tokio::test]
async fn a_later_payment_does_not_recalculate_the_closed_shift_of_its_bill() {
    let (a, b, product, customer, session) = two_devices_with_a_shift().await;
    let owed = json!({ "paymentMethod": "credit", "advances": [], "isCredit": true, "dueDate": "2099-01-01" });
    let bill = sell(&a, &product, &customer, owed).await;
    a.api(
        "POST",
        &format!("/api/sessions/{session}/close"),
        Some(json!({ "countedCashCents": 1000, "closingFloatCents": 1000, "cashDropToSafeCents": 0 })),
    )
    .await;
    hand_over(&a, &b).await;
    // Stands for figures an earlier version counted another way.
    sqlx::query("UPDATE register_sessions SET total_credit_sales_cents = 12345 WHERE key = ?")
        .bind(&session)
        .execute(b.pool())
        .await
        .expect("the shift is changed");

    a.api(
        "POST",
        "/api/sessions/open",
        Some(json!({ "terminalId": "term_a", "openingFloatCents": 1000 })),
    )
    .await;
    a.api(
        "POST",
        &format!("/api/billing/invoices/{bill}/payments"),
        Some(json!({ "amountCents": 2000, "paymentMethod": "card" })),
    )
    .await;
    hand_over(&a, &b).await;

    let row = table_rows(b.pool(), "invoices").await;
    assert_eq!(row[0]["status"], "paid", "the payment arrived");
    let sessions = table_rows(b.pool(), "register_sessions").await;
    let closed = sessions
        .iter()
        .find(|s| s["key"] == session.as_str())
        .expect("the closed shift");
    assert_eq!(closed["total_credit_sales_cents"], 12345, "{closed}");
}
