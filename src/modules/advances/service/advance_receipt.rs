//! Printing an advance's receipt.

use crate::app::AppState;
use crate::core::error::{AppError, AppResult};
use crate::domain::advances::AdvanceDetail;
use crate::domain::job_receipts::JobReceiptPaper;
use crate::domain::settings::DocumentDesignChoice;
use crate::modules::{billing, documents, settings};
use sha2::{Digest, Sha256};

/// The document kind an advance receipt is printed as.
const KIND: &str = "advance-receipt";

/// The PDF of an advance's receipt with the design in force now. The slip shows the advance as
/// it stands today (what a bill used, what was paid back), so it is cached under the advance and
/// a digest of the whole payload: any change prints afresh and there is no "original".
///
/// # Errors
///
/// A 422 when the requested or chosen design is not available, an internal error when the shop
/// profile is missing.
pub(crate) async fn print_receipt(
    state: &AppState,
    detail: &AdvanceDetail,
    paper: JobReceiptPaper,
    template: Option<&str>,
) -> AppResult<Vec<u8>> {
    let shop = settings::service::get_shop_profile(&state.db).await?;
    let data = billing::service::print_payload::build_advance_receipt_data(detail, &shop, paper);
    let serialized = serde_json::to_vec(&data)
        .map_err(|err| AppError::internal(format!("advance receipt payload is not JSON: {err}")))?;
    let digest: String = Sha256::digest(&serialized)
        .iter()
        .take(8)
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let cache_key = format!("{KIND}-{}-{digest}", paper.as_str());
    documents::service::print(
        &state.db,
        &state.document_server,
        &state.config.generated_documents_dir,
        KIND,
        template,
        DocumentDesignChoice::Current,
        &detail.advance.key,
        &cache_key,
        data,
    )
    .await
}
