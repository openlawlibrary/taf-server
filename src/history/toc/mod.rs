//! Reads the table of contents of every HTML version from its `index.json`
//! files into `element_url`, `element_title` and `element_position`, per
//! publication.
mod builder;
mod files;

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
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
                    let Some((toc, complete)) =
                        contained(publication.id, || read(archive_path, &publication.commits))
                    else {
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

/// The table of contents of one publication from its `commits`, and whether
/// every version could be read. Only the newest build of each version is
/// read: the first version's whole, each later one's `index.json` files that
/// changed since the previous version's.
fn read(archive_path: &Path, commits: &[&HtmlCommit]) -> (Toc, bool) {
    let mut builder = Builder::default();
    let mut repos = Repos::new(archive_path);
    let mut previous: Option<(String, Oid)> = None;
    let mut complete = true;
    for commit in newest_builds(commits) {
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
        let changes = match files::changed(repo, &tree, before.as_ref()) {
            Ok(changes) => changes,
            Err(err) => {
                tracing::warn!("Cannot compare {}@{}: {err}", commit.repo, commit.commit);
                complete = false;
                continue;
            }
        };
        if before.is_none() {
            // Every file of the version is in `changes`.
            let paths: HashSet<&str> = changes.iter().map(|change| change.path.as_str()).collect();
            builder.retain_files(&paths);
        }
        for Change { path, blob } in changes {
            let Some(oid) = blob else {
                builder.remove_file(&path);
                continue;
            };
            match read_file(repo, oid) {
                Ok(file) => builder.add_file(&commit.version, &path, &file),
                // A broken file changes nothing.
                Err(err) => {
                    tracing::warn!(
                        "Skipping {path} in {}@{}: {err}",
                        commit.repo,
                        commit.commit
                    );
                    complete = false;
                }
            }
        }
        builder.end_version(&commit.version);
        previous = Some((commit.repo.clone(), tree.id()));
    }
    (builder.finish(), complete)
}

/// The last of `commits` for each version: a version built more than once
/// counts as its newest build. `commits` are in reading order, so a
/// version's builds are next to each other, oldest first.
fn newest_builds<'commits>(commits: &[&'commits HtmlCommit]) -> Vec<&'commits HtmlCommit> {
    let mut newest: Vec<&HtmlCommit> = Vec::new();
    for &commit in commits {
        match newest.last_mut() {
            Some(last) if last.version == commit.version => *last = commit,
            _ => newest.push(commit),
        }
    }
    newest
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
    use super::{contained, newest_builds, worker_count};
    use crate::db::models::toc::HtmlCommit;

    /// A commit `hash` of version `version`.
    fn commit(hash: &str, version: &str) -> HtmlCommit {
        HtmlCommit {
            publication_id: "P1".to_owned(),
            repo: "org/law-html".to_owned(),
            commit: hash.to_owned(),
            version: version.to_owned(),
        }
    }

    #[test]
    fn newest_builds_where_version_built_three_times_expect_only_its_last() {
        let commits = [
            commit("c1", "2023-01-01"),
            commit("c2", "2023-05-01"),
            commit("c3", "2023-05-01"),
            commit("c4", "2023-05-01"),
        ];
        let listed: Vec<&HtmlCommit> = commits.iter().collect();

        let cut: Vec<&str> = newest_builds(&listed)
            .iter()
            .map(|found| found.commit.as_str())
            .collect();

        assert_eq!(cut, vec!["c1", "c4"]);
    }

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
