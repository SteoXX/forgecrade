use std::path::{Path, PathBuf};

use forgecrade_domain::{APPROVAL_LIFETIME_MS, Choice, PlanTurn, RepairReason, RunId, Sha};
use forgecrade_git::{RefEvidence, Repository, archive_attribution};
use serde::{Deserialize, Serialize};

use crate::history::{Evidence, History, verdict};
use crate::{ArchiveError, Result, available_json, present};

const MINUTES_REF: &str = "refs/forgecrade/private/minutes";
const MAX: u64 = 131_072;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Minutes {
    project: Identity,
    #[serde(skip_serializing_if = "Option::is_none")]
    start: Option<Start>,
    #[serde(skip_serializing_if = "Option::is_none")]
    gate: Option<Gate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    evidence: Option<Implementation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    review: Option<Review>,
    #[serde(skip_serializing_if = "Option::is_none")]
    decision: Option<Decision>,
    #[serde(skip_serializing_if = "Option::is_none")]
    publication: Option<Publication>,
    #[serde(skip_serializing_if = "Option::is_none")]
    failed: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Identity {
    run: RunId,
    base: Sha,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Registry {
    run: RunId,
    base: Sha,
    repo: PathBuf,
    inode: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Start {
    run: RunId,
    base: Sha,
    action: StartAction,
    request: String,
    criterion: String,
    command: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum StartAction {
    Start,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Gate {
    run: RunId,
    base: Sha,
    candidate: Sha,
    expires_at: u64,
    destination: Destination,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
enum Destination {
    #[serde(rename = "refs/forgecrade/private/minutes")]
    Minutes,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Implementation {
    candidate: Sha,
    diff: String,
    exit: i32,
    output: String,
    implementation: PlanTurn,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Review {
    turn: PlanTurn,
    pass: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<RepairReason>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Decision {
    run: RunId,
    base: Sha,
    candidate: Sha,
    expires_at: u64,
    destination: Destination,
    action: Choice,
    at: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Publication {
    #[serde(rename = "ref")]
    reference: Destination,
    candidate: Sha,
    attribution: String,
}

pub(crate) fn read_minutes(root: &Path) -> Result<Option<Minutes>> {
    let path = root.join("minutes");
    if !present(&path)? {
        return Ok(None);
    }
    crate::canonical(&path)?;
    let Some(registry) = available_json::<Registry>(&path.join("registry.json"), MAX)? else {
        return if present(&path.join("repo"))? {
            Err(ArchiveError::Invalid(
                "Minutes repository lacks registration",
            ))
        } else {
            Ok(None)
        };
    };
    let repo = crate::canonical(&path.join("repo"))?;
    if registry.repo != repo || !matches_inode(&repo, &registry.inode)? {
        return Err(ArchiveError::Invalid(
            "Minutes registration is no longer accurate",
        ));
    }
    let mut minutes = Minutes {
        project: Identity {
            run: registry.run,
            base: registry.base,
        },
        start: available_json(&path.join("start.json"), MAX)?,
        gate: available_json(&path.join("gate.json"), MAX)?,
        evidence: available_json(&path.join("evidence.json"), MAX)?,
        review: available_json(&path.join("review.json"), MAX)?,
        decision: available_json(&path.join("decision.json"), MAX)?,
        publication: None,
        failed: available_json(&path.join("failed.json"), MAX)?,
    };
    if let Some(decision) = &minutes.decision
        && decision.action == Choice::Approve
        && minutes.valid_decision(decision)
    {
        let repository = Repository::inspect(&repo)?;
        let attribution = format!("Minutes {}", minutes.project.run);
        if archive_attribution(
            &repository,
            MINUTES_REF,
            decision.candidate.as_str(),
            &attribution,
        )? {
            minutes.publication = Some(Publication {
                reference: Destination::Minutes,
                candidate: decision.candidate,
                attribution,
            });
        }
    }
    Ok(Some(minutes))
}

impl Minutes {
    fn valid_decision(&self, decision: &Decision) -> bool {
        let (Some(gate), Some(evidence), Some(review)) = (&self.gate, &self.evidence, &self.review)
        else {
            return false;
        };
        self.failed != Some(true)
            && review.pass
            && review.reason.is_none()
            && gate.run == self.project.run
            && gate.base == self.project.base
            && decision.run == gate.run
            && decision.base == gate.base
            && decision.candidate == gate.candidate
            && decision.destination == gate.destination
            && decision.expires_at == gate.expires_at
            && evidence.implementation.input_sha == self.project.base
            && evidence.exit == 0
            && evidence.candidate == gate.candidate
            && review.turn.input_sha == gate.candidate
            && review.turn.thread_id != evidence.implementation.thread_id
            && Some(gate.expires_at) == review.turn.completed_at.checked_add(APPROVAL_LIFETIME_MS)
            && decision.at >= review.turn.completed_at
            && decision.at < gate.expires_at
    }

    pub(crate) fn history(self, turns: &mut Evidence<'_>) -> Result<(History, usize)> {
        let mut history = History::new("minutes".into(), self.project.base.to_string())?;
        history.reference(
            "refs/heads/main".into(),
            self.project.base,
            RefEvidence::Descendant,
        );
        let run = self.project.run;
        if self.failed == Some(false) || self.start.as_ref().is_some_and(|start| {
            start.run != run || start.base != self.project.base
                || start.request != "Implementa formatMinutes(minutes) in format.mjs e aggiungi test in format.test.mjs."
                || start.criterion != "Per minuti interi da 0 a 5999 restituisci HH:MM con due cifre per campo. Verifica 0, 65 e 5999."
                || start.command != "node --test format.test.mjs"
        }) {
            return Err(ArchiveError::Invalid("Minutes request scope"));
        }
        if let Some(evidence) = &self.evidence {
            if self.start.is_none()
                || evidence.implementation.input_sha != self.project.base
                || evidence.diff.encode_utf16().count() > 16_384
                || evidence.output.encode_utf16().count() > 256
            {
                return Err(ArchiveError::Invalid("Minutes implementation evidence"));
            }
            history.tip(evidence.candidate);
            turns.turn(
                &mut history,
                &format!("{run}-minutes"),
                &evidence.implementation,
                Some(2),
                |output| output == "DONE",
            )?;
        }
        if let Some(review) = &self.review {
            let key = format!("{run}-inspect");
            if review.pass || turns.veto_available(&history, &key) {
                let evidence = self.evidence.as_ref().ok_or(ArchiveError::Invalid(
                    "Minutes review lacks implementation evidence",
                ))?;
                if evidence.candidate != review.turn.input_sha
                    || review.turn.thread_id == evidence.implementation.thread_id
                    || evidence.exit != 0
                    || (review.pass && review.reason.is_some())
                {
                    return Err(ArchiveError::Invalid("Minutes review scope"));
                }
                turns.turn(&mut history, &key, &review.turn, Some(2), |output| {
                    verdict(output, evidence.candidate) == Some((review.pass, review.reason))
                })?;
                if !review.pass {
                    return Ok((
                        history,
                        usize::from(self.gate.is_some() || self.decision.is_some()),
                    ));
                }
            } else {
                return Ok((history, 1));
            }
        }
        if let Some(decision) = &self.decision {
            if !self.valid_decision(decision) {
                return Ok((history, 1));
            }
            if decision.action == Choice::Approve {
                if self.publication.as_ref().is_some_and(|proof| {
                    proof.candidate == decision.candidate
                        && proof.attribution == format!("Minutes {run}")
                }) {
                    history.reference(MINUTES_REF.into(), decision.candidate, RefEvidence::Exact);
                } else {
                    return Ok((history, 1));
                }
            }
        } else {
            if let Some(gate) = &self.gate
                && (gate.run != run
                    || gate.base != self.project.base
                    || gate.expires_at == 0
                    || !self.review.as_ref().is_some_and(|review| review.pass)
                    || self
                        .evidence
                        .as_ref()
                        .is_none_or(|evidence| evidence.candidate != gate.candidate))
            {
                return Err(ArchiveError::Invalid("Minutes approval scope"));
            }
            if self.start.is_some() && self.failed.is_none() {
                return Ok((history, 1));
            }
        }
        Ok((history, 0))
    }
}

#[cfg(unix)]
fn matches_inode(path: &Path, expected: &str) -> Result<bool> {
    use std::os::unix::fs::MetadataExt;
    Ok(std::fs::symlink_metadata(path)?.ino().to_string() == expected)
}

#[cfg(not(unix))]
fn matches_inode(_path: &Path, _expected: &str) -> Result<bool> {
    // The legacy Unix-only source can be restored using an existing archive.
    Ok(false)
}

/// Snapshot of the native Minutes ledger and its independently attributed publication.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NativeMinutes {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    partial: Option<Box<PartialMinutes>>,
    journal: NativeJournal,
    #[serde(skip_serializing_if = "Option::is_none")]
    publication: Option<Publication>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct NativeJournal {
    version: u8,
    project: Identity,
    identity: forgecrade_domain::Digest,
    index_hash: forgecrade_domain::Digest,
    events: Vec<NativeEvent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    checkpoint: Option<Box<forgecrade_minutes::MinutesCheckpoint>>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum NativeEvent {
    Started {
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        offline: bool,
        at: u64,
        implementer: uuid::Uuid,
        reviewer: uuid::Uuid,
    },
    Evaluated {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        roles: Option<Box<forgecrade_t3::MinutesProof>>,
        at: u64,
        evidence: NativeEvidence,
        passed: bool,
    },
    Decided {
        at: u64,
        gate: NativeGate,
        choice: Choice,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct NativeGate {
    project: Identity,
    candidate: Sha,
    expires_at: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct NativeEvidence {
    candidate: Sha,
    diff: String,
    exit: i16,
    output: String,
}

struct NativePhase {
    candidate: Option<Sha>,
    approved: bool,
    unresolved: bool,
}

impl NativeJournal {
    fn verify(&self) -> Result<NativePhase> {
        let run = self
            .project
            .run
            .as_str()
            .parse::<uuid::Uuid>()
            .map_err(|_| ArchiveError::Invalid("native Minutes identity"))?;
        if self.version != 1 || run.is_nil() {
            return Err(ArchiveError::Invalid("native Minutes version or run"));
        }
        let [
            NativeEvent::Started {
                offline,
                at,
                implementer,
                reviewer,
            },
            rest @ ..,
        ] = self.events.as_slice()
        else {
            return if self.events.is_empty() && self.checkpoint.is_none() {
                Ok(NativePhase {
                    candidate: None,
                    approved: false,
                    unresolved: false,
                })
            } else {
                Err(ArchiveError::Invalid("native Minutes start"))
            };
        };
        if *at == 0 || implementer.is_nil() || reviewer.is_nil() || implementer == reviewer {
            return Err(ArchiveError::Invalid("native Minutes reservation"));
        }
        if let Some(checkpoint) = &self.checkpoint {
            if !offline || !rest.is_empty() {
                return Err(ArchiveError::Invalid("native Minutes stage"));
            }
            let candidate = checkpoint
                .verify(
                    forgecrade_minutes::MinutesProject {
                        run,
                        base: self.project.base,
                    },
                    *implementer,
                    *reviewer,
                    *at,
                )
                .map_err(|_| ArchiveError::Invalid("native Minutes stage"))?;
            return Ok(NativePhase {
                candidate,
                approved: false,
                unresolved: true,
            });
        }
        let [
            NativeEvent::Evaluated {
                roles,
                at: evaluated_at,
                evidence,
                passed,
            },
            completion @ ..,
        ] = rest
        else {
            return if rest.is_empty() {
                Ok(NativePhase {
                    candidate: None,
                    approved: false,
                    unresolved: true,
                })
            } else {
                Err(ArchiveError::Invalid("native Minutes evaluation"))
            };
        };
        let valid_output = evidence.output.is_empty()
            || evidence.output.split(" · ").all(|row| {
                ["# tests ", "# pass ", "# fail "].into_iter().any(|key| {
                    row.strip_prefix(key).is_some_and(|number| {
                        (1..=4).contains(&number.len())
                            && number.bytes().all(|b| b.is_ascii_digit())
                    })
                })
            });
        if *offline != roles.is_some() {
            return Err(ArchiveError::Invalid("native Minutes roles"));
        }
        if let Some(roles) = roles {
            if let Some(proof) = &roles.author.attestation
                && !proof.request().matches_minutes(run, self.project.base, *at)
            {
                return Err(ArchiveError::Invalid("Minutes run mismatch"));
            }
            let approved = roles
                .approved(
                    *implementer,
                    *reviewer,
                    self.project.base.as_str(),
                    evidence.candidate.as_str(),
                    *at,
                    *evaluated_at,
                )
                .map_err(|_| ArchiveError::Invalid("native Minutes roles"))?;
            if *passed && !approved {
                return Err(ArchiveError::Invalid("native Minutes roles"));
            }
        }
        if evaluated_at < at
            || evidence.candidate == self.project.base
            || evidence.diff.is_empty()
            || evidence.diff.len() > 16_384
            || !evidence
                .diff
                .bytes()
                .all(|b| b.is_ascii_graphic() || matches!(b, b' ' | b'\n' | b'\t'))
            || evidence.diff.contains("Binary files")
            || !(-1..=255).contains(&evidence.exit)
            || evidence.output.len() > 256
            || !valid_output
            || (*passed && evidence.exit != 0)
        {
            return Err(ArchiveError::Invalid("native Minutes review evidence"));
        }

        let candidate = Some(evidence.candidate);
        let gate = if *passed {
            Some(NativeGate {
                project: self.project,
                candidate: evidence.candidate,
                expires_at: evaluated_at
                    .checked_add(APPROVAL_LIFETIME_MS)
                    .ok_or(ArchiveError::Invalid("native Minutes expiry"))?,
            })
        } else {
            None
        };
        match completion {
            [] => Ok(NativePhase {
                candidate,
                approved: false,
                unresolved: *passed,
            }),
            [
                NativeEvent::Decided {
                    at,
                    gate: selected,
                    choice,
                },
            ] if Some(*selected) == gate && at >= evaluated_at && *at < selected.expires_at => {
                let approved = *choice == Choice::Approve;
                Ok(NativePhase {
                    candidate,
                    approved,
                    unresolved: approved,
                })
            }
            _ => Err(ArchiveError::Invalid("native Minutes decision scope")),
        }
    }
}

pub(crate) fn read_native(root: &Path) -> Result<Option<NativeMinutes>> {
    let path = root.join("minutes");
    if !present(&path)? {
        return Ok(None);
    }
    let path = crate::canonical(&path)?;
    let mut pending = Vec::new();
    for entry in std::fs::read_dir(&path)? {
        let name = entry?.file_name();
        if name.as_encoded_bytes().starts_with(b"pending-") {
            pending.push(name);
        }
    }
    let Some(journal) =
        available_json::<NativeJournal>(&path.join("rust-journal-v1.json"), 65_536)?
    else {
        if !pending.is_empty() {
            return Err(ArchiveError::Invalid("unconsolidated Minutes role"));
        }
        return Ok(None);
    };
    if present(&path.join("registry.json"))? {
        return Err(ArchiveError::Invalid(
            "Minutes has two authoritative registrations",
        ));
    }
    let phase = journal.verify()?;
    let repo = Repository::inspect(&path.join("repo"))?;
    if repo.identity() != journal.identity.as_str() {
        return Err(ArchiveError::Invalid(
            "native Minutes repository identity changed",
        ));
    }
    let mut publication = None;
    if let Some(candidate) = phase.candidate
        && phase.approved
    {
        let attribution = format!("Minutes {}", journal.project.run);
        if archive_attribution(&repo, MINUTES_REF, candidate.as_str(), &attribution)? {
            publication = Some(Publication {
                reference: Destination::Minutes,
                candidate,
                attribution,
            });
        }
    }
    let partial = PartialMinutes::capture(&journal, &path, &repo, &pending)?;
    Ok(Some(NativeMinutes {
        partial,
        journal,
        publication,
    }))
}

fn bind_revision(
    history: &mut History,
    implementer: uuid::Uuid,
    base: Sha,
    sha: Sha,
    changes: &[forgecrade_domain::Digest],
) -> Result<()> {
    if changes.len() != 2 {
        return Err(ArchiveError::Invalid("Minutes output count"));
    }
    history.reference(
        format!("refs/forgecrade/attempts/{implementer}"),
        sha,
        RefEvidence::Exact,
    );
    history.git.held.push(forgecrade_git::HeldCommit {
        commit: sha.to_string(),
        parent: base.to_string(),
        subject: "Implement minute formatting and tests".into(),
    });
    for (file, digest) in ["format.mjs", "format.test.mjs"].into_iter().zip(changes) {
        history
            .git
            .outputs
            .insert((sha.to_string(), file.into()), digest.to_string());
    }
    Ok(())
}

// Cancellation can leave the private directory or an isolated source clone
// before any dispatch metadata exists. Only that exact preparation is inert.
fn preparation(path: &Path, id: uuid::Uuid) -> Result<bool> {
    let parent = crate::canonical(&path.join(format!("pending-{id}")))?;
    let mut entries = std::fs::read_dir(parent)?;
    let Some(entry) = entries.next().transpose()? else {
        return Ok(true);
    };
    if entries.next().is_some()
        || !entry.file_type()?.is_dir()
        || !entry.file_name().as_encoded_bytes().starts_with(b"role-")
    {
        return Ok(false);
    }
    for child in std::fs::read_dir(entry.path())? {
        let child = child?;
        if !child.file_type()?.is_dir()
            || !(child.file_name() == "repo"
                || (child.file_name() == "t3-receipts"
                    && std::fs::read_dir(child.path())?.next().is_none()))
        {
            return Ok(false);
        }
    }
    Ok(true)
}

impl NativeMinutes {
    pub(crate) fn receipts(&self) -> usize {
        if let Some(record) = &self.partial {
            return 1 + usize::from(record.review.is_some());
        }
        if let Some(stage) = &self.journal.checkpoint {
            return 1 + usize::from(stage.roles().1.is_some());
        }
        usize::from(matches!(
            self.journal.events.get(1),
            Some(NativeEvent::Evaluated { roles: Some(_), .. })
        )) * 2
    }

    pub(crate) fn history(self) -> Result<(History, usize)> {
        let phase = self.journal.verify()?;
        let mut history = History::new("minutes".into(), self.journal.project.base.to_string())?;
        history.reference(
            "refs/heads/main".into(),
            self.journal.project.base,
            RefEvidence::Descendant,
        );
        if let Some(candidate) = phase.candidate {
            history.tip(candidate);
            // Pre-attestation and local records have no provider content digests.
            // Typed records must prove the same revision at every phase.
            if let [
                NativeEvent::Started { implementer, .. },
                NativeEvent::Evaluated {
                    roles: Some(roles), ..
                },
                ..,
            ] = self.journal.events.as_slice()
                && let Some(author) = &roles.author.attestation
            {
                bind_revision(
                    &mut history,
                    *implementer,
                    self.journal.project.base,
                    candidate,
                    author.changes(),
                )?;
            }
        }
        if let Some(partial) = &self.partial {
            partial.verify(&self.journal, &mut history)?;
        }
        let confirmed = if let Some(publication) = &self.publication {
            if !phase.approved
                || Some(publication.candidate) != phase.candidate
                || publication.attribution != format!("Minutes {}", self.journal.project.run)
            {
                return Err(ArchiveError::Invalid(
                    "native Minutes publication attribution",
                ));
            }
            history.reference(
                MINUTES_REF.into(),
                publication.candidate,
                RefEvidence::Exact,
            );
            true
        } else {
            false
        };
        Ok((history, usize::from(phase.unresolved && !confirmed)))
    }
}

// Only evidence goes into records.json. Never include a runtime directory,
// executable, session epoch, lease file or a writable working copy.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct PartialMinutes {
    author: forgecrade_t3::RoleProof,
    edits: [String; 2],
    revision: Option<Sha>,
    review: Option<forgecrade_t3::RoleProof>,
}

impl PartialMinutes {
    fn capture(
        journal: &NativeJournal,
        path: &Path,
        repo: &Repository,
        pending: &[std::ffi::OsString],
    ) -> Result<Option<Box<Self>>> {
        let invalid = ArchiveError::Invalid("unconsolidated Minutes role");
        let [
            NativeEvent::Started {
                implementer,
                reviewer,
                offline: true,
                ..
            },
        ] = journal.events.as_slice()
        else {
            return if pending.is_empty() {
                Ok(None)
            } else {
                Err(invalid)
            };
        };
        let stage = journal.checkpoint.as_deref();
        let reference = format!("refs/forgecrade/attempts/{implementer}");
        let revision = forgecrade_git::read_archive_ref(repo, &reference)?
            .map(|s| {
                s.parse::<Sha>()
                    .map_err(|_| ArchiveError::Invalid("invalid Minutes revision"))
            })
            .transpose()?;
        if pending.is_empty() && stage.is_none() && revision.is_none() {
            return Ok(None);
        }
        let has =
            |id: &uuid::Uuid| pending.contains(&std::ffi::OsString::from(format!("pending-{id}")));
        if pending.len() != usize::from(has(implementer)) + usize::from(has(reviewer)) {
            return Err(invalid);
        }
        if has(implementer) && preparation(path, *implementer)? {
            return if stage.is_none() && revision.is_none() && !has(reviewer) {
                Ok(None)
            } else {
                Err(invalid)
            };
        }
        let role = |id, name, sha| {
            forgecrade_minutes::Minutes::open(path)
                .and_then(|service| service.archived_role(id, name, sha))
                .map_err(|_| ArchiveError::Invalid("unconsolidated Minutes role"))
        };
        let (author, edits) = if has(implementer) {
            let (author, bytes) = role(*implementer, "minutes", journal.project.base)?;
            (
                author,
                bytes
                    .try_into()
                    .map_err(|_| ArchiveError::Invalid("Minutes output count"))?,
            )
        } else {
            let proof = stage
                .ok_or(ArchiveError::Invalid("missing Minutes author"))?
                .roles()
                .0
                .clone();
            (
                proof,
                crate::read_json(&path.join("author-changes-v1.json"), MAX)?,
            )
        };
        let review = if has(reviewer) && preparation(path, *reviewer)? {
            if !stage.is_some_and(|s| s.reviewer_reserved() && s.roles().1.is_none())
                || revision.is_none()
            {
                return Err(invalid);
            }
            None
        } else if has(reviewer) {
            let (review, edits) = role(
                *reviewer,
                "inspect",
                revision.ok_or(ArchiveError::Invalid("missing Minutes candidate"))?,
            )?;
            if !edits.is_empty() {
                return Err(invalid);
            }
            Some(review)
        } else {
            stage.and_then(|s| s.roles().1.cloned())
        };
        Ok(Some(Box::new(Self {
            author,
            edits,
            revision,
            review,
        })))
    }

    fn verify(&self, journal: &NativeJournal, history: &mut History) -> Result<()> {
        let invalid = || ArchiveError::Invalid("partial Minutes scope");
        let [
            NativeEvent::Started {
                implementer,
                reviewer,
                at,
                offline: true,
            },
        ] = journal.events.as_slice()
        else {
            return Err(invalid());
        };
        let run = journal
            .project
            .run
            .as_str()
            .parse()
            .map_err(|_| invalid())?;
        let base = journal.project.base;
        let end = at.saturating_add(300_000);
        self.author
            .verify(*implementer, "minutes", base.as_str(), *at, end)
            .map_err(|_| invalid())?;
        let author = self.author.attestation.as_ref().ok_or_else(invalid)?;
        if !author.request().matches_minutes(run, base, *at)
            || self.edits.iter().any(|e| e.len() > 65536)
            || author.changes()
                != [
                    crate::digest(self.edits[0].as_bytes())?,
                    crate::digest(self.edits[1].as_bytes())?,
                ]
        {
            return Err(invalid());
        }
        let stage = journal.checkpoint.as_deref();
        if let Some(checkpoint) = stage {
            let (saved, review) = checkpoint.roles();
            if saved != &self.author
                || review.is_some() && review != self.review.as_ref()
                || journal
                    .verify()?
                    .candidate
                    .is_some_and(|sha| Some(sha) != self.revision)
            {
                return Err(invalid());
            }
        }
        if let Some(sha) = self.revision {
            if stage.is_none() || sha == base {
                return Err(invalid());
            }
            bind_revision(history, *implementer, base, sha, author.changes())?;
        }
        if let Some(review) = &self.review {
            let sha = self.revision.ok_or_else(invalid)?;
            if !stage.is_some_and(forgecrade_minutes::MinutesCheckpoint::reviewer_reserved)
                || !review
                    .attestation
                    .as_ref()
                    .is_some_and(|a| a.request().matches_minutes(run, base, *at))
            {
                return Err(invalid());
            }
            forgecrade_t3::MinutesProof {
                author: self.author.clone(),
                review: review.clone(),
            }
            .approved(
                *implementer,
                *reviewer,
                base.as_str(),
                sha.as_str(),
                *at,
                review.receipt.turn().completed_at(),
            )
            .map_err(|_| invalid())?;
        }
        Ok(())
    }
}

#[test]
fn minutes_revision_checks_both_files_on_capture_and_restore() -> Result<()> {
    use forgecrade_git::{Edit, IsolatedRepository, capture_archive_pack, restore_archive_pack};
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let repo = IsolatedRepository::create(&root.join("repo"))?;
    let files = ["format.mjs", "format.test.mjs"];
    let base = repo.seed(&[(files[0], b"seed"), (files[1], b"seed")], "Minutes")?;
    let id = uuid::Uuid::new_v4();
    let tree = repo.checkout(id, &base)?;
    let before = crate::digest(b"seed")?;
    let edits = files.map(|path| Edit {
        path,
        before: before.as_str(),
        text: path,
    });
    let result = repo.record(&tree, "Implement minute formatting and tests", &edits)?;
    let mut history = History::new("minutes".into(), base.clone())?;
    bind_revision(
        &mut history,
        id,
        base.parse().unwrap(),
        result.sha.parse().unwrap(),
        &[
            crate::digest(files[0].as_bytes())?,
            crate::digest(files[1].as_bytes())?,
        ],
    )?;
    let pack = capture_archive_pack(repo.repository(), &history.git)?;
    restore_archive_pack(&root.join("correct"), &history.git, &pack)?;
    for file in files {
        let digest = history
            .git
            .outputs
            .get_mut(&(result.sha.clone(), file.into()))
            .unwrap();
        let original = std::mem::replace(digest, before.to_string());
        assert!(capture_archive_pack(repo.repository(), &history.git).is_err());
        assert!(restore_archive_pack(&root.join(file), &history.git, &pack).is_err());
        history
            .git
            .outputs
            .insert((result.sha.clone(), file.into()), original);
    }
    Ok(())
}
