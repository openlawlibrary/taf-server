//! Manager for the read-only view of the element changes.
use async_trait::async_trait;

use super::ElementChange;
use crate::db::{DatabaseConnection, DatabaseKind};
use sqlx::QueryBuilder;
use std::collections::BTreeMap;

/// The character between the build reasons of one change.
///
/// This is the Unit Separator. The RDF of the library records a build reason
/// as a simple token, and a token cannot contain this character.
const BUILD_REASON_SEPARATOR: char = '\u{1f}';

/// The number of changes recorded at one URL and below it.
///
/// This query counts the same rows that [`FIND_CHANGES_UNDER_URL`] returns.
/// That query joins the build reasons and the titles with a LEFT JOIN, and it
/// groups by a primary key. Neither operation changes the number of rows.
///
/// `$1` is the publication id. `$2` is the fonds. `$3` is the requested URL.
/// `$4` to `$7` are the two half-open ranges of the URLs below it.
const COUNT_CHANGES_UNDER_URL: &str = "
    SELECT COUNT(*) FROM (
    SELECT dc.publication_version_id, dc.doc_mpath
    FROM document_change dc
    JOIN publication_has_publication_versions phpv
        ON dc.publication_version_id = phpv.publication_version_id
    JOIN publication_version pv
        ON phpv.publication_version_id = pv.id
    JOIN document_element de
        ON de.doc_mpath = dc.doc_mpath
    WHERE phpv.publication_id = $1
        AND de.fonds = $2
        AND (de.url = $3
             OR (de.url >= $4 AND de.url < $5)
             OR (de.url >= $6 AND de.url < $7))
    GROUP BY dc.publication_version_id, dc.doc_mpath
    )
";

/// One page of the changes recorded at one URL and below it. The newest
/// version is first, then the order is by URL, then by materialized path.
///
/// The last key separates two elements that have one URL. Without it, such a
/// pair has no fixed order. A row can then move to a different page between
/// two requests.
///
/// The query groups the rows by element and by version. An element can be
/// added and become legally effective on one date. It is then one row with
/// two statuses. Two rows show the reader two events.
///
/// The note of the library is the same in each row of a group. The note
/// belongs to the element, and not to the status. `MAX` takes the one value
/// that the rows share. A document can have more than one build reason, and
/// the query joins the reasons into one value. The code that follows divides
/// them again.
///
/// `$1` to `$7` are as in [`COUNT_CHANGES_UNDER_URL`]. `$8` is the limit and
/// `$9` the offset.
const FIND_CHANGES_UNDER_URL: &str = "
    SELECT
        pv.version AS codified_date,
        dc.doc_mpath AS doc_mpath,
        de.url AS url,
        et.title AS title,
        group_concat(dc.status) AS statuses,
        MAX(dc.change_reason) AS change_reason,
        group_concat(dbr.reason, char(31)) AS build_reasons
    FROM document_change dc
    JOIN publication_has_publication_versions phpv
        ON dc.publication_version_id = phpv.publication_version_id
    JOIN publication_version pv
        ON phpv.publication_version_id = pv.id
    JOIN document_element de
        ON de.doc_mpath = dc.doc_mpath
    LEFT JOIN element_title et
        ON et.publication_version_id = dc.publication_version_id
        AND et.url = de.url
    LEFT JOIN document_build_reason dbr
        ON dbr.publication_version_id = dc.publication_version_id
        AND dbr.doc_mpath = dc.doc_mpath
    WHERE phpv.publication_id = $1
        AND de.fonds = $2
        AND (de.url = $3
             OR (de.url >= $4 AND de.url < $5)
             OR (de.url >= $6 AND de.url < $7))
    GROUP BY dc.publication_version_id, dc.doc_mpath
    ORDER BY pv.version DESC, de.url ASC, dc.doc_mpath ASC
    LIMIT $8 OFFSET $9
";

/// The URL ranges that hold all the elements below one URL.
///
/// A library gives an address to the parts of a document in two forms, and
/// each archive contains the two forms. A part can have its own path, for
/// example `/code/23.24.020`. A part can also be a fragment of the document
/// that contains it, for example `/charter#IV`. A feed for a path covers the
/// two forms, and each form has its own half-open range.
struct DescendantBounds {
    /// The first URL of the `{url}#...` range. This range holds the elements
    /// in the document.
    fragment_start: String,
    /// The URL after the last URL of that range.
    fragment_end: String,
    /// The first URL of the `{url}/...` range. This range holds the paths
    /// below the document.
    segment_start: String,
    /// The URL after the last URL of that range.
    segment_end: String,
}

/// The two half-open ranges of the URLs below `url`.
///
/// `SQLite` compares text by bytes. The byte after `#` is `$`, and the byte
/// after `/` is `0`. Each URL that starts with `{url}#` is at or after
/// `{url}#` and before `{url}$`. Each URL that starts with `{url}/` is at or
/// after `{url}/` and before `{url}0`.
///
/// These two ranges are better than a `LIKE` prefix for three reasons. The
/// database does not read a `%` or a `_` in a URL as a wildcard. The
/// comparison can use an index on `document_element(url)`. One range from `#`
/// to `0` also holds a path such as `/code-of-conduct`, but two ranges do
/// not.
fn descendant_url_bounds(url: &str) -> DescendantBounds {
    let trimmed = url.trim_end_matches('/');
    DescendantBounds {
        fragment_start: format!("{trimmed}#"),
        fragment_end: format!("{trimmed}$"),
        segment_start: format!("{trimmed}/"),
        segment_end: format!("{trimmed}0"),
    }
}

/// One row of the query for the changes below a URL. The build reasons of
/// this row are still joined into one value.
#[derive(sqlx::FromRow)]
struct ElementChangeRow {
    /// The codified date of the version of the change.
    codified_date: String,
    /// The materialized path of the element that changed.
    doc_mpath: String,
    /// The url of the element that changed.
    url: String,
    /// The title of the element in this version, if the library recorded one.
    title: Option<String>,
    /// Each status recorded for the element in this version.
    /// `group_concat` puts a comma between the statuses. A status can occur
    /// more than one time, because another joined table can multiply the
    /// rows.
    ///
    /// The value is `None` only if each status in the group is NULL. The
    /// column permits NULL, but the ingest never writes it. Such a row
    /// becomes a change of unknown type, and the page does not fail.
    statuses: Option<String>,
    /// The reason recorded for the change, if there is one.
    change_reason: Option<String>,
    /// The build reasons of the document for this version, with
    /// [`BUILD_REASON_SEPARATOR`] between them. The value is `None` if the
    /// document has no build reason.
    build_reasons: Option<String>,
}

impl From<ElementChangeRow> for ElementChange {
    fn from(row: ElementChangeRow) -> Self {
        let concatenated = row.build_reasons.unwrap_or_default();
        let mut build_reasons: Vec<String> = concatenated
            .split(BUILD_REASON_SEPARATOR)
            .filter(|reason| !reason.is_empty())
            .map(ToOwned::to_owned)
            .collect();
        build_reasons.sort();
        build_reasons.dedup();
        let mut statuses: Vec<i64> = row
            .statuses
            .unwrap_or_default()
            .split(',')
            .filter_map(|status| status.trim().parse::<i64>().ok())
            .collect();
        statuses.sort_unstable();
        statuses.dedup();
        Self {
            codified_date: row.codified_date,
            doc_mpath: row.doc_mpath,
            url: row.url,
            title: row.title,
            statuses,
            change_reason: row.change_reason,
            build_reasons,
            previous_date: None,
        }
    }
}

#[async_trait]
impl super::Manager for DatabaseConnection {
    /// The number of changes recorded for `url` and for each path below it.
    ///
    /// # Errors
    /// Errors if the connection to the database fails, or if the count is too
    /// large for a `usize`.
    async fn count_changes_under_url(
        &self,
        url: &str,
        fonds: &str,
        publication_id: &str,
    ) -> anyhow::Result<usize> {
        let bounds = descendant_url_bounds(url);
        let total = match self.kind {
            DatabaseKind::Sqlite => {
                let mut connection = self.pool.acquire().await?;
                sqlx::query_as::<_, (i64,)>(COUNT_CHANGES_UNDER_URL)
                    .bind(publication_id)
                    .bind(fonds)
                    .bind(url)
                    .bind(bounds.fragment_start)
                    .bind(bounds.fragment_end)
                    .bind(bounds.segment_start)
                    .bind(bounds.segment_end)
                    .fetch_one(&mut *connection)
                    .await?
            }
        };
        Ok(usize::try_from(total.0)?)
    }

    /// One page of the changes recorded for `url` and for each path below it.
    ///
    /// The query groups the rows by version and by element. A document with
    /// more than one build reason gives one row for each recorded change.
    /// That row holds all its reasons in one column.
    ///
    /// # Errors
    /// Errors if the connection to the database fails, or if `limit` or
    /// `offset` is too large for the integer type of the database.
    async fn find_changes_under_url(
        &self,
        url: &str,
        fonds: &str,
        publication_id: &str,
        limit: usize,
        offset: usize,
    ) -> anyhow::Result<Vec<ElementChange>> {
        let bounds = descendant_url_bounds(url);
        let rows = match self.kind {
            DatabaseKind::Sqlite => {
                let mut connection = self.pool.acquire().await?;
                sqlx::query_as::<_, ElementChangeRow>(FIND_CHANGES_UNDER_URL)
                    .bind(publication_id)
                    .bind(fonds)
                    .bind(url)
                    .bind(bounds.fragment_start)
                    .bind(bounds.fragment_end)
                    .bind(bounds.segment_start)
                    .bind(bounds.segment_end)
                    .bind(i64::try_from(limit)?)
                    .bind(i64::try_from(offset)?)
                    .fetch_all(&mut *connection)
                    .await?
            }
        };
        let changes: Vec<ElementChange> = rows.into_iter().map(Into::into).collect();
        let history = change_dates_for(self, &changes, publication_id).await?;
        Ok(changes
            .into_iter()
            .map(|change| {
                let previous = history.get(&change.doc_mpath).and_then(|changed_on| {
                    changed_on
                        .iter()
                        .rfind(|date| date.as_str() < change.codified_date.as_str())
                        .cloned()
                });
                change.with_previous_date(previous)
            })
            .collect())
    }
}

/// Each codified date on which an element of `changes` changed. The dates are
/// in increasing order and hold no repeated value. The materialized path is
/// the key.
///
/// This is a second query, and not a subquery in the query for the page. The
/// page holds a limited number of elements, so this query stays one small
/// indexed read, also when there are many elements below the requested URL.
async fn change_dates_for(
    db: &DatabaseConnection,
    changes: &[ElementChange],
    publication_id: &str,
) -> anyhow::Result<BTreeMap<String, Vec<String>>> {
    let mut mpaths: Vec<&String> = changes.iter().map(|change| &change.doc_mpath).collect();
    mpaths.sort();
    mpaths.dedup();
    if mpaths.is_empty() {
        return Ok(BTreeMap::new());
    }

    let mut builder = QueryBuilder::new(
        "
        SELECT dc.doc_mpath AS doc_mpath, pv.version AS codified_date
        FROM document_change dc
        JOIN publication_has_publication_versions phpv
            ON dc.publication_version_id = phpv.publication_version_id
        JOIN publication_version pv
            ON phpv.publication_version_id = pv.id
        WHERE phpv.publication_id = ",
    );
    builder.push_bind(publication_id.to_owned());
    builder.push(" AND dc.doc_mpath IN (");
    let mut separated = builder.separated(", ");
    for mpath in mpaths {
        separated.push_bind(mpath.clone());
    }
    separated.push_unseparated(")");

    let rows = match db.kind {
        DatabaseKind::Sqlite => {
            let mut connection = db.pool.acquire().await?;
            builder
                .build_query_as::<(String, String)>()
                .fetch_all(&mut *connection)
                .await?
        }
    };

    let mut history: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (mpath, date) in rows {
        history.entry(mpath).or_default().push(date);
    }
    for dates in history.values_mut() {
        dates.sort();
        dates.dedup();
    }
    Ok(history)
}

#[cfg(test)]
#[expect(clippy::inline_modules, reason = "tests")]
mod tests {
    use super::{descendant_url_bounds, DescendantBounds, ElementChange, ElementChangeRow};

    /// A row that holds only the build reason column for the test.
    fn row_with_build_reasons(build_reasons: Option<&str>) -> ElementChangeRow {
        ElementChangeRow {
            codified_date: "2026-02-03".to_owned(),
            doc_mpath: "Code|".to_owned(),
            url: "/code".to_owned(),
            title: None,
            statuses: Some("0".to_owned()),
            change_reason: None,
            build_reasons: build_reasons.map(ToOwned::to_owned),
        }
    }

    /// True if `url` is in one of the two ranges of `bounds`.
    fn is_within(bounds: &DescendantBounds, url: &str) -> bool {
        (url >= bounds.fragment_start.as_str() && url < bounds.fragment_end.as_str())
            || (url >= bounds.segment_start.as_str() && url < bounds.segment_end.as_str())
    }

    #[test]
    fn descendant_bounds_cover_paths_nested_below_the_url() {
        let bounds = descendant_url_bounds("/code");

        assert!(is_within(&bounds, "/code/23.24.020"));
        assert!(is_within(&bounds, "/code/title-1/1-101"));
    }

    #[test]
    fn descendant_bounds_cover_elements_addressed_as_fragments() {
        // A library addresses the parts of a document either way, so the
        // articles of `/council/charter` are `/council/charter#IV`.
        let bounds = descendant_url_bounds("/council/charter");

        assert!(is_within(&bounds, "/council/charter#IV"));
        assert!(is_within(&bounds, "/council/charter#attachments/law/1.1"));
    }

    #[test]
    fn descendant_bounds_exclude_siblings_that_merely_start_the_same_way() {
        let bounds = descendant_url_bounds("/code");

        assert!(!is_within(&bounds, "/code-of-conduct"));
        assert!(!is_within(&bounds, "/codex/1-101"));
        assert!(!is_within(&bounds, "/code.html"));
        assert!(!is_within(&bounds, "/code%20old"));
        // The requested path itself is matched by equality, not by a range.
        assert!(!is_within(&bounds, "/code"));
    }

    #[test]
    fn descendant_bounds_of_the_fonds_root_cover_every_path() {
        let bounds = descendant_url_bounds("/");

        assert!(is_within(&bounds, "/us/dc/council/code/1-101"));
    }

    #[test]
    fn descendant_bounds_ignore_a_trailing_separator() {
        let with_slash = descendant_url_bounds("/code/");
        let without = descendant_url_bounds("/code");

        assert_eq!(with_slash.segment_start, without.segment_start);
        assert_eq!(with_slash.segment_end, without.segment_end);
        assert_eq!(with_slash.fragment_start, without.fragment_start);
        assert_eq!(with_slash.fragment_end, without.fragment_end);
    }

    #[test]
    fn descendant_bounds_treat_like_wildcards_as_ordinary_characters() {
        let bounds = descendant_url_bounds("/code_1");

        assert!(is_within(&bounds, "/code_1/a"));
        assert!(is_within(&bounds, "/code_1#a"));
        assert!(!is_within(&bounds, "/codex1/a"));
    }

    #[test]
    fn a_row_splits_sorts_and_deduplicates_its_build_reasons() {
        let row = row_with_build_reasons(Some("effective\u{1f}created\u{1f}created"));

        let change = ElementChange::from(row);

        assert_eq!(
            change.build_reasons,
            vec!["created".to_owned(), "effective".to_owned()]
        );
    }

    #[test]
    fn a_row_without_build_reasons_has_none() {
        let change = ElementChange::from(row_with_build_reasons(None));

        assert!(change.build_reasons.is_empty());
    }
}
