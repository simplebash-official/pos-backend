//! Keeps a write running after its caller has gone away.
//!
//! The server drops a request's future the moment its connection closes, which would leave a sale
//! half saved whenever a till stops waiting for a slow reply. The write would also never record its
//! answer under its `Idempotency-Key`, so asking again could do the work a second time.

use crate::core::error::AppError;
use axum::extract::Request;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

/// Runs a request that carries an `Idempotency-Key` in a task of its own, so it always reaches its
/// end. Must be the outermost layer: the task-locals of the layers inside it do not cross a spawn.
pub async fn finish_started_writes(request: Request, next: Next) -> Response {
    if !request.headers().contains_key("idempotency-key") {
        return next.run(request).await;
    }
    match tokio::spawn(next.run(request)).await {
        Ok(response) => response,
        // A handler's panic behaves as it would have without the task.
        Err(error) if error.is_panic() => std::panic::resume_unwind(error.into_panic()),
        Err(error) => AppError::internal(format!(
            "the request was stopped before it finished: {error}"
        ))
        .into_response(),
    }
}
