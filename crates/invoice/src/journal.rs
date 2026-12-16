use std::path::Path;

use forgecrade_persistence::{InvoiceUpdate, Store, StoreError};

use crate::model::{Plan, PlanEvent, replay};
use crate::planner::InvoiceError;

pub(crate) fn load(path: &Path) -> Result<Vec<PlanEvent>, InvoiceError> {
    Ok(Store::open(path)?.invoice_events()?)
}

pub(crate) fn state(events: &[PlanEvent]) -> Result<Option<Plan>, InvoiceError> {
    if events.is_empty() {
        Ok(None)
    } else {
        Ok(Some(replay(events).map_err(|_| {
            StoreError::Invalid("inconsistent Invoice plan")
        })?))
    }
}

pub(crate) fn update(
    path: &Path,
    transition: impl FnOnce(Option<&Plan>, &[PlanEvent]) -> Result<Vec<PlanEvent>, InvoiceError>,
) -> Result<InvoiceUpdate<PlanEvent>, InvoiceError> {
    Store::open(path)?.update_invoice_with(
        |events| {
            let previous = state(events)?;
            transition(previous.as_ref(), events)
        },
        validate_history,
        |events| replay(events).map(|_| ()).map_err(InvoiceError::Plan),
    )
}

/// Verifies the complete Invoice history for a shared database backup.
///
/// # Errors
///
/// Returns an error if any event disagrees with the Invoice state machine.
pub fn validate_history(events: &[PlanEvent]) -> Result<(), StoreError> {
    state(events)
        .map(|_| ())
        .map_err(|_| StoreError::Invalid("inconsistent Invoice plan"))
}
