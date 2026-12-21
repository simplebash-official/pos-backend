use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

/// One product of a bundle. A bundle holds no prices: the till reads the live price, stock and
/// warranty of `product_key` when the bundle is loaded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BundleItem {
    /// The product's key (`prod_...`).
    pub product_key: String,
    /// How many units the bundle adds to the sale.
    pub quantity: u32,
}

/// Body for `POST /bundles` and `PUT /bundles/{key}` (PUT replaces the whole bundle).
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BundleRequest {
    /// The name shown on the till. Names are not unique: two tills may add the same name offline.
    pub name: String,
    /// The products, each at most once.
    pub items: Vec<BundleItem>,
}

/// A bundle as returned to API clients.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Bundle {
    /// The document id (ObjectId hex).
    pub id: String,
    /// The bundle's key (`bnd_...`).
    pub key: String,
    /// The name shown on the till.
    pub name: String,
    /// The products and quantities.
    pub items: Vec<BundleItem>,
    /// The version to send back in `If-Match` when changing or deleting the bundle.
    pub version: i64,
    /// When the bundle was created.
    pub created_at: DateTime<Utc>,
    /// When the bundle last changed.
    pub updated_at: DateTime<Utc>,
}

/// Query of `GET /bundles`.
#[derive(Debug, Clone, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct BundleListQuery {
    /// Keeps bundles whose name contains this text (any letter case).
    pub search: Option<String>,
    /// Page number, starting at 1.
    pub page: Option<u64>,
    /// Bundles per page.
    pub limit: Option<u64>,
}

/// Response of `GET /bundles`: one page, ordered by name.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BundleListResponse {
    /// The bundles on this page.
    pub bundles: Vec<Bundle>,
    /// How many bundles match the search.
    pub total: u64,
    /// This page's number.
    pub page: u64,
    /// The page size used.
    pub limit: u64,
    /// How many pages there are.
    pub total_pages: u64,
}
