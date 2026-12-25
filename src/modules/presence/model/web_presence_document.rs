use crate::domain::users::Role;
use mongodb::bson::DateTime as BsonDateTime;
use mongodb::bson::oid::ObjectId;
use serde::{Deserialize, Serialize};

/// One browser tab with the POS open and someone signed in. Removed when the tab closes or signs
/// out; a tab that vanished without saying so expires through the TTL index.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebPresenceDocument {
    #[serde(rename = "_id", skip_serializing_if = "Option::is_none")]
    pub id: Option<ObjectId>,
    /// `wpr_<nanoid>`.
    pub key: String,
    /// The UUID the page made when it loaded; unique within the shop.
    pub tab_id: String,
    pub user_key: String,
    pub name: String,
    pub username: String,
    pub role: Role,
    /// Whether the tab was the one on screen at the last heartbeat.
    pub visible: bool,
    pub last_seen_at: BsonDateTime,
    pub created_at: BsonDateTime,
    pub updated_at: BsonDateTime,
}
