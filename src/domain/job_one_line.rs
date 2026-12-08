//! "Print as one line" on a repair or print job: the customer reads one named piece of work with
//! one warranty instead of the job's items. The items stay on the job for stock, cost and profit.

use crate::core::error::{AppError, AppResult};
use crate::domain::warranties::ProductWarranty;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

const NAME_MAX: usize = 100;

/// The name and warranty a job is shown to the customer with. Stored inside its job exactly as
/// sent, so the camelCase field names are also the stored names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct JobOneLine {
    /// The job's line on the bill and its only line on the job slip.
    pub name: String,
    /// The one warranty of the whole job, replacing the items' own. Coverage `none` for none.
    pub warranty: ProductWarranty,
}

impl JobOneLine {
    /// Trims the name and checks it and the warranty.
    ///
    /// # Errors
    ///
    /// A validation error saying what to change.
    pub fn validated(self) -> AppResult<JobOneLine> {
        let name = self.name.trim();
        if name.is_empty() {
            return Err(AppError::validation("Type the name to print on the bill."));
        }
        if name.chars().count() > NAME_MAX || name.chars().any(char::is_control) {
            return Err(AppError::validation(format!(
                "The name on the bill is one line of at most {NAME_MAX} characters."
            )));
        }
        Ok(JobOneLine {
            name: name.to_string(),
            warranty: self.warranty.validated()?,
        })
    }
}
