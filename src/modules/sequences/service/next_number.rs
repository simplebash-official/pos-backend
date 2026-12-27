use super::reserve_sequence;
use crate::clients::db::Db;
use crate::core::error::AppResult;
use crate::domain::sequences::ReserveSequenceRequest;

/// Takes the next number of a series, written out (`invoice` gives `INV-000001`).
///
/// Call it before opening a transaction: a save that then fails leaves a gap in the numbers.
pub(crate) async fn next_number(
    db: &Db,
    series: &str,
    device_id: Option<String>,
) -> AppResult<String> {
    let request = ReserveSequenceRequest {
        block_size: Some(1),
        device_id,
    };
    let taken = reserve_sequence(db, series.to_string(), request).await?;
    Ok(format!(
        "{}{:0width$}",
        taken.prefix,
        taken.start,
        width = taken.padding
    ))
}
