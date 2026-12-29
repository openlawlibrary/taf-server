//! Nests the changes in a feed scope into the menu, as the table of contents
//! nests them.
//!
//! A url is under the parent the table of contents lists it under. An
//! element it leaves out, such as a section of a document published as one
//! page, is under the element above it by materialized path: an mpath cut
//! after one of its `|` is above it, as `a|` and `a|b|` are above `a|b|c|`.

use std::collections::{BTreeMap, BinaryHeap, HashMap};

use crate::db::models::{
    element_change::{ElementChange, MenuNode, TocPlace},
    status::Status,
};

use super::response::Node;

/// Token for an unrecognized status.
const UNKNOWN_STATUS_TOKEN: &str = "unknown";

/// How well a place describes the menu's version, best last: inside a
/// document, by mpath only; listed in a later version only; listed from a
/// version on, the newest the best.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Rank<'version> {
    /// By mpath only.
    Inside,
    /// Listed in a later version only.
    Later,
    /// Listed from this version on.
    Listed(&'version str),
}

/// A place a url can take in the menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Candidate<'place> {
    /// The best place of its url.
    is_best: bool,
    /// How well it describes the version.
    rank: Rank<'place>,
    /// The parent's url.
    parent: &'place str,
    /// The url.
    url: &'place str,
    /// The position among the parent's children.
    position: i64,
}

/// The place a url has in the menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    /// The parent's url.
    pub parent: String,
    /// The position among the parent's children.
    pub position: i64,
}

/// A node while the menu is built.
#[derive(Default)]
struct Entry {
    /// Status tokens of its own changes.
    statuses: Vec<String>,
    /// Something below it changed.
    has_deeper: bool,
}

/// `mpath` cut after each of its `|`, top first: `a|b|` gives `a|`, `a|b|`.
pub fn prefixes(mpath: &str) -> impl Iterator<Item = &str> {
    mpath
        .match_indices('|')
        .filter_map(|(at, _)| mpath.get(..=at))
}

/// The url of each element of `mpaths` with the url of the nearest element
/// above it that has another.
#[must_use]
pub fn places_inside_documents(
    mpaths: &[String],
    urls: &HashMap<String, String>,
) -> Vec<(String, String)> {
    mpaths
        .iter()
        .filter_map(|mpath| {
            let url = urls.get(mpath)?;
            let parent = prefixes(mpath)
                .filter_map(|prefix| urls.get(prefix))
                .filter(|above| *above != url)
                .last()?;
            Some((url.clone(), parent.clone()))
        })
        .collect()
}

/// The place of each url below `path`, as of `version`.
///
/// A url takes its newest place that leads to `path`: the feed covers it
/// under each parent it ever had. Places are taken from `path` down, so none
/// is below itself, though two urls can each have been the other's parent.
#[must_use]
pub fn place(
    path: &str,
    version: &str,
    listed: &[TocPlace],
    inside: &[(String, String)],
) -> HashMap<String, Place> {
    let mut options: BTreeMap<(&str, &str), Candidate<'_>> = BTreeMap::new();
    let by_toc = listed.iter().map(|toc| {
        let rank = if toc.version.as_str() <= version {
            Rank::Listed(&toc.version)
        } else {
            Rank::Later
        };
        (
            toc.url.as_str(),
            toc.parent_url.as_str(),
            rank,
            toc.position,
        )
    });
    let by_mpath = inside
        .iter()
        .map(|pair| (pair.0.as_str(), pair.1.as_str(), Rank::Inside, i64::MAX));
    for (url, parent, rank, position) in by_toc.chain(by_mpath) {
        let option = Candidate {
            is_best: false,
            rank,
            parent,
            url,
            position,
        };
        let newest = options.entry((url, parent)).or_insert(option);
        *newest = option.max(*newest);
    }

    let mut best: HashMap<&str, Candidate<'_>> = HashMap::new();
    for option in options.values() {
        let newest = best.entry(option.url).or_insert(*option);
        *newest = (*option).max(*newest);
    }
    let mut below: HashMap<&str, Vec<Candidate<'_>>> = HashMap::new();
    for option in options.into_values() {
        let is_best = best.get(option.url) == Some(&option);
        below
            .entry(option.parent)
            .or_default()
            .push(Candidate { is_best, ..option });
    }

    let mut places: HashMap<String, Place> = HashMap::new();
    let mut open: BinaryHeap<Candidate<'_>> = below.remove(path).unwrap_or_default().into();
    while let Some(option) = open.pop() {
        if option.url == path || places.contains_key(option.url) {
            continue;
        }
        places.insert(
            option.url.to_owned(),
            Place {
                parent: option.parent.to_owned(),
                position: option.position,
            },
        );
        open.extend(below.remove(option.url).unwrap_or_default());
    }
    places
}

/// The menu below `path`, at most `depth` levels, each level in the order of
/// the table of contents.
///
/// `nodes` holds what to show for each url of `places`.
#[must_use]
pub fn build(
    path: &str,
    depth: usize,
    changes: &[ElementChange],
    places: &HashMap<String, Place>,
    nodes: Vec<MenuNode>,
) -> Vec<Node> {
    let known: HashMap<String, MenuNode> = nodes
        .into_iter()
        .map(|node| (node.url.clone(), node))
        .collect();
    let mut entries: BTreeMap<&str, Entry> = BTreeMap::new();
    for change in changes {
        let chain = chain(&change.url, places);
        for (level, &url) in chain.iter().enumerate().take(depth) {
            let entry = entries.entry(url).or_default();
            if level + 1 < chain.len() {
                entry.has_deeper = true;
            } else {
                entry.statuses.extend(status_tokens(&change.statuses));
                entry.statuses.sort();
                entry.statuses.dedup();
            }
        }
    }

    let mut children: BTreeMap<&str, Vec<(i64, &str)>> = BTreeMap::new();
    for url in entries.keys() {
        if let Some(place) = places.get(*url) {
            children
                .entry(&place.parent)
                .or_default()
                .push((place.position, *url));
        }
    }
    for siblings in children.values_mut() {
        siblings.sort_unstable();
    }
    to_nodes(path, &children, &entries, &known)
}

/// The urls from below the menu's path down to `url`, `url` included. Empty
/// for the path itself.
fn chain<'place>(url: &str, places: &'place HashMap<String, Place>) -> Vec<&'place str> {
    let mut steps: Vec<&str> = Vec::new();
    let mut at = places.get_key_value(url);
    while let Some((step, place)) = at {
        steps.push(step);
        at = places.get_key_value(&place.parent);
    }
    steps.reverse();
    steps
}

/// What is below `parent` as nodes.
fn to_nodes(
    parent: &str,
    children: &BTreeMap<&str, Vec<(i64, &str)>>,
    entries: &BTreeMap<&str, Entry>,
    known: &HashMap<String, MenuNode>,
) -> Vec<Node> {
    children
        .get(parent)
        .into_iter()
        .flatten()
        .filter_map(|&(_, url)| {
            let entry = entries.get(url)?;
            let node = known.get(url);
            let title = node.and_then(|found| found.title.clone());
            Some(Node {
                title: escape_html(&title.unwrap_or_else(|| fallback_title(url))),
                url: url.to_owned(),
                statuses: entry.statuses.clone(),
                is_collection: node.is_some_and(|found| found.is_collection),
                is_final: !entry.has_deeper,
                children: to_nodes(url, children, entries, known),
            })
        })
        .collect()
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

#[cfg(test)]
#[expect(clippy::inline_modules, clippy::indexing_slicing, reason = "tests")]
mod tests {
    use std::collections::HashMap;

    use super::{
        build, escape_html, fallback_title, place, places_inside_documents, prefixes, status_tokens,
    };
    use crate::db::models::element_change::{ElementChange, TocPlace};
    use crate::server::api::menu::response::Node;

    /// The version of the menus.
    const VERSION: &str = "2024-01-01";

    /// The place of `url` under `parent` from `version` on.
    fn listed(parent: &str, url: &str, version: &str, position: i64) -> TocPlace {
        TocPlace {
            url: url.to_owned(),
            parent_url: parent.to_owned(),
            version: version.to_owned(),
            position,
        }
    }

    /// A change with status `changed` to the element at `url`.
    fn change(url: &str) -> ElementChange {
        ElementChange::new(
            VERSION.to_owned(),
            format!("{url}|"),
            url.to_owned(),
            None,
            vec![2],
            None,
            Vec::new(),
        )
    }

    /// The menu of `path` for changes to `urls`.
    fn menu(path: &str, depth: usize, urls: &[&str], toc: &[TocPlace]) -> Vec<Node> {
        let changes: Vec<ElementChange> = urls.iter().map(|url| change(url)).collect();
        build(
            path,
            depth,
            &changes,
            &place(path, VERSION, toc, &[]),
            Vec::new(),
        )
    }

    /// The San Mateo charter: section 3.02 is in Article III, though its URL
    /// is not below Article III's.
    fn charter() -> Vec<TocPlace> {
        vec![
            listed("/", "/charter", "2020-01-01", 0),
            listed("/charter", "/charter/III", "2020-01-01", 2),
            listed("/charter/III", "/charter/3.02", "2020-01-01", 1),
            listed("/charter/III", "/charter/3.10", "2020-01-01", 9),
            listed("/charter/III", "/charter/3.9", "2020-01-01", 8),
        ]
    }

    #[test]
    fn prefixes_cut_after_each_separator() {
        assert_eq!(
            prefixes("a|b|c|").collect::<Vec<_>>(),
            vec!["a|", "a|b|", "a|b|c|"]
        );
    }

    #[test]
    fn an_element_is_under_its_parent_in_the_table_of_contents_not_by_url() {
        let nodes = menu("/", 3, &["/charter/3.02"], &charter());

        assert_eq!(nodes[0].url, "/charter");
        assert_eq!(nodes[0].children[0].url, "/charter/III");
        assert_eq!(nodes[0].children[0].children[0].url, "/charter/3.02");
        assert!(
            nodes[0].children[0].statuses.is_empty(),
            "the article did not change"
        );
    }

    #[test]
    fn siblings_are_in_the_order_of_the_table_of_contents() {
        let nodes = menu(
            "/charter/III",
            1,
            &["/charter/3.10", "/charter/3.9"],
            &charter(),
        );

        assert_eq!(nodes[0].url, "/charter/3.9");
        assert_eq!(nodes[1].url, "/charter/3.10");
    }

    #[test]
    fn a_change_below_the_depth_marks_its_ancestor_and_is_not_shown() {
        let nodes = menu("/", 2, &["/charter/3.02"], &charter());

        let article = &nodes[0].children[0];
        assert!(article.children.is_empty());
        assert!(!article.is_final, "the article says more is below");
    }

    #[test]
    fn the_requested_element_is_not_a_node_and_its_parts_are_the_top_level() {
        let nodes = menu(
            "/charter/III",
            2,
            &["/charter/III", "/charter/3.02"],
            &charter(),
        );

        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0].url, "/charter/3.02");
        assert!(nodes[0].is_final);
    }

    #[test]
    fn an_element_that_moved_is_under_its_parent_in_the_version() {
        let toc = [
            listed("/", "/a", "2020-01-01", 0),
            listed("/", "/b", "2020-01-01", 1),
            listed("/a", "/s", "2020-01-01", 0),
            listed("/b", "/s", "2023-01-01", 0),
            listed("/a", "/s", "2025-01-01", 0),
        ];

        let nodes = menu("/", 2, &["/s"], &toc);

        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0].url, "/b", "2025 is after the menu's version");
    }

    #[test]
    fn an_element_that_left_the_requested_path_is_still_below_it() {
        let toc = [
            listed("/", "/99", "2020-01-01", 0),
            listed("/", "/b", "2020-01-01", 1),
            listed("/99", "/s", "2020-01-01", 0),
            listed("/b", "/s", "2023-01-01", 0),
        ];

        assert_eq!(menu("/99", 1, &["/s"], &toc)[0].url, "/s");
    }

    #[test]
    fn two_urls_that_were_each_others_parent_are_both_placed() {
        let toc = [
            listed("/", "/a", "2020-01-01", 0),
            listed("/a", "/b", "2023-01-01", 0),
            listed("/b", "/a", "2023-01-01", 0),
        ];

        let nodes = menu("/", 3, &["/b"], &toc);

        assert_eq!(nodes[0].url, "/a");
        assert_eq!(nodes[0].children[0].url, "/b");
    }

    #[test]
    fn an_element_the_table_of_contents_leaves_out_is_placed_by_mpath() {
        let urls: HashMap<String, String> =
            [("Doc|", "/doc"), ("Doc|1|", "/doc"), ("Doc|1|a|", "/doc#a")]
                .into_iter()
                .map(|(mpath, url)| (mpath.to_owned(), url.to_owned()))
                .collect();
        let mpaths = ["Doc|", "Doc|1|", "Doc|1|a|"].map(str::to_owned);

        let inside = places_inside_documents(&mpaths, &urls);
        let toc = [listed("/", "/doc", "2020-01-01", 0)];
        let places = place("/", VERSION, &toc, &inside);
        let nodes = build("/", 2, &[change("/doc#a")], &places, Vec::new());

        assert_eq!(inside, vec![("/doc#a".to_owned(), "/doc".to_owned())]);
        assert_eq!(nodes[0].url, "/doc");
        assert_eq!(nodes[0].children[0].url, "/doc#a");
    }

    #[test]
    fn statuses_become_sorted_tokens_without_repetition() {
        assert_eq!(
            status_tokens(&[2, 0, 2]),
            vec!["added".to_owned(), "changed".to_owned()]
        );
        assert_eq!(status_tokens(&[99]), vec!["unknown".to_owned()]);
    }

    #[test]
    fn a_title_is_escaped_and_falls_back_to_the_last_part_of_the_url() {
        assert_eq!(
            escape_html(r#"<b>"Smith" & Co's</b>"#),
            "&lt;b&gt;&quot;Smith&quot; &amp; Co&#39;s&lt;/b&gt;"
        );
        assert_eq!(fallback_title("/charter#IV"), "IV");
    }
}
