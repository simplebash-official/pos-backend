use mongodb::bson::{Document, doc};
use mongodb::error::{ErrorKind, WriteFailure};
use mongodb::options::ReturnDocument;

use super::counter_id;
use crate::clients::tenant_db::{ScopedCollection, TenantDatabase};
use crate::core::error::{AppError, AppResult};

/// Adds `by` to `field` of the counter `id` and returns the new value, creating the counter when
/// it is missing. `also` holds further update operators, such as `$setOnInsert`.
///
/// Two requests creating the *same new* counter at once both try to insert it, and the loser
/// fails with a duplicate-key error (E11000) instead of incrementing. The counter exists by then,
/// so repeating the call increments it normally; this is the retry MongoDB documents for
/// concurrent upserts.
pub(crate) async fn bump_counter(
    db: &TenantDatabase,
    collection: &str,
    id: &str,
    field: &str,
    by: i64,
    also: Document,
) -> AppResult<i64> {
    let counters: ScopedCollection<Document> = db.collection(collection);
    let filter = doc! { "_id": counter_id(db, id) };
    let mut update = doc! { "$inc": { field: by } };
    update.extend(also);
    let mut attempt = 0;
    loop {
        let result = counters
            .find_one_and_update(filter.clone(), update.clone())
            .upsert(true)
            .return_document(ReturnDocument::After)
            .await;
        match result {
            Ok(updated) => {
                return updated
                    .expect("upsert guarantees find_one_and_update returns a document")
                    .get_i64(field)
                    .map_err(|e| AppError::internal(format!("counter `{id}`: {e}")));
            }
            Err(e) if attempt < 3 && is_duplicate_key(&e) => attempt += 1,
            Err(e) => return Err(e.into()),
        }
    }
}

fn is_duplicate_key(err: &mongodb::error::Error) -> bool {
    match err.kind.as_ref() {
        ErrorKind::Command(c) => c.code == 11000,
        ErrorKind::Write(WriteFailure::WriteError(w)) => w.code == 11000,
        _ => false,
    }
}
