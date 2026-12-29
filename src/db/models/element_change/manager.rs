//! Manager for the read-only view of the element changes.
use async_trait::async_trait;

use super::{ChangeCounts, ElementChange, FeedScope, MenuNode, TocPlace};
use crate::db::{DatabaseConnection, DatabaseKind};
use sqlx::QueryBuilder;
use std::collections::BTreeMap;
use std::sync::LazyLock;

/// The character between the build reasons of one change. The Unit
/// Separator, which a build reason, an RDF token, cannot contain.
const BUILD_REASON_SEPARATOR: char = '\u{1f}';

/// The collections and elements at a URL and below it in a publication's
/// table of contents, `is_collection` 1 for a collection. A url the table of
/// contents does not hold still finds what is at it. Below means listed under
/// it in any version, so a url that moved counts under each parent it had.
/// `$1` is the fonds, `$2` the URL and `$3` the publication id.
const AT_AND_BELOW_URL: &str = "
    WITH RECURSIVE below(url_id) AS (
        SELECT id FROM element_url WHERE fonds = $1 AND url = $2
        UNION
        SELECT p.url_id
        FROM element_position p
        JOIN below ON p.parent_url_id = below.url_id
        WHERE p.publication_id = $3
    ),
    urls(url) AS (
        SELECT $2
        UNION
        SELECT u.url FROM below JOIN element_url u ON u.id = below.url_id
    )
    SELECT 1 AS is_collection, lib.mpath AS mpath
    FROM library lib
    JOIN urls ON urls.url = lib.url
    WHERE lib.fonds = $1
    UNION ALL
    SELECT 0 AS is_collection, de.doc_mpath AS mpath
    FROM document_element de
    JOIN urls ON urls.url = de.url
    WHERE de.fonds = $1
";

/// Each element whose mpath starts with one of `$1`, a JSON array, them
/// included. An mpath ends in `|`, so those that start with it sort from it
/// up to it with `}`, the next byte, for that `|`.
const DOC_MPATHS_UNDER: &str = "
    SELECT DISTINCT de.doc_mpath
    FROM json_each($1) initial
    CROSS JOIN document_element de
        ON de.doc_mpath >= initial.value
        AND de.doc_mpath < substr(initial.value, 1, length(initial.value) - 1) || '}'
";

/// The number of changes in a [`FeedScope`], and how many of them are in the
/// newest version. Counts the rows [`FIND_CHANGES_IN_SCOPE`] returns and
/// filters them the same way: change one, and change the other with it.
///
/// `$1` is the publication id; `$2` and `$3` are the scope's document and
/// collection mpaths, as JSON arrays.
const COUNT_CHANGES_IN_SCOPE: &str = "
    WITH changes AS (
    SELECT pv.version AS codified_date
    FROM document_change dc
    JOIN publication_has_publication_versions phpv
        ON dc.publication_version_id = phpv.publication_version_id
    JOIN publication_version pv
        ON phpv.publication_version_id = pv.id
    WHERE phpv.publication_id = $1
        AND dc.doc_mpath IN (SELECT value FROM json_each($2))
    GROUP BY dc.publication_version_id, dc.doc_mpath
    UNION ALL
    SELECT pv.version AS codified_date
    FROM library_change lc
    JOIN publication_has_publication_versions phpv
        ON lc.publication_version_id = phpv.publication_version_id
    JOIN publication_version pv
        ON phpv.publication_version_id = pv.id
    WHERE phpv.publication_id = $1
        AND lc.library_mpath IN (SELECT value FROM json_each($3))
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

/// One page of the changes in a [`FeedScope`], newest version first, then by
/// URL, then by materialized path. `is_collection` tells the two streams
/// apart.
///
/// The last sort key fixes the order of two elements that share a URL, so a
/// row cannot move between pages across requests.
///
/// Each stream is grouped by element and version, so an element added and
/// made effective on one date is one row with two statuses. `MAX` takes the
/// note, which every row of a group shares.
///
/// A collection row that only repeats a document below it is dropped:
/// `changed_library_document` links the two. A row that adds the collection
/// stays, because no document below it reports that.
///
/// The page is cut before the titles and build reasons are read, so they
/// are read for its rows only. A row's title is its url's newest title in
/// the publication's table of contents at or before the row's version.
///
/// `$1` to `$3` are as in [`COUNT_CHANGES_IN_SCOPE`]. `$4` is the limit and
/// `$5` the offset.
const FIND_CHANGES_IN_SCOPE: &str = "
    SELECT
        page.codified_date AS codified_date,
        page.doc_mpath AS doc_mpath,
        page.url AS url,
        (SELECT t.title FROM element_title t
            JOIN element_url u ON u.id = t.url_id
            WHERE u.url = page.url
                AND u.fonds = (SELECT fonds FROM publication WHERE id = $1)
                AND t.publication_id = $1
                AND t.version <= page.codified_date
            ORDER BY t.version DESC
            LIMIT 1) AS title,
        page.statuses AS statuses,
        page.change_reason AS change_reason,
        (SELECT group_concat(dbr.reason, char(31))
         FROM document_build_reason dbr
         WHERE dbr.publication_version_id = page.publication_version_id
            AND dbr.doc_mpath = page.doc_mpath) AS build_reasons,
        page.is_collection AS is_collection
    FROM (
    SELECT
        pv.version AS codified_date,
        dc.publication_version_id AS publication_version_id,
        dc.doc_mpath AS doc_mpath,
        de.url AS url,
        group_concat(dc.status) AS statuses,
        MAX(dc.change_reason) AS change_reason,
        0 AS is_collection
    FROM document_change dc
    JOIN publication_has_publication_versions phpv
        ON dc.publication_version_id = phpv.publication_version_id
    JOIN publication_version pv
        ON phpv.publication_version_id = pv.id
    JOIN document_element de
        ON de.doc_mpath = dc.doc_mpath
    WHERE phpv.publication_id = $1
        AND dc.doc_mpath IN (SELECT value FROM json_each($2))
    GROUP BY dc.publication_version_id, dc.doc_mpath
    UNION ALL
    SELECT
        pv.version AS codified_date,
        lc.publication_version_id AS publication_version_id,
        lc.library_mpath AS doc_mpath,
        lib.url AS url,
        group_concat(lc.status) AS statuses,
        NULL AS change_reason,
        1 AS is_collection
    FROM library_change lc
    JOIN publication_has_publication_versions phpv
        ON lc.publication_version_id = phpv.publication_version_id
    JOIN publication_version pv
        ON phpv.publication_version_id = pv.id
    JOIN library lib
        ON lib.mpath = lc.library_mpath
    WHERE phpv.publication_id = $1
        AND lc.library_mpath IN (SELECT value FROM json_each($3))
        AND (CAST(lc.status AS INTEGER) = 0 OR NOT EXISTS (
            SELECT 1
            FROM changed_library_document cld
            JOIN document_change dc2
                ON dc2.id = cld.document_change_id
            WHERE cld.library_mpath = lc.library_mpath
                AND dc2.publication_version_id = lc.publication_version_id
        ))
    GROUP BY lc.publication_version_id, lc.library_mpath
    ORDER BY codified_date DESC, url ASC, doc_mpath ASC
    LIMIT $4 OFFSET $5
    ) page
    ORDER BY page.codified_date DESC, page.url ASC, page.doc_mpath ASC
";

/// Every change in a [`FeedScope`] in chosen versions, without paging, by
/// URL. The menu reads it: no build reasons or notes, and titles for every
/// row. Its `{version_filter}` says which versions: see
/// [`FIND_CHANGES_IN_VERSION_IN_SCOPE`] and
/// [`FIND_CHANGES_BETWEEN_VERSIONS_IN_SCOPE`].
///
/// `$1` to `$3` are as in [`COUNT_CHANGES_IN_SCOPE`]. An element changed in
/// several of the versions comes once for each, newest first.
///
/// The document stream starts from the scope's mpaths, each an indexed read
/// of its changes, with `CROSS JOIN` keeping that order: filtering every
/// change of the publication by the scope instead takes seconds.
const CHANGES_IN_VERSIONS_IN_SCOPE: &str = "
    SELECT codified_date, doc_mpath, url, title, statuses,
           NULL AS change_reason, NULL AS build_reasons, is_collection
    FROM (
    SELECT
        pv.version AS codified_date,
        dc.doc_mpath AS doc_mpath,
        de.url AS url,
        (SELECT t.title FROM element_title t
            JOIN element_url u ON u.id = t.url_id
            WHERE u.url = de.url
                AND u.fonds = (SELECT fonds FROM publication WHERE id = $1)
                AND t.publication_id = $1
                AND t.version <= pv.version
            ORDER BY t.version DESC
            LIMIT 1) AS title,
        group_concat(dc.status) AS statuses,
        0 AS is_collection
    FROM json_each($2) scoped
    CROSS JOIN document_change dc
        ON dc.doc_mpath = scoped.value
    CROSS JOIN publication_has_publication_versions phpv
        ON dc.publication_version_id = phpv.publication_version_id
    CROSS JOIN publication_version pv
        ON phpv.publication_version_id = pv.id
    CROSS JOIN document_element de
        ON de.doc_mpath = dc.doc_mpath
    WHERE phpv.publication_id = $1
        AND {version_filter}
    GROUP BY dc.publication_version_id, dc.doc_mpath
    UNION ALL
    SELECT
        pv.version AS codified_date,
        lc.library_mpath AS doc_mpath,
        lib.url AS url,
        (SELECT t.title FROM element_title t
            JOIN element_url u ON u.id = t.url_id
            WHERE u.url = lib.url
                AND u.fonds = (SELECT fonds FROM publication WHERE id = $1)
                AND t.publication_id = $1
                AND t.version <= pv.version
            ORDER BY t.version DESC
            LIMIT 1) AS title,
        group_concat(lc.status) AS statuses,
        1 AS is_collection
    FROM library_change lc
    JOIN publication_has_publication_versions phpv
        ON lc.publication_version_id = phpv.publication_version_id
    JOIN publication_version pv
        ON phpv.publication_version_id = pv.id
    JOIN library lib
        ON lib.mpath = lc.library_mpath
    WHERE phpv.publication_id = $1
        AND {version_filter}
        AND lc.library_mpath IN (SELECT value FROM json_each($3))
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

/// [`CHANGES_IN_VERSIONS_IN_SCOPE`] for one version: `$4`.
static FIND_CHANGES_IN_VERSION_IN_SCOPE: LazyLock<String> =
    LazyLock::new(|| CHANGES_IN_VERSIONS_IN_SCOPE.replace("{version_filter}", "pv.version = $4"));

/// [`CHANGES_IN_VERSIONS_IN_SCOPE`] for the versions after `$4`, up to and
/// including `$5`: what changed from the version of `$4` to that of `$5`.
static FIND_CHANGES_BETWEEN_VERSIONS_IN_SCOPE: LazyLock<String> = LazyLock::new(|| {
    CHANGES_IN_VERSIONS_IN_SCOPE.replace("{version_filter}", "pv.version > $4 AND pv.version <= $5")
});

/// The URL of each element in `$1`, a JSON array of mpaths. `CROSS JOIN`
/// keeps each a lookup by key, whatever the statistics say.
const FIND_ELEMENT_URLS: &str = "
    SELECT de.doc_mpath, de.url
    FROM json_each($1) wanted
    CROSS JOIN document_element de ON de.doc_mpath = wanted.value
";

/// Each place, in any version of publication `$3`, of the URLs in `$1`, a
/// JSON array, and of every URL above them. `$2` is the fonds.
const FIND_PLACES_ABOVE: &str = "
    WITH RECURSIVE above(url_id) AS (
        SELECT u.id
        FROM json_each($1) wanted
        CROSS JOIN element_url u ON u.fonds = $2 AND u.url = wanted.value
        UNION
        SELECT p.parent_url_id
        FROM above
        CROSS JOIN element_position p
            ON p.publication_id = $3 AND p.url_id = above.url_id
    )
    SELECT child.url AS url, parent.url AS parent_url, p.version, p.position
    FROM above
    CROSS JOIN element_position p
        ON p.publication_id = $3 AND p.url_id = above.url_id
    CROSS JOIN element_url child ON child.id = p.url_id
    CROSS JOIN element_url parent ON parent.id = p.parent_url_id
";

/// Each URL in `$1`, a JSON array, with whether a collection is at it and
/// its newest title in publication `$3` at or before `$4`. `$2` is the
/// fonds.
const FIND_MENU_NODES: &str = "
    SELECT
        wanted.value AS url,
        EXISTS (SELECT 1 FROM library lib
            WHERE lib.url = wanted.value AND lib.fonds = $2) AS is_collection,
        (SELECT t.title
            FROM element_url u
            CROSS JOIN element_title t ON t.url_id = u.id
            WHERE u.fonds = $2 AND u.url = wanted.value
                AND t.publication_id = $3 AND t.version <= $4
            ORDER BY t.version DESC
            LIMIT 1) AS title
    FROM json_each($1) wanted
";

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
    /// Each status in this version, comma-separated by `group_concat`, in no
    /// set order. `None` only if every status in the group is NULL, which the
    /// ingest never writes.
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

/// The mpaths no other of `mpaths` is above, sorted: an mpath is above each
/// one that starts with it. [`DOC_MPATHS_UNDER`] finds the rest below them.
fn topmost(mut mpaths: Vec<String>) -> Vec<String> {
    mpaths.sort_unstable();
    let mut tops: Vec<String> = Vec::new();
    for mpath in mpaths {
        if tops
            .last()
            .is_none_or(|top| !mpath.starts_with(top.as_str()))
        {
            tops.push(mpath);
        }
    }
    tops
}

#[async_trait]
impl super::Manager for DatabaseConnection {
    /// # Errors
    /// Errors if the connection to the database fails.
    async fn scope_of_url(
        &self,
        url: &str,
        fonds: &str,
        publication_id: &str,
    ) -> anyhow::Result<FeedScope> {
        match self.kind {
            DatabaseKind::Sqlite => {
                let mut connection = self.pool.acquire().await?;
                let found = sqlx::query_as::<_, (i64, String)>(AT_AND_BELOW_URL)
                    .bind(fonds)
                    .bind(url)
                    .bind(publication_id)
                    .fetch_all(&mut *connection)
                    .await?;
                let (collections, elements): (Vec<_>, Vec<_>) = found
                    .into_iter()
                    .partition(|&(is_collection, _)| is_collection == 1);
                let library_mpaths = collections.into_iter().map(|(_, mpath)| mpath).collect();
                let initial = topmost(elements.into_iter().map(|(_, mpath)| mpath).collect());
                // The table of contents can leave out the elements inside a
                // document it lists, such as the sections of a document
                // published as one page: they are found below it by mpath.
                let doc_mpaths = sqlx::query_scalar::<_, String>(DOC_MPATHS_UNDER)
                    .bind(serde_json::to_string(&initial)?)
                    .fetch_all(&mut *connection)
                    .await?;
                Ok(FeedScope {
                    library_mpaths,
                    doc_mpaths,
                })
            }
        }
    }

    /// # Errors
    /// Errors if the connection fails, or a count exceeds a `usize`.
    async fn count_changes_in_scope(
        &self,
        scope: &FeedScope,
        publication_id: &str,
    ) -> anyhow::Result<ChangeCounts> {
        let doc_mpaths = serde_json::to_string(&scope.doc_mpaths)?;
        let library_mpaths = serde_json::to_string(&scope.library_mpaths)?;
        let row = match self.kind {
            DatabaseKind::Sqlite => {
                let mut connection = self.pool.acquire().await?;
                sqlx::query_as::<_, (i64, i64)>(COUNT_CHANGES_IN_SCOPE)
                    .bind(publication_id)
                    .bind(doc_mpaths)
                    .bind(library_mpaths)
                    .fetch_one(&mut *connection)
                    .await?
            }
        };
        Ok(ChangeCounts {
            total: usize::try_from(row.0)?,
            newest_version: usize::try_from(row.1)?,
        })
    }

    /// One page of the changes in `scope`, grouped by version and element,
    /// with each document's build reasons in one column.
    ///
    /// # Errors
    /// Errors if the connection to the database fails, or if `limit` or
    /// `offset` is too large for the integer type of the database.
    async fn find_changes_in_scope(
        &self,
        scope: &FeedScope,
        publication_id: &str,
        limit: usize,
        offset: usize,
    ) -> anyhow::Result<Vec<ElementChange>> {
        let doc_mpaths = serde_json::to_string(&scope.doc_mpaths)?;
        let library_mpaths = serde_json::to_string(&scope.library_mpaths)?;
        let rows = match self.kind {
            DatabaseKind::Sqlite => {
                let mut connection = self.pool.acquire().await?;
                sqlx::query_as::<_, ElementChangeRow>(FIND_CHANGES_IN_SCOPE)
                    .bind(publication_id)
                    .bind(doc_mpaths)
                    .bind(library_mpaths)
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

    /// # Errors
    /// Errors if the connection to the database fails.
    async fn find_changes_in_version_in_scope(
        &self,
        scope: &FeedScope,
        publication_id: &str,
        version: &str,
    ) -> anyhow::Result<Vec<ElementChange>> {
        changes_in_versions_in_scope(
            self,
            FIND_CHANGES_IN_VERSION_IN_SCOPE.as_str(),
            scope,
            publication_id,
            &[version],
        )
        .await
    }

    /// # Errors
    /// Errors if the connection to the database fails.
    async fn find_changes_between_versions_in_scope(
        &self,
        scope: &FeedScope,
        publication_id: &str,
        after: &str,
        up_to: &str,
    ) -> anyhow::Result<Vec<ElementChange>> {
        changes_in_versions_in_scope(
            self,
            FIND_CHANGES_BETWEEN_VERSIONS_IN_SCOPE.as_str(),
            scope,
            publication_id,
            &[after, up_to],
        )
        .await
    }

    /// # Errors
    /// Errors if the connection to the database fails.
    async fn find_element_urls(
        &self,
        doc_mpaths: &[String],
    ) -> anyhow::Result<Vec<(String, String)>> {
        let wanted = serde_json::to_string(doc_mpaths)?;
        Ok(match self.kind {
            DatabaseKind::Sqlite => {
                let mut connection = self.pool.acquire().await?;
                sqlx::query_as::<_, (String, String)>(FIND_ELEMENT_URLS)
                    .bind(wanted)
                    .fetch_all(&mut *connection)
                    .await?
            }
        })
    }

    /// # Errors
    /// Errors if the connection to the database fails.
    async fn find_places_above(
        &self,
        urls: &[String],
        fonds: &str,
        publication_id: &str,
    ) -> anyhow::Result<Vec<TocPlace>> {
        let wanted = serde_json::to_string(urls)?;
        Ok(match self.kind {
            DatabaseKind::Sqlite => {
                let mut connection = self.pool.acquire().await?;
                sqlx::query_as::<_, TocPlace>(FIND_PLACES_ABOVE)
                    .bind(wanted)
                    .bind(fonds)
                    .bind(publication_id)
                    .fetch_all(&mut *connection)
                    .await?
            }
        })
    }

    /// # Errors
    /// Errors if the connection to the database fails.
    async fn find_menu_nodes(
        &self,
        urls: &[String],
        fonds: &str,
        publication_id: &str,
        version: &str,
    ) -> anyhow::Result<Vec<MenuNode>> {
        let wanted = serde_json::to_string(urls)?;
        let rows = match self.kind {
            DatabaseKind::Sqlite => {
                let mut connection = self.pool.acquire().await?;
                sqlx::query_as::<_, (String, i64, Option<String>)>(FIND_MENU_NODES)
                    .bind(wanted)
                    .bind(fonds)
                    .bind(publication_id)
                    .bind(version)
                    .fetch_all(&mut *connection)
                    .await?
            }
        };
        Ok(rows
            .into_iter()
            .map(|(url, is_collection, title)| MenuNode {
                url,
                is_collection: is_collection != 0,
                title,
            })
            .collect())
    }
}

/// Runs `sql`, a menu query over a [`FeedScope`], with the `versions` it
/// binds from `$4` on. Empty for an empty scope.
async fn changes_in_versions_in_scope(
    db: &DatabaseConnection,
    sql: &'static str,
    scope: &FeedScope,
    publication_id: &str,
    versions: &[&str],
) -> anyhow::Result<Vec<ElementChange>> {
    if scope.is_empty() {
        return Ok(Vec::new());
    }
    let doc_mpaths = serde_json::to_string(&scope.doc_mpaths)?;
    let library_mpaths = serde_json::to_string(&scope.library_mpaths)?;
    let rows = match db.kind {
        DatabaseKind::Sqlite => {
            let mut connection = db.pool.acquire().await?;
            let mut query = sqlx::query_as::<_, ElementChangeRow>(sql)
                .bind(publication_id)
                .bind(doc_mpaths)
                .bind(library_mpaths);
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
    use super::{topmost, ElementChange, ElementChangeRow};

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

    #[test]
    fn topmost_where_mpaths_are_below_others_expect_only_the_highest() {
        let mpaths = ["B|2|", "A|", "A|1|", "B|", "AB|", "A|1|a|"]
            .map(str::to_owned)
            .to_vec();

        assert_eq!(topmost(mpaths), vec!["AB|", "A|", "B|"]);
    }
}
