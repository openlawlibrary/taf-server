//! Menu of the elements changed below one path, in one version or between
//! two compared ones. It covers what the feed of the path covers.

/// Serialized menu.
pub mod response;
mod tree;

use std::collections::{BTreeSet, HashMap};

use crate::db::{models::element_change::Manager, DatabaseConnection};

pub use self::response::Menu;

/// Depth used when the request gives none.
pub const DEFAULT_MENU_DEPTH: usize = 2;

/// Smallest allowed depth.
pub const MIN_MENU_DEPTH: usize = 1;

/// Largest allowed depth.
pub const MAX_MENU_DEPTH: usize = 6;

/// Requested depth, defaulted and clamped to the allowed range.
#[must_use]
pub fn clamp_depth(requested: Option<u32>) -> usize {
    requested.map_or(DEFAULT_MENU_DEPTH, |value| {
        usize::try_from(value)
            .unwrap_or(MAX_MENU_DEPTH)
            .clamp(MIN_MENU_DEPTH, MAX_MENU_DEPTH)
    })
}

/// `depth` from the query string. An invalid value is ignored.
#[must_use]
pub fn depth_from_query(query: &str) -> Option<u32> {
    let (_, value) = query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .find(|&(key, _)| key == "depth")?;
    value.parse::<u32>().ok()
}

/// The versions a menu covers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    /// For a compare, the older date. The changes in it are left out: the
    /// compare starts from that version as it was.
    pub since: Option<String>,
    /// The version, or for a compare the newer date. Titles are as of it.
    pub version: String,
}

impl Span {
    /// One version.
    #[must_use]
    pub const fn single(version: String) -> Self {
        Self {
            since: None,
            version,
        }
    }

    /// The span between two dates, in either order.
    #[must_use]
    pub fn between(first: String, second: String) -> Self {
        let (since, version) = if first <= second {
            (first, second)
        } else {
            (second, first)
        };
        Self {
            since: Some(since),
            version,
        }
    }
}

/// Menu of the changes below `path` in `span`: what the feed of `path`
/// covers, nested as in the table of contents.
///
/// `None` if the archive holds nothing at `path`, or (logged) on a database
/// error, so the version picker still works.
pub async fn build(
    db: &DatabaseConnection,
    fonds: &str,
    publication_id: &str,
    span: &Span,
    path: &str,
    depth: usize,
) -> Option<Menu> {
    let version = span.version.as_str();
    let scope = logged(
        Manager::scope_of_url(db, path, fonds, publication_id).await,
        path,
    )?;
    if scope.is_empty() {
        return None;
    }
    let found = match span.since.as_deref() {
        Some(since) => {
            Manager::find_changes_between_versions_in_scope(
                db,
                &scope,
                publication_id,
                since,
                version,
            )
            .await
        }
        None => {
            Manager::find_changes_in_version_in_scope(db, &scope, publication_id, version).await
        }
    };
    let changes = logged(found, path)?;

    let mpaths: Vec<String> = unique(
        changes
            .iter()
            .filter(|change| !change.is_collection)
            .flat_map(|change| tree::prefixes(&change.doc_mpath))
            .map(str::to_owned),
    );
    let element_urls: HashMap<String, String> =
        logged(Manager::find_element_urls(db, &mpaths).await, path)?
            .into_iter()
            .collect();
    let urls = unique(
        element_urls
            .values()
            .chain(changes.iter().map(|change| &change.url))
            .cloned(),
    );
    let found_places = Manager::find_places_above(db, &urls, fonds, publication_id).await;
    let listed = logged(found_places, path)?;
    let inside = tree::places_inside_documents(&mpaths, &element_urls);
    let places = tree::place(path, version, &listed, &inside);
    let shown = unique(places.keys().cloned());
    let found_nodes = Manager::find_menu_nodes(db, &shown, fonds, publication_id, version).await;
    let nodes = logged(found_nodes, path)?;

    Some(Menu {
        version: version.to_owned(),
        since: span.since.clone(),
        path: path.to_owned(),
        depth,
        nodes: tree::build(path, depth, &changes, &places, nodes),
    })
}

/// `values` sorted, each once.
fn unique<Values: Iterator<Item = String>>(values: Values) -> Vec<String> {
    values.collect::<BTreeSet<String>>().into_iter().collect()
}

/// The value of `result`, or `None` with the error logged.
fn logged<T>(result: anyhow::Result<T>, path: &str) -> Option<T> {
    result
        .map_err(|err| tracing::error!(error = %err, "Could not build the menu of '{path}'"))
        .ok()
}
