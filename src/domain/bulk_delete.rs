use serde::Serialize;
use utoipa::ToSchema;

use crate::core::error::AppResult;

/// What a request to delete several records did. The records that could go are deleted; each one
/// that could not is named with the reason, so a screen never calls a kept record deleted.
#[derive(Debug, Default, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BulkDeleteResponse {
    pub deleted_count: u64,
    pub skipped: Vec<SkippedDelete>,
}

/// A record that was not deleted, and why: the same code and message as deleting it alone gives.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SkippedDelete {
    /// The id as it was sent.
    pub id: String,
    pub code: String,
    pub message: String,
}

impl BulkDeleteResponse {
    /// Counts one record. A refusal skips that record; a server failure stops the whole request.
    pub(crate) fn record<T>(&mut self, id: String, outcome: AppResult<T>) -> AppResult<()> {
        let Err(error) = outcome else {
            self.deleted_count += 1;
            return Ok(());
        };
        let refusal = error.wire_parts();
        if refusal.status.is_server_error() {
            return Err(error);
        }
        self.skipped.push(SkippedDelete {
            id,
            code: refusal.code,
            message: refusal.message,
        });
        Ok(())
    }

    /// The reply's message, such as `2 customers deleted, 1 kept`.
    #[must_use]
    pub(crate) fn message(&self, records: &str) -> String {
        match self.skipped.len() {
            0 => format!("{} {records} deleted", self.deleted_count),
            kept => format!("{} {records} deleted, {kept} kept", self.deleted_count),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::error::AppError;

    #[test]
    fn a_refusal_is_named_and_a_server_failure_stops() {
        let mut done = BulkDeleteResponse::default();
        assert!(done.record("a".to_owned(), Ok(())).is_ok());
        let refused: AppResult<()> = Err(AppError::conflict("IN_USE", "Still in use."));
        assert!(done.record("b".to_owned(), refused).is_ok());
        assert_eq!(done.skipped[0].code, "IN_USE");
        assert_eq!(done.message("customers"), "1 customers deleted, 1 kept");

        let failed: AppResult<()> = Err(AppError::internal("disk full"));
        assert!(done.record("c".to_owned(), failed).is_err());
        assert_eq!(done.deleted_count, 1);
    }
}
