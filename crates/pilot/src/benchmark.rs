use std::collections::BTreeSet;
use std::fs;
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use forgecrade_application::Sha;
use forgecrade_invoice::{Invoice, Limits, Scenario, Status};
use forgecrade_persistence::{Store, TaskCommand, TaskRuntime, TaskTransition};
use forgecrade_task::TaskService;
use serde::Serialize;
use sha1::{Digest, Sha1};

use crate::{
    MODULE, PilotError, Result, SUITE, create_private_dir, private_output, require_supported,
};

const SCALE_BASE: &str = "067043b33c85fa9af8893f79bed14a6899802221";
const BRANCHES: usize = 1_024;
const ROWS_PER_BRANCH: usize = 32;
const MAX_CAPTURE: usize = 2 * 1024 * 1024;

const CONTRACT: &str = "import { format } from '../index.mjs'\nexport function label(value) { return format(value) }\nexport function book({id,title,copies}) {return {id, label:label(title), available:copies>0}}";
const API: &str = r#"import {readFileSync} from 'node:fs'
import {book} from './contract.mjs'
export function get(request){
 const id = /^\/branches\/(0|[1-9]\d{0,3})$/.exec(new URL(request.url).pathname)?.[1]
 if(id===undefined || Number(id)>=1024) return new Response(null,{status:404})
 const shelf=JSON.parse(readFileSync(new URL('./'+id+'.json',import.meta.url)))
 return Response.json(shelf.map(book))
}"#;
const UI: &str = r#"import {label} from './contract.mjs'
export function render(rows,search){
 const visible=rows.filter(row=>row.label.includes(label(search)))
 return visible.map(row=>'<li data-id="'+row.id+'">'+row.label.replaceAll('&','&amp;').replaceAll('<','&lt;')+(row.available?' · disponibile':' · in prestito')+'</li>').join('')
}"#;

/// Which fixed fixture was measured.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BenchmarkCase {
    Atlas,
    Invoice,
    Limited,
}

/// Three isolated trials of a single fixture, each including state initialization.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BenchmarkReport {
    pub name: BenchmarkCase,
    pub ms: [u64; 3],
    pub median_ms: u64,
}

/// Measured preparation and authenticated traversal of the legacy Catalog baseline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScaleReport {
    pub profile: &'static str,
    pub base: Sha,
    pub tracked_files: usize,
    pub inventory_rows: usize,
    pub reachable_objects: usize,
    pub build_ms: u64,
    pub verify_ms: u64,
}

/// Execute three Atlas, Invoice and turn-limited Invoice trials on disposable state.
///
/// # Errors
///
/// Returns an error if a fixture fails to produce its expected local evidence.
pub async fn benchmark() -> Result<Vec<BenchmarkReport>> {
    require_supported()?;
    tokio::task::spawn_blocking(|| {
        let mut reports = Vec::new();
        for name in [
            BenchmarkCase::Atlas,
            BenchmarkCase::Invoice,
            BenchmarkCase::Limited,
        ] {
            let mut timings = [0; 3];
            for time in &mut timings {
                let root = crate::private_temp("forge-rust-bench-")?;
                let start = Instant::now();
                match name {
                    BenchmarkCase::Atlas => atlas(root.path())?,
                    BenchmarkCase::Invoice => invoice(root.path(), false)?,
                    BenchmarkCase::Limited => invoice(root.path(), true)?,
                }
                *time = elapsed(start);
            }
            let mut rank = timings;
            rank.sort_unstable();
            reports.push(BenchmarkReport {
                name,
                ms: timings,
                median_ms: rank[1],
            });
        }
        Ok(reports)
    })
    .await?
}

/// Measure creation and authenticated Git traversal of the 1,029-file Catalog fixture.
///
/// This reports inventory performance at the historical baseline. The M14
/// producer, QA and delivery protocols have separate acceptance criteria.
///
/// # Errors
///
/// Returns an error if the fixed seed, file counts or Git object checks disagree.
pub async fn scale() -> Result<ScaleReport> {
    require_supported()?;
    tokio::task::spawn_blocking(catalog_inventory).await?
}

fn atlas(root: &Path) -> Result<()> {
    let service = TaskService::new(root.join("toy"));
    let mut store = Store::open(&root.join("state.sqlite"))?;
    let registration = service
        .command(
            &mut store,
            &TaskCommand::Register {
                key: "register-toy",
            },
        )?
        .into_value();
    let Some(TaskTransition::Registered {
        base_sha,
        runtime: TaskRuntime::Fixture,
    }) = registration.events.first().map(|event| &event.transition)
    else {
        return Err(PilotError::Evidence);
    };
    service.command(
        &mut store,
        &TaskCommand::Start {
            key: "start-toy",
            base_sha: *base_sha,
        },
    )?;
    let final_state = service.recover(&mut store)?;
    let reviewed = matches!(
        final_state.events.last().map(|event| &event.transition),
        Some(TaskTransition::AwaitingApproval { .. })
    );
    if !reviewed || final_state.events.len() != 5 {
        return Err(PilotError::Evidence);
    }
    Ok(())
}

fn invoice(root: &Path, limited: bool) -> Result<()> {
    let invoice = Invoice::open(&root.join("state.sqlite"), &root.join("invoice"))?;
    let limits = limited.then_some(Limits {
        concurrency: 2,
        turns: 2,
        duration_ms: 300_000,
    });
    let plan = invoice.run(Scenario::Standard, limits)?;
    let expected = if limited {
        (Status::BudgetExhausted, 2, 1)
    } else {
        (Status::AwaitingApproval, 5, 4)
    };
    let votes = plan
        .reviews
        .iter()
        .filter(|review| review.scope.pass && review.arithmetic.pass)
        .count();
    if (plan.status, plan.turns, votes) != expected
        || plan.reviews.len() != usize::from(plan.turns)
        || plan.integrated_sha.is_some()
    {
        return Err(PilotError::Evidence);
    }
    Ok(())
}

#[derive(Serialize)]
struct Record {
    id: usize,
    title: String,
    copies: usize,
}

/// Generate the full frozen M14 baseline in a dedicated empty directory.
///
/// # Errors
///
/// Refuses a reused, non-canonical or non-private directory, and any Git commit
/// whose digest differs from the original profile.
pub fn seed_catalog(repo: &Path) -> Result<Sha> {
    require_supported()?;
    let info = fs::symlink_metadata(repo)?;
    if !info.is_dir() || fs::canonicalize(repo)? != repo || fs::read_dir(repo)?.next().is_some() {
        return Err(PilotError::Identity);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if info.mode() & 0o077 != 0 {
            return Err(PilotError::Identity);
        }
    }
    let library = repo.join("library");
    create_private_dir(&library)?;
    for (name, data) in [
        ("index.mjs", MODULE),
        ("index.test.mjs", SUITE),
        ("library/api.mjs", API.as_bytes()),
        ("library/ui.mjs", UI.as_bytes()),
        ("library/contract.mjs", CONTRACT.as_bytes()),
    ] {
        private_output(&repo.join(name))?.write_all(data)?;
    }
    let titles = [
        "  Città  Blu  ",
        "Luna & Sole",
        "Nord-Est",
        "  Vol. 12",
        "Via <Roma> ",
        "Nuvola bianca",
        "  tè verde ",
        "Stella",
    ];
    for branch in 0..BRANCHES {
        let rows: Vec<_> = (0..ROWS_PER_BRANCH)
            .map(|row| Record {
                id: branch * ROWS_PER_BRANCH + row,
                title: format!(" {} {}  ", titles[row % titles.len()], row + 1),
                copies: (branch + row) % 5,
            })
            .collect();
        let data = serde_json::to_vec(&rows)?;
        private_output(&library.join(format!("{branch}.json")))?.write_all(&data)?;
    }
    git(
        repo,
        &[
            "init",
            "--template=",
            "--object-format=sha1",
            "-q",
            "-b",
            "main",
        ],
        &[],
        &[0],
    )?;
    git(
        repo,
        &["add", "--", "index.mjs", "index.test.mjs", "library"],
        &[],
        &[0],
    )?;
    git(repo, &["commit", "-qm", "Library baseline"], &[], &[0])?;
    let base = git(repo, &["rev-parse", "--verify", "HEAD"], &[], &[0])?;
    let base: Sha = std::str::from_utf8(&base)
        .map_err(|_| PilotError::Evidence)?
        .trim_end()
        .parse()?;
    if base.as_str() != SCALE_BASE {
        return Err(PilotError::Evidence);
    }
    Ok(base)
}

fn catalog_inventory() -> Result<ScaleReport> {
    let area = crate::private_temp("forge-catalog-inventory-")?;
    let repo = fs::canonicalize(area.path())?;
    let build = Instant::now();
    let base = seed_catalog(&repo)?;
    let build_ms = elapsed(build);
    let read = Instant::now();
    let count = git(&repo, &["ls-tree", "-r", "-z", base.as_str()], &[], &[0])?
        .iter()
        .filter(|b| **b == 0)
        .count();
    if count != BRANCHES + 5 {
        return Err(PilotError::Evidence);
    }
    let ids = git(
        &repo,
        &[
            "rev-list",
            "--objects",
            "--no-object-names",
            base.as_str(),
            "--",
        ],
        &[],
        &[0],
    )?;
    let object_count = verify_catalog_objects(&repo, &ids)?;
    if object_count != 1032 {
        return Err(PilotError::Evidence);
    }
    Ok(ScaleReport {
        profile: "catalog-inventory",
        base,
        tracked_files: count,
        inventory_rows: BRANCHES * ROWS_PER_BRANCH,
        reachable_objects: object_count,
        build_ms,
        verify_ms: elapsed(read),
    })
}

fn verify_catalog_objects(repo: &Path, input: &[u8]) -> Result<usize> {
    let objects = git(repo, &["cat-file", "--batch"], input, &[0])?;
    let mut bytes = objects.as_slice();
    let mut seen = BTreeSet::new();
    for id in input.split_terminator_byte() {
        let requested: Sha = std::str::from_utf8(id)
            .map_err(|_| PilotError::Evidence)?
            .parse()?;
        let (header, remaining) = bytes.split_once_byte(b'\n').ok_or(PilotError::Evidence)?;
        let header = std::str::from_utf8(header).map_err(|_| PilotError::Evidence)?;
        let mut parts = header.split(' ');
        let observed = parts.next().ok_or(PilotError::Evidence)?;
        let kind = parts.next().ok_or(PilotError::Evidence)?;
        let size = parts
            .next()
            .and_then(|part| part.parse::<usize>().ok())
            .ok_or(PilotError::Evidence)?;
        if observed != requested.as_str()
            || !matches!(kind, "commit" | "tree" | "blob")
            || size > MAX_CAPTURE
            || !seen.insert(requested)
            || parts.next().is_some()
        {
            return Err(PilotError::Evidence);
        }
        let (body, remaining) = remaining
            .split_at_checked(size)
            .ok_or(PilotError::Evidence)?;
        bytes = remaining.strip_prefix(b"\n").ok_or(PilotError::Evidence)?;
        let mut hash = Sha1::new();
        hash.update(format!("{kind} {size}\0"));
        hash.update(body);
        let expected = hash.finalize();
        let expected = expected
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        if expected != observed {
            return Err(PilotError::Evidence);
        }
    }
    if !bytes.is_empty() {
        return Err(PilotError::Evidence);
    }
    Ok(seen.len())
}

trait Records {
    fn split_once_byte(&self, byte: u8) -> Option<(&[u8], &[u8])>;
    fn split_terminator_byte(&self) -> impl Iterator<Item = &[u8]>;
}

impl Records for [u8] {
    fn split_once_byte(&self, byte: u8) -> Option<(&[u8], &[u8])> {
        let at = self.iter().position(|v| *v == byte)?;
        Some((&self[..at], &self[at + 1..]))
    }
    fn split_terminator_byte(&self) -> impl Iterator<Item = &[u8]> {
        self.strip_suffix(b"\n")
            .unwrap_or(self)
            .split(|b| *b == b'\n')
    }
}

// This command accepts only caller-internal arguments and private synthetic paths.
// No repository config from outside the fixture, hooks or project code are executed.
fn git(root: &Path, args: &[&str], input: &[u8], allowed: &[i32]) -> Result<Vec<u8>> {
    let mut child = Command::new("/usr/bin/git")
        .current_dir(root)
        .env_clear()
        .envs([
            ("PATH", "/usr/bin:/bin"),
            ("LC_ALL", "C"),
            ("GIT_CONFIG_NOSYSTEM", "1"),
            ("GIT_CONFIG_GLOBAL", "/dev/null"),
            ("GIT_AUTHOR_NAME", "Catalog"),
            ("GIT_COMMITTER_NAME", "Catalog"),
            ("GIT_AUTHOR_EMAIL", "catalog@example.invalid"),
            ("GIT_COMMITTER_EMAIL", "catalog@example.invalid"),
            ("GIT_AUTHOR_DATE", "2001-01-01T00:00:00Z"),
            ("GIT_COMMITTER_DATE", "2001-01-01T00:00:00Z"),
            ("GIT_NO_REPLACE_OBJECTS", "1"),
            ("GIT_NO_LAZY_FETCH", "1"),
            ("GIT_ALLOW_PROTOCOL", ""),
            ("GIT_TERMINAL_PROMPT", "0"),
        ])
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.attributesFile=/dev/null",
            "-c",
            "core.autocrlf=false",
            "-c",
            "commit.gpgSign=false",
            "-c",
            "gc.auto=0",
        ])
        .args(args)
        .stdin(if input.is_empty() {
            Stdio::null()
        } else {
            Stdio::piped()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let stdout = child.stdout.take().ok_or(PilotError::Evidence)?;
    let stdin = child.stdin.take();
    thread::scope(|scope| {
        let reader = scope.spawn(|| {
            let mut bytes = Vec::new();
            stdout
                .take(MAX_CAPTURE as u64 + 1)
                .read_to_end(&mut bytes)?;
            Ok::<_, std::io::Error>(bytes)
        });
        let writer = scope.spawn(move || {
            if let Some(mut stdin) = stdin {
                stdin.write_all(input)?;
            }
            Ok::<_, std::io::Error>(())
        });
        let started = Instant::now();
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if started.elapsed() < Duration::from_secs(8) => {
                    thread::sleep(Duration::from_millis(2))
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(PilotError::Evidence);
                }
            }
        };
        let bytes = reader.join().map_err(|_| PilotError::Evidence)??;
        writer.join().map_err(|_| PilotError::Evidence)??;
        if bytes.len() > MAX_CAPTURE || !status.code().is_some_and(|code| allowed.contains(&code)) {
            return Err(PilotError::Evidence);
        }
        Ok(bytes)
    })
}

fn elapsed(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}
