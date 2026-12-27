//! Business logic of the sequences module.

mod next_number;
mod reserve_sequence;

pub(crate) use next_number::next_number;
pub use reserve_sequence::reserve_sequence;
