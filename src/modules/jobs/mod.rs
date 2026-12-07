//! The combined Jobs screen's read side: one paged list and one set of counts over every kind of
//! job (repairs and print jobs today). It owns no data: it reads each kind through that module's
//! `pub(crate)` service functions and merges the answers, so a new kind needs one filter in its
//! own module and one arm here.

pub mod routes;
mod service;
