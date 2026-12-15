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
    // A private role can be durable before its workflow checkpoint. An
    // operational directory is never a substitute for inert archive records.
    for entry in std::fs::read_dir(&path)? {
        if entry?
            .file_name()
            .as_encoded_bytes()
            .starts_with(b"pending-")
        {
            return Err(ArchiveError::Invalid("unconsolidated Minutes role"));
        }
    }
    let Some(journal) =
        available_json::<NativeJournal>(&path.join("rust-journal-v1.json"), 65_536)?
    else {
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
    Ok(Some(NativeMinutes {
        journal,
        publication,
    }))
}

impl NativeMinutes {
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
