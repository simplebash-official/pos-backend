//! MongoDB connection with bounded retries, and reading a `$facet` result.

use mongodb::bson::Document;
use mongodb::options::{ClientOptions, ResolverConfig};
use mongodb::{Client, Database};

use crate::core::error::{AppError, AppResult};

/// Connects to MongoDB and returns the `db_name` database, retrying a few times with a growing pause.
pub async fn connect(uri: &str, db_name: &str) -> mongodb::error::Result<Database> {
    let mut last_err = None;
    for attempt in 0..5 {
        if attempt > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(250 * attempt)).await;
        }

        let parse_res = ClientOptions::parse(uri).await;
        let options_res = match parse_res {
            Ok(opts) => Ok(opts),
            Err(_) => match ClientOptions::parse(uri)
                .resolver_config(ResolverConfig::cloudflare())
                .await
            {
                Ok(opts) => Ok(opts),
                Err(_) => {
                    ClientOptions::parse(uri)
                        .resolver_config(ResolverConfig::google())
                        .await
                }
            },
        };

        let mut options = match options_res {
            Ok(opts) => opts,
            Err(e) => {
                last_err = Some(e);
                continue;
            }
        };
        options.app_name = Some("simplebash-pos-backend".to_string());

        let client = match Client::with_options(options) {
            Ok(c) => c,
            Err(e) => {
                last_err = Some(e);
                continue;
            }
        };

        match client
            .database(db_name)
            .run_command(mongodb::bson::doc! { "ping": 1 })
            .await
        {
            Ok(_) => return Ok(client.database(db_name)),
            Err(e) => {
                last_err = Some(e);
            }
        }
    }

    Err(last_err.expect("connect failed after retries"))
}

/// A scalar `i64` pushed by a `$group` facet branch (`[{ "_id": null, field: N }]`). An empty
/// branch means nothing matched, so zero; a missing branch or non-integer field is an error.
pub(crate) fn i64_from_facet_branch(
    result: &Document,
    branch: &str,
    field: &str,
) -> AppResult<i64> {
    let rows = result
        .get_array(branch)
        .map_err(|err| AppError::internal(format!("facet branch `{branch}` is missing: {err}")))?;
    let Some(first) = rows.first() else {
        return Ok(0);
    };
    let doc = first.as_document().ok_or_else(|| {
        AppError::internal(format!("facet branch `{branch}` row is not a document"))
    })?;
    doc.get_i64(field)
        .or_else(|_| doc.get_i32(field).map(i64::from))
        .map_err(|err| AppError::internal(format!("facet field `{field}` is invalid: {err}")))
}
