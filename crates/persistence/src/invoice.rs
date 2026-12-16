use rusqlite::{Connection, TransactionBehavior, params};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::{Store, StoreError, positive_version};

/// The state of the append-only Invoice journal after a transaction.
#[derive(Debug)]
pub struct InvoiceUpdate<E> {
    /// Events ordered by their one-based sequence.
    pub events: Vec<E>,
    /// Whether this transaction appended one or more events.
    pub appended: bool,
}

impl Store {
    /// Reads the Invoice journal and validates its contiguous sequence and wire format.
    ///
    /// Call the Invoice engine's replay function before acting on the decoded
    /// events. The persistence layer does not own its state machine.
    pub fn invoice_events<E: DeserializeOwned>(&self) -> Result<Vec<E>, StoreError> {
        read_invoice(&self.connection)
    }

    /// Checks the current journal and appends a validated batch under one write lock.
    ///
    /// The transition must be pure. A caller uses its observed event count or
    /// durable lease token inside the transition to fence stale workers.
    pub fn update_invoice<E: DeserializeOwned + Serialize, F>(
        &mut self,
        transition: F,
        validate: impl Fn(&[E]) -> Result<(), StoreError>,
    ) -> Result<InvoiceUpdate<E>, StoreError>
    where
        F: FnOnce(&[E]) -> Result<Vec<E>, StoreError>,
    {
        self.update_invoice_with(transition, &validate, &validate)
    }

    /// Like the update_invoice method, but preserves the engine's transition error.
    ///
    /// The caller's error type must contain a conversion from StoreError.
    pub fn update_invoice_with<E: DeserializeOwned + Serialize, F, X>(
        &mut self,
        transition: F,
        validate: impl Fn(&[E]) -> Result<(), StoreError>,
        validate_proposed: impl FnOnce(&[E]) -> Result<(), X>,
    ) -> Result<InvoiceUpdate<E>, X>
    where
        F: FnOnce(&[E]) -> Result<Vec<E>, X>,
        X: From<StoreError>,
    {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(StoreError::from)?;
        let mut events = read_invoice(&tx)?;
        validate(&events)?;
        let additions = transition(&events)?;
        if additions.is_empty() {
            tx.commit().map_err(StoreError::from)?;
            return Ok(InvoiceUpdate {
                events,
                appended: false,
            });
        }
        let existing = events.len();
        events.extend(additions);
        validate_proposed(&events)?;
        {
            let mut statement = tx
                .prepare("INSERT INTO plan_events(sequence,body) VALUES (?1,?2)")
                .map_err(StoreError::from)?;
            for (index, event) in events.iter().enumerate().skip(existing) {
                let seq = u64::try_from(index)
                    .map_err(|_| StoreError::Invalid("unrepresentable invoice sequence"))?;
                let body = serde_json::to_string(event).map_err(StoreError::from)?;
                // Check that an event created in memory can be recovered.
                serde_json::from_str::<E>(&body).map_err(StoreError::from)?;
                statement
                    .execute(params![crate::sql_int(positive_version(seq)?)?, body])
                    .map_err(StoreError::from)?;
            }
        }
        tx.commit().map_err(StoreError::from)?;
        Ok(InvoiceUpdate {
            events,
            appended: true,
        })
    }
}

pub(crate) fn read_invoice<E: DeserializeOwned>(db: &Connection) -> Result<Vec<E>, StoreError> {
    let mut statement = db.prepare("SELECT sequence,body FROM plan_events ORDER BY sequence")?;
    let mut rows = statement.query([])?;
    let mut expected = 1;
    let mut events = Vec::new();
    while let Some(row) = rows.next()? {
        let sequence = crate::sql_uint(row.get(0)?)?;
        if sequence != expected {
            return Err(StoreError::Invalid("invoice journal sequence"));
        }
        let value: String = row.get(1)?;
        events.push(serde_json::from_str(&value)?);
        expected = positive_version(expected)?;
    }
    Ok(events)
}

pub(crate) fn invoice_empty(db: &Connection) -> Result<(), StoreError> {
    let count: i64 = db.query_row("SELECT count(*) FROM plan_events", [], |row| row.get(0))?;
    if count > 0 {
        return Err(StoreError::Invalid("invoice replay validator required"));
    }
    Ok(())
}
