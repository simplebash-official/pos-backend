//! `GET /reports/home/technicians`: what each person who does job work has on their bench.

use super::job_board::{self, Job, REPAIR_STAGES, stage_counts};
use crate::clients::db::Db;
use crate::core::error::AppResult;
use crate::core::utils::{shop_today, shop_today_range};
use crate::domain::employees::{Employee, EmployeeListQuery, EmployeeRole, EmployeeStatus};
use crate::domain::reports::{HomeTechnician, HomeTechniciansResponse};
use crate::modules::employees;
use chrono::{NaiveDate, Utc};

pub(crate) async fn get_home_technicians(db: &Db) -> AppResult<HomeTechniciansResponse> {
    let (today_start, _) = shop_today_range();
    let (open, delivered) = tokio::try_join!(
        job_board::load_open(db),
        job_board::load_delivered(db, today_start)
    )?;
    let people = employees::service::list_employees(
        db,
        EmployeeListQuery {
            status: Some(EmployeeStatus::Active),
            ..Default::default()
        },
    )
    .await?
    .employees;
    let today = shop_today();

    let mut technicians: Vec<HomeTechnician> = people
        .iter()
        .filter(|person| does_job_work(person.role))
        .map(|person| workload(person, &open, &delivered, today))
        .collect();
    technicians.sort_by(|a, b| b.open.cmp(&a.open).then_with(|| a.name.cmp(&b.name)));

    Ok(HomeTechniciansResponse {
        server_time: Utc::now(),
        technicians,
        unassigned_open: open
            .iter()
            .filter(|job| job.technician_id.is_none())
            .count() as u64,
    })
}

/// Sales and general staff are not given jobs; the owner may be.
fn does_job_work(role: EmployeeRole) -> bool {
    matches!(
        role,
        EmployeeRole::Owner | EmployeeRole::Technician | EmployeeRole::Printer
    )
}

fn workload(
    person: &Employee,
    open: &[Job],
    delivered_today: &[Job],
    today: NaiveDate,
) -> HomeTechnician {
    let is_theirs = |job: &&Job| job.technician_id.as_deref() == Some(person.id.as_str());
    let (stages, open_count, overdue) =
        stage_counts(open.iter().filter(is_theirs), &REPAIR_STAGES, today);
    HomeTechnician {
        employee_key: person.key.clone(),
        name: person.name.clone(),
        role: person.role,
        stages,
        open: open_count,
        overdue,
        delivered_today: delivered_today.iter().filter(is_theirs).count() as u64,
    }
}
