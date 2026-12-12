//! Pure business types for bundles: a shop-wide, price-less list of products and quantities that
//! a cashier loads into a sale. Stored shapes live in `modules::bundles::model`.

mod domain_bundles;

pub use domain_bundles::Bundle;
pub use domain_bundles::BundleItem;
pub use domain_bundles::BundleListQuery;
pub use domain_bundles::BundleListResponse;
pub use domain_bundles::BundleRequest;
