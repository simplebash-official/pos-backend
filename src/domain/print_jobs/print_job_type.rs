//! The kinds of print order the shop takes: how each is stored and what the shop calls it.

use crate::core::error::{AppError, AppResult};
use std::str::FromStr;

/// One kind of print order. A job stores its [`code`](Self::code).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrintJobType {
    Mug,
    TShirt,
    Handbill,
    Banner,
    PhotoFraming,
    PhotoCopy,
    PrintOut,
    Custom,
}

impl PrintJobType {
    /// Every kind the shop can choose, in the order the form lists them.
    pub const ALL: [Self; 8] = [
        Self::Mug,
        Self::TShirt,
        Self::Handbill,
        Self::Banner,
        Self::PhotoFraming,
        Self::PhotoCopy,
        Self::PrintOut,
        Self::Custom,
    ];

    /// The value stored on a job and sent over the API.
    #[must_use]
    pub fn code(self) -> &'static str {
        match self {
            Self::Mug => "mug",
            Self::TShirt => "t-shirt",
            Self::Handbill => "handbill",
            Self::Banner => "banner",
            Self::PhotoFraming => "photo-framing",
            Self::PhotoCopy => "photo-copy",
            Self::PrintOut => "print-out",
            Self::Custom => "custom",
        }
    }

    /// What the work is called on the bill; the till's `BILL_NAMES` says the same.
    #[must_use]
    pub fn bill_name(self) -> &'static str {
        match self {
            Self::Mug => "Mug printing",
            Self::TShirt => "T-shirt printing",
            Self::Handbill => "Handbill printing",
            Self::Banner => "Banner printing",
            Self::PhotoFraming => "Photo & Framing",
            Self::PhotoCopy => "Photo Copy",
            Self::PrintOut => "Print Outs",
            Self::Custom => "Custom printing",
        }
    }

    /// The name the shop and its customers read.
    #[must_use]
    pub fn title(self) -> &'static str {
        match self {
            Self::Mug => "Mug",
            Self::TShirt => "T-shirt",
            Self::Handbill => "Handbill",
            Self::Banner => "Banner",
            Self::PhotoFraming => "Photo & Framing",
            Self::PhotoCopy => "Photo Copy",
            Self::PrintOut => "Print Outs",
            Self::Custom => "Custom print",
        }
    }

    /// The kinds whose name contains `search`, ignoring case.
    pub fn matching(search: &str) -> impl Iterator<Item = Self> {
        let needle = search.to_lowercase();
        Self::ALL
            .into_iter()
            .filter(move |kind| kind.title().to_lowercase().contains(&needle))
    }
}

/// A code that names no kind of print order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnknownPrintJobType;

impl FromStr for PrintJobType {
    type Err = UnknownPrintJobType;

    fn from_str(code: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|kind| kind.code() == code)
            .ok_or(UnknownPrintJobType)
    }
}

/// The name of a stored job type.
///
/// # Errors
///
/// An internal error when the stored type is not one the shop can choose.
pub fn print_job_title(stored: &str) -> AppResult<&'static str> {
    stored
        .parse::<PrintJobType>()
        .map(PrintJobType::title)
        .map_err(|UnknownPrintJobType| {
            AppError::internal(format!(
                "print job is stored with the unknown type `{stored}`"
            ))
        })
}

#[cfg(test)]
mod tests {
    use super::{PrintJobType, UnknownPrintJobType, print_job_title};

    #[test]
    fn every_code_reads_back_as_its_kind() {
        for kind in PrintJobType::ALL {
            assert_eq!(kind.code().parse(), Ok(kind));
        }
    }

    #[test]
    fn photocopies_and_print_outs_are_named() {
        assert_eq!(print_job_title("photo-copy").ok(), Some("Photo Copy"));
        assert_eq!(print_job_title("print-out").ok(), Some("Print Outs"));
        assert_eq!(
            print_job_title("photo-framing").ok(),
            Some("Photo & Framing")
        );
    }

    #[test]
    fn an_unknown_code_is_refused() {
        assert_eq!("poster".parse::<PrintJobType>(), Err(UnknownPrintJobType));
        assert!(print_job_title("poster").is_err());
    }

    #[test]
    fn a_search_finds_kinds_by_name() {
        let found = |search| PrintJobType::matching(search).collect::<Vec<_>>();
        assert_eq!(found("photo copy"), [PrintJobType::PhotoCopy]);
        assert_eq!(found("Print Out"), [PrintJobType::PrintOut]);
        assert_eq!(
            found("photo"),
            [PrintJobType::PhotoFraming, PrintJobType::PhotoCopy]
        );
        assert_eq!(found("poster"), []);
    }
}
