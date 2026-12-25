//! The stored heartbeat of a browser tab and the snapshot the operator console reads.

mod presence_snapshot;
mod web_presence_document;

pub use presence_snapshot::OnlineDesktop;
pub use presence_snapshot::OnlineShop;
pub use presence_snapshot::OnlineWebUser;
pub use presence_snapshot::PresenceSnapshot;
pub use web_presence_document::WebPresenceDocument;
