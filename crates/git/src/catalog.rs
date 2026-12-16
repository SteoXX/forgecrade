//! Bounded Git authentication for the opt-in M14 scale fixture.

use std::{
    collections::{BTreeMap, BTreeSet},
    time::Instant,
};

use crate::{
    GitError, IsolatedRepository, Repository,
    command::output_before,
    fixture::VerifiedFile,
    repository::{ObjectKind, hex, object_sha, validate_sha},
};

/// Canonical root commit of the synthetic M14 Catalog.
pub const CATALOG_BASE: &str = "067043b33c85fa9af8893f79bed14a6899802221";
/// Canonical tree of the synthetic M14 read-only library.
pub const CATALOG_TREE: &str = "7b4181775e58ef4120d5d5c559b0839ec68ccc5d";

const MODULE: &str = "index.mjs";
const SUITE: &str = "index.test.mjs";
const LIBRARY: &str = "library";
const BRANCHES: usize = 1024;
const MIN_OBJECTS: usize = 1032;
const MAX_OBJECTS: usize = 1056;
const MAX_COMMITS: usize = 7;
const MAX_OUTPUT: u64 = 2 * 1024 * 1024;
const FILE_LIMIT: usize = 8192;

/// Authenticated bytes of a single Catalog candidate.
pub struct CatalogSnapshot {
    module: Vec<u8>,
    suite: Vec<u8>,
}

impl CatalogSnapshot {
    /// The candidate's formatter module.
    pub fn module(&self) -> &[u8] {
        &self.module
    }

    /// The candidate's authored test suite.
    pub fn suite(&self) -> &[u8] {
        &self.suite
    }
}

impl Repository {
    /// Reads the exact Catalog graph and authenticates all reachable SHA-1 objects.
    ///
    /// The tip must descend exclusively from the known Catalog root. Every commit
    /// preserves the frozen library and the two ordinary Text file slots. Unrelated
    /// branches, reflogs and unrelated objects are excluded.
    ///
    /// # Errors
    ///
    /// Fails if a reachable object is missing, mismatched, outside the fixed graph
    /// constraints, or cannot be read within the operation deadline.
    pub fn read_catalog(&self, tip: &str) -> Result<CatalogSnapshot, GitError> {
        self.with_catalog_graph(tip, |graph| {
            let entries = graph.root(tip)?;
            let module = graph.blob(&entries[0].sha)?.to_vec();
            let suite = graph.blob(&entries[1].sha)?.to_vec();
            Ok(CatalogSnapshot { module, suite })
        })
    }

    /// Authenticates every object reachable from the exact Catalog tip.
    pub fn verify_catalog(&self, tip: &str) -> Result<(), GitError> {
        self.with_catalog_graph(tip, |_| Ok(()))
    }

    pub(crate) fn catalog_files(&self, tip: &str) -> Result<Vec<VerifiedFile>, GitError> {
        self.with_catalog_graph(tip, |graph| {
            let root = graph.root(tip)?;
            let mut files = vec![file(&root[0], None), file(&root[1], None)];
            files.extend(
                graph
                    .library()?
                    .iter()
                    .map(|entry| file(entry, Some(LIBRARY))),
            );
            Ok(files)
        })
    }

    fn with_catalog_graph<T>(
        &self,
        tip: &str,
        read: impl FnOnce(Graph<'_>) -> Result<T, GitError>,
    ) -> Result<T, GitError> {
        validate_sha(tip)?;
        let deadline = self.ready()?;
        let ids = listing(self, tip, deadline)?;
        let input = format!("{}\n", ids.join("\n"));
        let batch = output_before(
            self.command().args(["cat-file", "--batch"]),
            input.as_bytes(),
            MAX_OUTPUT,
            deadline,
        )?;
        let graph = Graph::parse(&ids, &batch)?;
        graph.verify(tip)?;
        let result = read(graph)?;
        self.revalidate()?;
        Ok(result)
    }
}

fn file(entry: &Entry<'_>, directory: Option<&str>) -> VerifiedFile {
    let path = match directory {
        Some(dir) => format!("{dir}/{}", entry.path),
        None => entry.path.to_owned(),
    };
    VerifiedFile {
        path,
        sha: entry.sha.clone(),
        executable: false,
    }
}

fn listing(repo: &Repository, tip: &str, deadline: Instant) -> Result<Vec<String>, GitError> {
    let output = repo.run(
        [
            "rev-list",
            "--objects",
            "--no-object-names",
            "--missing=error",
            "--max-count=8",
            tip,
        ],
        &[],
        deadline,
    )?;
    let output = String::from_utf8(output)?;
    let listing = output.strip_suffix('\n').ok_or(GitError::Unverified)?;
    let ids: Vec<_> = listing.split('\n').map(str::to_owned).collect();
    if !(MIN_OBJECTS..=MAX_OBJECTS).contains(&ids.len())
        || ids.iter().any(|id| validate_sha(id).is_err())
        || ids.iter().collect::<BTreeSet<_>>().len() != ids.len()
    {
        return Err(GitError::Unverified);
    }
    Ok(ids)
}

struct Graph<'a>(BTreeMap<&'a str, Object<'a>>);

#[derive(Clone, Copy)]
struct Object<'a> {
    kind: &'a str,
    bytes: &'a [u8],
}

impl<'a> Graph<'a> {
    fn parse(ids: &'a [String], mut bytes: &'a [u8]) -> Result<Self, GitError> {
        let mut objects = BTreeMap::new();
        for id in ids {
            let (header, payload) = split(bytes, b'\n')?;
            if header.len() > 80 {
                return Err(GitError::Unverified);
            }
            let mut fields = std::str::from_utf8(header)
                .map_err(|_| GitError::Unverified)?
                .split(' ');
            let (Some(oid), Some(kind @ ("commit" | "tree" | "blob")), Some(size), None) =
                (fields.next(), fields.next(), fields.next(), fields.next())
            else {
                return Err(GitError::Unverified);
            };
            let length = size.parse::<usize>().map_err(|_| GitError::Unverified)?;
            let (contents, rest) = payload
                .split_at_checked(length)
                .ok_or(GitError::Unverified)?;
            bytes = rest.strip_prefix(b"\n").ok_or(GitError::Unverified)?;
            let object_kind = match kind {
                "commit" => ObjectKind::Commit,
                "tree" => ObjectKind::Tree,
                "blob" => ObjectKind::Blob,
                _ => return Err(GitError::Unverified),
            };
            if oid != id
                || length == 0
                || size != length.to_string()
                || object_sha(object_kind, contents) != *id
                || objects
                    .insert(
                        id.as_str(),
                        Object {
                            kind,
                            bytes: contents,
                        },
                    )
                    .is_some()
            {
                return Err(GitError::Unverified);
            }
        }
        if !bytes.is_empty() {
            return Err(GitError::Unverified);
        }
        Ok(Self(objects))
    }

    fn object(&self, id: &str, kind: &str) -> Result<&'a [u8], GitError> {
        self.0
            .get(id)
            .filter(|object| object.kind == kind)
            .map(|object| object.bytes)
            .ok_or(GitError::Unverified)
    }

    fn blob(&self, id: &str) -> Result<&'a [u8], GitError> {
        let bytes = self.object(id, "blob")?;
        if bytes.len() > FILE_LIMIT || bytes.contains(&0) || std::str::from_utf8(bytes).is_err() {
            return Err(GitError::Unverified);
        }
        Ok(bytes)
    }

    fn root(&self, commit: &str) -> Result<[Entry<'a>; 3], GitError> {
        let (tree, _) = commit_headers(self.object(commit, "commit")?)?;
        let root: [Entry<'_>; 3] = entries(self.object(tree, "tree")?)?
            .try_into()
            .map_err(|_| GitError::Unverified)?;
        let [module, suite, library] = &root;
        if module.path != MODULE
            || !module.is_blob
            || suite.path != SUITE
            || !suite.is_blob
            || library.path != LIBRARY
            || library.is_blob
            || library.sha != CATALOG_TREE
        {
            return Err(GitError::Unverified);
        }
        Ok(root)
    }

    fn library(&self) -> Result<Vec<Entry<'a>>, GitError> {
        let library = entries(self.object(CATALOG_TREE, "tree")?)?;
        if library.len() != BRANCHES + 3
            || library
                .iter()
                .any(|entry| !entry.is_blob || !library_path(entry.path))
        {
            return Err(GitError::Unverified);
        }
        Ok(library)
    }

    fn verify(&self, tip: &str) -> Result<(), GitError> {
        let mut reachable = BTreeSet::from([CATALOG_TREE.to_owned()]);
        let mut commits = BTreeSet::new();
        for file in self.library()? {
            self.blob(&file.sha)?;
            reachable.insert(file.sha);
        }

        let mut frontier = vec![tip];
        while let Some(commit) = frontier.pop() {
            if !commits.insert(commit) {
                continue;
            }
            let (tree, parents) = commit_headers(self.object(commit, "commit")?)?;
            if commits.len() > MAX_COMMITS
                || (commit == CATALOG_BASE && !parents.is_empty())
                || (commit != CATALOG_BASE && !(1..=2).contains(&parents.len()))
            {
                return Err(GitError::Unverified);
            }
            reachable.insert(commit.to_owned());
            reachable.insert(tree.to_owned());
            let [module, suite, _] = self.root(commit)?;
            self.blob(&module.sha)?;
            self.blob(&suite.sha)?;
            reachable.extend([module.sha, suite.sha]);
            frontier.extend(parents);
        }
        if !commits.contains(CATALOG_BASE) || reachable.len() != self.0.len() {
            return Err(GitError::Unverified);
        }
        Ok(())
    }
}

struct Entry<'a> {
    path: &'a str,
    sha: String,
    is_blob: bool,
}

fn entries(mut bytes: &[u8]) -> Result<Vec<Entry<'_>>, GitError> {
    let mut entries = Vec::new();
    let mut seen = BTreeSet::new();
    while !bytes.is_empty() {
        let (mode, rest) = split(bytes, b' ')?;
        let (path, rest) = split(rest, 0)?;
        let (sha, rest) = rest.split_at_checked(20).ok_or(GitError::Unverified)?;
        let path = std::str::from_utf8(path).map_err(|_| GitError::Unverified)?;
        let is_blob = match mode {
            b"100644" => true,
            b"40000" => false,
            _ => return Err(GitError::Unverified),
        };
        if !seen.insert(path)
            || path.is_empty()
            || path.contains('/')
            || entries.len() >= BRANCHES + 3
        {
            return Err(GitError::Unverified);
        }
        entries.push(Entry {
            path,
            sha: hex(sha),
            is_blob,
        });
        bytes = rest;
    }
    Ok(entries)
}

fn library_path(path: &str) -> bool {
    if matches!(path, "api.mjs" | "contract.mjs" | "ui.mjs") {
        return true;
    }
    path.strip_suffix(".json").is_some_and(|stem| {
        stem.parse::<usize>()
            .is_ok_and(|index| index < BRANCHES && index.to_string() == stem)
    })
}

fn commit_headers(bytes: &[u8]) -> Result<(&str, Vec<&str>), GitError> {
    let header_end = bytes
        .windows(2)
        .position(|pair| pair == b"\n\n")
        .ok_or(GitError::Unverified)?;
    let mut lines = bytes[..header_end].split(|&byte| byte == b'\n').peekable();
    let tree = lines
        .next()
        .and_then(|line| line.strip_prefix(b"tree "))
        .ok_or(GitError::Unverified)?;
    let tree = sha(tree)?;
    let mut parents = Vec::new();
    while let Some(parent) = lines.peek().and_then(|line| line.strip_prefix(b"parent ")) {
        if parents.len() == 2 {
            return Err(GitError::Unverified);
        }
        parents.push(sha(parent)?);
        lines.next();
    }
    if !lines
        .next()
        .is_some_and(|line| line.starts_with(b"author "))
        || !lines
            .next()
            .is_some_and(|line| line.starts_with(b"committer "))
        || !lines.by_ref().all(|line| {
            !line.starts_with(b"tree ")
                && !line.starts_with(b"parent ")
                && !line.starts_with(b"author ")
                && !line.starts_with(b"committer ")
        })
    {
        return Err(GitError::Unverified);
    }
    if parents.len() == 2 && parents[0] == parents[1] {
        return Err(GitError::Unverified);
    }
    Ok((tree, parents))
}

fn sha(bytes: &[u8]) -> Result<&str, GitError> {
    let text = std::str::from_utf8(bytes).map_err(|_| GitError::Unverified)?;
    validate_sha(text)?;
    Ok(text)
}

fn split(bytes: &[u8], delimiter: u8) -> Result<(&[u8], &[u8]), GitError> {
    let offset = bytes
        .iter()
        .position(|&byte| byte == delimiter)
        .ok_or(GitError::Unverified)?;
    Ok((&bytes[..offset], &bytes[offset + 1..]))
}

impl IsolatedRepository {
    /// Copies the exact synthetic Catalog base into a newly initialized private fixture.
    ///
    /// The source checkout is not copied. Its main branch must still be at the
    /// frozen root with the complete authenticated graph and no remotes.
    pub fn reproduce_catalog(&self, source: &Repository) -> Result<(), GitError> {
        let _owner = self.lock()?;
        self.empty_catalog_destination()?;
        source.require_local()?;
        if source.head("main")? != CATALOG_BASE {
            return Err(GitError::Unverified);
        }
        source.verify_catalog(CATALOG_BASE)?;
        let deadline = source.ready()?;
        let pack = output_before(
            source
                .command()
                .args(["pack-objects", "--stdout", "--revs", "--threads=1"]),
            format!("{CATALOG_BASE}\n").as_bytes(),
            MAX_OUTPUT,
            deadline,
        )?;
        source.revalidate()?;
        if source.head("main")? != CATALOG_BASE {
            return Err(GitError::Unverified);
        }
        self.run(["unpack-objects", "-q"], &pack)?;
        self.repository().verify_catalog(CATALOG_BASE)?;
        self.run(["read-tree", "--reset", "-u", CATALOG_BASE], &[])?;
        self.run(
            [
                "update-ref",
                "--no-deref",
                "refs/heads/main",
                CATALOG_BASE,
                "",
            ],
            &[],
        )?;
        Ok(())
    }

    fn empty_catalog_destination(&self) -> Result<(), GitError> {
        if self.run(["for-each-ref"], &[])?.is_empty()
            && std::fs::read_dir(self.repository().path())?.count() == 1
            && std::fs::read_to_string(self.repository().metadata.join("HEAD"))?
                == "ref: refs/heads/main\n"
        {
            Ok(())
        } else {
            Err(GitError::Unverified)
        }
    }
}

impl IsolatedRepository {
    /// Seeds a newly initialized test repository with the exact canonical Catalog.
    ///
    /// The caller supplies the library paths and bytes from the fixture generator.
    /// No arbitrary checkout can be written through this capability.
    pub fn seed_catalog(&self, library: &[(String, Vec<u8>)]) -> Result<(), GitError> {
        use std::io::Write as _;
        let _owner = self.lock()?;
        self.empty_catalog_destination()?;
        if library.len() != BRANCHES + 3
            || library.iter().any(|(path, bytes)| {
                path.strip_prefix("library/")
                    .is_none_or(|name| !library_path(name))
                    || bytes.is_empty()
                    || bytes.len() > FILE_LIMIT
                    || bytes.contains(&0)
            })
            || library
                .iter()
                .map(|(path, _)| path)
                .collect::<BTreeSet<_>>()
                .len()
                != library.len()
        {
            return Err(GitError::InvalidInput);
        }

        let root = self.repository().path();
        crate::identity::create_dir(&root.join(LIBRARY))?;
        for (path, bytes) in library {
            crate::command::private_file()
                .open(root.join(path))?
                .write_all(bytes)?;
        }
        let format = b"export function format(value) { return value }\n";
        let placeholder = b"// Add regression tests here.\n";
        for (name, bytes) in [(MODULE, format.as_slice()), (SUITE, placeholder.as_slice())] {
            crate::command::private_file()
                .open(root.join(name))?
                .write_all(bytes)?;
        }

        self.run(["add", "--", MODULE, SUITE, LIBRARY], &[])?;
        let tree = crate::command::line(self.run(["write-tree"], &[])?)?;
        let commit = crate::command::line(self.run(
            [
                "-c",
                "user.name=Catalog",
                "-c",
                "user.email=catalog@example.invalid",
                "commit-tree",
                &tree,
                "-m",
                "Library baseline",
            ],
            &[],
        )?)?;
        if commit != CATALOG_BASE {
            return Err(GitError::Unverified);
        }
        self.repository().verify_catalog(CATALOG_BASE)?;
        self.run(
            [
                "update-ref",
                "--no-deref",
                "refs/heads/main",
                CATALOG_BASE,
                "",
            ],
            &[],
        )?;
        Ok(())
    }
}

impl IsolatedRepository {
    /// Returns every authenticated checkout path whose identity guards Catalog publication.
    pub fn catalog_snapshot_paths(
        &self,
        id: uuid::Uuid,
        input: &str,
        candidate: &str,
    ) -> Result<Vec<std::path::PathBuf>, GitError> {
        let worktree = self.verify_worktree(id, input, candidate)?;
        let mut paths = worktree.snapshot_paths()?;
        let library = worktree.path().join(LIBRARY);
        paths.extend(["api.mjs", "contract.mjs", "ui.mjs"].map(|file| library.join(file)));
        paths.extend((0..BRANCHES).map(|id| library.join(format!("{id}.json"))));
        Ok(paths)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch_authenticates_the_payload_and_rejects_an_incomplete_or_extra_record()
    -> Result<(), GitError> {
        let bytes = b"fixture";
        let id = object_sha(ObjectKind::Blob, bytes);
        let ids = [id.clone()];
        let mut batch = format!("{id} blob {}\n", bytes.len()).into_bytes();
        batch.extend_from_slice(bytes);
        batch.push(b'\n');
        assert_eq!(Graph::parse(&ids, &batch)?.blob(&id)?, bytes);
        assert!(Graph::parse(&ids, &batch[..batch.len() - 1]).is_err());
        batch.push(b'\n');
        assert!(Graph::parse(&ids, &batch).is_err());
        batch.pop();
        let body = batch.len() - bytes.len() - 1;
        batch[body] = b'F';
        assert!(Graph::parse(&ids, &batch).is_err());
        Ok(())
    }

    #[test]
    fn commits_require_canonical_parent_headers_and_ignore_message_text() -> Result<(), GitError> {
        let tail = "author Fixture\ncommitter Fixture";
        let valid =
            format!("tree {CATALOG_TREE}\nparent {CATALOG_BASE}\n{tail}\n\nparent is a message");
        assert_eq!(
            commit_headers(valid.as_bytes())?,
            (CATALOG_TREE, vec![CATALOG_BASE])
        );
        let misplaced = format!("tree {CATALOG_TREE}\n{tail}\nparent {CATALOG_BASE}\n\nmessage");
        assert!(commit_headers(misplaced.as_bytes()).is_err());
        let duplicate = format!(
            "tree {CATALOG_TREE}\nparent {CATALOG_BASE}\nparent {CATALOG_BASE}\n{tail}\n\nmessage"
        );
        assert!(commit_headers(duplicate.as_bytes()).is_err());
        Ok(())
    }
}
