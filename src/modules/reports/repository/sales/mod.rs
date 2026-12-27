//! MongoDB aggregation queries for sales and revenue analysis over the `invoices` collection.

mod repository_sales;
mod shop_day_totals;
mod sold_lines;

pub(crate) use repository_sales::aggregate_daily_sales;
pub(crate) use repository_sales::compute_payment_methods;
pub(crate) use repository_sales::get_i64_flexible;
pub(crate) use repository_sales::required_text;
pub(crate) use shop_day_totals::sales_by_shop_day;
pub(crate) use sold_lines::sold_lines;
