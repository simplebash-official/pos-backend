//! The root OpenAPI document and its security scheme.

use utoipa::openapi::security::{HttpAuthScheme, HttpBuilder, SecurityScheme};
use utoipa::{Modify, OpenApi};

/// Root OpenAPI document. Paths are populated at router build time by
/// merging each module's `OpenApiRouter` (see `app::build_router`) — this
/// struct only carries top-level metadata and shared components.
#[derive(OpenApi)]
#[openapi(
    modifiers(&SecurityAddon),
    info(
        title = "SimpleBash POS API",
        description = "POS backend for a repair/retail shop: billing, repairs, print jobs, inventory, customers, reports.",
        version = "0.1.0"
    ),
    tags(
        (name = "auth", description = "Authentication"),
        (name = "billing", description = "Billing"),
        (name = "customers", description = "Customers"),
        (name = "employees", description = "Employee HR/commission profiles"),
        (name = "inventory", description = "Inventory"),
        (name = "print_jobs", description = "Print jobs"),
        (name = "job_receipts", description = "Job slips"),
        (name = "jobs", description = "One list of repair and print jobs"),
        (name = "quotations", description = "Customer quotations (Admin and Manager)"),
        (name = "advances", description = "Customer advances: money taken before the bill, held until applied, refunded or forfeited"),
        (name = "bundles", description = "Bundles: saved lists of products and quantities loaded into a sale"),
        (name = "repairs", description = "Repairs"),
        (name = "reports", description = "Reports"),
        (name = "suppliers", description = "Suppliers"),
        (name = "supplier_products", description = "Supplier-product links"),
        (name = "purchases", description = "Supplier purchase/stock-intake history"),
        (name = "supplier_credits", description = "What a supplier takes off the bill for short or damaged goods and price differences"),
        (name = "purchase_receipts", description = "Supplier invoices: the stock received on one visit or delivery, and what has been paid against it"),
        (name = "users", description = "User accounts & role management"),
        (name = "backup", description = "Data backup and restore"),
        (name = "system", description = "Initial installation, onboarding and system setup"),
        (name = "settings", description = "Shop profile and document settings"),
        (name = "sessions", description = "Register sessions and cash movements"),
        (name = "Cash Categories", description = "Categories a drawer cash movement is filed under"),
        (name = "Expenses", description = "Business costs from every account, and bills still to pay"),
        (name = "Income", description = "Money received that is not a sale, from every account"),
        (name = "Finance Reports", description = "Profit and loss, costs by category and month, cash flow per account and what is still to pay"),
        (name = "Accounts", description = "Balances of the drawer, bank, card and online accounts"),
        (name = "Cash Settings", description = "The shop's drawer rules: undo window, approval limit, quick amounts, float target"),
        (name = "Attachments", description = "Receipt photos attached to movements, income and warranty claims"),
        (name = "Balances", description = "What suppliers are owed and what staff still owe on advances"),
        (name = "Regular Bills", description = "Monthly bills like rent: schedules, reminders and what is already paid"),
        (name = "Payees", description = "Shared directory of suppliers, staff and other payees"),
        (name = "tenants", description = "Server-to-server shop provisioning (identity service only)"),
    )
)]
#[derive(Debug)]
pub struct ApiDoc;

/// Registers the `bearerAuth` security scheme referenced by every route's
/// `security(("bearerAuth" = []))` annotation. Without this, `utoipa` would
/// emit those annotations pointing at a scheme that doesn't exist in the
/// generated document, and Swagger UI's "Authorize" button would have
/// nothing to configure.
#[derive(Debug)]
struct SecurityAddon;

impl Modify for SecurityAddon {
    fn modify(&self, openapi: &mut utoipa::openapi::OpenApi) {
        if let Some(components) = openapi.components.as_mut() {
            components.add_security_scheme(
                "bearerAuth",
                SecurityScheme::Http(
                    HttpBuilder::new()
                        .scheme(HttpAuthScheme::Bearer)
                        .bearer_format("JWT")
                        .build(),
                ),
            );
        }
    }
}
