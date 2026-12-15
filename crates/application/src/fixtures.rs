//! Invoice always has its own synthetic repository and exactly one journal authority.

use super::*;
use invoice::{Control, Decision, Invoice, Plan, Scenario};

/// Session progress for a durable Resume command.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InvoiceActivity {
    /// No background resume is being prepared.
    Idle,
    /// Revalidating consent and starting the reserved runtime.
    Resuming,
    /// The original verified runtime must be restored before retrying.
    RuntimeUnavailable,
    /// Inspect the journal before taking another action.
    Unconfirmed,
}

/// Receives the recorded local reservation without any dispatch authority.
pub type ReservationObserver = Arc<dyn Fn(&Plan) + Send + Sync>;

/// Accept an existing dedicated Invoice journal or the original common journal.
/// New installations keep all workflows in one database for coherent backups.
pub(super) fn journal(
    root: &std::path::Path,
    primary: &std::path::Path,
    store: &Store,
) -> Result<PathBuf, AppError> {
    let events = store.invoice_events::<invoice::PlanEvent>()?;
    invoice::validate_history(&events)?;
    let dedicated = root.join("invoice.sqlite");
    if dedicated.is_symlink() {
        return Err(AppError::Storage);
    }
    if !dedicated.try_exists().map_err(|_| AppError::Storage)? {
        return Ok(primary.to_owned());
    }
    let previous = Store::open(&dedicated)?.invoice_events::<invoice::PlanEvent>()?;
    invoice::validate_history(&previous)?;
    if !events.is_empty() && !previous.is_empty() {
        return Err(AppError::Storage);
    }
    Ok(if events.is_empty() {
        dedicated
    } else {
        primary.to_owned()
    })
}

impl Client {
    async fn fixture<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Invoice) -> Result<T, invoice::InvoiceError> + Send + 'static,
    ) -> Result<T, AppError> {
        let keep_owner = Arc::clone(&self.session);
        let cancel = self.cancellation.child_token();
        tokio::task::spawn_blocking(move || {
            let fixture = {
                let state = keep_owner.lock().map_err(|_| AppError::Storage)?;
                Invoice::open(&state.invoice, &state.owner.root().join("invoice"))
                    .map_err(|_| AppError::Storage)?
                    .with_cancellation(cancel)
            };
            f(&fixture).map_err(AppError::from)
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
        self.fixture(|invoice| {
            let plan = invoice.reconcile()?;
            #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
            invoice::OfflineInvoice::consolidate(invoice, &tokio::runtime::Handle::current())?;
            Ok(plan)
        })
        .await
    }

    /// Whether this build can execute the local Invoice profile.
    pub fn invoice_supported(&self) -> bool {
        self.invoice_supported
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

    /// Read the result even if the notification preceded the next UI refresh.
    pub fn invoice_activity(&self) -> InvoiceActivity {
        self.invoice_activity.borrow().1
    }

    pub(super) fn resume_invoice(&self, expected: Control) {
        let activity = self.invoice_activity.clone();
        let gate = Arc::clone(&self.invoice_resume_gate);
        activity.send_replace((Some(expected), InvoiceActivity::Resuming));
        let session = Arc::clone(&self.session);
        let cancel = self.cancellation.child_token();
        let changes = self.changes.clone();
        let observer = self.invoice_reserved.clone();
        tokio::task::spawn_blocking(move || {
            let result = (|| {
                let _serial = gate.lock().map_err(|_| AppError::Storage)?;
                let engine = {
                    let state = session.lock().map_err(|_| AppError::Storage)?;
                    Invoice::open(&state.invoice, &state.owner.root().join("invoice"))
                        .map_err(|_| AppError::Storage)?
                };
                let engine = engine.with_cancellation(cancel);
                if engine.pending_resume_command()? != Some(expected) {
                    return Ok(None);
                }
                #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
                if engine.authorized_offline() {
                    let rt = tokio::runtime::Handle::current();
                    let resumed = invoice::OfflineInvoice::reopen(engine.clone(), &rt)
                        .and_then(|profile| profile.resume_for(&rt, expected));
                    if resumed.is_err() && engine.pending_resume()? {
                        engine.pause_failed_resume(expected)?;
                    }
                    return resumed.map(Some).map_err(AppError::from);
                }
                engine
                    .resume_for_observed(expected, move |plan| {
                        if let Some(observer) = &observer {
                            observer(plan);
                        }
                    })
                    .map_err(AppError::from)
            })();
            activity.send_if_modified(|state| {
                if state.0 != Some(expected) {
                    return false;
                }
                state.1 = match result {
                    Ok(_) => InvoiceActivity::Idle,
                    Err(AppError::Unavailable) => InvoiceActivity::RuntimeUnavailable,
                    Err(_) => InvoiceActivity::Unconfirmed,
                };
                true
            });
            changes.send_modify(|n| *n = n.wrapping_add(1));
        });
    }

    /// Only a fresh explicit authorization can create a desktop T3 run.
    pub async fn invoice_offline(
        &self,
        bundle: PathBuf,
        limits: invoice::Limits,
    ) -> Result<Option<Plan>, AppError> {
        self.invoice_offline_inputs(bundle, limits, None).await
    }

    /// Authorize an offline run with explicit synthetic amounts.
    pub async fn invoice_offline_inputs(
        &self,
        bundle: PathBuf,
        limits: invoice::Limits,
        inputs: Option<invoice::InvoiceInputs>,
    ) -> Result<Option<Plan>, AppError> {
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        return self
            .fixture(move |invoice| {
                let rt = tokio::runtime::Handle::current();
                invoice::OfflineInvoice::authorize_inputs(
                    invoice.clone(),
                    bundle,
                    limits,
                    inputs,
                    &rt,
                )?
                .drive(&rt)
                .map(Some)
            })
            .await;
        #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
        {
            let _ = (bundle, limits, inputs);
            Err(AppError::Unavailable)
        }
    }

    /// Check consent for the exact displayed seed, independently of historical reads.
    pub async fn invoice_authorized(&self, seed: invoice::Seed) -> bool {
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        return self
            .fixture(move |invoice| {
                Ok(invoice.authorized_offline()
                    && invoice.snapshot()?.is_some_and(|p| p.seed == seed))
            })
            .await
            .unwrap_or(false);
        #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
        {
            let _ = seed;
            false
        }
    }

    /// Apply a control bound to the fixture run.
    pub async fn invoice_control(&self, command: Control) -> Result<Option<Plan>, AppError> {
        let (plan, resume) = self
            .fixture(move |invoice| {
                #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
                if invoice.authorized_offline() {
                    let plan = invoice.control_offline(command)?;
                    return Ok((
                        plan,
                        command.action == invoice::ControlAction::Resume
                            && invoice.pending_resume_command()? == Some(command),
                    ));
                }
                let plan = invoice.control(command)?;
                Ok((
                    plan,
                    command.action == invoice::ControlAction::Resume
                        && invoice.pending_resume_command()? == Some(command),
                ))
            })
            .await?;
        if resume {
            self.resume_invoice(command);
        } else if plan.status == invoice::Status::Cancelled {
            self.invoice_activity
                .send_replace((None, InvoiceActivity::Idle));
        }
        Ok(Some(plan))
    }

    /// Record a candidate-bound fixture decision.
    pub async fn invoice_decide(&self, decision: Decision) -> Result<Option<Plan>, AppError> {
        self.fixture(move |invoice| {
            #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
            if invoice.authorized_offline() {
                if decision.choice == invoice::Choice::Reject {
                    return invoice.reject_offline(decision).map(Some);
                }
                if let Some(plan) = invoice.snapshot()?
                    && let Some(prior) = &plan.decision
                {
                    if *prior != decision {
                        return Err(invoice::InvoiceError::Conflict);
                    }
                    return invoice.reconcile();
                }
                let rt = tokio::runtime::Handle::current();
                return invoice::OfflineInvoice::reopen(invoice.clone(), &rt)?
                    .decide(&rt, decision)
                    .map(Some);
            }
            invoice.decide(decision).map(Some)
        })
        .await
    }
}

/// Typed local maintenance requests. Each control carries its original operation key.
pub enum InvoiceCommand {
    /// Start or resume the local scenario, preserving any explicit limits.
    Run(Option<invoice::Limits>),
    /// Change the execution state.
    Control(Control),
    /// Consume the exact displayed gate.
    Decide(Box<Decision>),
}

impl Client {
    /// Execute a local maintenance command without opening unrelated workflows.
    pub fn invoice_command_at(
        root: &std::path::Path,
        command: InvoiceCommand,
    ) -> Result<Plan, AppError> {
        // Only a scoped control can share the active dispatcher's journal.
        // It cannot initialize a plan, dispatch work, decide or publish a ref.
        let control_only = matches!(command, InvoiceCommand::Control(_));
        let _owner = (!control_only)
            .then(|| Instance::acquire(root))
            .transpose()
            .map_err(state_error)?;
        let root = root.canonicalize().map_err(state_error)?;
        let _controls =
            forgecrade_platform::FileLease::invoice_controls(&root, false).map_err(state_error)?;
        let primary = receipts::database(&root)?;
        if control_only && !primary.is_file() {
            return Err(AppError::Stale);
        }
        let database = journal(&root, &primary, &Store::open(&primary)?)?;
        let fixture =
            Invoice::open(&database, &root.join("invoice")).map_err(|_| AppError::Storage)?;
        match command {
            InvoiceCommand::Run(limits) => fixture.run(Scenario::Standard, limits),
            InvoiceCommand::Control(control) => fixture.control(control),
            InvoiceCommand::Decide(decision) => fixture.decide(*decision),
        }
        .map_err(AppError::from)
    }
}

impl From<invoice::InvoiceError> for AppError {
    fn from(error: invoice::InvoiceError) -> Self {
        use invoice::InvoiceError;
        match error {
            InvoiceError::Store(err) => err.into(),
            InvoiceError::GitBusy => Self::Busy,
            InvoiceError::Conflict | InvoiceError::Expired | InvoiceError::Plan(_) => Self::Stale,
            InvoiceError::ExternalRuntime | InvoiceError::UnsupportedPlatform => Self::Unavailable,
            _ => Self::Uncertain,
        }
    }
}

#[test]
fn invoice_rejections_are_distinct_from_unconfirmed_effects() {
    use invoice::InvoiceError;
    for (cause, expected) in [
        (InvoiceError::Expired, AppError::Stale),
        (InvoiceError::Conflict, AppError::Stale),
        (InvoiceError::GitBusy, AppError::Busy),
        (InvoiceError::Store(StoreError::Busy), AppError::Busy),
        (
            InvoiceError::Store(StoreError::Invalid("existing journal")),
            AppError::Storage,
        ),
        (InvoiceError::ExternalRuntime, AppError::Unavailable),
        (InvoiceError::GitTimeout, AppError::Uncertain),
        (InvoiceError::LeaseLost, AppError::Uncertain),
    ] {
        assert_eq!(AppError::from(cause).to_string(), expected.to_string());
    }
}
