//! Nests a flat list of changes into the menu by URL.
//!
//! Separators are `/`, `#` and `.`. Only URLs that are elements become
//! levels, so path segments like `/us` are skipped.

use std::{
    collections::{BTreeMap, HashSet},
    mem,
};

use crate::db::models::status::Status;

use super::response::Node;

/// Token for an unrecognized status.
const UNKNOWN_STATUS_TOKEN: &str = "unknown";

/// One change to place in the menu.
#[derive(Debug, Clone)]
pub struct Change {
    /// Element URL.
    pub url: String,
    /// Recorded title.
    pub title: Option<String>,
    /// Raw status values.
    pub statuses: Vec<i64>,
    /// Collection or document element.
    pub is_collection: bool,
}

/// A menu node during construction.
#[derive(Debug, Clone)]
pub struct Entry {
    /// Element URL.
    pub url: String,
    /// Parent URL, `None` at the top level.
    pub parent: Option<String>,
    /// Recorded title.
    pub title: Option<String>,
    /// Status tokens.
    pub statuses: Vec<String>,
    /// Collection or document element.
    pub is_collection: bool,
    /// A descendant changed.
    pub has_deeper: bool,
    /// This element itself changed.
    pub is_change: bool,
}

impl Entry {
    /// An empty entry.
    fn new(url: String, parent: Option<String>) -> Self {
        Self {
            url,
            parent,
            title: None,
            statuses: Vec::new(),
            is_collection: false,
            has_deeper: false,
            is_change: false,
        }
    }
}

/// Sorted, deduplicated status tokens. Unknown values become `unknown`.
#[must_use]
pub fn status_tokens(statuses: &[i64]) -> Vec<String> {
    let mut tokens: Vec<String> = statuses
        .iter()
        .map(|value| {
            Status::from_int(*value).map_or_else(
                || UNKNOWN_STATUS_TOKEN.to_owned(),
                |status| status.as_api_str().to_owned(),
            )
        })
        .collect();
    tokens.sort();
    tokens.dedup();
    tokens
}

/// URLs between `base` and `url`, ending with `url`.
///
/// `None` if `url` is not below `base`; empty if it is `base`.
#[must_use]
pub fn candidates(base: &str, url: &str) -> Option<Vec<String>> {
    let rest = url.strip_prefix(base)?;
    if rest.is_empty() || rest == "/" {
        return Some(Vec::new());
    }
    if !rest.starts_with(['/', '#', '.']) {
        return None;
    }
    let mut cuts: Vec<String> = Vec::new();
    for (offset, character) in rest.char_indices() {
        if offset > 0 && matches!(character, '/' | '#' | '.') {
            if let Some(part) = rest.get(..offset) {
                cuts.push(format!("{base}{part}"));
            }
        }
    }
    cuts.push(url.to_owned());
    Some(cuts)
}

/// `text` with the characters HTML gives meaning to escaped, as the
/// versions messages are, so a client can insert a title as HTML.
fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

/// Last URL segment, used when there is no title.
fn fallback_title(url: &str) -> String {
    url.rsplit(['/', '#'])
        .next()
        .filter(|part| !part.is_empty())
        .unwrap_or(url)
        .to_owned()
}

/// Menu entries by URL. `real` holds the URLs that are elements.
///
/// Changes deeper than `depth` are left out; their ancestors are marked as
/// having changes below.
#[must_use]
pub fn collect(
    root: &str,
    depth: usize,
    changes: &[Change],
    real: &HashSet<String>,
) -> BTreeMap<String, Entry> {
    let base = root.trim_end_matches('/');
    let mut entries: BTreeMap<String, Entry> = BTreeMap::new();
    for change in changes {
        let Some(cuts) = candidates(base, &change.url) else {
            continue;
        };
        let Some((own, above)) = cuts.split_last() else {
            continue;
        };
        let chain: Vec<&String> = above.iter().filter(|url| real.contains(*url)).collect();
        let own_level = chain.len() + 1;

        let mut parent: Option<String> = None;
        for (index, url) in chain.iter().enumerate() {
            if index >= depth {
                break;
            }
            let entry = entries
                .entry((*url).clone())
                .or_insert_with(|| Entry::new((*url).clone(), parent.clone()));
            entry.has_deeper = true;
            parent = Some((*url).clone());
        }

        if own_level <= depth {
            let entry = entries
                .entry(own.clone())
                .or_insert_with(|| Entry::new(own.clone(), parent));
            let mut merged = mem::take(&mut entry.statuses);
            merged.extend(status_tokens(&change.statuses));
            merged.sort();
            merged.dedup();
            entry.statuses = merged;
            entry.is_collection = entry.is_collection || change.is_collection;
            entry.is_change = true;
            if entry.title.is_none() {
                entry.title.clone_from(&change.title);
            }
        }
    }
    entries
}

/// Fills in missing titles.
pub fn apply_titles(entries: &mut BTreeMap<String, Entry>, titles: &BTreeMap<String, String>) {
    for entry in entries.values_mut() {
        if entry.title.is_none() {
            entry.title = titles.get(&entry.url).cloned();
        }
    }
}

/// Builds the node tree, in URL order.
#[must_use]
pub fn nest(entries: &BTreeMap<String, Entry>) -> Vec<Node> {
    let mut children: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut roots: Vec<String> = Vec::new();
    for (url, entry) in entries {
        match entry.parent.as_ref() {
            Some(parent) if entries.contains_key(parent) => {
                children
                    .entry(parent.clone())
                    .or_default()
                    .push(url.clone());
            }
            _ => roots.push(url.clone()),
        }
    }
    roots
        .iter()
        .filter_map(|url| build_node(url, entries, &children))
        .collect()
}

/// One node with its subtree.
fn build_node(
    url: &str,
    entries: &BTreeMap<String, Entry>,
    children: &BTreeMap<String, Vec<String>>,
) -> Option<Node> {
    let entry = entries.get(url)?;
    let nested = children.get(url).map_or_else(Vec::new, |urls| {
        urls.iter()
            .filter_map(|child| build_node(child, entries, children))
            .collect()
    });
    let title = entry
        .title
        .clone()
        .unwrap_or_else(|| fallback_title(&entry.url));
    Some(Node {
        title: escape_html(&title),
        url: entry.url.clone(),
        statuses: entry.statuses.clone(),
        is_collection: entry.is_collection,
        is_final: !entry.has_deeper,
        children: nested,
    })
}

#[cfg(test)]
#[expect(
    clippy::inline_modules,
    clippy::indexing_slicing,
    clippy::expect_used,
    reason = "tests"
)]
mod tests {
    use super::{candidates, collect, escape_html, fallback_title, nest, status_tokens, Change};
    use std::collections::HashSet;

    /// A change with status `changed`.
    fn change(url: &str) -> Change {
        Change {
            url: url.to_owned(),
            title: None,
            statuses: vec![2],
            is_collection: false,
        }
    }

    /// Set of element URLs.
    fn elements(urls: &[&str]) -> HashSet<String> {
        urls.iter().map(|url| (*url).to_owned()).collect()
    }

    #[test]
    fn a_path_below_the_url_is_a_child() {
        let entries = collect(
            "/path",
            2,
            &[change("/path/parent/child1")],
            &elements(&["/path/parent"]),
        );
        let nodes = nest(&entries);

        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0].url, "/path/parent");
        assert_eq!(nodes[0].children[0].url, "/path/parent/child1");
    }

    #[test]
    fn a_sibling_that_merely_starts_the_same_way_is_not_a_child() {
        let entries = collect(
            "/path",
            2,
            &[
                change("/path/parent/child1"),
                change("/path/parent-meeting"),
            ],
            &elements(&["/path/parent"]),
        );
        let nodes = nest(&entries);

        assert_eq!(nodes.len(), 2);
        assert_eq!(nodes[0].url, "/path/parent");
        assert_eq!(nodes[1].url, "/path/parent-meeting");
        assert!(nodes[1].children.is_empty());
    }

    #[test]
    fn an_element_addressed_as_a_fragment_is_a_child() {
        let entries = collect(
            "/path",
            2,
            &[change("/path/parent#child")],
            &elements(&["/path/parent"]),
        );
        let nodes = nest(&entries);

        assert_eq!(nodes[0].url, "/path/parent");
        assert_eq!(nodes[0].children[0].url, "/path/parent#child");
    }

    #[test]
    fn an_element_addressed_with_a_dot_is_a_child() {
        let entries = collect(
            "/code",
            3,
            &[change("/code/ENV.02.10")],
            &elements(&["/code/ENV", "/code/ENV.02"]),
        );
        let nodes = nest(&entries);

        assert_eq!(nodes[0].url, "/code/ENV");
        assert_eq!(nodes[0].children[0].url, "/code/ENV.02");
        assert_eq!(nodes[0].children[0].children[0].url, "/code/ENV.02.10");
    }

    #[test]
    fn a_numbered_part_nests_and_a_longer_name_does_not() {
        let entries = collect(
            "/",
            2,
            &[change("/10.1"), change("/10.2"), change("/10code")],
            &elements(&["/10"]),
        );
        let nodes = nest(&entries);

        assert_eq!(nodes.len(), 2, "/10 and /10code are the two top nodes");
        assert_eq!(nodes[0].url, "/10");
        assert_eq!(nodes[0].children.len(), 2);
        assert_eq!(nodes[0].children[0].url, "/10.1");
        assert_eq!(nodes[0].children[1].url, "/10.2");
        assert_eq!(nodes[1].url, "/10code");
        assert!(nodes[1].children.is_empty());
    }

    #[test]
    fn a_part_of_a_path_with_no_element_makes_no_level() {
        let entries = collect(
            "/",
            2,
            &[change("/us/nsn/x/code/ENV")],
            &elements(&["/us/nsn/x/code"]),
        );
        let nodes = nest(&entries);

        assert_eq!(nodes.len(), 1, "`/us` and `/us/nsn` hold no element");
        assert_eq!(nodes[0].url, "/us/nsn/x/code");
        assert_eq!(nodes[0].children[0].url, "/us/nsn/x/code/ENV");
    }

    #[test]
    fn an_element_that_did_not_change_holds_the_menu_without_a_status() {
        let entries = collect(
            "/path",
            2,
            &[change("/path/parent/child1")],
            &elements(&["/path/parent"]),
        );
        let nodes = nest(&entries);

        assert!(nodes[0].statuses.is_empty());
        assert_eq!(nodes[0].children[0].statuses, vec!["changed".to_owned()]);
    }

    #[test]
    fn a_change_deeper_than_the_depth_marks_its_ancestor_and_is_not_shown() {
        let entries = collect(
            "/path",
            2,
            &[change("/path/a/b/c")],
            &elements(&["/path/a", "/path/a/b"]),
        );
        let nodes = nest(&entries);

        assert_eq!(nodes[0].url, "/path/a");
        let second = &nodes[0].children[0];
        assert_eq!(second.url, "/path/a/b");
        assert!(second.children.is_empty());
        assert!(!second.is_final, "the ancestor must say that more is below");
    }

    #[test]
    fn an_element_with_nothing_below_it_is_final() {
        let entries = collect("/path", 2, &[change("/path/only")], &elements(&[]));

        assert!(nest(&entries)[0].is_final);
    }

    #[test]
    fn the_requested_path_itself_is_not_a_node() {
        assert!(collect("/path", 2, &[change("/path")], &elements(&[])).is_empty());
    }

    #[test]
    fn the_root_library_is_not_a_node_of_the_root_menu() {
        assert!(collect("/", 2, &[change("/")], &elements(&["/"])).is_empty());
    }

    #[test]
    fn a_url_outside_the_requested_path_is_ignored() {
        assert!(collect("/path", 2, &[change("/other/thing")], &elements(&[])).is_empty());
    }

    #[test]
    fn candidates_are_each_url_between_the_root_and_the_change() {
        assert_eq!(
            candidates("/code", "/code/ENV.02#a").expect("below the root"),
            vec![
                "/code/ENV".to_owned(),
                "/code/ENV.02".to_owned(),
                "/code/ENV.02#a".to_owned()
            ]
        );
        assert!(candidates("/code", "/code-of-conduct").is_none());
    }

    #[test]
    fn statuses_become_sorted_tokens_without_repetition() {
        assert_eq!(
            status_tokens(&[2, 0, 2]),
            vec!["added".to_owned(), "changed".to_owned()]
        );
    }

    #[test]
    fn an_unknown_status_does_not_remove_the_node() {
        assert_eq!(status_tokens(&[99]), vec!["unknown".to_owned()]);
    }

    #[test]
    fn the_fallback_title_is_the_last_part_of_the_url() {
        assert_eq!(fallback_title("/code/title-27"), "title-27");
        assert_eq!(fallback_title("/charter#IV"), "IV");
    }

    #[test]
    fn a_title_is_escaped_for_html() {
        let mut titled = change("/path/a");
        titled.title = Some(r#"<b>Smith & "Co"</b>'s"#.to_owned());
        let entries = collect("/path", 1, &[titled], &elements(&[]));

        assert_eq!(
            nest(&entries)[0].title,
            "&lt;b&gt;Smith &amp; &quot;Co&quot;&lt;/b&gt;&#39;s"
        );
    }

    #[test]
    fn escaping_leaves_plain_text_alone() {
        assert_eq!(escape_html("§ 1-101. Definitions"), "§ 1-101. Definitions");
    }
}
