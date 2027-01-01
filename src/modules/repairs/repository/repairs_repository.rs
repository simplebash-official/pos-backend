use crate::clients::sqlite::{
    bson_to_iso, generate_id_hex, optional_stored_json, to_bson_datetime,
};
use crate::clients::tenant_db::{ScopedCollection, TenantDatabase};
use crate::clients::uow::{Backend, Unit};
use crate::core::constants::codes;
use crate::core::error::{AppError, AppResult};
use crate::core::utils::build_bson_regex;
use crate::domain::repairs::Repair;
use crate::modules::employees::service::Assignment;
use crate::modules::job_tickets::{JobTicket, TicketFields};
use crate::modules::repairs::model::RepairDocument;
use mongodb::bson::oid::ObjectId;
use mongodb::bson::{Document, doc};
use sqlx::Row;
use sqlx::sqlite::SqliteRow;

pub(crate) async fn insert(
    unit: impl Into<Unit<'_>>,
    mut document: RepairDocument,
) -> AppResult<RepairDocument> {
    let mut unit = unit.into();
    match unit.backend().await? {
        Backend::Mongo(db, session) => {
            let result = repairs(db).insert_one_in(&document, session).await?;
            document.id = Some(
                result
                    .inserted_id
                    .as_object_id()
                    .expect("inserted_id is always an ObjectId for an auto-generated _id"),
            );
            Ok(document)
        }
        Backend::Sqlite(mut conn) => {
            let id = document
                .id
                .map(|oid| oid.to_hex())
                .unwrap_or_else(generate_id_hex);
            let created_at_iso = bson_to_iso(&document.created_at);
            let updated_at_iso = bson_to_iso(&document.updated_at);
            let deleted_at_iso = document.deleted_at.as_ref().map(bson_to_iso);
            let delivered_at_iso = document.delivered_at.as_ref().map(bson_to_iso);

            sqlx::query(
                r#"
                INSERT INTO repairs (
                    key, id, ticket_number, customer_key, customer_name, customer_phone,
                    device_model, serial_number, issue_description, promised_ready_at,
                    status, kind, items, price_cents, cost_cents, assigned_employee_id,
                    assigned_employee_name, split_type, split_value, billed_invoice_key,
                    billed_invoice_number, version, created_at, updated_at, deleted_at,
                    updated_by_device, delivered_at, one_line,
                    deletion
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                "#,
            )
            .bind(&document.key)
            .bind(&id)
            .bind(&document.ticket_number)
            .bind(&document.customer_key)
            .bind(&document.customer_name)
            .bind(&document.customer_phone)
            .bind(&document.device_model)
            .bind(&document.serial_number)
            .bind(&document.issue_description)
            .bind(&document.promised_ready_at)
            .bind(&document.status)
            .bind(serde_json::to_string(&document.kind).expect("a repair kind serializes to JSON"))
            .bind(serde_json::to_string(&document.items).expect("repair items serialize to JSON"))
            .bind(document.price_cents)
            .bind(document.cost_cents)
            .bind(&document.assigned_employee_id)
            .bind(&document.assigned_employee_name)
            .bind(&document.split_type)
            .bind(document.split_value)
            .bind(&document.billed_invoice_key)
            .bind(&document.billed_invoice_number)
            .bind(document.version)
            .bind(&created_at_iso)
            .bind(&updated_at_iso)
            .bind(&deleted_at_iso)
            .bind(&document.updated_by_device)
            .bind(&delivered_at_iso)
            .bind(document.one_line.as_ref().map(|one_line| {
                serde_json::to_string(one_line).expect("a one-line setting serializes to JSON")
            }))
            .bind(document.deletion.as_ref().map(|deletion| {
                serde_json::to_string(deletion).expect("a deletion serializes to JSON")
            }))
            .execute(&mut *conn)
            .await?;

            document.id = ObjectId::parse_str(&id).ok();
            Ok(document)
        }
    }
}

pub(super) fn repairs(db: &TenantDatabase) -> ScopedCollection<RepairDocument> {
    db.collection("repairs")
}

/// Reads a JSON column of a repair row; a value that does not parse is an error naming it.
fn stored_json<T: serde::de::DeserializeOwned>(row: &SqliteRow, column: &str) -> AppResult<T> {
    let text: String = row.get(column);
    serde_json::from_str(&text)
        .map_err(|err| AppError::internal(format!("stored repair {column} is not readable: {err}")))
}

pub(super) fn row_to_repair_doc(row: &SqliteRow) -> AppResult<RepairDocument> {
    let id_str: String = row.get("id");
    let id = ObjectId::parse_str(&id_str).ok();
    let created_at_str: String = row.get("created_at");
    let updated_at_str: String = row.get("updated_at");
    let deleted_at_str: Option<String> = row.get("deleted_at");
    let delivered_at_str: Option<String> = row.get("delivered_at");

    Ok(RepairDocument {
        id,
        key: row.get("key"),
        ticket_number: row.get("ticket_number"),
        customer_key: row.get("customer_key"),
        customer_name: row.get("customer_name"),
        customer_phone: row.get("customer_phone"),
        device_model: row.get("device_model"),
        serial_number: row.get("serial_number"),
        issue_description: row.get("issue_description"),
        promised_ready_at: row.get("promised_ready_at"),
        status: row.get("status"),
        kind: stored_json(row, "kind")?,
        items: stored_json(row, "items")?,
        one_line: optional_stored_json(row, "one_line")?,
        deletion: optional_stored_json(row, "deletion")?,
        price_cents: row.get("price_cents"),
        cost_cents: row.get("cost_cents"),
        assigned_employee_id: row.get("assigned_employee_id"),
        assigned_employee_name: row.get("assigned_employee_name"),
        split_type: row.get("split_type"),
        split_value: row.get("split_value"),
        billed_invoice_key: row.get("billed_invoice_key"),
        billed_invoice_number: row.get("billed_invoice_number"),
        delivered_at: delivered_at_str.map(|s| to_bson_datetime(&s)).transpose()?,
        version: row.get("version"),
        created_at: to_bson_datetime(&created_at_str)?,
        updated_at: to_bson_datetime(&updated_at_str)?,
        deleted_at: deleted_at_str.map(|s| to_bson_datetime(&s)).transpose()?,
        updated_by_device: row.get("updated_by_device"),
    })
}

impl JobTicket for RepairDocument {
    type Api = Repair;

    const TABLE: &'static str = "repairs";
    const NAME: &'static str = "Repair ticket";
    const NOUN: &'static str = "repair";
    const NUMBER_PREFIX: &'static str = "REP";
    const NOT_FOUND: &'static str = codes::REPAIR_NOT_FOUND;
    const WORK_LOCKED: &'static str = codes::REPAIR_ITEMS_LOCKED;
    const IS_REWORK: &'static str = codes::REPAIR_IS_REWORK;

    fn from_row(row: &SqliteRow) -> AppResult<Self> {
        row_to_repair_doc(row)
    }

    fn fields(&self) -> TicketFields<'_> {
        TicketFields {
            id: self.id,
            key: &self.key,
            ticket_number: &self.ticket_number,
            status: &self.status,
            is_rework: self.kind.is_rework(),
            assignment: Assignment {
                employee_key: self.assigned_employee_id.as_deref(),
                split_type: self.split_type.as_deref(),
                split_value: self.split_value,
            },
            billed_invoice_key: self.billed_invoice_key.as_deref(),
            billed_invoice_number: self.billed_invoice_number.as_deref(),
            version: self.version,
            updated_by_device: self.updated_by_device.as_deref(),
        }
    }

    fn into_api(self) -> Repair {
        self.into_repair()
    }

    fn also_searched(text: &str) -> Vec<Document> {
        vec![doc! { "device_model": { "$regex": build_bson_regex(text) } }]
    }
}
