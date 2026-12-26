//! Builds the table of contents of one publication from its versions, read
//! oldest first.
//!
//! Titles: each url has a stack of `(version, title)`; a title is pushed when
//! it differs from the url's latest.
//!
//! Positions: each parent has a stack of orders, its children in an ordered
//! map to the versions each has a position row from. A child keeps its place
//! once seen, also after it is removed. A version whose list keeps the known
//! children in the same order only inserts its new children; one that puts
//! them in another order pushes its list as a new map.
//!
//! A child's newest row gives its parent. A child that moves to another
//! parent gets a row there from the move, and one more row under its old
//! parent if it moves back. A child listed under two parents at once that
//! one of them drops gets a row under the other from that version, though
//! the other's file does not change; its title is settled the same way.
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::mem;

use indexmap::{IndexMap, IndexSet};

use crate::db::models::toc::{Position, Title, Toc};

use super::files::FileToc;

/// Collects the table of contents of one publication.
#[derive(Default)]
pub struct Builder {
    /// Every url seen; titles and positions refer to a url by its index.
    urls: IndexSet<String>,
    /// Each url's titles, oldest first: `(version, title)`.
    titles: BTreeMap<usize, Vec<(String, String)>>,
    /// Each parent's orders of children, oldest first.
    orders: BTreeMap<usize, Vec<Order>>,
    /// What each file, by path, lists in the version read last.
    files: HashMap<String, Listing>,
    /// Each url's titles in the files of the version read last, one per file
    /// entry.
    current_titles: HashMap<usize, Vec<String>>,
    /// Each child's place under every parent it was ever listed under.
    places: HashMap<usize, BTreeMap<usize, Place>>,
    /// Urls a file of the version being read no longer lists as it did.
    unsettled: BTreeSet<usize>,
}

/// What one file lists.
#[derive(Default)]
struct Listing {
    /// Each url and its title.
    titles: Vec<(usize, String)>,
    /// Each child and its parent.
    children: Vec<(usize, usize)>,
}

/// A child's place under one parent.
#[derive(Default)]
struct Place {
    /// Version of its newest position row there.
    newest: String,
    /// How many files list it there now; 0 once it is removed.
    listed_in: usize,
}

/// A parent's children in order, each with the versions it has a row from:
/// the one it was added in, then each one it moved back to the parent in.
type Order = IndexMap<usize, Vec<String>>;

impl Builder {
    /// Adds `file` at `path`, one that `version` adds or changes. Versions
    /// are added oldest first, each closed with [`Self::end_version`].
    pub fn add_file(&mut self, version: &str, path: &str, file: &FileToc) {
        let mut listing = Listing::default();
        for titled in &file.titles {
            let url = self.set_title(&titled.0, &titled.1, version);
            self.current_titles
                .entry(url)
                .or_default()
                .push(titled.1.clone());
            listing.titles.push((url, titled.1.clone()));
        }
        for list in &file.lists {
            self.set_children(&list.0, &list.1, version, &mut listing);
        }
        // After the new listing is counted, so what both list stays listed.
        if let Some(old) = self.files.insert(path.to_owned(), listing) {
            self.forget(old);
        }
    }

    /// Removes the file at `path`: what only it listed is listed no more.
    pub fn remove_file(&mut self, path: &str) {
        if let Some(old) = self.files.remove(path) {
            self.forget(old);
        }
    }

    /// Removes every file whose path is not in `paths`.
    pub fn retain_files(&mut self, paths: &HashSet<&str>) {
        let gone: Vec<String> = self
            .files
            .keys()
            .filter(|path| !paths.contains(path.as_str()))
            .cloned()
            .collect();
        for path in gone {
            self.remove_file(&path);
        }
    }

    /// Closes `version`, once all its files are added and removed: a url
    /// that lost one of its listings takes its parent and its title from
    /// those left. One listed nowhere any more keeps what it had.
    pub fn end_version(&mut self, version: &str) {
        for url in mem::take(&mut self.unsettled) {
            self.settle_parent(url, version);
            self.settle_title(url, version);
        }
    }

    /// The table of contents of the publication: a title row per entry of a
    /// url's stack, and a position row per version of each child of each
    /// order of a parent's stack.
    #[must_use]
    pub fn finish(self) -> Toc {
        let mut titles: Vec<Title> = Vec::new();
        for (&url, stack) in &self.titles {
            titles.extend(stack.iter().map(|entry| Title {
                url,
                version: entry.0.clone(),
                title: entry.1.clone(),
            }));
        }
        let mut positions: Vec<Position> = Vec::new();
        for (&parent, stack) in &self.orders {
            for order in stack {
                for (at, (&url, versions)) in order.iter().enumerate() {
                    let Ok(position) = i64::try_from(at) else {
                        continue;
                    };
                    positions.extend(versions.iter().map(|version| Position {
                        url,
                        parent,
                        version: version.clone(),
                        position,
                    }));
                }
            }
        }
        Toc {
            urls: self.urls.into_iter().collect(),
            titles,
            positions,
        }
    }

    /// Index of `url`, added if new.
    fn url(&mut self, url: &str) -> usize {
        match self.urls.get_index_of(url) {
            Some(at) => at,
            None => self.urls.insert_full(url.to_owned()).0,
        }
    }

    /// Pushes `title` on `url`'s stack, and returns the url's index.
    fn set_title(&mut self, url: &str, title: &str, version: &str) -> usize {
        let at = self.url(url);
        push_title(self.titles.entry(at).or_default(), title, version);
        at
    }

    /// Adds `parent`'s list of `children` in `version`: its new children go
    /// into the latest order, or the list becomes a new order if it puts the
    /// known children in another order. A child back under `parent` after
    /// it was listed elsewhere gets a row from `version`.
    fn set_children(
        &mut self,
        parent: &str,
        children: &[String],
        version: &str,
        listing: &mut Listing,
    ) {
        let parent_at = self.url(parent);
        let list: Vec<usize> = children.iter().map(|child| self.url(child)).collect();
        let stack = self.orders.entry(parent_at).or_default();
        let inserted = stack
            .last_mut()
            .is_some_and(|latest| insert_new(latest, &list, version));
        if !inserted {
            stack.push(
                list.iter()
                    .map(|&child| (child, vec![version.to_owned()]))
                    .collect(),
            );
        }
        let Some(order) = stack.last_mut() else {
            return;
        };
        for child in list {
            listing.children.push((child, parent_at));
            let Some(versions) = order.get_mut(&child) else {
                continue;
            };
            let places = self.places.entry(child).or_default();
            let elsewhere = newest_row(places, |at, _| at != parent_at);
            let place = places.entry(parent_at).or_default();
            if place.listed_in == 0 && versions.last().map(String::as_str) < elsewhere.as_deref() {
                versions.push(version.to_owned());
            }
            place.listed_in = place.listed_in.saturating_add(1);
            if let Some(last) = versions.last() {
                last.clone_into(&mut place.newest);
            }
        }
    }

    /// Uncounts what a file listed before it changed or was removed.
    fn forget(&mut self, old: Listing) {
        for (url, title) in old.titles {
            if let Some(titles) = self.current_titles.get_mut(&url) {
                if let Some(at) = titles.iter().position(|current| *current == title) {
                    titles.swap_remove(at);
                }
            }
            self.unsettled.insert(url);
        }
        for (child, parent) in old.children {
            if let Some(place) = self
                .places
                .get_mut(&child)
                .and_then(|places| places.get_mut(&parent))
            {
                place.listed_in = place.listed_in.saturating_sub(1);
            }
            self.unsettled.insert(child);
        }
    }

    /// Gives `child` a row from `version` under a parent that still lists
    /// it, if a parent that does not has a row as new as any of those.
    fn settle_parent(&mut self, child: usize, version: &str) {
        let Some(places) = self.places.get_mut(&child) else {
            return;
        };
        let dropped = newest_row(places, |_, place| place.listed_in == 0);
        let Some(dropped_row) = dropped else {
            return;
        };
        let Some((&parent, place)) = places
            .iter_mut()
            .filter(|entry| entry.1.listed_in > 0)
            .max_by(|left, right| left.1.newest.cmp(&right.1.newest))
        else {
            return;
        };
        if place.newest > dropped_row || place.newest == version {
            return;
        }
        if let Some(versions) = self
            .orders
            .get_mut(&parent)
            .and_then(|stack| stack.last_mut())
            .and_then(|order| order.get_mut(&child))
        {
            versions.push(version.to_owned());
            version.clone_into(&mut place.newest);
        }
    }

    /// Gives `url` a title a file still lists it with, if its latest is not
    /// one of them.
    fn settle_title(&mut self, url: usize, version: &str) {
        let (Some(current), Some(stack)) =
            (self.current_titles.get(&url), self.titles.get_mut(&url))
        else {
            return;
        };
        let is_current = stack
            .last()
            .is_some_and(|latest| current.contains(&latest.1));
        if let (false, Some(title)) = (is_current, current.last()) {
            push_title(stack, title, version);
        }
    }
}

/// Version of the newest row of the `places` that `wanted` picks by parent.
fn newest_row<Wanted: Fn(usize, &Place) -> bool>(
    places: &BTreeMap<usize, Place>,
    wanted: Wanted,
) -> Option<String> {
    places
        .iter()
        .filter(|entry| wanted(*entry.0, entry.1))
        .map(|entry| &entry.1.newest)
        .max()
        .cloned()
}

/// Pushes `title` on `stack` if it differs from the latest. A second title in
/// one version replaces the first, and leaves no row if that takes the url
/// back to the title it had.
fn push_title(stack: &mut Vec<(String, String)>, title: &str, version: &str) {
    match stack.last() {
        Some(latest) if latest.1 == title => return,
        Some(latest) if latest.0 == version => {
            stack.pop();
        }
        _ => {}
    }
    if stack.last().is_none_or(|latest| latest.1 != title) {
        stack.push((version.to_owned(), title.to_owned()));
    }
}

/// Inserts the children of `list` that are not in `order` yet, each before
/// the next child of `list` that is and added in `version`, and returns
/// `true`; or returns `false`, changing nothing, if `list` has children of
/// `order` in another order, which includes a removed child listed again
/// somewhere else.
fn insert_new(order: &mut Order, list: &[usize], version: &str) -> bool {
    let known: Vec<usize> = list
        .iter()
        .filter_map(|child| order.get_index_of(child))
        .collect();
    if !known.is_sorted() {
        return false;
    }
    // From the end, so a child goes before the next known one in `list`.
    let mut before = order.len();
    for &child in list.iter().rev() {
        match order.get_index_of(&child) {
            Some(at) => before = at,
            None => {
                order.shift_insert(before, child, vec![version.to_owned()]);
            }
        }
    }
    true
}

#[cfg(test)]
#[expect(clippy::inline_modules, clippy::indexing_slicing, reason = "tests")]
mod tests {
    use std::collections::HashSet;

    use super::{insert_new, Builder, Order};
    use crate::db::models::toc::Toc;
    use crate::history::toc::files::FileToc;

    /// A file with `parent`'s title and its children.
    fn listing(parent: &str, title: &str, children: &[&str]) -> FileToc {
        FileToc {
            titles: vec![(parent.to_owned(), title.to_owned())],
            lists: vec![(
                parent.to_owned(),
                children.iter().map(|&child| child.to_owned()).collect(),
            )],
        }
    }

    /// The table of contents of `files`, each with its version, oldest
    /// first. A file's path is the url of its top entry.
    fn toc_of(files: &[(&str, FileToc)]) -> Toc {
        let mut cut = Builder::default();
        for version in files.chunk_by(|left, right| left.0 == right.0) {
            for entry in version {
                cut.add_file(entry.0, &entry.1.titles[0].0, &entry.1);
            }
            cut.end_version(version[0].0);
        }
        cut.finish()
    }

    /// A file of `parent`, titled as its url, with one `child` titled
    /// `title`.
    fn with_child(parent: &str, child: &str, title: &str) -> FileToc {
        let mut file = listing(parent, parent, &[child]);
        file.titles.push((child.to_owned(), title.to_owned()));
        file
    }

    /// `(version, title)` rows of `url`, oldest first.
    fn titles<'toc>(toc: &'toc Toc, url: &str) -> Vec<(&'toc str, &'toc str)> {
        let mut found: Vec<(&str, &str)> = toc
            .titles
            .iter()
            .filter(|row| toc.urls[row.url] == url)
            .map(|row| (row.version.as_str(), row.title.as_str()))
            .collect();
        found.sort_unstable();
        found
    }

    /// `parent`'s position rows as `(version, position, child)`, sorted.
    fn rows<'toc>(toc: &'toc Toc, parent: &str) -> Vec<(&'toc str, i64, &'toc str)> {
        let mut found: Vec<(&str, i64, &str)> = toc
            .positions
            .iter()
            .filter(|row| toc.urls[row.parent] == parent)
            .map(|row| {
                (
                    row.version.as_str(),
                    row.position,
                    toc.urls[row.url].as_str(),
                )
            })
            .collect();
        found.sort_unstable();
        found
    }

    /// An order of `children`, all added in 2021.
    fn known(children: &[usize]) -> Order {
        children
            .iter()
            .map(|&child| (child, vec!["2021".to_owned()]))
            .collect()
    }

    #[test]
    fn add_file_where_title_changes_and_back_expect_a_row_per_change() {
        let cut = toc_of(&[
            ("2021", listing("/t", "Test URL1", &[])),
            ("2022", listing("/t", "Test URL1", &[])),
            ("2023", listing("/t", "Test URL2", &[])),
            ("2025", listing("/t", "Test URL1", &[])),
        ]);

        assert_eq!(
            titles(&cut, "/t"),
            vec![
                ("2021", "Test URL1"),
                ("2023", "Test URL2"),
                ("2025", "Test URL1")
            ]
        );
    }

    #[test]
    fn add_file_where_children_added_and_removed_expect_one_order_rows_from_when_added() {
        let cut = toc_of(&[
            ("2021", listing("/p", "P", &["A", "B", "C", "D"])),
            ("2022", listing("/p", "P", &["A", "E", "B", "C", "D"])),
            ("2023", listing("/p", "P", &["A", "E", "B", "C", "G", "D"])),
            ("2024", listing("/p", "P", &["A", "C", "D"])),
        ]);

        assert_eq!(
            rows(&cut, "/p"),
            vec![
                ("2021", 0, "A"),
                ("2021", 2, "B"),
                ("2021", 3, "C"),
                ("2021", 5, "D"),
                ("2022", 1, "E"),
                ("2023", 4, "G")
            ]
        );
    }

    #[test]
    fn add_file_where_children_swap_expect_new_order_from_that_version() {
        let cut = toc_of(&[
            ("2021", listing("/p", "P", &["A", "B", "C"])),
            ("2022", listing("/p", "P", &["A", "C", "B"])),
            ("2023", listing("/p", "P", &["A", "C", "B", "E"])),
        ]);

        assert_eq!(
            rows(&cut, "/p"),
            vec![
                ("2021", 0, "A"),
                ("2021", 1, "B"),
                ("2021", 2, "C"),
                ("2022", 0, "A"),
                ("2022", 1, "C"),
                ("2022", 2, "B"),
                ("2023", 3, "E")
            ]
        );
    }

    #[test]
    fn add_file_where_removed_child_returns_elsewhere_expect_new_order() {
        let cut = toc_of(&[
            ("2021", listing("/p", "P", &["A", "B", "C"])),
            ("2022", listing("/p", "P", &["A", "C"])),
            ("2023", listing("/p", "P", &["A", "C", "B"])),
        ]);

        assert_eq!(
            rows(&cut, "/p"),
            vec![
                ("2021", 0, "A"),
                ("2021", 1, "B"),
                ("2021", 2, "C"),
                ("2023", 0, "A"),
                ("2023", 1, "C"),
                ("2023", 2, "B")
            ]
        );
    }

    #[test]
    fn add_file_where_removed_child_returns_in_its_place_expect_same_order() {
        let cut = toc_of(&[
            ("2021", listing("/p", "P", &["A", "B", "C"])),
            ("2022", listing("/p", "P", &["A", "C"])),
            ("2023", listing("/p", "P", &["A", "B", "C"])),
        ]);

        assert_eq!(
            rows(&cut, "/p"),
            vec![("2021", 0, "A"), ("2021", 1, "B"), ("2021", 2, "C")]
        );
    }

    #[test]
    fn add_file_where_child_moves_into_existing_parent_expect_row_from_the_move() {
        let toc = toc_of(&[
            ("2021", listing("/effective", "Effective", &["/law"])),
            ("2021", listing("/permanent", "Permanent", &["/b"])),
            ("2023", listing("/permanent", "Permanent", &["/b", "/law"])),
        ]);

        assert_eq!(rows(&toc, "/effective"), vec![("2021", 0, "/law")]);
        assert_eq!(
            rows(&toc, "/permanent"),
            vec![("2021", 0, "/b"), ("2023", 1, "/law")]
        );
    }

    #[test]
    fn add_file_where_child_moves_away_and_back_expect_row_from_the_return() {
        let toc = toc_of(&[
            ("2021", listing("/ch", "Chapter", &["/a", "/s"])),
            ("2023", listing("/ch", "Chapter", &["/a"])),
            ("2023", listing("/sub", "Subchapter", &["/s"])),
            ("2025", listing("/ch", "Chapter", &["/a", "/s"])),
            ("2026", listing("/ch", "Chapter", &["/a", "/s"])),
        ]);

        assert_eq!(
            rows(&toc, "/ch"),
            vec![("2021", 0, "/a"), ("2021", 1, "/s"), ("2025", 1, "/s")]
        );
        assert_eq!(rows(&toc, "/sub"), vec![("2023", 0, "/s")]);
    }

    #[test]
    fn add_file_where_child_always_under_two_parents_expect_no_repeated_rows() {
        let toc = toc_of(&[
            ("2021", listing("/a", "A", &["/s"])),
            ("2021", listing("/b", "B", &["/s"])),
            ("2022", listing("/a", "A", &["/s"])),
            ("2023", listing("/b", "B", &["/s"])),
        ]);

        assert_eq!(rows(&toc, "/a"), vec![("2021", 0, "/s")]);
        assert_eq!(rows(&toc, "/b"), vec![("2021", 0, "/s")]);
    }

    #[test]
    fn add_file_where_one_of_two_parents_drops_child_expect_row_and_title_of_the_other() {
        let toc = toc_of(&[
            ("2021", with_child("/ch", "/s", "Real")),
            ("2022", with_child("/99", "/s", "Temporary")),
            ("2023", listing("/99", "/99", &[])),
        ]);

        assert_eq!(
            rows(&toc, "/ch"),
            vec![("2021", 0, "/s"), ("2023", 0, "/s")]
        );
        assert_eq!(rows(&toc, "/99"), vec![("2022", 0, "/s")]);
        assert_eq!(
            titles(&toc, "/s"),
            vec![("2021", "Real"), ("2022", "Temporary"), ("2023", "Real")]
        );
    }

    #[test]
    fn add_file_where_both_parents_since_first_version_and_one_drops_expect_row_of_the_other() {
        let toc = toc_of(&[
            ("2021", listing("/99", "99", &["/s"])),
            ("2021", listing("/ch", "Chapter", &["/s"])),
            ("2023", listing("/99", "99", &[])),
        ]);

        assert_eq!(
            rows(&toc, "/ch"),
            vec![("2021", 0, "/s"), ("2023", 0, "/s")]
        );
    }

    #[test]
    fn remove_file_where_child_listed_elsewhere_expect_row_of_the_other() {
        let mut cut = Builder::default();
        cut.add_file("2021", "ch", &with_child("/ch", "/s", "Real"));
        cut.add_file("2021", "99", &with_child("/99", "/s", "Temporary"));
        cut.end_version("2021");
        cut.remove_file("99");
        cut.end_version("2023");
        let toc = cut.finish();

        assert_eq!(
            rows(&toc, "/ch"),
            vec![("2021", 0, "/s"), ("2023", 0, "/s")]
        );
        assert_eq!(
            titles(&toc, "/s"),
            vec![("2021", "Temporary"), ("2023", "Real")]
        );
    }

    #[test]
    fn remove_file_where_child_listed_nowhere_else_expect_it_kept() {
        let mut cut = Builder::default();
        cut.add_file("2021", "ch", &with_child("/ch", "/s", "Real"));
        cut.end_version("2021");
        cut.retain_files(&HashSet::new());
        cut.end_version("2023");
        let toc = cut.finish();

        assert_eq!(rows(&toc, "/ch"), vec![("2021", 0, "/s")]);
        assert_eq!(titles(&toc, "/s"), vec![("2021", "Real")]);
    }

    #[test]
    fn add_file_where_two_titles_in_one_version_end_as_before_expect_no_repeated_row() {
        let toc = toc_of(&[
            ("2021", listing("/a", "A", &[])),
            ("2022", with_child("/p", "/a", "B")),
            ("2022", listing("/a", "A", &["/x"])),
        ]);

        assert_eq!(titles(&toc, "/a"), vec![("2021", "A")]);
    }

    #[test]
    fn insert_new_where_known_children_in_order_expect_new_ones_placed() {
        let mut order = known(&[1, 2, 3]);

        assert!(insert_new(&mut order, &[1, 4, 5, 3, 6], "2022"));
        assert_eq!(
            order.keys().copied().collect::<Vec<_>>(),
            vec![1, 2, 4, 5, 3, 6]
        );
        assert_eq!(order.get(&4), Some(&vec!["2022".to_owned()]));
    }

    #[test]
    fn insert_new_where_known_children_reordered_expect_false_and_unchanged() {
        let mut order = known(&[1, 2, 3]);

        assert!(!insert_new(&mut order, &[3, 1, 4], "2022"));
        assert_eq!(order.keys().copied().collect::<Vec<_>>(), vec![1, 2, 3]);
    }
}
