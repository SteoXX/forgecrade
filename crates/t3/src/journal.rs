//! Private durable dispatch records. A corrupt record never grants send authority.

use forgecrade_platform::FileLease;
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::{M2Input, ProviderError, TurnIntent, TurnReceipt, types::TurnInterval};

const FILE_LIMIT: usize = 4096;

#[derive(Debug, Clone)]
pub(crate) struct Journal {
    directory: PathBuf,
    intervals: PathBuf,
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
struct Preflight {
    #[serde(flatten)]
    intent: TurnIntent,
    branch: String,
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Request {
    sha256: String,
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Cancellation {
    run: Uuid,
}

// A released OS lock alone says nothing about descendants of an exited
// coordinator. A missing, active or mismatched epoch is a durable quarantine.
#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Epoch {
    session: Uuid,
    contract: crate::RoleRequest,
    stopped: bool,
}

impl Journal {
    fn stopped(&self, id: Uuid) -> Result<crate::RoleRequest, ProviderError> {
        let bytes = read(&self.directory.join("epoch-v1"))?.ok_or(ProviderError::Conflict)?;
        let epoch: Epoch = serde_json::from_slice(&bytes).map_err(|_| ProviderError::Conflict)?;
        let intent = epoch.contract.intent();
        if !epoch.stopped
            || epoch.session.is_nil()
            || intent.run() != id
            || !matches!(
                intent.role(),
                "minutes" | "inspect" | "module" | "examples" | "audit"
            )
            || !self.equal_file(&self.path(intent, "contract"), &epoch.contract)?
        {
            return Err(ProviderError::Conflict);
        }
        if let Some(bytes) = read(&self.directory.join("observer-v1"))? {
            let observer: Epoch =
                serde_json::from_slice(&bytes).map_err(|_| ProviderError::Conflict)?;
            if !observer.stopped || observer.session.is_nil() || observer.contract != epoch.contract
            {
                return Err(ProviderError::Conflict);
            }
        }
        epoch.contract.validate()?;
        Ok(epoch.contract)
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub(crate) struct SessionEpoch(Journal, Epoch, &'static str);

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
impl SessionEpoch {
    pub(crate) async fn arm(
        root: &Path,
        intent: TurnIntent,
        initial: Option<Box<crate::RoleRequest>>,
    ) -> Result<Self, ProviderError> {
        let root = root.to_owned();
        tokio::task::spawn_blocking(move || {
            let journal = Journal::open(&root)?;
            let _guard = journal.lock()?;
            let replace = initial.is_none();
            let contract = match initial {
                Some(request) => {
                    request.validate()?;
                    journal.ensure_file(&journal.path(&intent, "contract"), &request)?;
                    *request
                }
                None => journal.stopped(intent.run())?,
            };
            let epoch = Epoch {
                session: Uuid::new_v4(),
                contract,
                stopped: false,
            };
            let name = if replace { "observer-v1" } else { "epoch-v1" };
            if epoch.contract.intent() != &intent
                || !publish(&journal.directory.join(name), &epoch, replace)?
            {
                return Err(ProviderError::Conflict);
            }
            Ok(Self(journal, epoch, name))
        })
        .await
        .map_err(|_| ProviderError::Storage)?
    }

    pub(crate) async fn reaped(self) -> Result<(), ProviderError> {
        tokio::task::spawn_blocking(move || {
            let Self(journal, mut epoch, name) = self;
            let _guard = journal.lock()?;
            let path = journal.directory.join(name);
            if !journal.equal_file(&path, &epoch)? {
                return Err(ProviderError::Conflict);
            }
            epoch.stopped = true;
            if !publish(&path, &epoch, true)? {
                return Err(ProviderError::Storage);
            }
            Ok(())
        })
        .await
        .map_err(|_| ProviderError::Storage)?
    }
}

impl crate::RoleProof {
    /// Require an exact, durably reaped Minutes session in addition to the runtime lock.
    ///
    /// # Errors
    /// Never adopts a missing or active generation.
    pub fn stopped_minutes(root: &Path, id: Uuid) -> Result<crate::RoleRequest, ProviderError> {
        check_directory(root)?;
        let journal = Journal {
            directory: root.join("t3-receipts"),
            intervals: root.join("intervals"),
        };
        check_directory(&journal.directory)?;
        let contract = journal.stopped(id)?;
        if !matches!(contract.intent().role(), "minutes" | "inspect") {
            return Err(ProviderError::Scope);
        }
        Ok(contract)
    }

    /// Read a stopped Text role before its three workflow records have all landed.
    /// No missing workflow record can grant permission to execute a turn.
    ///
    /// # Errors
    /// Refuses unconfirmed cessation, different attempts and conflicting fragments.
    pub fn pending_text(
        root: &Path,
        request: &crate::RoleRequest,
    ) -> Result<Option<Self>, ProviderError> {
        let intent = request.intent();
        if !matches!(intent.role(), "module" | "examples" | "audit") {
            return Err(ProviderError::Scope);
        }
        let parent = root.join(format!("pending-{}", intent.run()));
        if !parent.try_exists().map_err(|_| ProviderError::Storage)? {
            return Ok(None);
        }
        check_directory(&parent)?;
        let mut entries = fs::read_dir(&parent).map_err(|_| ProviderError::Storage)?;
        let state = entries
            .next()
            .ok_or(ProviderError::Conflict)?
            .map_err(|_| ProviderError::Storage)?
            .path();
        if entries.next().is_some() {
            return Err(ProviderError::Conflict);
        }
        check_directory(&state)?;
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        let _fence = crate::OfflineT3Session::fence_idle(&state, false)?;
        let private = Journal {
            directory: state.join("t3-receipts"),
            intervals: state.join("intervals"),
        };
        check_directory(&private.directory)?;
        if &private.stopped(intent.run())? != request {
            return Err(ProviderError::Conflict);
        }
        let mut edits = Vec::new();
        if intent.role() != "audit" {
            let outputs = state.join("role-output");
            check_directory(&outputs)?;
            let name = if intent.role() == "module" {
                "index.mjs"
            } else {
                "index.test.mjs"
            };
            let path = outputs.join(name);
            let meta = fs::symlink_metadata(&path).map_err(|_| ProviderError::Storage)?;
            if !meta.is_file() || meta.len() > 65536 {
                return Err(ProviderError::Conflict);
            }
            edits.push(fs::read_to_string(path).map_err(|_| ProviderError::Storage)?);
        }
        let (proof, _) = Self::pending_role(&state, intent.clone(), &edits)?;
        let target = Journal {
            directory: root.join("t3-receipts"),
            intervals: root.join("intervals"),
        };
        if target
            .directory
            .try_exists()
            .map_err(|_| ProviderError::Storage)?
        {
            check_directory(&target.directory)?;
            target.equal_file(&target.path(intent, "intent"), intent)?;
            target.equal_file(&target.path(intent, "receipt"), &proof.receipt)?;
            target.equal_file(
                &target.path(intent, "attestation"),
                proof.attestation.as_ref().ok_or(ProviderError::Conflict)?,
            )?;
        }
        Ok(Some(proof))
    }

    /// Locate an original dispatch whose local response could not be published.
    ///
    /// # Errors
    /// Never replaces existing evidence or observes a cancelled operation.
    pub fn unrecorded_minutes(root: &Path, id: Uuid) -> Result<crate::RoleRequest, ProviderError> {
        let contract = Self::stopped_minutes(root, id)?;
        let journal = Journal {
            directory: root.join("t3-receipts"),
            intervals: root.join("intervals"),
        };
        let intent = contract.intent();
        journal.verify_dispatch(intent)?;
        // The snapshot proves the turn, not the original bytes of writable files.
        let digest =
            read(&journal.path(intent, "result-digest"))?.ok_or(ProviderError::Conflict)?;
        let digest: Request =
            serde_json::from_slice(&digest).map_err(|_| ProviderError::Conflict)?;
        if digest.sha256.len() != 64 || !digest.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(ProviderError::Conflict);
        }
        for suffix in ["answer", "receipt", "attestation"] {
            if read(&journal.path(intent, suffix))?.is_some() {
                return Err(ProviderError::Conflict);
            }
        }
        Ok(contract)
    }

    /// Preserve completed evidence in a workflow journal without creating dispatch authority.
    ///
    /// # Errors
    /// Refuses mismatched, partial or conflicting records.
    pub fn retain(&self, root: &Path) -> Result<(), ProviderError> {
        self.receipt.validate(&self.intent)?;
        let journal = Journal::open(root)?;
        let _owner = journal.lock()?;
        journal.ensure_file(&journal.path(&self.intent, "intent"), &self.intent)?;
        if let Some(record) = &self.attestation {
            record.verify(&self.intent, &self.receipt)?;
            journal.ensure_file(&journal.path(&self.intent, "attestation"), record)?;
        }
        journal.ensure_file(&journal.path(&self.intent, "receipt"), &self.receipt)
    }

    /// Restore a missing terminal record for a previously dispatched,
    /// versioned intent. Call only after independent owner-side verification
    /// of the completed turn against its reservation and provider snapshot.
    ///
    /// # Errors
    /// Refuses missing dispatch evidence, cancellation or any divergent file.
    pub fn attest_completion(&self, root: &Path) -> Result<(), ProviderError> {
        self.receipt.validate(&self.intent)?;
        let journal = Journal::open(root)?;
        let _guard = journal.lock()?;
        journal.verify_dispatch(&self.intent)?;
        if let Some(record) = &self.attestation {
            record.verify(&self.intent, &self.receipt)?;
            journal.ensure_file(&journal.path(&self.intent, "attestation"), record)?;
        }
        journal.ensure_file(&journal.path(&self.intent, "receipt"), &self.receipt)
    }

    /// Rebuild the expected Minutes result from original private evidence.
    /// This does not write an attestation or authorize any dispatch.
    ///
    /// # Errors
    /// Refuses uncorrelated input, output, or original result.
    pub fn pending_minutes(
        root: &Path,
        intent: TurnIntent,
        edits: &[String],
    ) -> Result<(Self, bool), ProviderError> {
        if !matches!(intent.role(), "minutes" | "inspect") {
            return Err(ProviderError::Scope);
        }
        Self::pending_role(root, intent, edits)
    }

    fn pending_role(
        root: &Path,
        intent: TurnIntent,
        edits: &[String],
    ) -> Result<(Self, bool), ProviderError> {
        check_directory(root)?;
        let journal = Journal {
            directory: root.join("t3-receipts"),
            intervals: root.join("intervals"),
        };
        if journal.stopped(intent.run())?.intent() != &intent {
            return Err(ProviderError::Conflict);
        }
        journal.verify_dispatch(&intent)?;
        let missing_receipt = read(&journal.path(&intent, "receipt"))?.is_none();
        let mut proof = if missing_receipt {
            let bytes = read(&journal.path(&intent, "answer"))?.ok_or(ProviderError::Conflict)?;
            let answer: Self =
                serde_json::from_slice(&bytes).map_err(|_| ProviderError::Conflict)?;
            if answer.intent != intent || read(&journal.path(&intent, "contract"))?.is_none() {
                return Err(ProviderError::Conflict);
            }
            if let Some(record) = &answer.attestation {
                journal.equal_file(&journal.path(&intent, "attestation"), record)?;
            }
            answer
        } else {
            Self::retained(root, intent)?
        };
        let missing = missing_receipt || proof.attestation.is_none();
        if let Some(bytes) = read(&journal.path(&proof.intent, "contract"))? {
            let contract: crate::RoleRequest =
                serde_json::from_slice(&bytes).map_err(|_| ProviderError::Conflict)?;
            if contract.intent() != &proof.intent {
                return Err(ProviderError::Conflict);
            }
            let evidence = contract.attest(&proof.receipt, edits)?;
            if proof
                .attestation
                .as_ref()
                .is_some_and(|existing| existing != &evidence)
            {
                return Err(ProviderError::Conflict);
            }
            proof.attestation = Some(evidence);
            let bytes = serde_json::to_vec(&proof).map_err(|_| ProviderError::Protocol)?;
            let digest = Request {
                sha256: forgecrade_domain::Digest::from_bytes(Sha256::digest(bytes).into())
                    .to_string(),
            };
            if !journal.equal_file(&journal.path(&proof.intent, "answer"), &proof)?
                || !journal.equal_file(&journal.path(&proof.intent, "result-digest"), &digest)?
            {
                return Err(ProviderError::Conflict);
            }
        } else {
            // Complete pre-contract evidence remains readable. Never guess a missing request.
            let record = proof.attestation.as_ref().ok_or(ProviderError::Conflict)?;
            if record.request().attest(&proof.receipt, edits)? != *record {
                return Err(ProviderError::Conflict);
            }
        }
        Ok((proof, missing))
    }

    /// Read an exact retained pair without creating a directory or acquiring dispatch rights.
    ///
    /// # Errors
    /// Refuses a missing or inconsistent record.
    pub fn retained(root: &Path, intent: TurnIntent) -> Result<Self, ProviderError> {
        check_directory(root)?;
        let journal = Journal {
            directory: root.join("t3-receipts"),
            intervals: root.join("intervals"),
        };
        let receipt = journal
            .read_receipt(&intent)?
            .ok_or(ProviderError::Conflict)?;
        let attestation = read(&journal.path(&intent, "attestation"))?
            .map(|bytes| {
                serde_json::from_slice::<Box<crate::RoleAttestation>>(&bytes)
                    .map_err(|_| ProviderError::Conflict)
            })
            .transpose()?;
        if let Some(record) = &attestation {
            record.verify(&intent, &receipt)?;
        }
        Ok(Self {
            intent,
            receipt,
            attestation,
        })
    }
}

#[cfg(target_os = "linux")]
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct InvoiceDispatch {
    request: crate::RoleRequest,
    granted: bool,
}

#[cfg(target_os = "linux")]
impl Journal {
    fn invoice_state(&self, intent: &TurnIntent) -> Result<Option<InvoiceDispatch>, ProviderError> {
        let Some(bytes) = read(&self.path(intent, "invoice"))? else {
            return Ok(None);
        };
        let state: InvoiceDispatch =
            serde_json::from_slice(&bytes).map_err(|_| ProviderError::Conflict)?;
        state.request.validate()?;
        if state.request.intent() != intent || crate::bridge::file_grants(intent.role())?.is_some()
        {
            return Err(ProviderError::Scope);
        }
        Ok(Some(state))
    }

    pub(crate) fn granted(
        &self,
        intent: &TurnIntent,
    ) -> Result<Option<crate::RoleRequest>, ProviderError> {
        let state = self.invoice_state(intent)?;
        match state {
            Some(record) if record.granted => {
                self.verify_dispatch(intent)?;
                Ok(Some(record.request))
            }
            _ => Ok(None),
        }
    }

    // Only an explicit unconsumed grant can reopen an existing intent.
    pub(crate) fn prepare_invoice(
        &self,
        request: &crate::RoleRequest,
    ) -> Result<(), ProviderError> {
        let _owner = self.lock()?;
        request.validate()?;
        let intent = request.intent();
        let prior = self.invoice_state(intent)?;
        if crate::bridge::file_grants(intent.role())?.is_some()
            || self.cancelled(intent)?
            || prior
                .as_ref()
                .is_some_and(|s| s.granted || !s.request.same_reservation(request))
            || (prior.is_none() && self.intent(intent)?)
            || read(&self.path(intent, "receipt"))?.is_some()
        {
            return Err(ProviderError::Conflict);
        }
        let pending = InvoiceDispatch {
            request: request.clone(),
            granted: false,
        };
        if !publish(&self.path(intent, "invoice"), &pending, prior.is_some())? {
            return Err(ProviderError::Conflict);
        }
        self.ensure_file(
            &self.path(intent, "preflight"),
            &Preflight {
                intent: intent.clone(),
                branch: intent.branch(),
            },
        )?;
        self.ensure_file(&self.path(intent, "intent"), intent)
    }

    pub(crate) fn grant_invoice(&self, request: crate::RoleRequest) -> Result<(), ProviderError> {
        let _owner = self.lock()?;
        let intent = request.intent();
        self.verify_dispatch(intent)?;
        let prior = self.invoice_state(intent)?.ok_or(ProviderError::Conflict)?;
        if prior.granted || prior.request != request {
            return Err(ProviderError::Conflict);
        }
        request.lease().check()?;
        publish(
            &self.path(intent, "invoice"),
            &InvoiceDispatch {
                request,
                granted: true,
            },
            true,
        )?;
        Ok(())
    }
}

impl Journal {
    pub(crate) fn open(root: &Path) -> Result<Self, ProviderError> {
        check_directory(root)?;
        let directory = root.join("t3-receipts");
        create_private_directory(&directory)?;
        Ok(Self {
            directory,
            intervals: root.join("intervals"),
        })
    }

    fn path(&self, intent: &TurnIntent, suffix: &str) -> PathBuf {
        self.directory.join(format!("{}.{suffix}", intent.key()))
    }

    pub(crate) fn m2_intent(&self, input: &M2Input) -> Result<bool, ProviderError> {
        check_directory(&self.directory)?;
        self.equal_file(&self.directory.join("m2.intent"), input)
    }

    pub(crate) fn claim_m2(&self, input: &M2Input) -> Result<bool, ProviderError> {
        let _lock = self.lock()?;
        if self.m2_intent(input)? {
            return Ok(false);
        }
        publish(&self.directory.join("m2.intent"), input, false)
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn reserve_m2_project(&self) -> Result<bool, ProviderError> {
        check_directory(&self.intervals)?;
        publish(&self.intervals.join("m2.project"), &1u8, false)
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn send_m2(&self, input: &M2Input) -> Result<(), ProviderError> {
        check_directory(&self.intervals)?;
        if !self.m2_intent(input)? || !publish(&self.intervals.join("m2.sent"), input, false)? {
            return Err(ProviderError::Conflict);
        }
        Ok(())
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn verify_m2(&self, input: &M2Input) -> Result<(), ProviderError> {
        check_directory(&self.intervals)?;
        if !self.m2_intent(input)? || !self.equal_file(&self.intervals.join("m2.sent"), input)? {
            return Err(ProviderError::Conflict);
        }
        Ok(())
    }

    pub(crate) fn intent(&self, expected: &TurnIntent) -> Result<bool, ProviderError> {
        self.equal_file(&self.path(expected, "intent"), expected)
    }

    pub(crate) fn cancelled(&self, intent: &TurnIntent) -> Result<bool, ProviderError> {
        self.equal_file(
            &self.cancel_path(intent),
            &Cancellation { run: intent.run() },
        )
    }

    fn cancel_path(&self, intent: &TurnIntent) -> PathBuf {
        self.directory.join(format!("{}.cancel", intent.run()))
    }

    pub(crate) fn cancel(&self, intent: &TurnIntent) -> Result<(), ProviderError> {
        self.ensure_file(
            &self.cancel_path(intent),
            &Cancellation { run: intent.run() },
        )
    }

    pub(crate) fn qualify_request(
        &self,
        intent: &TurnIntent,
        message: &str,
    ) -> Result<bool, ProviderError> {
        check_directory(&self.directory)?;
        const HEX: &[u8] = b"0123456789abcdef";
        let digest = Sha256::digest(message.as_bytes())
            .into_iter()
            .flat_map(|byte| {
                [
                    char::from(HEX[usize::from(byte >> 4)]),
                    char::from(HEX[usize::from(byte & 15)]),
                ]
            })
            .collect();
        let path = self.path(intent, "request");
        let request = Request { sha256: digest };
        let bound = self.intent(intent)?;
        if bound {
            // Records made by the legacy runtime did not include a message hash.
            // Those records can be observed, but can never permit new dispatch.
            self.equal_file(&path, &request)?;
            return Ok(false);
        }
        if read(&self.path(intent, "receipt"))?.is_some() || self.cancelled(intent)? {
            return Err(ProviderError::Conflict);
        }
        self.ensure_file(
            &self.path(intent, "preflight"),
            &Preflight {
                intent: intent.clone(),
                branch: intent.branch(),
            },
        )?;
        self.ensure_file(&path, &request)?;
        Ok(true)
    }

    pub(crate) fn claim(&self, intent: &TurnIntent, message: &str) -> Result<bool, ProviderError> {
        let lock = self.lock()?;
        if self.cancelled(intent)? {
            return Err(ProviderError::Cancelled);
        }
        if !self.qualify_request(intent, message)? {
            return Ok(false);
        }
        let created = publish(&self.path(intent, "intent"), intent, false)?;
        drop(lock);
        Ok(created)
    }

    pub(crate) fn read_receipt(
        &self,
        intent: &TurnIntent,
    ) -> Result<Option<TurnReceipt>, ProviderError> {
        check_directory(&self.directory)?;
        let Some(bytes) = read(&self.path(intent, "receipt"))? else {
            return Ok(None);
        };
        if !self.intent(intent)? {
            return Err(ProviderError::Conflict);
        }
        let receipt: TurnReceipt = match serde_json::from_slice(&bytes) {
            Ok(receipt) => receipt,
            Err(error) if error.is_eof() => return Ok(None),
            Err(_) => return Err(ProviderError::Conflict),
        };
        receipt.validate(intent)?;
        Ok(Some(receipt))
    }

    // Snapshot the exact response and the output digests before making the
    // standalone receipt visible. This record never grants another send.
    fn stage_role(
        &self,
        intent: &TurnIntent,
        receipt: &TurnReceipt,
        restoring: bool,
    ) -> Result<(), ProviderError> {
        let Some(bytes) = read(&self.path(intent, "contract"))? else {
            return Ok(());
        };
        let request: crate::RoleRequest =
            serde_json::from_slice(&bytes).map_err(|_| ProviderError::Conflict)?;
        if request.intent() != intent {
            return Err(ProviderError::Conflict);
        }
        let root = self.directory.parent().ok_or(ProviderError::Scope)?;
        let outputs = root.join("role-output");
        let mut edits = Vec::new();
        for grant in crate::bridge::file_grants(intent.role())?
            .ok_or(ProviderError::Scope)?
            .into_iter()
            .filter(|g| g.writable)
        {
            check_directory(&outputs)?;
            let path = outputs.join(grant.name);
            let meta = fs::symlink_metadata(&path).map_err(|_| ProviderError::Storage)?;
            if !meta.is_file() || meta.len() > 65536 {
                return Err(ProviderError::Scope);
            }
            let file = File::open(&path).map_err(|_| ProviderError::Storage)?;
            file.sync_all().map_err(|_| ProviderError::Storage)?;
            let mut text = String::new();
            file.take(65537)
                .read_to_string(&mut text)
                .map_err(|_| ProviderError::Storage)?;
            if text.len() > 65536 {
                return Err(ProviderError::Scope);
            }
            edits.push(text);
        }
        if !edits.is_empty() {
            File::open(outputs)
                .and_then(|f| f.sync_all())
                .map_err(|_| ProviderError::Storage)?;
        }
        let proof = crate::RoleProof {
            intent: intent.clone(),
            receipt: receipt.clone(),
            attestation: Some(request.attest(receipt, &edits)?),
        };
        let bytes = serde_json::to_vec(&proof).map_err(|_| ProviderError::Protocol)?;
        let digest = Request {
            sha256: forgecrade_domain::Digest::from_bytes(Sha256::digest(bytes).into()).to_string(),
        };
        let path = self.path(intent, "result-digest");
        if restoring {
            if !self.equal_file(&path, &digest)? {
                return Err(ProviderError::Conflict);
            }
        } else {
            self.ensure_file(&path, &digest)?;
        }
        self.ensure_file(&self.path(intent, "answer"), &proof)
    }

    pub(crate) fn record_receipt(
        &self,
        intent: &TurnIntent,
        receipt: &TurnReceipt,
    ) -> Result<(), ProviderError> {
        self.store_receipt(intent, receipt, false)
    }

    pub(crate) fn store_receipt(
        &self,
        intent: &TurnIntent,
        receipt: &TurnReceipt,
        restoring: bool,
    ) -> Result<(), ProviderError> {
        receipt.validate(intent)?;
        let _lock = self.lock()?;
        if !self.intent(intent)? {
            return Err(ProviderError::Conflict);
        }
        if matches!(
            intent.role(),
            "minutes" | "inspect" | "module" | "examples" | "audit"
        ) {
            self.stage_role(intent, receipt, restoring)?;
        }
        let path = self.path(intent, "receipt");
        match read(&path)? {
            None if publish(&path, receipt, false)? => Ok(()),
            None => Err(ProviderError::Conflict),
            Some(bytes) => {
                match serde_json::from_slice::<TurnReceipt>(&bytes) {
                    Ok(found) if &found == receipt => Ok(()),
                    Err(error)
                        if error.is_eof()
                            && serde_json::to_vec(receipt)
                                .map_err(|_| ProviderError::Protocol)?
                                .starts_with(&bytes) =>
                    {
                        // Only legacy partial writes with the exact prefix can
                        // be replaced, after independently verifying T3 and Git.
                        publish(&path, receipt, true)?;
                        Ok(())
                    }
                    _ => Err(ProviderError::Conflict),
                }
            }
        }
    }

    pub(crate) fn record_interval(
        &self,
        name: &str,
        interval: &TurnInterval,
    ) -> Result<(), ProviderError> {
        check_directory(&self.intervals)?;
        self.ensure_file(&self.intervals.join(format!("{name}.json")), interval)
    }

    pub(crate) fn interval(&self, name: &str) -> Result<TurnInterval, ProviderError> {
        check_directory(&self.intervals)?;
        let bytes =
            read(&self.intervals.join(format!("{name}.json")))?.ok_or(ProviderError::Conflict)?;
        serde_json::from_slice(&bytes).map_err(|_| ProviderError::Conflict)
    }

    pub(crate) fn verify_preflight(&self, intent: &TurnIntent) -> Result<(), ProviderError> {
        check_directory(&self.directory)?;
        let expected = Preflight {
            intent: intent.clone(),
            branch: intent.branch(),
        };
        if !self.intent(intent)? || !self.equal_file(&self.path(intent, "preflight"), &expected)? {
            return Err(ProviderError::Conflict);
        }
        Ok(())
    }

    pub(crate) fn compare_receipt(
        &self,
        intent: &TurnIntent,
        receipt: &TurnReceipt,
    ) -> Result<(), ProviderError> {
        self.equal_file(&self.path(intent, "receipt"), receipt)?;
        Ok(())
    }

    pub(crate) fn verify_dispatch(&self, intent: &TurnIntent) -> Result<(), ProviderError> {
        self.verify_preflight(intent)?;
        if self.cancelled(intent)? {
            return Err(ProviderError::Cancelled);
        }
        Ok(())
    }

    fn equal_file<T: DeserializeOwned + PartialEq>(
        &self,
        path: &Path,
        expected: &T,
    ) -> Result<bool, ProviderError> {
        let Some(bytes) = read(path)? else {
            return Ok(false);
        };
        let stored: T = serde_json::from_slice(&bytes).map_err(|_| ProviderError::Conflict)?;
        if &stored == expected {
            Ok(true)
        } else {
            Err(ProviderError::Conflict)
        }
    }

    fn ensure_file<T: Serialize + DeserializeOwned + PartialEq>(
        &self,
        path: &Path,
        value: &T,
    ) -> Result<(), ProviderError> {
        if self.equal_file(path, value)?
            || publish(path, value, false)?
            || self.equal_file(path, value)?
        {
            Ok(())
        } else {
            Err(ProviderError::Conflict)
        }
    }

    fn lock(&self) -> Result<FileLease, ProviderError> {
        check_directory(&self.directory)?;
        let path = self.directory.join(".turns.lock");
        let mut options = OpenOptions::new();
        options.create_new(true).write(true).read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = match options.open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                checked_metadata(&path)?.ok_or(ProviderError::Conflict)?;
                OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(&path)
                    .map_err(|_| ProviderError::Storage)?
            }
            Err(_) => return Err(ProviderError::Storage),
        };
        // Independent jobs can finish or claim concurrently. Wait only
        // for the short journal section, never repeat a provider command.
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(250);
        loop {
            let handle = file.try_clone().map_err(|_| ProviderError::Storage)?;
            match FileLease::acquire(handle) {
                Ok(guard) => return Ok(guard),
                Err(std::fs::TryLockError::WouldBlock) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
                Err(std::fs::TryLockError::WouldBlock) => return Err(ProviderError::Conflict),
                Err(std::fs::TryLockError::Error(_)) => return Err(ProviderError::Storage),
            }
        }
    }
}

fn publish<T: Serialize>(path: &Path, value: &T, replace: bool) -> Result<bool, ProviderError> {
    let parent = path.parent().ok_or(ProviderError::Scope)?;
    let bytes = serde_json::to_vec(value).map_err(|_| ProviderError::Protocol)?;
    if bytes.len() > FILE_LIMIT {
        return Err(ProviderError::Protocol);
    }
    let mut temporary =
        tempfile::NamedTempFile::new_in(parent).map_err(|_| ProviderError::Storage)?;
    temporary
        .write_all(&bytes)
        .map_err(|_| ProviderError::Storage)?;
    temporary
        .as_file()
        .sync_all()
        .map_err(|_| ProviderError::Storage)?;
    let target = if replace {
        temporary.persist(path)
    } else {
        temporary.persist_noclobber(path)
    };
    match target {
        Ok(_) => {
            #[cfg(unix)]
            File::open(parent)
                .and_then(|directory| directory.sync_all())
                .map_err(|_| ProviderError::Storage)?;
            Ok(true)
        }
        Err(error) if !replace && error.error.kind() == std::io::ErrorKind::AlreadyExists => {
            Ok(false)
        }
        Err(_) => Err(ProviderError::Storage),
    }
}

pub(crate) fn create_private_directory(path: &Path) -> Result<(), ProviderError> {
    match forgecrade_platform::private_directory().create(path) {
        Ok(()) => {
            #[cfg(unix)]
            File::open(path.parent().ok_or(ProviderError::Scope)?)
                .and_then(|directory| directory.sync_all())
                .map_err(|_| ProviderError::Storage)?;
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => (),
        Err(_) => return Err(ProviderError::Storage),
    }
    check_directory(path)
}

pub(crate) fn check_directory(path: &Path) -> Result<(), ProviderError> {
    if !path.is_absolute()
        || !path.is_dir()
        || fs::canonicalize(path)
            .map_err(|_| ProviderError::Scope)?
            .as_os_str()
            != path.as_os_str()
    {
        return Err(ProviderError::Scope);
    }
    Ok(())
}

fn checked_metadata(path: &Path) -> Result<Option<fs::Metadata>, ProviderError> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(ProviderError::Storage),
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() != 1 {
            return Err(ProviderError::Conflict);
        }
    }
    if !meta.is_file() || meta.len() > FILE_LIMIT as u64 {
        return Err(ProviderError::Conflict);
    }
    Ok(Some(meta))
}

fn read(path: &Path) -> Result<Option<Vec<u8>>, ProviderError> {
    if checked_metadata(path)?.is_none() {
        return Ok(None);
    }
    let file = File::open(path).map_err(|_| ProviderError::Storage)?;
    let mut bytes = Vec::new();
    file.take(FILE_LIMIT as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| ProviderError::Storage)?;
    if bytes.len() > FILE_LIMIT {
        return Err(ProviderError::Conflict);
    }
    Ok(Some(bytes))
}

#[cfg(all(test, target_os = "linux", target_arch = "x86_64"))]
#[tokio::test]
async fn coordinator_exit_does_not_certify_cessation() -> Result<(), Box<dyn std::error::Error>> {
    use crate::{DispatchLease, DispatchVersion, RoleProof, RoleRequest};
    let id = Uuid::from_u128(42);
    let sha = "a".repeat(40);
    let intent = TurnIntent::new(&format!("{id}-minutes"), &sha, DispatchVersion::Scoped)?;
    let request = RoleRequest::minutes(
        intent.clone(),
        DispatchLease::new(1, 1_900_000_000_000)?,
        Uuid::from_u128(123),
        sha.parse()?,
    )?;
    if let Some(dir) = std::env::var_os("FORGECRADE_TEST_EPOCH_CHILD") {
        let root = PathBuf::from(dir);
        let _lock = crate::offline::runtime_lock(&root.join("t3-runtime/forgecrade.lock"))?;
        let _live = SessionEpoch::arm(&root, intent, Some(Box::new(request))).await?;
        std::process::exit(42);
    }
    let dir = tempfile::tempdir()?;
    fs::create_dir(dir.path().join("t3-runtime"))?;
    let status = std::process::Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            "journal::coordinator_exit_does_not_certify_cessation",
        ])
        .env("FORGECRADE_TEST_EPOCH_CHILD", dir.path())
        .status()?;
    assert_eq!(status.code(), Some(42));
    let _fence = crate::OfflineT3Session::fence_idle(dir.path(), false)?;
    assert!(RoleProof::stopped_minutes(dir.path(), id).is_err());
    assert!(
        SessionEpoch::arm(dir.path(), intent.clone(), None)
            .await
            .is_err()
    );
    let normal = tempfile::tempdir()?;
    let epoch = SessionEpoch::arm(
        normal.path(),
        intent.clone(),
        Some(Box::new(request.clone())),
    )
    .await?;
    epoch.reaped().await?;
    assert_eq!(RoleProof::stopped_minutes(normal.path(), id)?, request);
    let original = fs::read(normal.path().join("t3-receipts/epoch-v1"))?;
    let observing = SessionEpoch::arm(normal.path(), intent, None).await?;
    assert!(RoleProof::stopped_minutes(normal.path(), id).is_err());
    observing.reaped().await?;
    assert_eq!(
        original,
        fs::read(normal.path().join("t3-receipts/epoch-v1"))?
    );
    assert_eq!(RoleProof::stopped_minutes(normal.path(), id)?, request);
    assert!(RoleProof::stopped_minutes(normal.path(), Uuid::new_v4()).is_err());
    Ok(())
}
