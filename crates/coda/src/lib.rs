//! Offline execution of the bounded M17 Coda fixture.

#![forbid(unsafe_code)]

mod engine;
mod oracle;
mod ownership;
mod profile;

pub use engine::{execute, reconcile, status, stop};
pub use oracle::sealed_check;
pub use profile::{CodaCase, CodaInputs, coda_inputs, seed_coda};
