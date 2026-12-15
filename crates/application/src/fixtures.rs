//! Invoice uses a separate synthetic repository and a dedicated journal.

use super::*;
use invoice::{Control, Decision, Invoice, Plan, Scenario};

impl Client {
    async fn fixture<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Invoice) -> Result<T, invoice::InvoiceError> + Send + 'static,
    ) -> Result<T, AppError> {
        let keep_owner = Arc::clone(&self.session);
        tokio::task::spawn_blocking(move || {
            let root = keep_owner
                .lock()
                .map_err(|_| AppError::Storage)?
                .owner
                .root()
                .to_owned();
            let fixture = Invoice::open(&root.join("invoice.sqlite"), &root.join("invoice"))
                .map_err(|_| AppError::Storage)?;
            f(&fixture).map_err(|_| AppError::Uncertain)
        })
        .await
        .map_err(|_| AppError::Uncertain)?
    }

    /// Return the immutable sequence of synthetic Invoice events.
    pub async fn invoice_audit(&self) -> Result<Vec<invoice::AuditEntry>, AppError> {
        self.fixture(Invoice::audit).await
    }

    /// Show only differences for a verified pending candidate.
    pub async fn invoice_diff(&self) -> Result<Option<String>, AppError> {
        self.fixture(Invoice::diff).await
    }

    /// Reconcile previous effects without repeating a dispatch.
    pub async fn invoice_reconcile(&self) -> Result<Option<Plan>, AppError> {
        self.fixture(Invoice::reconcile).await
    }

    /// Whether this build can execute the local Invoice profile.
    pub fn invoice_supported(&self) -> bool {
        Invoice::execution_supported()
    }

    /// Read the synthetic Invoice profile without dispatching work.
    pub async fn invoice_snapshot(&self) -> Result<Option<Plan>, AppError> {
        self.fixture(Invoice::snapshot).await
    }

    /// Run one synthetic example in an independent workspace.
    pub async fn invoice_run(&self, scenario: Scenario) -> Result<Option<Plan>, AppError> {
        self.fixture(move |invoice| invoice.run(scenario, None).map(Some))
            .await
    }

    /// Apply a control bound to the fixture run.
    pub async fn invoice_control(&self, command: Control) -> Result<Option<Plan>, AppError> {
        self.fixture(move |invoice| invoice.control(command).map(Some))
            .await
    }

    /// Record a candidate-bound fixture decision.
    pub async fn invoice_decide(&self, decision: Decision) -> Result<Option<Plan>, AppError> {
        self.fixture(move |invoice| invoice.decide(decision).map(Some))
            .await
    }
}
