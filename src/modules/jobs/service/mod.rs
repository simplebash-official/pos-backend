//! Business rules of the combined Jobs list: checking the filters, reading each kind, merging.

mod jobs_service;

pub(super) use jobs_service::get_job_stats;
pub(super) use jobs_service::list_jobs;
