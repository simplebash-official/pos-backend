use chrono::{DateTime, NaiveDate, Utc};

/// A bill sold on credit that still has something to pay.
#[derive(Debug, Clone)]
pub struct OpenCreditBill {
    pub id: String,
    pub key: String,
    pub invoice_number: String,
    pub customer_key: Option<String>,
    pub customer_name: Option<String>,
    pub customer_phone: Option<String>,
    pub total_cents: i64,
    pub paid_cents: i64,
    /// More than zero.
    pub balance_due_cents: i64,
    pub due_date: Option<NaiveDate>,
    pub created_at: DateTime<Utc>,
}

impl OpenCreditBill {
    /// Whole days from the due date to `day`: positive when late, negative when not due yet.
    #[must_use]
    pub fn days_past_due(&self, day: NaiveDate) -> Option<i64> {
        self.due_date.map(|due| (day - due).num_days())
    }

    #[must_use]
    pub fn is_overdue_on(&self, day: NaiveDate) -> bool {
        self.days_past_due(day).is_some_and(|days| days > 0)
    }
}
