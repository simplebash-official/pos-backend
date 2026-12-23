//! What an advance leaves behind: what the shop holds for the customer and, for a job, what is
//! still left to pay.

use serde::{Deserialize, Serialize};

use crate::error::{CalcError, CalcResult};

const MAX_CENTS: i64 = 10_000_000_000_000;

/// The job an advance is taken for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "tsify", derive(tsify::Tsify))]
#[cfg_attr(feature = "tsify", tsify(into_wasm_abi, from_wasm_abi))]
pub struct AdvanceJobAmounts {
    /// What the job costs the customer.
    pub total_cents: i64,
    /// What was already paid in advance for it.
    pub paid_cents: i64,
}

/// An advance about to be taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "tsify", derive(tsify::Tsify))]
#[cfg_attr(feature = "tsify", tsify(into_wasm_abi, from_wasm_abi))]
pub struct CalcAdvanceRequest {
    /// What the shop already holds for this customer.
    pub customer_held_cents: i64,
    /// What the customer is paying now.
    pub paying_cents: i64,
    /// Absent when the advance is not for a job.
    pub job: Option<AdvanceJobAmounts>,
}

/// Where a job stands once the payment is taken. At most one of the two is above zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "tsify", derive(tsify::Tsify))]
#[cfg_attr(feature = "tsify", tsify(into_wasm_abi, from_wasm_abi))]
pub struct AdvanceJobBalance {
    /// What the customer still has to pay.
    pub left_cents: i64,
    /// How much more than the job's total has been paid.
    pub extra_cents: i64,
}

/// What the payment leaves behind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "tsify", derive(tsify::Tsify))]
#[cfg_attr(feature = "tsify", tsify(into_wasm_abi, from_wasm_abi))]
pub struct CalcAdvanceReply {
    /// What the shop holds for the customer after this payment.
    pub held_after_cents: i64,
    /// Present exactly when the request named a job.
    pub job: Option<AdvanceJobBalance>,
}

/// Works out what an advance leaves held and left to pay.
///
/// # Errors
///
/// Fails when an amount is negative or out of range.
pub fn compute(request: &CalcAdvanceRequest) -> CalcResult<CalcAdvanceReply> {
    check(request.customer_held_cents)?;
    check(request.paying_cents)?;
    let job = match request.job {
        Some(job) => {
            check(job.total_cents)?;
            check(job.paid_cents)?;
            let left = job.total_cents - job.paid_cents - request.paying_cents;
            Some(AdvanceJobBalance {
                left_cents: left.max(0),
                extra_cents: (-left).max(0),
            })
        }
        None => None,
    };
    Ok(CalcAdvanceReply {
        held_after_cents: request.customer_held_cents + request.paying_cents,
        job,
    })
}

fn check(cents: i64) -> CalcResult<()> {
    if !(0..=MAX_CENTS).contains(&cents) {
        return Err(CalcError::validation("An amount is out of range"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn for_job(total_cents: i64, paid_cents: i64, paying_cents: i64) -> AdvanceJobBalance {
        compute(&CalcAdvanceRequest {
            customer_held_cents: paid_cents,
            paying_cents,
            job: Some(AdvanceJobAmounts {
                total_cents,
                paid_cents,
            }),
        })
        .expect("amounts in range")
        .job
        .expect("a job was named")
    }

    fn balance(left_cents: i64, extra_cents: i64) -> AdvanceJobBalance {
        AdvanceJobBalance {
            left_cents,
            extra_cents,
        }
    }

    #[test]
    fn a_job_shows_what_is_left_or_paid_over() {
        assert_eq!(for_job(2_500_000, 0, 0), balance(2_500_000, 0));
        assert_eq!(for_job(2_500_000, 500_000, 500_000), balance(1_500_000, 0));
        assert_eq!(for_job(2_500_000, 500_000, 2_000_000), balance(0, 0));
        assert_eq!(for_job(2_500_000, 500_000, 2_100_000), balance(0, 100_000));
    }

    #[test]
    fn without_a_job_only_the_held_amount_is_answered() {
        let reply = compute(&CalcAdvanceRequest {
            customer_held_cents: 100,
            paying_cents: 250,
            job: None,
        })
        .expect("amounts in range");
        assert_eq!(reply.held_after_cents, 350);
        assert_eq!(reply.job, None);
    }

    #[test]
    fn negative_and_huge_amounts_are_refused() {
        for bad in [-1, MAX_CENTS + 1] {
            let request = CalcAdvanceRequest {
                customer_held_cents: 0,
                paying_cents: bad,
                job: None,
            };
            assert!(compute(&request).is_err(), "{bad} should be refused");
        }
    }
}
