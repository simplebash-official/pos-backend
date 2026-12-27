//! The stock parts a job uses: finding each in stock, pricing and costing it, taking it out, and
//! putting it back when its bill is voided or its rework is reopened.
//! Repair jobs and print jobs share it. What a job charges for a part is the job's own rule.

mod planned_part;
mod return_job_parts;

pub(crate) use planned_part::JobPartPick;
pub(crate) use planned_part::PlannedPart;
pub(crate) use planned_part::plan_job_parts;
pub(crate) use planned_part::take_job_parts;
pub(crate) use return_job_parts::PartsReturn;
pub(crate) use return_job_parts::return_job_parts;
