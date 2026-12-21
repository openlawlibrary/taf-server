//! Manager for the read-only view of the element changes.
use async_trait::async_trait;

use super::{ChangeCounts, ElementChange};
use crate::db::{DatabaseConnection, DatabaseKind};
use sqlx::QueryBuilder;
use std::collections::BTreeMap;
use std::sync::LazyLock;

/// The character between the build reasons of one change. The Unit
/// Separator, which a build reason, an RDF token, cannot contain.
const BUILD_REASON_SEPARATOR: char = '\u{1f}';

/// The number of changes at one URL and below it, and how many of them are
/// in the newest version. Counts the rows [`FIND_CHANGES_UNDER_URL`] returns
/// and filters them the same way: change one, and change the other with it.
///
/// `$1` is the publication id. `$2` is the fonds. `$3` is the requested URL.
/// `$4` to `$9` are the three half-open ranges of the URLs below it.
const COUNT_CHANGES_UNDER_URL: &str = "
    WITH changes AS (
    SELECT pv.version AS codified_date, dc.doc_mpath AS mpath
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
             OR (de.url >= $6 AND de.url < $7)
             OR (de.url >= $8 AND de.url < $9))
    GROUP BY dc.publication_version_id, dc.doc_mpath
    UNION ALL
    SELECT pv.version AS codified_date, lc.library_mpath AS mpath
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
             OR (lib.url >= $6 AND lib.url < $7)
             OR (lib.url >= $8 AND lib.url < $9))
        AND (CAST(lc.status AS INTEGER) = 0 OR NOT EXISTS (
            SELECT 1
            FROM changed_library_document cld
            JOIN document_change dc2
                ON dc2.id = cld.document_change_id
            WHERE cld.library_mpath = lc.library_mpath
                AND dc2.publication_version_id = lc.publication_version_id
        ))
    GROUP BY lc.publication_version_id, lc.library_mpath
    )
    SELECT COUNT(*) AS total,
           COALESCE(SUM(CASE WHEN codified_date =
               (SELECT MAX(codified_date) FROM changes) THEN 1 ELSE 0 END), 0) AS newest
    FROM changes
";

/// Whether the archive holds an element or a collection at one URL or below
/// it, in any publication.
///
/// `$1` is the fonds. `$2` is the requested URL. `$3` to `$8` are the three
/// half-open ranges of the URLs below it.
const EXISTS_UNDER_URL: &str = "
    SELECT EXISTS (
        SELECT 1 FROM document_element de
        WHERE de.fonds = $1
            AND (de.url = $2
                 OR (de.url >= $3 AND de.url < $4)
                 OR (de.url >= $5 AND de.url < $6)
                 OR (de.url >= $7 AND de.url < $8))
        UNION ALL
        SELECT 1 FROM library lib
        WHERE lib.fonds = $1
            AND (lib.url = $2
                 OR (lib.url >= $3 AND lib.url < $4)
                 OR (lib.url >= $5 AND lib.url < $6)
                 OR (lib.url >= $7 AND lib.url < $8))
        LIMIT 1
    )
";

/// One page of the changes recorded at one URL and below it, newest version
/// first, then by URL, then by materialized path. `is_collection` tells the
/// two streams apart.
///
/// The last sort key fixes the order of two elements that share a URL, so a
/// row cannot move between pages across requests.
///
/// Each stream is grouped by element and version, so an element added and
/// made effective on one date is one row with two statuses. `MAX` takes the
/// note, which every row of a group shares, and `group_concat` joins the
/// build reasons for the code below to divide again.
///
/// A collection row that only repeats a document below it is dropped:
/// `changed_library_document` links the two. A row that adds the collection
/// stays, because no document below it reports that.
///
/// `$1` to `$9` are as in [`COUNT_CHANGES_UNDER_URL`]. `$10` is the limit and
/// `$11` the offset.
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
             OR (de.url >= $6 AND de.url < $7)
             OR (de.url >= $8 AND de.url < $9))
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
             OR (lib.url >= $6 AND lib.url < $7)
             OR (lib.url >= $8 AND lib.url < $9))
        AND (CAST(lc.status AS INTEGER) = 0 OR NOT EXISTS (
            SELECT 1
            FROM changed_library_document cld
            JOIN document_change dc2
                ON dc2.id = cld.document_change_id
            WHERE cld.library_mpath = lc.library_mpath
                AND dc2.publication_version_id = lc.publication_version_id
        ))
    GROUP BY lc.publication_version_id, lc.library_mpath
    )
    ORDER BY codified_date DESC, url ASC, doc_mpath ASC
    LIMIT $10 OFFSET $11
";

/// [`FIND_CHANGES_UNDER_URL`] for chosen versions, without paging. Its
/// `{version_filter}` says which versions: see
/// [`FIND_CHANGES_IN_VERSION_UNDER_URL`] and
/// [`FIND_CHANGES_BETWEEN_VERSIONS_UNDER_URL`].
///
/// `$1` to `$9` are as in [`COUNT_CHANGES_UNDER_URL`]. An element changed in
/// several of the versions comes once for each, newest first.
const CHANGES_IN_VERSIONS_UNDER_URL: &str = "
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
        AND {version_filter}
        AND (de.url = $3
             OR (de.url >= $4 AND de.url < $5)
             OR (de.url >= $6 AND de.url < $7)
             OR (de.url >= $8 AND de.url < $9))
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
        AND {version_filter}
        AND (lib.url = $3
             OR (lib.url >= $4 AND lib.url < $5)
             OR (lib.url >= $6 AND lib.url < $7)
             OR (lib.url >= $8 AND lib.url < $9))
        AND (CAST(lc.status AS INTEGER) = 0 OR NOT EXISTS (
            SELECT 1
            FROM changed_library_document cld
            JOIN document_change dc2
                ON dc2.id = cld.document_change_id
            WHERE cld.library_mpath = lc.library_mpath
                AND dc2.publication_version_id = lc.publication_version_id
        ))
    GROUP BY lc.publication_version_id, lc.library_mpath
    )
    ORDER BY url ASC, doc_mpath ASC, codified_date DESC
";

/// [`CHANGES_IN_VERSIONS_UNDER_URL`] for one version: `$10`.
static FIND_CHANGES_IN_VERSION_UNDER_URL: LazyLock<String> =
    LazyLock::new(|| CHANGES_IN_VERSIONS_UNDER_URL.replace("{version_filter}", "pv.version = $10"));

/// [`CHANGES_IN_VERSIONS_UNDER_URL`] for the versions after `$10`, up to and
/// including `$11`: what changed from the version of `$10` to that of `$11`.
static FIND_CHANGES_BETWEEN_VERSIONS_UNDER_URL: LazyLock<String> = LazyLock::new(|| {
    CHANGES_IN_VERSIONS_UNDER_URL
        .replace("{version_filter}", "pv.version > $10 AND pv.version <= $11")
});

/// The URL ranges that hold all the elements below one URL.
///
/// A part of a document has either its own path (`/code/23.24.020`) or a
/// fragment of the document that holds it (`/charter#IV`). A feed covers
/// both, so each form has its own half-open range.
struct DescendantBounds {
    /// The first URL of the `{url}#...` range: elements in the document.
    fragment_start: String,
    /// The URL after the last of that range.
    fragment_end: String,
    /// The first URL of the `{url}/...` range: paths below the document.
    segment_start: String,
    /// The URL after the last of that range.
    segment_end: String,
    /// The first URL of the `{url}.` range: parts like `/code/ENV.02`.
    name_start: String,
    /// The URL after the last of that range.
    name_end: String,
}

/// The three half-open ranges of the URLs below `url`.
///
/// `SQLite` compares text by bytes, and the byte after `#` is `$`, after `/`
/// is `0`. Better than a `LIKE` prefix: no `%` or `_` in a URL is read as a
/// wildcard, and one range from `#` to `0` would hold `/code-of-conduct`.
/// The byte after `.` is `/`, so `{url}.` to `{url}/` holds `/code/ENV.02`
/// (and also `/code.html`, which archives don't use).
fn descendant_url_bounds(url: &str) -> DescendantBounds {
    let trimmed = url.trim_end_matches('/');
    DescendantBounds {
        fragment_start: format!("{trimmed}#"),
        fragment_end: format!("{trimmed}$"),
        segment_start: format!("{trimmed}/"),
        segment_end: format!("{trimmed}0"),
        name_start: format!("{trimmed}."),
        name_end: format!("{trimmed}/"),
    }
}

/// One row of the query, with its build reasons still joined into one.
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
    /// Each status in this version, comma-separated by `group_concat`, and
    /// repeated where a joined table multiplies the rows. `None` only if
    /// every status in the group is NULL, which the ingest never writes.
    statuses: Option<String>,
    /// The reason recorded for the change, if there is one.
    change_reason: Option<String>,
    /// The document's build reasons for this version, separated by
    /// [`BUILD_REASON_SEPARATOR`]. `None` if it has none.
    build_reasons: Option<String>,
    /// 1 from `library_change`, 0 from `document_change`.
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
    /// # Errors
    /// Errors if the connection fails, or a count exceeds a `usize`.
    async fn count_changes_under_url(
        &self,
        url: &str,
        fonds: &str,
        publication_id: &str,
    ) -> anyhow::Result<ChangeCounts> {
        let bounds = descendant_url_bounds(url);
        let row = match self.kind {
            DatabaseKind::Sqlite => {
                let mut connection = self.pool.acquire().await?;
                sqlx::query_as::<_, (i64, i64)>(COUNT_CHANGES_UNDER_URL)
                    .bind(publication_id)
                    .bind(fonds)
                    .bind(url)
                    .bind(bounds.fragment_start)
                    .bind(bounds.fragment_end)
                    .bind(bounds.segment_start)
                    .bind(bounds.segment_end)
                    .bind(bounds.name_start)
                    .bind(bounds.name_end)
                    .fetch_one(&mut *connection)
                    .await?
            }
        };
        Ok(ChangeCounts {
            total: usize::try_from(row.0)?,
            newest_version: usize::try_from(row.1)?,
        })
    }

    /// Whether the archive holds anything at `url` or below it.
    ///
    /// # Errors
    /// Errors if the connection to the database fails.
    async fn url_exists(&self, url: &str, fonds: &str) -> anyhow::Result<bool> {
        let bounds = descendant_url_bounds(url);
        let found = match self.kind {
            DatabaseKind::Sqlite => {
                let mut connection = self.pool.acquire().await?;
                sqlx::query_as::<_, (i64,)>(EXISTS_UNDER_URL)
                    .bind(fonds)
                    .bind(url)
                    .bind(bounds.fragment_start)
                    .bind(bounds.fragment_end)
                    .bind(bounds.segment_start)
                    .bind(bounds.segment_end)
                    .bind(bounds.name_start)
                    .bind(bounds.name_end)
                    .fetch_one(&mut *connection)
                    .await?
            }
        };
        Ok(found.0 != 0)
    }

    /// One page of the changes recorded for `url` and for each path below
    /// it, grouped by version and element, with each document's build
    /// reasons in one column.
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
                    .bind(bounds.name_start)
                    .bind(bounds.name_end)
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

    /// Every change at `url` and below it in `version`.
    ///
    /// # Errors
    /// Errors if the connection to the database fails.
    async fn find_changes_in_version_under_url(
        &self,
        url: &str,
        fonds: &str,
        publication_id: &str,
        version: &str,
    ) -> anyhow::Result<Vec<ElementChange>> {
        changes_in_versions_under_url(
            self,
            FIND_CHANGES_IN_VERSION_UNDER_URL.as_str(),
            url,
            fonds,
            publication_id,
            &[version],
        )
        .await
    }

    /// Every change at `url` and below it in the versions after `after`, up
    /// to and including `up_to`.
    ///
    /// # Errors
    /// Errors if the connection to the database fails.
    async fn find_changes_between_versions_under_url(
        &self,
        url: &str,
        fonds: &str,
        publication_id: &str,
        after: &str,
        up_to: &str,
    ) -> anyhow::Result<Vec<ElementChange>> {
        changes_in_versions_under_url(
            self,
            FIND_CHANGES_BETWEEN_VERSIONS_UNDER_URL.as_str(),
            url,
            fonds,
            publication_id,
            &[after, up_to],
        )
        .await
    }
}

/// Runs `sql`, a form of [`CHANGES_IN_VERSIONS_UNDER_URL`], with the
/// `versions` its filter binds from `$10` on.
async fn changes_in_versions_under_url(
    db: &DatabaseConnection,
    sql: &'static str,
    url: &str,
    fonds: &str,
    publication_id: &str,
    versions: &[&str],
) -> anyhow::Result<Vec<ElementChange>> {
    let bounds = descendant_url_bounds(url);
    let rows = match db.kind {
        DatabaseKind::Sqlite => {
            let mut connection = db.pool.acquire().await?;
            let mut query = sqlx::query_as::<_, ElementChangeRow>(sql)
                .bind(publication_id)
                .bind(fonds)
                .bind(url)
                .bind(bounds.fragment_start)
                .bind(bounds.fragment_end)
                .bind(bounds.segment_start)
                .bind(bounds.segment_end)
                .bind(bounds.name_start)
                .bind(bounds.name_end);
            for version in versions {
                query = query.bind(*version);
            }
            query.fetch_all(&mut *connection).await?
        }
    };
    Ok(rows.into_iter().map(Into::into).collect())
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

/// Each codified date on which an element of `changes` changed, sorted and
/// deduplicated, keyed by materialized path. The two streams live in
/// different tables but share one map, because their paths never collide.
///
/// Separate queries rather than subqueries of the page query: the page holds
/// few elements, so each stays one small indexed read.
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

    /// True if `url` is in one of the ranges of `bounds`.
    fn is_within(bounds: &DescendantBounds, url: &str) -> bool {
        (url >= bounds.fragment_start.as_str() && url < bounds.fragment_end.as_str())
            || (url >= bounds.segment_start.as_str() && url < bounds.segment_end.as_str())
            || (url >= bounds.name_start.as_str() && url < bounds.name_end.as_str())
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
        assert!(!is_within(&bounds, "/code%20old"));
        // The requested path itself is matched by equality, not by a range.
        assert!(!is_within(&bounds, "/code"));
    }

    #[test]
    fn descendant_bounds_cover_the_parts_written_into_one_name() {
        // A library writes a chapter of title ENV as `/code/ENV.02`.
        let bounds = descendant_url_bounds("/code/ENV");

        assert!(is_within(&bounds, "/code/ENV.02"));
        assert!(is_within(&bounds, "/code/ENV.02.10"));
        assert!(!is_within(&bounds, "/code/ENVELOPE"));
    }

    #[test]
    fn descendant_bounds_cover_numbered_parts_and_not_a_longer_name() {
        let bounds = descendant_url_bounds("/10");

        assert!(is_within(&bounds, "/10.1"));
        assert!(is_within(&bounds, "/10.2"));
        assert!(is_within(&bounds, "/10.1.3"));
        assert!(!is_within(&bounds, "/10code"));
        assert!(!is_within(&bounds, "/100"));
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
        assert_eq!(with_slash.name_start, without.name_start);
        assert_eq!(with_slash.name_end, without.name_end);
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
