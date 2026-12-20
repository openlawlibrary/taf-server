//! Menu of the elements changed below one path, in one version or between
//! two compared ones.

/// Serialized menu.
pub mod response;
mod tree;

use std::collections::{BTreeMap, BTreeSet, HashSet};

use crate::db::{
    models::{element_change, element_title},
    DatabaseConnection,
};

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

/// Menu of the changes below `path` in `span`.
///
/// Returns `None` (and logs) on a database error, so the version picker still
/// works.
pub async fn build(
    db: &DatabaseConnection,
    fonds: &str,
    publication_id: &str,
    span: &Span,
    path: &str,
    depth: usize,
) -> Option<Menu> {
    let version = span.version.as_str();
    let found = match span.since.as_deref() {
        Some(since) => {
            element_change::Manager::find_changes_between_versions_under_url(
                db,
                path,
                fonds,
                publication_id,
                since,
                version,
            )
            .await
        }
        None => {
            element_change::Manager::find_changes_in_version_under_url(
                db,
                path,
                fonds,
                publication_id,
                version,
            )
            .await
        }
    };
    let rows = match found {
        Ok(rows) => rows,
        Err(err) => {
            tracing::error!(
                error = %err,
                "Could not read the changes under '{path}' in {span:?} of fonds: {fonds}"
            );
            return None;
        }
    };

    let changes: Vec<tree::Change> = rows
        .into_iter()
        .map(|change| tree::Change {
            url: change.url,
            title: change.title,
            statuses: change.statuses,
            is_collection: change.is_collection,
        })
        .collect();

    let base = path.trim_end_matches('/');
    let (real, titles) =
        resolve_elements(db, fonds, publication_id, version, base, depth, &changes).await;

    let mut entries = tree::collect(path, depth, &changes, &real);
    tree::apply_titles(&mut entries, &titles);

    Some(Menu {
        version: version.to_owned(),
        since: span.since.clone(),
        path: path.to_owned(),
        depth,
        nodes: tree::nest(&entries),
    })
}

/// Ancestor lookup progress for one changed URL.
struct Walker {
    /// Ancestor URLs, root first.
    chain: Vec<String>,
    /// Index of the next ancestor to check.
    cursor: usize,
    /// Number of ancestors found to be elements.
    found: usize,
}

/// Ancestor URLs that are elements, with their titles.
///
/// Queries one level at a time, and stops for a change once it has `depth`
/// element ancestors.
async fn resolve_elements(
    db: &DatabaseConnection,
    fonds: &str,
    publication_id: &str,
    version: &str,
    base: &str,
    depth: usize,
    changes: &[tree::Change],
) -> (HashSet<String>, BTreeMap<String, String>) {
    let mut real: HashSet<String> = HashSet::new();
    let mut absent: HashSet<String> = HashSet::new();
    let mut titles: BTreeMap<String, String> = BTreeMap::new();

    let mut walkers: Vec<Walker> = changes
        .iter()
        .filter_map(|change| tree::candidates(base, &change.url))
        .filter_map(|mut cuts| {
            cuts.pop();
            (!cuts.is_empty()).then_some(Walker {
                chain: cuts,
                cursor: 0,
                found: 0,
            })
        })
        .collect();

    loop {
        let mut wave: BTreeSet<String> = BTreeSet::new();
        for walker in &mut walkers {
            if walker.found >= depth {
                continue;
            }
            while let Some(candidate) = walker.chain.get(walker.cursor) {
                if real.contains(candidate) {
                    walker.found = walker.found.saturating_add(1);
                    walker.cursor = walker.cursor.saturating_add(1);
                    if walker.found >= depth {
                        break;
                    }
                } else if absent.contains(candidate) {
                    walker.cursor = walker.cursor.saturating_add(1);
                } else {
                    wave.insert(candidate.clone());
                    break;
                }
            }
        }
        if wave.is_empty() {
            break;
        }
        let asked: Vec<String> = wave.into_iter().collect();
        match element_title::Manager::find_elements_with_titles(
            db,
            fonds,
            publication_id,
            version,
            &asked,
        )
        .await
        {
            Ok(rows) => {
                for (url, title) in rows {
                    if let Some(found_title) = title {
                        titles.insert(url.clone(), found_title);
                    }
                    real.insert(url);
                }
            }
            Err(err) => {
                tracing::warn!(error = %err, "Could not read the elements for the menu of '{base}'");
                break;
            }
        }
        for url in asked {
            if !real.contains(&url) {
                absent.insert(url);
            }
        }
    }
    (real, titles)
}
