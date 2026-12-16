//! Atomic local journal containing one registration and its ordered events.

use crate::{MinutesError, MinutesEvidence, MinutesGate, MinutesProject};
use forgecrade_domain::{APPROVAL_LIFETIME_MS, Choice};
use forgecrade_platform::FileLease;
use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions, symlink_metadata};
use std::io::{BufReader, ErrorKind, Read, Write};
use std::path::Path;
use tempfile::NamedTempFile;
use uuid::Uuid;

const JOURNAL: &str = "rust-journal-v1.json";
const LOCK: &str = "minutes.lock";
const MAX_BYTES: u64 = 65_536;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Journal {
    pub(crate) version: u8,
    pub(crate) project: MinutesProject,
    pub(crate) identity: String,
    pub(crate) index_hash: String,
    pub(crate) events: Vec<Event>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) checkpoint: Option<Box<MinutesCheckpoint>>,
}

/// Durable stage evidence for a single authorized Minutes run. The two
/// digests are ordered by the fixed module and test path grants.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MinutesCheckpoint {
    pub(crate) run: Uuid,
    pub(crate) author: forgecrade_t3::RoleProof,
    pub(crate) changes: [forgecrade_domain::Digest; 2],
    pub(crate) candidate: Option<forgecrade_domain::Sha>,
    pub(crate) qa: Option<MinutesEvidence>,
    pub(crate) qualified: bool,
    pub(crate) claimed: bool,
    pub(crate) review: Option<forgecrade_t3::RoleProof>,
    pub(crate) at: u64,
}

impl MinutesCheckpoint {
    /// Original roles saved by the workflow, without dispatch capability.
    pub fn roles(&self) -> (&forgecrade_t3::RoleProof, Option<&forgecrade_t3::RoleProof>) {
        (&self.author, self.review.as_ref())
    }

    /// Whether a reviewer was reserved for this exact candidate.
    pub fn reviewer_reserved(&self) -> bool {
        self.claimed
    }

    /// Check a partial history without granting dispatch or publication authority.
    ///
    /// # Errors
    /// Refuses a different run, role, time window or candidate.
    pub fn verify(
        &self,
        project: MinutesProject,
        implementer: Uuid,
        reviewer: Uuid,
        start: u64,
    ) -> Result<Option<forgecrade_domain::Sha>, MinutesError> {
        if self.run != project.run
            || self.at < start
            || self.at >= start.saturating_add(300_000)
            || self.candidate == Some(project.base)
            || (self.qa.is_none() && (self.qualified || self.claimed))
            || self.qa.as_ref().is_some_and(|qa| {
                Some(qa.candidate) != self.candidate
                    || !valid_evidence(qa)
                    || (self.qualified && qa.exit != 0)
            })
        {
            return Err(MinutesError::State);
        }
        self.author
            .verify(
                implementer,
                "minutes",
                project.base.as_str(),
                start,
                self.at,
            )
            .map_err(|_| MinutesError::State)?;
        if let Some(proof) = &self.author.attestation
            && (proof.changes() != self.changes
                || !proof
                    .request()
                    .matches_minutes(self.run, project.base, start))
        {
            return Err(MinutesError::State);
        }
        if let Some(review) = &self.review {
            if !self.claimed {
                return Err(MinutesError::State);
            }
            let candidate = self.candidate.ok_or(MinutesError::State)?;
            let roles = forgecrade_t3::MinutesProof {
                author: self.author.clone(),
                review: review.clone(),
            };
            roles
                .approved(
                    implementer,
                    reviewer,
                    project.base.as_str(),
                    candidate.as_str(),
                    start,
                    self.at,
                )
                .map_err(|_| MinutesError::State)?;
        }
        Ok(self.candidate)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Event {
    Started {
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        offline: bool,
        at: u64,
        implementer: Uuid,
        reviewer: Uuid,
    },
    Evaluated {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        roles: Option<Box<forgecrade_t3::MinutesProof>>,
        at: u64,
        evidence: MinutesEvidence,
        passed: bool,
    },
    Decided {
        at: u64,
        gate: MinutesGate,
        choice: Choice,
    },
}

pub(crate) enum Phase<'a> {
    Registered,
    Started,
    Evaluated(Evaluation<'a>),
}

pub(crate) struct Evaluation<'a> {
    pub(crate) implementer: Uuid,
    pub(crate) reviewer: Uuid,
    pub(crate) evidence: &'a MinutesEvidence,
    pub(crate) gate: Option<MinutesGate>,
    pub(crate) decision: Option<Choice>,
}

impl Journal {
    pub(crate) fn phase(&self) -> Result<Phase<'_>, MinutesError> {
        if self.version != 1
            || self.project.run.is_nil()
            || !digest(&self.identity)
            || !digest(&self.index_hash)
        {
            return Err(MinutesError::State);
        }
        let [
            Event::Started {
                offline,
                at,
                implementer,
                reviewer,
            },
            rest @ ..,
        ] = self.events.as_slice()
        else {
            return if self.events.is_empty() && self.checkpoint.is_none() {
                Ok(Phase::Registered)
            } else {
                Err(MinutesError::State)
            };
        };
        if *at == 0 || implementer.is_nil() || reviewer.is_nil() || implementer == reviewer {
            return Err(MinutesError::State);
        }
        if let Some(checkpoint) = &self.checkpoint {
            if !offline || !rest.is_empty() {
                return Err(MinutesError::State);
            }
            checkpoint.verify(self.project, *implementer, *reviewer, *at)?;
        }
        let [
            Event::Evaluated {
                roles,
                at: evaluated_at,
                evidence,
                passed,
            },
            completion @ ..,
        ] = rest
        else {
            return if rest.is_empty() {
                Ok(Phase::Started)
            } else {
                Err(MinutesError::State)
            };
        };
        if *offline != roles.is_some() {
            return Err(MinutesError::State);
        }
        if let Some(roles) = roles {
            if let Some(proof) = &roles.author.attestation
                && !proof
                    .request()
                    .matches_minutes(self.project.run, self.project.base, *at)
            {
                return Err(MinutesError::State);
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
                .map_err(|_| MinutesError::State)?;
            if *passed && !approved {
                return Err(MinutesError::State);
            }
        }
        if evaluated_at < at
            || evidence.candidate == self.project.base
            || !valid_evidence(evidence)
            || (*passed && evidence.exit != 0)
        {
            return Err(MinutesError::State);
        }
        let gate = if *passed {
            let expires_at = evaluated_at
                .checked_add(APPROVAL_LIFETIME_MS)
                .ok_or(MinutesError::State)?;
            Some(MinutesGate {
                project: self.project,
                candidate: evidence.candidate,
                expires_at,
            })
        } else {
            None
        };
        let decision = match completion {
            [] => None,
            [
                Event::Decided {
                    at,
                    gate: consumed,
                    choice,
                },
            ] if Some(*consumed) == gate && *at >= *evaluated_at && *at < consumed.expires_at => {
                Some(*choice)
            }
            _ => return Err(MinutesError::State),
        };
        Ok(Phase::Evaluated(Evaluation {
            implementer: *implementer,
            reviewer: *reviewer,
            evidence,
            gate,
            decision,
        }))
    }
}

fn digest(hex: &str) -> bool {
    hex.len() == 64
        && hex
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub(crate) fn valid_evidence(evidence: &MinutesEvidence) -> bool {
    !evidence.diff.is_empty()
        && evidence.diff.len() <= 16_384
        && evidence
            .diff
            .bytes()
            .all(|b| b.is_ascii_graphic() || matches!(b, b' ' | b'\n' | b'\t'))
        && !evidence.diff.contains("Binary files")
        && (-1..=255).contains(&evidence.exit)
        && evidence.output.len() <= 256
        && (evidence.output.is_empty()
            || evidence.output.split(" · ").all(|row| {
                ["# tests ", "# pass ", "# fail "].into_iter().any(|key| {
                    row.strip_prefix(key).is_some_and(|number| {
                        !number.is_empty()
                            && number.len() <= 4
                            && number.bytes().all(|b| b.is_ascii_digit())
                    })
                })
            }))
}

pub(crate) fn plain_file(path: &Path, max: u64) -> Result<File, MinutesError> {
    let before = symlink_metadata(path)?;
    if !before.is_file() || before.len() > max {
        return Err(MinutesError::State);
    }
    let file = File::open(path)?;
    let opened = file.metadata()?;
    if !opened.is_file() || opened.len() != before.len() {
        return Err(MinutesError::State);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if before.nlink() != 1
            || opened.nlink() != 1
            || before.dev() != opened.dev()
            || before.ino() != opened.ino()
        {
            return Err(MinutesError::State);
        }
    }
    Ok(file)
}

pub(crate) fn read<T: serde::de::DeserializeOwned>(
    root: &Path,
    name: &str,
) -> Result<Option<T>, MinutesError> {
    let path = root.join(name);
    match symlink_metadata(&path) {
        Ok(_) => {}
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(MinutesError::State),
    }
    let mut bytes = Vec::new();
    BufReader::new(plain_file(&path, MAX_BYTES)?)
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(MinutesError::State);
    }
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|_| MinutesError::State)
}

pub(crate) fn load(root: &Path) -> Result<Option<Journal>, MinutesError> {
    let journal: Option<Journal> = read(root, JOURNAL)?;
    if let Some(record) = &journal {
        record.phase()?;
    }
    Ok(journal)
}

pub(crate) fn still_current(root: &Path, snapshot: &Journal) -> Result<(), MinutesError> {
    if load(root)?.as_ref() != Some(snapshot) {
        return Err(MinutesError::Stale);
    }
    Ok(())
}

pub(crate) fn save(root: &Path, journal: &Journal) -> Result<(), MinutesError> {
    journal.phase()?;
    let mut stage = NamedTempFile::new_in(root)?;
    serde_json::to_writer(&mut stage, journal).map_err(|_| MinutesError::State)?;
    stage.flush()?;
    stage.as_file().sync_all()?;
    stage
        .persist(root.join(JOURNAL))
        .map_err(|_| MinutesError::State)?;
    #[cfg(unix)]
    File::open(root)?.sync_all()?;
    Ok(())
}

pub(crate) fn lease(root: &Path) -> Result<FileLease, MinutesError> {
    let path = root.join(LOCK);
    let mut options = OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = match options.read(true).write(true).create_new(true).open(&path) {
        Ok(created) => created,
        Err(err) if err.kind() == ErrorKind::AlreadyExists => {
            plain_file(&path, 0)?;
            OpenOptions::new().read(true).write(true).open(path)?
        }
        Err(err) => return Err(err.into()),
    };
    FileLease::acquire(file).map_err(|_| MinutesError::Busy)
}

pub(crate) fn active(root: &Path) -> bool {
    plain_file(&root.join(LOCK), 0).is_ok_and(|f| {
        matches!(
            FileLease::acquire(f),
            Err(std::fs::TryLockError::WouldBlock)
        )
    })
}
