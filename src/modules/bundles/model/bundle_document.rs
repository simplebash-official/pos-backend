//! The stored bundle: one row or document per bundle, soft-deleted with `deleted_at`.

use crate::domain::bundles::{Bundle, BundleItem};
use mongodb::bson::DateTime as BsonDateTime;
use mongodb::bson::oid::ObjectId;
use serde::{Deserialize, Serialize};

/// A bundle as stored. The items embed the API shape (camelCase), like a job's items do, so the
/// sync wire shape and the stored shape are the same.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BundleDocument {
    /// MongoDB internal document identifier.
    #[serde(rename = "_id", skip_serializing_if = "Option::is_none")]
    pub id: Option<ObjectId>,
    /// Unique business key (`bnd_...`).
    pub key: String,
    /// The name shown on the till; not unique.
    pub name: String,
    /// The products and quantities; never empty.
    pub items: Vec<BundleItem>,
    /// Concurrency counter: raised by every change and compared against `If-Match`.
    pub version: i64,
    /// When the bundle was created.
    pub created_at: BsonDateTime,
    /// When the bundle last changed.
    pub updated_at: BsonDateTime,
    /// When the bundle was deleted; absent while it is in use.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deleted_at: Option<BsonDateTime>,
    /// The device that last wrote it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated_by_device: Option<String>,
}

impl BundleDocument {
    /// The API shape of a stored bundle.
    #[must_use]
    pub fn into_bundle(self) -> Bundle {
        Bundle {
            id: self
                .id
                .expect("persisted bundle document must have an _id")
                .to_hex(),
            key: self.key,
            name: self.name,
            items: self.items,
            version: self.version,
            created_at: self.created_at.to_chrono(),
            updated_at: self.updated_at.to_chrono(),
        }
    }
}
