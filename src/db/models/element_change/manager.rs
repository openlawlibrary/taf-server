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
/// The two read the same two streams and group them the same way, because
/// `sqlx` takes a statement that the program did not build at run time.
/// Change one, and change the other with it.
///
/// `$1` is the publication id. `$2` is the fonds. `$3` is the requested URL.
/// `$4` to `$7` are the two half-open ranges of the URLs below it.
const COUNT_CHANGES_UNDER_URL: &str = "
    SELECT COUNT(*) FROM (
    SELECT dc.publication_version_id AS pvid, dc.doc_mpath AS mpath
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
    UNION ALL
    SELECT lc.publication_version_id AS pvid, lc.library_mpath AS mpath
    FROM library_change lc
    JOIN publication_has_publication_versions phpv
        ON lc.publication_version_id = phpv.publication_version_id
    JOIN publication_version pv
        ON phpv.publication_version_id = pv.id
    JOIN library lib
        ON lib.mpath = lc.library_mpath
    WHERE phpv.publication_id = $1
        AND lib.fonds = $2
        AND (lib.url = $3
             OR (lib.url >= $4 AND lib.url < $5)
             OR (lib.url >= $6 AND lib.url < $7))
    GROUP BY lc.publication_version_id, lc.library_mpath
    )
";

/// One page of the changes recorded at one URL and below it. The newest
/// version is first, then the order is by URL, then by materialized path.
///
/// The query reads the two streams of change that a library records and puts
/// them in one order. `document_change` holds what happened to the elements
/// of a document. `library_change` holds what happened to a collection, which
/// is a folder of the archive with a url of its own. The column
/// `is_collection` tells the two apart.
///
/// The last sort key separates two elements that have one URL. Without it,
/// such a pair has no fixed order. A row can then move to a different page
/// between two requests.
///
/// The query groups the rows of each stream by element and by version. An
/// element can be added and become legally effective on one date. It is then
/// one row with two statuses. Two rows show the reader two events. The
/// primary key of each stream already makes the statuses of one group
/// different from each other.
///
/// The note of the library is the same in each row of a group. The note
/// belongs to the element, and not to the status. `MAX` takes the one value
/// that the rows share. A document can have more than one build reason, and
/// the query joins the reasons into one value. The code that follows divides
/// them again. A collection has neither a note nor a build reason.
///
/// `$1` to `$7` are as in [`COUNT_CHANGES_UNDER_URL`]. `$8` is the limit and
/// `$9` the offset.
const FIND_CHANGES_UNDER_URL: &str = "
    SELECT codified_date, doc_mpath, url, title, statuses, change_reason,
           build_reasons, is_collection
    FROM (
    SELECT
        pv.version AS codified_date,
        dc.doc_mpath AS doc_mpath,
        de.url AS url,
        et.title AS title,
        group_concat(dc.status) AS statuses,
        MAX(dc.change_reason) AS change_reason,
        group_concat(dbr.reason, char(31)) AS build_reasons,
        0 AS is_collection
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
    UNION ALL
    SELECT
        pv.version AS codified_date,
        lc.library_mpath AS doc_mpath,
        lib.url AS url,
        et.title AS title,
        group_concat(lc.status) AS statuses,
        NULL AS change_reason,
        NULL AS build_reasons,
        1 AS is_collection
    FROM library_change lc
    JOIN publication_has_publication_versions phpv
        ON lc.publication_version_id = phpv.publication_version_id
    JOIN publication_version pv
        ON phpv.publication_version_id = pv.id
    JOIN library lib
        ON lib.mpath = lc.library_mpath
    LEFT JOIN element_title et
        ON et.publication_version_id = lc.publication_version_id
        AND et.url = lib.url
    WHERE phpv.publication_id = $1
        AND lib.fonds = $2
        AND (lib.url = $3
             OR (lib.url >= $4 AND lib.url < $5)
             OR (lib.url >= $6 AND lib.url < $7))
    GROUP BY lc.publication_version_id, lc.library_mpath
    )
    ORDER BY codified_date DESC, url ASC, doc_mpath ASC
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
    /// 1 if the row comes from `library_change`, and 0 if it comes from
    /// `document_change`.
    is_collection: i64,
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
            is_collection: row.is_collection != 0,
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

/// The head of the query that reads the dates on which document elements
/// changed, up to the publication id it binds.
const DOCUMENT_CHANGE_DATES: &str = "
        SELECT dc.doc_mpath AS mpath, pv.version AS codified_date
        FROM document_change dc
        JOIN publication_has_publication_versions phpv
            ON dc.publication_version_id = phpv.publication_version_id
        JOIN publication_version pv
            ON phpv.publication_version_id = pv.id
        WHERE phpv.publication_id = ";

/// The head of the query that reads the dates on which collections changed,
/// up to the publication id it binds.
const COLLECTION_CHANGE_DATES: &str = "
        SELECT lc.library_mpath AS mpath, pv.version AS codified_date
        FROM library_change lc
        JOIN publication_has_publication_versions phpv
            ON lc.publication_version_id = phpv.publication_version_id
        JOIN publication_version pv
            ON phpv.publication_version_id = pv.id
        WHERE phpv.publication_id = ";

/// Each codified date on which an element of `changes` changed. The dates are
/// in increasing order and hold no repeated value. The materialized path is
/// the key.
///
/// The two streams are read one after the other, because a collection and a
/// document element keep their changes in different tables. One map holds
/// both: a document path starts with the title of its document, and a
/// collection path with the name of the RDF repository, so the two kinds
/// never collide.
///
/// These are second queries, and not subqueries in the query for the page.
/// The page holds a limited number of elements, so each stays one small
/// indexed read, also when there are many elements below the requested URL.
async fn change_dates_for(
    db: &DatabaseConnection,
    changes: &[ElementChange],
    publication_id: &str,
) -> anyhow::Result<BTreeMap<String, Vec<String>>> {
    let mut history: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (is_collection, head, column) in [
        (false, DOCUMENT_CHANGE_DATES, "dc.doc_mpath"),
        (true, COLLECTION_CHANGE_DATES, "lc.library_mpath"),
    ] {
        let mut mpaths: Vec<&String> = changes
            .iter()
            .filter(|change| change.is_collection == is_collection)
            .map(|change| &change.doc_mpath)
            .collect();
        mpaths.sort();
        mpaths.dedup();
        if mpaths.is_empty() {
            continue;
        }
        for (mpath, date) in dates_for_mpaths(db, publication_id, &mpaths, head, column).await? {
            history.entry(mpath).or_default().push(date);
        }
    }
    for dates in history.values_mut() {
        dates.sort();
        dates.dedup();
    }
    Ok(history)
}

/// The `(materialized path, codified date)` pair of each change recorded for
/// `mpaths` in one publication.
///
/// `head` selects the stream to read and `column` names the path column of
/// that stream.
async fn dates_for_mpaths(
    db: &DatabaseConnection,
    publication_id: &str,
    mpaths: &[&String],
    head: &str,
    column: &str,
) -> anyhow::Result<Vec<(String, String)>> {
    let mut builder = QueryBuilder::new(head);
    builder.push_bind(publication_id.to_owned());
    builder.push(format!(" AND {column} IN ("));
    let mut separated = builder.separated(", ");
    for mpath in mpaths {
        separated.push_bind((*mpath).clone());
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
    Ok(rows)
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
            is_collection: 0,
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
