//! The period filter of the shift and movement lists: whole days of the shop.

use chrono::{DateTime, NaiveDate, Utc};
use mongodb::bson::{DateTime as BsonDateTime, Document, doc};

use crate::core::error::{AppError, AppResult};
use crate::core::utils::shop_midnight;

/// The instants a run of shop days covers; an open end is `None`.
#[derive(Debug, Clone, Copy)]
pub(super) struct ShopDays {
    pub since: Option<DateTime<Utc>>,
    /// Not itself included.
    pub before: Option<DateTime<Utc>>,
}

impl ShopDays {
    /// The shop days `from` to `to` (`YYYY-MM-DD`), both included.
    pub fn parse(from: Option<&str>, to: Option<&str>) -> AppResult<Self> {
        let invalid = || AppError::validation("Please pick a valid date.");
        let day = |text: &str| NaiveDate::parse_from_str(text, "%Y-%m-%d").map_err(|_| invalid());
        Ok(Self {
            since: from.map(day).transpose()?.map(shop_midnight),
            before: to
                .map(|text| day(text)?.succ_opt().ok_or_else(invalid))
                .transpose()?
                .map(shop_midnight),
        })
    }

    /// Limits a MongoDB `filter` to the rows whose `field` is in these days.
    pub fn limit(self, filter: &mut Document, field: &str) {
        let mut range = doc! {};
        if let Some(since) = self.since {
            range.insert("$gte", BsonDateTime::from_chrono(since));
        }
        if let Some(before) = self.before {
            range.insert("$lt", BsonDateTime::from_chrono(before));
        }
        if !range.is_empty() {
            filter.insert(field, range);
        }
    }
}
