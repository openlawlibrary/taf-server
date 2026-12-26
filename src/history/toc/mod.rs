//! Reads the table of contents of every HTML version from its `index.json`
//! files into `element_url`, `element_title` and `element_position`, per
//! publication.
mod builder;
mod files;

use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap};
use std::num::NonZeroUsize;
use std::panic::{self, AssertUnwindSafe};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};
use std::thread::{self, available_parallelism};
use std::time::Instant;

use git2::{Oid, Tree};

use crate::db::models::toc::{self, HtmlCommit, ReadPublication, Toc};
use crate::db::DatabaseTransaction;
use crate::utils::archive::get_name_parts;
use crate::utils::git::Repo;
use crate::utils::md5;

use self::builder::Builder;
use self::files::{Change, FileToc, TOC_FILE};

/// Largest `index.json` read. Published ones are a few megabytes at most.
const MAX_TOC_FILE_BYTES: usize = 64 * 1024 * 1024;

/// Share of the cores, in percent, used to read publications, leaving the
/// rest to a server running on the same machine.
const CORES_USED_PERCENT: usize = 75;

/// Reads again the table of contents of each publication of `fonds` whose
/// HTML commits changed since it was last read, and deletes those of revoked
/// publications. Run after the commit hashes are inserted: they give the
/// versions.
///
/// The publications are read in parallel. A publication's fingerprint is
/// stored only if every one of its commits was read without errors, so a
/// failure is retried on the next update.
///
/// # Errors
/// Errors if the commits cannot be listed or the rows cannot be written.
pub async fn update(
    tx: &mut DatabaseTransaction,
    fonds: &str,
    archive_path: &Path,
) -> anyhow::Result<()> {
    let removed = toc::TxManager::delete_revoked_tocs(tx, fonds).await?;
    if removed > 0 {
        tracing::info!(
            "[{fonds}] | Table of contents: {removed} rows of revoked publications deleted"
        );
    }
    let commits = toc::TxManager::find_html_commits(tx, fonds).await?;
    let stored = toc::TxManager::find_toc_fingerprints(tx, fonds).await?;
    let publications = by_publication(&commits);
    let total = publications.len();
    let changed: Vec<Publication<'_>> = publications
        .into_iter()
        .filter(|publication| {
            stored.get(publication.id).and_then(Option::as_deref)
                != Some(publication.fingerprint.as_str())
        })
        .collect();
    if changed.is_empty() {
        tracing::info!("[{fonds}] | Table of contents up to date");
        return Ok(());
    }
    let started = Instant::now();
    let tocs = read_all(archive_path, &changed);
    tracing::info!(
        "[{fonds}] | Table of contents: {} of {total} publications read in {:.1?}: {} urls, {} titles, {} positions{}",
        tocs.len(),
        started.elapsed(),
        tocs.iter().map(|read| read.toc.urls.len()).sum::<usize>(),
        tocs.iter().map(|read| read.toc.titles.len()).sum::<usize>(),
        tocs.iter().map(|read| read.toc.positions.len()).sum::<usize>(),
        if tocs.iter().all(|read| read.fingerprint.is_some()) { "" } else { ", with errors" }
    );
    toc::TxManager::replace_publication_tocs(tx, fonds, &tocs).await
}

/// One publication's HTML commits, oldest version first.
struct Publication<'commits> {
    /// The publication's id.
    id: &'commits str,
    /// Its commits.
    commits: Vec<&'commits HtmlCommit>,
    /// Fingerprint of its commits: changes when one is added.
    fingerprint: String,
}

/// `commits` grouped by publication, keeping their order.
fn by_publication(commits: &[HtmlCommit]) -> Vec<Publication<'_>> {
    let mut grouped: Vec<Publication<'_>> = Vec::new();
    for commit in commits {
        match grouped.last_mut() {
            Some(last) if last.id == commit.publication_id => last.commits.push(commit),
            _ => grouped.push(Publication {
                id: &commit.publication_id,
                commits: vec![commit],
                fingerprint: String::new(),
            }),
        }
    }
    for publication in &mut grouped {
        let mut listed = String::new();
        for commit in &publication.commits {
            listed.push_str(&commit.commit);
            listed.push('\n');
        }
        publication.fingerprint = md5::compute(listed);
    }
    grouped
}

/// The tables of contents of `publications`, each read in its own thread,
/// the ones with the most commits first, on [`CORES_USED_PERCENT`] of the
/// cores. A publication whose reading panics is left out, so its stored rows
/// and fingerprint stay as they are and it is read again on the next update.
fn read_all(archive_path: &Path, publications: &[Publication<'_>]) -> Vec<ReadPublication> {
    let mut queue: Vec<&Publication<'_>> = publications.iter().collect();
    queue.sort_by_key(|publication| Reverse(publication.commits.len()));
    let next = AtomicUsize::new(0);
    let done: Mutex<Vec<ReadPublication>> = Mutex::new(Vec::with_capacity(queue.len()));
    let workers =
        worker_count(available_parallelism().map_or(1, NonZeroUsize::get)).min(queue.len());
    thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                while let Some(publication) = queue.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let Some((toc, complete)) = contained(publication.id, || {
                        read(archive_path, publication.id, &publication.commits)
                    }) else {
                        continue;
                    };
                    let read = ReadPublication {
                        publication_id: publication.id.to_owned(),
                        toc,
                        fingerprint: complete.then(|| publication.fingerprint.clone()),
                    };
                    done.lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .push(read);
                }
            });
        }
    });
    let mut read = done.into_inner().unwrap_or_else(PoisonError::into_inner);
    // Written in reading order, not in the order the threads finished.
    let order: HashMap<&str, usize> = publications
        .iter()
        .enumerate()
        .map(|(at, publication)| (publication.id, at))
        .collect();
    read.sort_by_key(|publication| order.get(publication.publication_id.as_str()).copied());
    read
}

/// Number of threads for `cores` cores: [`CORES_USED_PERCENT`] of them, at
/// least one.
fn worker_count(cores: usize) -> usize {
    cores
        .saturating_mul(CORES_USED_PERCENT)
        .checked_div(100)
        .unwrap_or(1)
        .max(1)
}

/// What `read` returns, or `None`, logged, if it panics while reading
/// publication `publication_id`.
fn contained<Read: FnOnce() -> T, T>(publication_id: &str, read: Read) -> Option<T> {
    panic::catch_unwind(AssertUnwindSafe(read))
        .map_err(|payload| {
            let reason = payload
                .downcast_ref::<&str>()
                .copied()
                .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
                .unwrap_or("unknown panic");
            tracing::error!(
                "Reading the table of contents of publication {publication_id} panicked ({reason}); it is read again on the next update"
            );
        })
        .ok()
}

/// The table of contents of one publication from its `commits`, read in
/// order, and whether every commit and file could be read. The first version
/// takes all its files, the others the files they changed.
fn read(archive_path: &Path, publication_id: &str, commits: &[&HtmlCommit]) -> (Toc, bool) {
    let mut builder = Builder::new(publication_id);
    let mut repos = Repos::new(archive_path);
    let mut files = Current::default();
    let mut previous: Option<(String, Oid)> = None;
    let mut first_version = true;
    let mut complete = true;
    for &commit in commits {
        let Some(repo) = repos.get(&commit.repo) else {
            complete = false;
            continue;
        };
        let tree = match commit_tree(repo, &commit.commit) {
            Ok(tree) => tree,
            Err(err) => {
                tracing::warn!("Cannot read {}@{}: {err}", commit.repo, commit.commit);
                complete = false;
                continue;
            }
        };
        let before = match previous.as_ref() {
            Some(last) if last.0 == commit.repo => repo.repo.find_tree(last.1).ok(),
            _ => None,
        };
        if before.is_none() {
            files.clear();
        }
        let changes = match files::changed(repo, &tree, before.as_ref()) {
            Ok(changes) => changes,
            Err(err) => {
                tracing::warn!("Cannot compare {}@{}: {err}", commit.repo, commit.commit);
                complete = false;
                continue;
            }
        };
        let mut changed_paths = Vec::new();
        for change in changes {
            match change {
                Change::Set(path, oid) => match read_file(repo, oid) {
                    Ok(file) => {
                        files.insert(&path, file);
                        changed_paths.push(path);
                    }
                    // Keep the last version of the file read, so a broken
                    // file changes nothing.
                    Err(err) => {
                        tracing::warn!(
                            "Keeping the last good {path} in {}@{}: {err}",
                            commit.repo,
                            commit.commit
                        );
                        complete = false;
                    }
                },
                Change::Removed(path) => {
                    files.remove(&path);
                }
            }
        }
        if first_version {
            builder.add_version(&commit.version, files.files.values());
            first_version = false;
        } else {
            builder.add_version(
                &commit.version,
                changed_paths
                    .iter()
                    .filter_map(|path| files.files.get(path)),
            );
        }
        builder.end_lists(&commit.version, &files.take_unlisted());
        previous = Some((commit.repo.clone(), tree.id()));
    }
    (builder.finish(), complete)
}

/// The `index.json` files of the version being read, and how many of them
/// list the children of each parent.
#[derive(Default)]
struct Current {
    /// Each file, by path.
    files: BTreeMap<String, FileToc>,
    /// Number of files listing the children of each parent url.
    listing: HashMap<String, usize>,
    /// Parents no file lists any more since the last [`Current::take_unlisted`].
    unlisted: Vec<String>,
}

impl Current {
    /// Adds or replaces the file at `path`.
    fn insert(&mut self, path: &str, file: FileToc) {
        self.remove(path);
        for list in &file.lists {
            *self.listing.entry(list.0.clone()).or_default() += 1;
        }
        self.files.insert(path.to_owned(), file);
    }

    /// Removes the file at `path`.
    fn remove(&mut self, path: &str) {
        let Some(old) = self.files.remove(path) else {
            return;
        };
        for list in old.lists {
            if let Some(count) = self.listing.get_mut(&list.0) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    self.unlisted.push(list.0);
                }
            }
        }
    }

    /// Removes every file, without counting their parents as unlisted.
    fn clear(&mut self) {
        self.files.clear();
        self.listing.clear();
        self.unlisted.clear();
    }

    /// Parents that no file lists any more.
    fn take_unlisted(&mut self) -> Vec<String> {
        let listing = &self.listing;
        let mut unlisted: Vec<String> = self
            .unlisted
            .drain(..)
            .filter(|parent| listing.get(parent).is_none_or(|&count| count == 0))
            .collect();
        unlisted.sort_unstable();
        unlisted.dedup();
        unlisted
    }
}

/// What the `index.json` blob `oid` of `repo` says.
fn read_file(repo: &Repo, oid: Oid) -> anyhow::Result<FileToc> {
    let blob = repo.repo.find_blob(oid)?;
    if blob.size() > MAX_TOC_FILE_BYTES {
        anyhow::bail!("{TOC_FILE} larger than {MAX_TOC_FILE_BYTES} bytes");
    }
    files::parse(blob.content())
}

/// HTML repositories opened once each, by name.
struct Repos<'path> {
    /// Path to the archive.
    archive_path: &'path Path,
    /// Each repository asked for, `None` if it cannot be opened.
    opened: HashMap<String, Option<Repo>>,
}

impl<'path> Repos<'path> {
    /// No repository opened yet.
    fn new(archive_path: &'path Path) -> Self {
        Self {
            archive_path,
            opened: HashMap::new(),
        }
    }

    /// The repository `name`, opened on first use. Logged once if it cannot
    /// be opened, e.g. when it is not on disk.
    fn get(&mut self, name: &str) -> Option<&Repo> {
        let archive_path = self.archive_path;
        self.opened
            .entry(name.to_owned())
            .or_insert_with(|| {
                let opened = get_name_parts(name)
                    .and_then(|(org, repo_name)| Repo::new(archive_path, &org, &repo_name));
                opened
                    .map_err(|err| {
                        tracing::warn!(
                            "Table of contents skips {name}, it cannot be opened: {err}"
                        );
                    })
                    .ok()
            })
            .as_ref()
    }
}

/// Tree of `commit` in `repo`.
fn commit_tree<'repo>(repo: &'repo Repo, commit: &str) -> anyhow::Result<Tree<'repo>> {
    let oid = Oid::from_str(commit)?;
    Ok(repo.repo.find_commit(oid)?.tree()?)
}

#[cfg(test)]
#[expect(clippy::inline_modules, clippy::panic, reason = "tests")]
mod tests {
    use super::{contained, worker_count};

    #[test]
    fn worker_count_where_cores_expect_three_quarters_and_at_least_one() {
        assert_eq!(worker_count(32), 24);
        assert_eq!(worker_count(8), 6);
        assert_eq!(worker_count(1), 1);
        assert_eq!(worker_count(0), 1);
    }

    #[test]
    fn contained_where_read_panics_expect_none() {
        let cut: Option<u8> = contained("P1", || panic!("broken publication"));

        assert_eq!(cut, None);
    }

    #[test]
    fn contained_where_read_succeeds_expect_its_value() {
        assert_eq!(contained("P1", || 7), Some(7));
    }
}
