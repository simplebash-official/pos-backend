//! Pure business types of the combined Jobs screen — no I/O, no Mongo/Axum types beyond
//! serde/utoipa derives. The screen lists every kind of job (today repairs and print jobs) in one
//! paged list; each kind keeps its own types in its own domain module.

mod domain_jobs;

pub use domain_jobs::DEFAULT_PAGE_LIMIT;
pub use domain_jobs::DayRange;
pub use domain_jobs::IN_PROGRESS_JOB_STATUSES;
pub use domain_jobs::JobFilter;
pub use domain_jobs::JobKind;
pub use domain_jobs::JobListItem;
pub use domain_jobs::JobListQuery;
pub use domain_jobs::JobListResponse;
pub use domain_jobs::JobSort;
pub use domain_jobs::JobSortDirection;
pub use domain_jobs::JobSortField;
pub use domain_jobs::JobStage;
pub use domain_jobs::JobStats;
pub use domain_jobs::JobStatsQuery;
pub use domain_jobs::MAX_PAGE_LIMIT;
pub use domain_jobs::MAX_WINDOW;
pub use domain_jobs::is_job_in_progress;
