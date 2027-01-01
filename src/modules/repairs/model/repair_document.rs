use crate::core::constants::prefixes;
use crate::core::id::generate_id;
use crate::domain::job_deletion::JobDeletion;
use crate::domain::job_one_line::JobOneLine;
use crate::domain::repairs::{Repair, RepairItem, RepairKind, compute_job_is_overdue};
use mongodb::bson::DateTime as BsonDateTime;
use mongodb::bson::oid::ObjectId;
use serde::{Deserialize, Serialize};

/// Mongo document shape representing a repair ticket.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepairDocument {
    /// MongoDB internal document identifier.
    #[serde(rename = "_id", skip_serializing_if = "Option::is_none")]
    pub id: Option<ObjectId>,
    /// Unique business key identifying this repair ticket (e.g. rep_...).
    pub key: String,
    /// Sequential ticket number (e.g. REP-000001).
    pub ticket_number: String,
    /// Key of the registered customer the ticket is for.
    pub customer_key: String,
    /// Customer name, read from the customer's record when the ticket is saved.
    pub customer_name: String,
    /// Customer phone number.
    pub customer_phone: String,
    /// Make and model of the device being repaired (e.g. iPhone 13).
    pub device_model: String,
    /// Device serial number or IMEI, if provided.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub serial_number: Option<String>,
    /// Problem description or repair diagnosis notes.
    pub issue_description: String,
    /// Date the job was promised ready for the customer (YYYY-MM-DD), if a
    /// hand-back date was agreed. Absent means no date was agreed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub promised_ready_at: Option<String>,
    /// Lifecycle status ("received", "diagnosing", "in_repair", "ready", "delivered",
    /// "cancelled").
    pub status: String,
    /// Ordinary paid work, or a warranty rework of an earlier job.
    pub kind: RepairKind,
    /// The work on the job, stored in their API shape (camelCase).
    pub items: Vec<RepairItem>,
    /// Every item's labour and part price less its discount, worked out from `items` on every write.
    pub price_cents: i64,
    /// Every item's part cost, worked out the same way.
    pub cost_cents: i64,
    /// User ID of the technician assigned to the repair.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub assigned_employee_id: Option<String>,
    /// Display name of technician assigned to the repair.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub assigned_employee_name: Option<String>,
    /// Commission split calculation method ("percentage" or "fixed").
    #[serde(skip_serializing_if = "Option::is_none")]
    pub split_type: Option<String>,
    /// Commission rate or fixed value.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub split_value: Option<f64>,
    /// Key of the invoice that billed this job; set together with `billed_invoice_number`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub billed_invoice_key: Option<String>,
    /// Number of the invoice that billed this job.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub billed_invoice_number: Option<String>,
    /// When the job was handed back; present exactly while the status is `delivered`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delivered_at: Option<BsonDateTime>,
    /// Concurrency version counter for optimistic locking.
    pub version: i64,
    /// Timestamp when repair ticket was created.
    pub created_at: BsonDateTime,
    /// Timestamp when repair ticket was last updated.
    pub updated_at: BsonDateTime,
    /// Soft-delete timestamp, if deleted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deleted_at: Option<BsonDateTime>,
    /// Who deleted the job, when and why, in its API shape (camelCase); absent on a job that is not
    /// deleted, or was deleted before a reason was asked for.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deletion: Option<JobDeletion>,
    /// Device identifier that last updated this repair record.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated_by_device: Option<String>,
    /// "Print as one line", in its API shape (camelCase); absent when the job prints its items.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub one_line: Option<JobOneLine>,
}

impl RepairDocument {
    #[must_use]
    /// Converts the stored document into the type the API returns.
    pub fn into_repair(self) -> Repair {
        let key = if self.key.is_empty() {
            generate_id(prefixes::REPAIR)
        } else {
            self.key
        };
        let is_overdue = compute_job_is_overdue(&self.status, self.promised_ready_at.as_deref());
        let mut job = Repair {
            id: self
                .id
                .expect("persisted repair document must have an id")
                .to_hex(),
            key,
            ticket_number: self.ticket_number,
            customer_key: self.customer_key,
            customer_name: self.customer_name,
            customer_phone: self.customer_phone,
            device_model: self.device_model,
            serial_number: self.serial_number,
            issue_description: self.issue_description,
            promised_ready_at: self.promised_ready_at,
            is_overdue,
            status: self.status,
            kind: self.kind,
            items: self.items,
            one_line: self.one_line,
            price_cents: self.price_cents,
            cost_cents: self.cost_cents,
            assigned_employee_id: self.assigned_employee_id,
            assigned_employee_name: self.assigned_employee_name,
            split_type: self.split_type,
            split_value: self.split_value,
            billed_invoice_key: self.billed_invoice_key,
            billed_invoice_number: self.billed_invoice_number,
            delivered_at: self.delivered_at.map(|at| at.to_chrono()),
            created_at: self.created_at.to_chrono(),
            updated_at: self.updated_at.to_chrono(),
            version: self.version,
            deletion: self.deletion,
            updated_by_device: self.updated_by_device,
            bill_items: None,
        };
        job.bill_items = job.billed_items();
        job
    }
}
