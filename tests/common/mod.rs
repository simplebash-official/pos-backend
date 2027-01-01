//! Shared integration-test harness: config, app spawning, the mock document server and tokens.

mod customers;
mod deleted_jobs;
mod ledger_records;
mod mock_document_server;
mod payees;
mod return_balances;
mod shifts;
mod spawn_app;
mod test_app;
mod test_config;
mod tokens;
mod versioned;

#[allow(unused_imports)]
pub use customers::register_customer;
#[allow(unused_imports)]
pub use deleted_jobs::mark_job_deleted;
#[allow(unused_imports)]
pub use ledger_records::{LEDGER_RESOURCES, create_ledger_records};
#[allow(unused_imports)]
pub use mock_document_server::*;
#[allow(unused_imports)]
pub use payees::save_vendor;
#[allow(unused_imports)]
pub use return_balances::ReturnBalances;
#[allow(unused_imports)]
pub use shifts::{open_shift, open_shift_as};
#[allow(unused_imports)]
pub use spawn_app::*;
#[allow(unused_imports)]
pub use test_app::*;
#[allow(unused_imports)]
pub use test_config::{mongo_overrides, mongo_uri, set_config_override, test_config};
#[allow(unused_imports)]
pub use tokens::*;
#[allow(unused_imports)]
pub use versioned::{on_loaded_job, put_versioned};
