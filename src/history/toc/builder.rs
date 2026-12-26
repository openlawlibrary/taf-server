//! Builds the table of contents of one publication from its versions, read
//! oldest first.
//!
//! Titles: a row when a url's title differs from its previous one.
//!
//! Positions: each parent keeps one order of its children. A new child is
//! inserted where its version has it and a removed child stays where it was;
//! a version that puts present children in a different order moves them, so
//! the newest order wins. A child gets a row from the version it is first
//! listed under the parent in, and a new row from each version that changes
//! its position. Its last row ends when it is no longer listed there.
use std::collections::{HashMap, HashSet};

use crate::db::models::toc::{Position, Title, Toc};

use super::files::FileToc;

/// Order and membership of one parent's children within the current
/// publication.
#[derive(Default)]
struct Orders {
    /// Every child listed so far, in the latest order.
    order: Vec<usize>,
    /// Each version that reordered the children, with the order just before
    /// it.
    reorders: Vec<(String, Vec<usize>)>,
    /// Children listed in the parent's latest list.
    present: HashSet<usize>,
    /// First version each child was listed in, and the first version after
    /// that it was no longer listed in, if any.
    listed: HashMap<usize, (String, Option<String>)>,
}

impl Orders {
    /// Records that the parent's list in `version` is `children`: a child
    /// starts its range when first listed, and ends it when a later list
    /// leaves it out. A child listed again after leaving reopens its range.
    fn record(&mut self, children: &[usize], version: &str) {
        let now: HashSet<usize> = children.iter().copied().collect();
        for child in self.present.difference(&now) {
            if let Some(range) = self.listed.get_mut(child) {
                range.1 = Some(version.to_owned());
            }
        }
        for &child in children {
            self.listed
                .entry(child)
                .and_modify(|range| range.1 = None)
                .or_insert_with(|| (version.to_owned(), None));
        }
        self.present = now;
    }

    /// Merges `children`, the list in `version`, into the order, keeping the
    /// order before it if it moves a child.
    fn merge(&mut self, children: &[usize], version: &str) {
        if self.order.is_empty() {
            self.order = children.to_vec();
            return;
        }
        let Some(before) = merge(&mut self.order, children) else {
            return;
        };
        // A rebuild of the same version keeps the order before the first.
        if self.reorders.last().is_none_or(|last| last.0 != version) {
            self.reorders.push((version.to_owned(), before));
        }
    }

    /// The rows of each child: one from the version it is first listed in,
    /// and one from each reorder that changes its position. The last ends
    /// when the child is no longer listed.
    fn rows(&self) -> Vec<(usize, String, Option<String>, i64)> {
        let stretches: Vec<Stretch<'_>> = (0..=self.reorders.len())
            .map(|stretch| {
                let next = self.reorders.get(stretch);
                Stretch {
                    start: stretch
                        .checked_sub(1)
                        .and_then(|before| self.reorders.get(before))
                        .map(|reorder| reorder.0.as_str()),
                    end: next.map(|reorder| reorder.0.as_str()),
                    at_of: indexes(next.map_or(&self.order, |reorder| &reorder.1)),
                }
            })
            .collect();
        let mut rows = Vec::new();
        for &child in &self.order {
            let Some(range) = self.listed.get(&child) else {
                continue;
            };
            let first = rows.len();
            let mut last_position = None;
            for stretch in &stretches {
                if stretch.end.is_some_and(|end| range.0.as_str() >= end) {
                    continue;
                }
                if stretch.ends_before(range.1.as_deref()) {
                    break;
                }
                let Some(position) = stretch
                    .at_of
                    .get(&child)
                    .and_then(|&at| i64::try_from(at).ok())
                else {
                    continue;
                };
                if last_position == Some(position) {
                    continue;
                }
                last_position = Some(position);
                let version = stretch
                    .start
                    .filter(|&begin| begin > range.0.as_str())
                    .unwrap_or(&range.0);
                rows.push((child, version.to_owned(), None, position));
            }
            // A row starting where the child is no longer listed, as when a
            // rebuild of a version takes back a child its first build added,
            // never applies.
            if rows.len() > first
                && rows
                    .last()
                    .is_some_and(|row| range.1.as_deref() == Some(row.1.as_str()))
            {
                rows.pop();
            }
            if rows.len() > first {
                if let Some(row) = rows.last_mut() {
                    row.2.clone_from(&range.1);
                }
            }
        }
        rows
    }
}

/// Versions between two reorders of a parent's children, and their order.
struct Stretch<'orders> {
    /// First version, `None` for the publication's first stretch.
    start: Option<&'orders str>,
    /// The version after the last, `None` for the last stretch.
    end: Option<&'orders str>,
    /// Index of each child in the order of these versions.
    at_of: HashMap<usize, usize>,
}

impl Stretch<'_> {
    /// Whether a child no longer listed from `until` is gone before this
    /// stretch starts.
    fn ends_before(&self, until: Option<&str>) -> bool {
        until.is_some_and(|gone| self.start.is_some_and(|begin| gone <= begin))
    }
}

/// Collects the table of contents of one publication.
pub struct Builder {
    /// The publication.
    publication_id: String,
    /// Every url seen.
    urls: Vec<String>,
    /// Index in `urls` of each url.
    index: HashMap<String, usize>,
    /// Titles, a row when one changes.
    titles: Vec<Title>,
    /// Index in `titles` of each url's latest title.
    latest_title: HashMap<usize, usize>,
    /// Order and membership of each parent's children.
    orders: HashMap<usize, Orders>,
}

impl Builder {
    /// A builder for `publication_id`, with nothing read yet.
    pub fn new(publication_id: &str) -> Self {
        Self {
            publication_id: publication_id.to_owned(),
            urls: Vec::new(),
            index: HashMap::new(),
            titles: Vec::new(),
            latest_title: HashMap::new(),
            orders: HashMap::new(),
        }
    }

    /// Adds `files`, all the files of the publication's first version or the
    /// files changed since the previous version, as of `version`.
    pub fn add_version<'file, Files>(&mut self, version: &str, files: Files)
    where
        Files: IntoIterator<Item = &'file FileToc>,
    {
        for file in files {
            for titled in &file.titles {
                self.set_title(&titled.0, &titled.1, version);
            }
            for list in &file.lists {
                self.set_children(&list.0, &list.1, version);
            }
        }
    }

    /// Ends, as of `version`, the ranges of the children of `parents`, which
    /// no file lists any more: their lists are gone with them.
    pub fn end_lists(&mut self, version: &str, parents: &[String]) {
        for parent in parents {
            let Some(&parent_at) = self.index.get(parent) else {
                continue;
            };
            if let Some(orders) = self.orders.get_mut(&parent_at) {
                orders.record(&[], version);
            }
        }
    }

    /// The table of contents of the publication.
    #[must_use]
    pub fn finish(self) -> Toc {
        let mut parents: Vec<(usize, Orders)> = self.orders.into_iter().collect();
        parents.sort_by_key(|&(parent, _)| parent);
        let mut positions = Vec::new();
        for (parent, orders) in parents {
            positions.extend(orders.rows().into_iter().map(
                |(url, version, valid_until, position)| Position {
                    url,
                    parent,
                    publication_id: self.publication_id.clone(),
                    version,
                    valid_until,
                    position,
                },
            ));
        }
        Toc {
            urls: self.urls,
            titles: self.titles,
            positions,
        }
    }

    /// Index of `url`, added if new.
    fn url_index(&mut self, url: &str) -> usize {
        if let Some(&at) = self.index.get(url) {
            return at;
        }
        let at = self.urls.len();
        self.urls.push(url.to_owned());
        self.index.insert(url.to_owned(), at);
        at
    }

    /// Records `title` for `url` from `version` if it differs from its latest
    /// title. A second title in the same version, from a rebuild, replaces
    /// the first.
    fn set_title(&mut self, url: &str, title: &str, version: &str) {
        let url_at = self.url_index(url);
        if let Some(latest) = self
            .latest_title
            .get(&url_at)
            .and_then(|&row| self.titles.get_mut(row))
        {
            if latest.title == title {
                return;
            }
            if latest.version == version {
                title.clone_into(&mut latest.title);
                return;
            }
        }
        self.latest_title.insert(url_at, self.titles.len());
        self.titles.push(Title {
            url: url_at,
            publication_id: self.publication_id.clone(),
            version: version.to_owned(),
            title: title.to_owned(),
        });
    }

    /// Merges `children` of `parent` as of `version`.
    fn set_children(&mut self, parent: &str, children: &[String], version: &str) {
        let parent_at = self.url_index(parent);
        let listed: Vec<usize> = children.iter().map(|child| self.url_index(child)).collect();
        let orders = self.orders.entry(parent_at).or_default();
        orders.record(&listed, version);
        orders.merge(&listed, version);
    }
}

/// Merges `version`, one version's children in order, into `order`: a new
/// child goes before the next child of `version` already in `order`, so it
/// follows any removed children of its previous sibling, and a child found
/// before its previous sibling moves right after it. Returns `order` as it
/// was before, if a child moved.
fn merge(order: &mut Vec<usize>, version: &[usize]) -> Option<Vec<usize>> {
    let mut at_of = indexes(order);
    if in_order(&at_of, version) {
        return None;
    }
    let before = order.clone();
    let mut moved = false;
    // Index in `order` of the previous child of `version`.
    let mut previous: Option<usize> = None;
    for (index, &url) in version.iter().enumerate() {
        let after = |at: usize| previous.is_none_or(|before_at| at > before_at);
        match at_of.get(&url).copied() {
            Some(at) if after(at) => previous = Some(at),
            Some(at) => {
                moved = true;
                let child = order.remove(at);
                let to = previous.unwrap_or_default();
                order.insert(to, child);
                at_of = indexes(order);
                previous = Some(to);
            }
            None => {
                let next = version
                    .get(index + 1..)
                    .unwrap_or_default()
                    .iter()
                    .filter_map(|next_url| at_of.get(next_url).copied())
                    .find(|&next_at| after(next_at));
                let to = next.unwrap_or(order.len());
                order.insert(to, url);
                at_of = indexes(order);
                previous = Some(to);
            }
        }
    }
    moved.then_some(before)
}

/// Index of each url in `order`.
fn indexes(order: &[usize]) -> HashMap<usize, usize> {
    order
        .iter()
        .enumerate()
        .map(|(at, &url)| (url, at))
        .collect()
}

/// Whether every url of `version` is in `order` already, in the same order.
fn in_order(at_of: &HashMap<usize, usize>, version: &[usize]) -> bool {
    let mut previous: Option<usize> = None;
    for url in version {
        match at_of.get(url) {
            Some(&at) if previous.is_none_or(|before| at > before) => previous = Some(at),
            _ => return false,
        }
    }
    true
}

#[cfg(test)]
#[expect(clippy::inline_modules, clippy::indexing_slicing, reason = "tests")]
mod tests {
    use super::{merge, Builder};
    use crate::db::models::toc::Toc;
    use crate::history::toc::files::FileToc;

    /// A file listing `parent`'s children.
    fn file(parent: &str, children: &[&str]) -> FileToc {
        FileToc {
            titles: Vec::new(),
            lists: vec![(
                parent.to_owned(),
                children.iter().map(|&child| child.to_owned()).collect(),
            )],
        }
    }

    /// A file with one url and title.
    fn titled(url: &str, title: &str) -> FileToc {
        FileToc {
            titles: vec![(url.to_owned(), title.to_owned())],
            lists: Vec::new(),
        }
    }

    /// The table of contents of `versions` of publication `P1`.
    fn toc_of(versions: &[(&str, FileToc)]) -> Toc {
        let mut cut = Builder::new("P1");
        for entry in versions {
            cut.add_version(entry.0, [&entry.1]);
        }
        cut.finish()
    }

    /// `(version, title)` rows.
    fn titles(toc: &Toc) -> Vec<(&str, &str)> {
        toc.titles
            .iter()
            .map(|row| (row.version.as_str(), row.title.as_str()))
            .collect()
    }

    /// A position row: parent url, version, valid until and position.
    type Row<'toc> = (&'toc str, &'toc str, Option<&'toc str>, i64);

    /// The position rows of `child`, sorted.
    fn rows<'toc>(toc: &'toc Toc, child: &str) -> Vec<Row<'toc>> {
        let mut found: Vec<Row<'toc>> = toc
            .positions
            .iter()
            .filter(|row| toc.urls[row.url] == child)
            .map(|row| {
                (
                    toc.urls[row.parent].as_str(),
                    row.version.as_str(),
                    row.valid_until.as_deref(),
                    row.position,
                )
            })
            .collect();
        found.sort_unstable();
        found
    }

    #[test]
    fn add_version_where_title_changes_and_back_expect_a_row_per_change() {
        let cut = toc_of(&[
            ("2021-01-01", titled("/test/url", "Test URL1")),
            ("2022-01-01", titled("/test/url", "Test URL1")),
            ("2023-01-01", titled("/test/url", "Test URL2")),
            ("2025-01-01", titled("/test/url", "Test URL1")),
        ]);

        assert_eq!(
            titles(&cut),
            vec![
                ("2021-01-01", "Test URL1"),
                ("2023-01-01", "Test URL2"),
                ("2025-01-01", "Test URL1")
            ]
        );
    }

    #[test]
    fn add_version_where_title_rebuilt_on_same_version_expect_last_title() {
        let cut = toc_of(&[
            ("2021-01-01", titled("/a", "Old")),
            ("2022-01-01", titled("/a", "Typo")),
            ("2022-01-01", titled("/a", "Fixed")),
        ]);

        assert_eq!(
            titles(&cut),
            vec![("2021-01-01", "Old"), ("2022-01-01", "Fixed")]
        );
    }

    #[test]
    fn add_version_where_children_added_and_removed_expect_one_row_each() {
        let cut = toc_of(&[
            ("2021-01-01", file("/p", &["A", "B", "C", "D"])),
            ("2022-01-01", file("/p", &["A", "E", "B", "C", "D"])),
            ("2023-01-01", file("/p", &["A", "E", "B", "C", "G", "D"])),
            ("2024-01-01", file("/p", &["A", "C", "D"])),
        ]);

        assert_eq!(rows(&cut, "A"), vec![("/p", "2021-01-01", None, 0)]);
        assert_eq!(
            rows(&cut, "E"),
            vec![("/p", "2022-01-01", Some("2024-01-01"), 1)]
        );
        assert_eq!(
            rows(&cut, "B"),
            vec![("/p", "2021-01-01", Some("2024-01-01"), 2)]
        );
        assert_eq!(
            rows(&cut, "G"),
            vec![("/p", "2023-01-01", Some("2024-01-01"), 4)]
        );
        assert_eq!(rows(&cut, "D"), vec![("/p", "2021-01-01", None, 5)]);
    }

    #[test]
    fn add_version_where_children_swap_expect_new_rows_where_positions_change() {
        let cut = toc_of(&[
            ("2021-01-01", file("/p", &["A", "B", "C", "D"])),
            ("2022-01-01", file("/p", &["A", "C", "B", "D"])),
            ("2023-01-01", file("/p", &["A", "C", "B", "E", "D"])),
        ]);

        assert_eq!(rows(&cut, "A"), vec![("/p", "2021-01-01", None, 0)]);
        assert_eq!(
            rows(&cut, "B"),
            vec![("/p", "2021-01-01", None, 1), ("/p", "2022-01-01", None, 2)]
        );
        assert_eq!(
            rows(&cut, "C"),
            vec![("/p", "2021-01-01", None, 2), ("/p", "2022-01-01", None, 1)]
        );
        assert_eq!(rows(&cut, "E"), vec![("/p", "2023-01-01", None, 3)]);
        assert_eq!(
            rows(&cut, "D"),
            vec![("/p", "2021-01-01", None, 3), ("/p", "2022-01-01", None, 4)]
        );
    }

    #[test]
    fn add_version_where_child_moves_to_another_parent_expect_old_row_ended_and_new_row() {
        let mut cut = Builder::new("P1");
        cut.add_version(
            "2021-01-01",
            [
                &file("/pending", &["/a", "/law"]),
                &file("/effective", &["/b"]),
            ],
        );
        cut.add_version(
            "2023-02-01",
            [
                &file("/pending", &["/a"]),
                &file("/effective", &["/b", "/law"]),
            ],
        );
        let toc = cut.finish();

        assert_eq!(
            rows(&toc, "/law"),
            vec![
                ("/effective", "2023-02-01", None, 1),
                ("/pending", "2021-01-01", Some("2023-02-01"), 1)
            ]
        );
    }

    #[test]
    fn end_lists_where_parent_gone_expect_its_children_rows_ended() {
        let mut cut = Builder::new("P1");
        cut.add_version("2021-01-01", [&file("/effective", &["/law"])]);
        cut.add_version("2023-05-16", [&file("/permanent", &["/law"])]);
        cut.end_lists("2023-05-16", &["/effective".to_owned()]);
        let toc = cut.finish();

        assert_eq!(
            rows(&toc, "/law"),
            vec![
                ("/effective", "2021-01-01", Some("2023-05-16"), 0),
                ("/permanent", "2023-05-16", None, 0)
            ]
        );
    }

    #[test]
    fn add_version_where_child_removed_then_listed_again_expect_one_open_row() {
        let cut = toc_of(&[
            ("2021-01-01", file("/p", &["A", "B"])),
            ("2022-01-01", file("/p", &["A"])),
            ("2023-01-01", file("/p", &["A", "B"])),
        ]);

        assert_eq!(rows(&cut, "B"), vec![("/p", "2021-01-01", None, 1)]);
    }

    #[test]
    fn add_version_where_rebuild_takes_back_a_new_child_expect_no_row_for_it() {
        let cut = toc_of(&[
            ("2021-01-01", file("/p", &["A"])),
            ("2022-01-01", file("/p", &["A", "B"])),
            ("2022-01-01", file("/p", &["A"])),
        ]);

        assert_eq!(rows(&cut, "B"), Vec::new());
        assert_eq!(rows(&cut, "A"), vec![("/p", "2021-01-01", None, 0)]);
    }

    #[test]
    fn merge_where_child_moves_expect_newer_order_and_order_before() {
        let mut order = vec![1, 2, 3];

        assert_eq!(merge(&mut order, &[3, 1, 2]), Some(vec![1, 2, 3]));
        assert_eq!(order, vec![3, 1, 2]);
    }

    #[test]
    fn merge_where_child_only_added_expect_no_order_before() {
        let mut order = vec![1, 2, 3];

        assert_eq!(merge(&mut order, &[1, 4, 2, 3]), None);
        assert_eq!(order, vec![1, 4, 2, 3]);
    }
}
