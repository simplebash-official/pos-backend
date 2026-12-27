//! What repair jobs and print jobs have in common: finding, listing, counting and billing a
//! ticket, and the rules a change to one must follow. Each kind keeps its own table, routes, items
//! and wording, and says what those are through [`JobTicket`]. It owns no data and has no routes.

mod job_ticket;
mod repository;
pub(crate) mod service;

pub(crate) use job_ticket::JobTicket;
pub(crate) use job_ticket::TicketFields;
