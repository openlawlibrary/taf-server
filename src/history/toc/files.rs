//! Reads `index.json` files: their titles and child lists, and which of them
//! a commit changed.
//!
//! Each file holds a tree of `{t: title, p: url, et: type, c: children}`. A
//! document or reader leaf lists only a link to its own file in its parent's
//! file, and its children in its own file.
use std::cmp::Ordering;
use std::collections::HashSet;

use git2::{ObjectType, Oid, Tree, TreeEntry};
use serde::Deserialize;

use crate::utils::git::Repo;

/// File name of a table of contents file.
pub const TOC_FILE: &str = "index.json";

/// Deepest folder read. Published trees are a few levels deep; a deeper one
/// is refused, as walking it could overflow the thread's stack and abort the
/// whole update.
const MAX_FOLDER_DEPTH: usize = 64;

/// Type of a paragraph. Changes are recorded no deeper than sections, so
/// paragraphs are left out.
const PARA: &str = "para";

/// One entry of an `index.json`. Other keys are ignored.
#[derive(Deserialize)]
struct Entry {
    /// Title.
    #[serde(rename = "t")]
    title: Option<String>,
    /// Url. A subheading has none.
    #[serde(rename = "p")]
    url: Option<String>,
    /// Element type.
    #[serde(rename = "et")]
    kind: Option<String>,
    /// Children, in reading order.
    #[serde(rename = "c", default)]
    children: Vec<Entry>,
}

/// What one `index.json` says.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct FileToc {
    /// Url and title of each entry with a url.
    pub titles: Vec<(String, String)>,
    /// Url of each parent with children, and their urls in order.
    pub lists: Vec<(String, Vec<String>)>,
}

/// What the `index.json` `content` says.
///
/// # Errors
/// Errors if `content` is not a table of contents.
pub fn parse(content: &[u8]) -> anyhow::Result<FileToc> {
    let root: Entry = serde_json::from_slice(content)?;
    let Some(url) = root.url.as_deref() else {
        anyhow::bail!("the top entry has no url");
    };
    let mut toc = FileToc::default();
    toc.titles
        .push((url.to_owned(), root.title.clone().unwrap_or_default()));
    add_children(&mut toc, url, &root.children);
    Ok(toc)
}

/// Adds the children of the element at `parent`, then theirs. Paragraphs are
/// left out; the children of a subheading, which has no url, and of an entry
/// listed under itself, which some published files hold, count as children
/// of `parent`.
fn add_children(toc: &mut FileToc, parent: &str, children: &[Entry]) {
    let mut listed = Vec::new();
    with_url(parent, children, &mut listed, &mut HashSet::new());
    if listed.is_empty() {
        return;
    }
    toc.lists.push((
        parent.to_owned(),
        listed.iter().map(|&(url, _)| url.to_owned()).collect(),
    ));
    for (url, child) in listed {
        toc.titles
            .push((url.to_owned(), child.title.clone().unwrap_or_default()));
        add_children(toc, url, &child.children);
    }
}

/// Pushes to `listed` the children of `parent` that have a url, in order,
/// each once: a url some published files list twice under one parent keeps
/// its first place. `seen` holds the urls listed so far.
fn with_url<'entry>(
    parent: &str,
    children: &'entry [Entry],
    listed: &mut Vec<(&'entry str, &'entry Entry)>,
    seen: &mut HashSet<&'entry str>,
) {
    for child in children {
        if child.kind.as_deref() == Some(PARA) {
            continue;
        }
        match child.url.as_deref().filter(|&url| url != parent) {
            Some(url) => {
                if seen.insert(url) {
                    listed.push((url, child));
                }
            }
            None => with_url(parent, &child.children, listed, seen),
        }
    }
}

/// An `index.json` a commit changed.
#[derive(Debug, PartialEq, Eq)]
pub struct Change {
    /// Its path.
    pub path: String,
    /// Its new content; `None` if it was removed.
    pub blob: Option<Oid>,
}

/// The `index.json` files that differ between `before` and `tree`; all of
/// them without `before`. Both folder listings are walked side by side in
/// git's order, and only the folders whose ids differ are opened.
///
/// # Errors
/// Errors if a folder cannot be read.
pub fn changed(
    repo: &Repo,
    tree: &Tree<'_>,
    before: Option<&Tree<'_>>,
) -> anyhow::Result<Vec<Change>> {
    let mut changes = Vec::new();
    match before {
        Some(old) => compare(repo, tree, old, "", &mut changes)?,
        None => added(repo, tree, "", &mut changes)?,
    }
    Ok(changes)
}

/// Pushes to `changes` the `index.json` files under `dir` that differ
/// between `old` and `tree`.
fn compare(
    repo: &Repo,
    tree: &Tree<'_>,
    old: &Tree<'_>,
    dir: &str,
    changes: &mut Vec<Change>,
) -> anyhow::Result<()> {
    check_depth(dir)?;
    let mut new_entries = tree.iter().peekable();
    let mut old_entries = old.iter().peekable();
    loop {
        let order = match (new_entries.peek(), old_entries.peek()) {
            (None, None) => return Ok(()),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (Some(new_entry), Some(old_entry)) => git_order(new_entry, old_entry),
        };
        match order {
            Ordering::Less => {
                if let Some(entry) = new_entries.next() {
                    added_entry(repo, &entry, dir, changes)?;
                }
            }
            Ordering::Greater => {
                if let Some(entry) = old_entries.next() {
                    removed_entry(repo, &entry, dir, changes)?;
                }
            }
            Ordering::Equal => {
                if let (Some(entry), Some(old_entry)) = (new_entries.next(), old_entries.next()) {
                    if entry.id() != old_entry.id() {
                        changed_entry(repo, &entry, &old_entry, dir, changes)?;
                    }
                }
            }
        }
    }
}

/// Pushes to `changes` what differs between `old_entry` and `entry`, which
/// have the same name in `dir` and different ids.
fn changed_entry(
    repo: &Repo,
    entry: &TreeEntry<'_>,
    old_entry: &TreeEntry<'_>,
    dir: &str,
    changes: &mut Vec<Change>,
) -> anyhow::Result<()> {
    let is_tree = |tree_entry: &TreeEntry<'_>| tree_entry.kind() == Some(ObjectType::Tree);
    if is_tree(entry) && is_tree(old_entry) {
        let path = format!("{dir}{}/", entry_name(entry));
        let folder = repo.repo.find_tree(entry.id())?;
        let old_folder = repo.repo.find_tree(old_entry.id())?;
        return compare(repo, &folder, &old_folder, &path, changes);
    }
    if entry.kind() != old_entry.kind() {
        removed_entry(repo, old_entry, dir, changes)?;
    }
    added_entry(repo, entry, dir, changes)
}

/// Pushes to `changes` the `index.json` that `entry` in `dir` is or holds.
fn added_entry(
    repo: &Repo,
    entry: &TreeEntry<'_>,
    dir: &str,
    changes: &mut Vec<Change>,
) -> anyhow::Result<()> {
    let name = entry_name(entry);
    match entry.kind() {
        Some(ObjectType::Blob) if name == TOC_FILE => {
            changes.push(Change {
                path: format!("{dir}{name}"),
                blob: Some(entry.id()),
            });
            Ok(())
        }
        Some(ObjectType::Tree) => added(
            repo,
            &repo.repo.find_tree(entry.id())?,
            &format!("{dir}{name}/"),
            changes,
        ),
        _ => Ok(()),
    }
}

/// Pushes to `changes` every `index.json` in `tree` and its folders.
fn added(repo: &Repo, tree: &Tree<'_>, dir: &str, changes: &mut Vec<Change>) -> anyhow::Result<()> {
    check_depth(dir)?;
    for entry in tree {
        added_entry(repo, &entry, dir, changes)?;
    }
    Ok(())
}

/// Pushes to `changes` every `index.json` that `entry`, removed from `dir`,
/// was or held.
fn removed_entry(
    repo: &Repo,
    entry: &TreeEntry<'_>,
    dir: &str,
    changes: &mut Vec<Change>,
) -> anyhow::Result<()> {
    let name = entry_name(entry);
    match entry.kind() {
        Some(ObjectType::Blob) if name == TOC_FILE => {
            changes.push(Change {
                path: format!("{dir}{name}"),
                blob: None,
            });
        }
        Some(ObjectType::Tree) => {
            let path = format!("{dir}{name}/");
            check_depth(&path)?;
            for child in &repo.repo.find_tree(entry.id())? {
                removed_entry(repo, &child, &path, changes)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// An error if the folder `dir` is more than [`MAX_FOLDER_DEPTH`] levels
/// deep.
fn check_depth(dir: &str) -> anyhow::Result<()> {
    if dir.matches('/').count() > MAX_FOLDER_DEPTH {
        anyhow::bail!("folder deeper than {MAX_FOLDER_DEPTH} levels: {dir}");
    }
    Ok(())
}

/// Name of `entry`, lossy if it is not UTF-8.
fn entry_name(entry: &TreeEntry<'_>) -> String {
    String::from_utf8_lossy(entry.name_bytes()).into_owned()
}

/// Git's order of folder entries: by name, a folder's name followed by `/`.
fn git_order(left: &TreeEntry<'_>, right: &TreeEntry<'_>) -> Ordering {
    let (left_name, right_name) = (left.name_bytes(), right.name_bytes());
    let common = left_name.len().min(right_name.len());
    let prefix = left_name.get(..common).cmp(&right_name.get(..common));
    if prefix != Ordering::Equal {
        return prefix;
    }
    let next = |name: &[u8], entry: &TreeEntry<'_>| {
        name.get(common)
            .copied()
            .or_else(|| (entry.kind() == Some(ObjectType::Tree)).then_some(b'/'))
    };
    next(left_name, left).cmp(&next(right_name, right))
}

#[cfg(test)]
#[expect(clippy::inline_modules, clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::{check_depth, parse, FileToc, MAX_FOLDER_DEPTH};

    /// `(url, title)` pairs and `(parent, children)` lists, for comparing.
    fn file_toc(titles: &[(&str, &str)], lists: &[(&str, &[&str])]) -> FileToc {
        FileToc {
            titles: titles
                .iter()
                .map(|&(url, title)| (url.to_owned(), title.to_owned()))
                .collect(),
            lists: lists
                .iter()
                .map(|&(parent, children)| {
                    (
                        parent.to_owned(),
                        children.iter().map(|&child| child.to_owned()).collect(),
                    )
                })
                .collect(),
        }
    }

    #[test]
    fn parse_where_subheading_para_and_self_listed_entry_expect_children_of_parent() {
        let cut = parse(
            br#"{"t": "Ch 1", "p": "/1", "c": [
                {"t": "Part A", "et": "subheading", "c": [{"t": "1.1", "p": "/1.1", "c": [
                    {"t": "(a)", "p": "/1.1#(a)", "et": "para"}
                ]}]},
                {"t": "1.2", "p": "/1.2", "c": [{"t": "1.2", "p": "/1.2", "c": [{"p": "/1.2.1"}]}]}
            ]}"#,
        )
        .unwrap();

        assert_eq!(
            cut,
            file_toc(
                &[
                    ("/1", "Ch 1"),
                    ("/1.1", "1.1"),
                    ("/1.2", "1.2"),
                    ("/1.2.1", "")
                ],
                &[("/1", &["/1.1", "/1.2"]), ("/1.2", &["/1.2.1"])]
            )
        );
    }

    #[test]
    fn parse_where_child_has_own_file_expect_no_list_for_it() {
        let cut = parse(br#"{"t": "Library", "p": "/", "c": [{"t": "Code", "p": "/code", "j": "/code/index.json"}]}"#)
            .unwrap();

        assert_eq!(
            cut,
            file_toc(&[("/", "Library"), ("/code", "Code")], &[("/", &["/code"])])
        );
    }

    #[test]
    fn parse_where_child_listed_twice_expect_it_once_in_its_first_place() {
        let cut = parse(
            br#"{"t": "Ord", "p": "/o", "c": [{"t": "1", "p": "/o#1"}, {"t": "3", "p": "/o#3"}, {"t": "4", "p": "/o#4"}, {"t": "3", "p": "/o#3"}]}"#,
        )
        .unwrap();

        assert_eq!(
            cut.lists,
            file_toc(&[], &[("/o", &["/o#1", "/o#3", "/o#4"])]).lists
        );
    }

    #[test]
    fn check_depth_where_folder_deeper_than_the_limit_expect_error() {
        let at_limit = "a/".repeat(MAX_FOLDER_DEPTH);
        let deeper = "a/".repeat(MAX_FOLDER_DEPTH + 1);

        check_depth(&at_limit).unwrap();
        check_depth(&deeper).unwrap_err();
    }

    #[test]
    fn parse_where_top_entry_has_no_url_expect_error() {
        parse(br#"{"t": "x"}"#).unwrap_err();
    }
}
