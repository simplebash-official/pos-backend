//! Printing an advance's receipt.

use crate::app::AppState;
use crate::core::error::AppResult;
use crate::domain::advances::AdvanceDetail;
use crate::domain::job_receipts::JobReceiptPaper;
use crate::domain::settings::DocumentDesignChoice;
use crate::modules::{billing, documents, settings};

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
    let cache_key = format!("{KIND}-{}", paper.as_str());
    documents::service::print(
        &state.db,
        &state.document_server,
        &state.config.generated_documents_dir,
        KIND,
        template,
        DocumentDesignChoice::Current,
        &detail.advance.key,
        &cache_key,
        documents::service::PrintData::Live,
        data,
    )
    .await
}
