//! A deleted job travels whole: every computer, and one that joins later, keeps the job with the
//! reason, the person and the time, and shows it in its Deleted list.

use crate::common;
use crate::helpers::{
    Device, TENANT, bootstrap, call, cloud_changes, pull_all, push_all, start_consumer,
    wait_for_cloud_quiet,
};
use axum::http::StatusCode;
use serde_json::{Value, json};
use simplebash_pos_backend::core::constants::roles;
use simplebash_pos_backend::domain::users::Role;

const KINDS: [(&str, &str); 2] = [("repairs", "repairs"), ("print-jobs", "printJobs")];

async fn enabled_device(n: usize, cloud: &common::TestApp) -> Device {
    let device = Device::new(n, cloud).await;
    device
        .sync(
            "POST",
            "/api/sync/enable",
            Some(json!({ "tenantId": TENANT, "deviceId": device.id })),
        )
        .await;
    for name in ["repair", "print_job"] {
        let (status, body) = call(
            &cloud.router,
            "POST",
            &format!("/api/sequences/{name}/reserve"),
            &device.cloud_token,
            Some(json!({ "blockSize": 50, "deviceId": device.id })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let block = &body["data"];
        device
            .sync(
                "POST",
                "/api/sync/blocks",
                Some(json!({
                    "name": name, "prefix": block["prefix"], "padding": block["padding"],
                    "start": block["start"], "end": block["end"], "expiresAt": block["expiresAt"],
                })),
            )
            .await;
    }
    device
}

async fn new_job(device: &Device, path: &str, customer: &str) -> Value {
    let body = if path == "repairs" {
        json!({ "advance": null, "customer": { "customerKey": customer },
                "deviceModel": "Galaxy A55", "issueDescription": "Cracked", "status": "received",
                "items": [] })
    } else {
        json!({ "advance": null, "customer": { "customerKey": customer }, "jobType": "mug",
                "quantity": 1, "status": "received", "items": [] })
    };
    device
        .api("POST", &format!("/api/{path}"), Some(body))
        .await["data"]
        .clone()
}

/// Deletes a job through a router's own route, at the version it has there.
async fn delete_job(app: &common::TestApp, token: &str, path: &str, key: &str, reason: &str) {
    let uri = format!("/api/{path}/{key}");
    let body = json!({ "reason": reason, "heldAdvanceCents": 0 });
    let (status, answer) = call(&app.router, "DELETE", &uri, token, Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
}

async fn deletion_on(device: &Device, path: &str, key: &str) -> Value {
    device.api("GET", &format!("/api/{path}/{key}"), None).await["data"]["deletion"].clone()
}

#[tokio::test]
async fn a_deleted_job_keeps_its_reason_on_every_computer() {
    let cloud = common::spawn_app_multi_tenant().await;
    start_consumer(&cloud).await;
    let web = common::mint_token_for_tenant(
        &cloud.config,
        Some(Role::Admin),
        roles::default_permissions(Role::Admin),
        Some(TENANT),
    );
    let mut first = enabled_device(41, &cloud).await;
    let mut second = enabled_device(42, &cloud).await;
    let older = enabled_device(44, &cloud).await;
    let customer = first
        .api(
            "POST",
            "/api/customers",
            Some(json!({ "name": "Nimal", "primaryPhone": "0771234567" })),
        )
        .await["data"]["key"]
        .as_str()
        .expect("a key")
        .to_string();

    let mut keys = Vec::new();
    for (path, _) in KINDS {
        let mut jobs = Vec::new();
        for _ in 0..4 {
            let job = new_job(&first, path, &customer).await;
            jobs.push(job["key"].as_str().expect("a key").to_string());
        }
        keys.push(jobs);
    }
    // The last job of each kind is deleted before anyone else has heard of it.
    for ((path, _), jobs) in KINDS.iter().zip(&keys) {
        delete_job(&first.app, &first.admin, path, &jobs[3], "Never sent").await;
    }
    push_all(&cloud, &first).await;
    wait_for_cloud_quiet(&cloud).await;
    pull_all(&cloud, &mut second).await;

    // One deleted on a desktop, one on the website, and one by an older desktop, which sends no
    // more than the fact.
    for ((path, resource), jobs) in KINDS.iter().zip(&keys) {
        delete_job(&second.app, &second.admin, path, &jobs[0], "Entered twice").await;
        delete_job(&cloud, &web, path, &jobs[1], "Wrong customer").await;
        let (status, body) = call(
            &cloud.router,
            "POST",
            "/api/sync/push",
            &older.cloud_token,
            Some(json!({
                "deviceId": older.id, "batchId": uuid::Uuid::new_v4().to_string(), "baseSeq": 0,
                "outboxSeqs": [1],
                "changes": [{
                    "resource": resource, "key": jobs[2], "op": "delete", "version": 2,
                    "updatedAt": chrono::Utc::now().to_rfc3339(), "deviceId": older.id,
                    "payload": null,
                }],
            })),
        )
        .await;
        assert_eq!(
            body["data"]["acks"][0]["status"], "applied",
            "{status} {body}"
        );
    }
    push_all(&cloud, &second).await;
    wait_for_cloud_quiet(&cloud).await;
    pull_all(&cloud, &mut first).await;
    pull_all(&cloud, &mut second).await;
    let mut joining = enabled_device(43, &cloud).await;
    bootstrap(&cloud, &mut joining).await;

    for ((path, _), jobs) in KINDS.iter().zip(&keys) {
        for (key, reason) in [
            (&jobs[0], "Entered twice"),
            (&jobs[1], "Wrong customer"),
            (&jobs[3], "Never sent"),
        ] {
            let uri = format!("/api/{path}/{key}");
            let (_, on_cloud) = call(&cloud.router, "GET", &uri, &web, None).await;
            let deletion = &on_cloud["data"]["deletion"];
            assert_eq!(deletion["reason"], reason, "{on_cloud}");
            for device in [&first, &second, &joining] {
                assert_eq!(
                    &deletion_on(device, path, key).await,
                    deletion,
                    "{}",
                    device.id
                );
            }
        }
    }
    for device in [&first, &second, &joining] {
        let listed = device.api("GET", "/api/jobs?stage=deleted", None).await;
        assert_eq!(listed["data"]["total"], 6, "{}: {listed}", device.id);
        let live = device.api("GET", "/api/jobs", None).await;
        assert_eq!(live["data"]["total"], 0, "{}: {live}", device.id);
    }
    // It is still sent as a delete, so a desktop that ignores the rest hides the job too.
    let changes = cloud_changes(&cloud).await;
    for jobs in &keys {
        let last = changes
            .iter()
            .rfind(|change| change["key"] == jobs[0].as_str())
            .expect("the delete was published");
        assert_eq!(last["op"], "delete", "{last}");
    }

    cloud.mongo().drop().await.ok();
}
