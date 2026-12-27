//! Mongo and SQLite access for the `print_jobs` collection. Same never-interpret-a-
//! miss-as-an-error convention as every other repository in this codebase —
//! `service` decides what a missing row means.

pub(crate) mod print_frame_sizes_repository;
mod print_job_reports_repository;
mod print_jobs_repository;
pub(crate) mod print_services_repository;

pub(crate) use print_job_reports_repository::find_by_keys;
pub(crate) use print_job_reports_repository::rework_jobs_between;

pub(crate) use print_jobs_repository::insert;
