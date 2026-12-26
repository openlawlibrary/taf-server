//! Manager for the table of contents tables.
use std::collections::{HashMap, HashSet};

use async_trait::async_trait;
use sqlx::QueryBuilder;

use crate::db::{models::BATCH_SIZE, DatabaseTransaction};

use super::{HtmlCommit, Position, ReadPublication, Title};

/// HTML commits of the fonds' publications that are not revoked, oldest
/// version first within each publication. Versions without a real codified
/// date are left out. Within a version, the last build is read last, as the
/// dated pages serve it. The publication id and commit hash break ties, so
/// the order, and with it a publication's fingerprint, never changes between
/// runs.
const FIND_HTML_COMMITS: &str = "
    SELECT p.id AS publication_id, p.html_data_repo_name AS repo,
           d.commit_hash AS \"commit\", d.codified_date AS version
    FROM data_repo_commits d
    JOIN publication p ON p.id = d.publication_id
    WHERE p.fonds = $1 AND p.revoked = 0 AND d.repo_type = 'html'
      AND p.html_data_repo_name IS NOT NULL AND d.codified_date > '0001'
    ORDER BY p.date, p.name, p.id, d.codified_date, d.auth_commit_timestamp, d.commit_hash
";

/// Deletes the titles and the positions of the fonds' revoked publications.
const DELETE_REVOKED: [&str; 2] = [
    "DELETE FROM element_title WHERE publication_id IN (SELECT id FROM publication WHERE fonds = $1 AND revoked = 1)",
    "DELETE FROM element_position WHERE publication_id IN (SELECT id FROM publication WHERE fonds = $1 AND revoked = 1)",
];

#[async_trait]
impl super::TxManager for DatabaseTransaction {
    /// # Errors
    /// Errors if the query fails.
    async fn find_html_commits(&mut self, fonds: &str) -> anyhow::Result<Vec<HtmlCommit>> {
        Ok(sqlx::query_as::<_, HtmlCommit>(FIND_HTML_COMMITS)
            .bind(fonds)
            .fetch_all(&mut *self.tx)
            .await?)
    }

    /// # Errors
    /// Errors if the query fails.
    async fn find_toc_fingerprints(
        &mut self,
        fonds: &str,
    ) -> anyhow::Result<HashMap<String, Option<String>>> {
        Ok(sqlx::query_as::<_, (String, Option<String>)>(
            "SELECT id, toc_fingerprint FROM publication WHERE fonds = $1 AND revoked = 0",
        )
        .bind(fonds)
        .fetch_all(&mut *self.tx)
        .await?
        .into_iter()
        .collect())
    }

    /// # Errors
    /// Errors if the rows cannot be deleted.
    async fn delete_revoked_tocs(&mut self, fonds: &str) -> anyhow::Result<u64> {
        let mut deleted = 0;
        for statement in DELETE_REVOKED {
            deleted += sqlx::query(statement)
                .bind(fonds)
                .execute(&mut *self.tx)
                .await?
                .rows_affected();
        }
        Ok(deleted)
    }

    /// Adds the urls of `tocs` the fonds does not have yet, then, for each
    /// publication, deletes its titles and positions, inserts the new ones
    /// and stores its fingerprint.
    ///
    /// # Errors
    /// Errors if the rows cannot be deleted or inserted.
    async fn replace_publication_tocs(
        &mut self,
        fonds: &str,
        tocs: &[ReadPublication],
    ) -> anyhow::Result<()> {
        // In the order first seen, so ids follow reading order and rows
        // sorted by id are appended to the indexes rather than scattered.
        let mut seen: HashSet<&String> = HashSet::new();
        let urls: Vec<&String> = tocs
            .iter()
            .flat_map(|read| &read.toc.urls)
            .filter(|&url| seen.insert(url))
            .collect();
        let mut insert_urls =
            QueryBuilder::new("INSERT OR IGNORE INTO element_url ( fonds, url ) ");
        for chunk in urls.chunks(BATCH_SIZE) {
            insert_urls.push_values(chunk, |mut bindings, url| {
                bindings.push_bind(fonds).push_bind(*url);
            });
            insert_urls.build().execute(&mut *self.tx).await?;
            insert_urls.reset();
        }
        let ids: HashMap<String, i64> =
            sqlx::query_as::<_, (i64, String)>("SELECT id, url FROM element_url WHERE fonds = $1")
                .bind(fonds)
                .fetch_all(&mut *self.tx)
                .await?
                .into_iter()
                .map(|(id, url)| (url, id))
                .collect();
        for read in tocs {
            self.replace_publication_toc(read, &ids).await?;
        }
        Ok(())
    }
}

impl DatabaseTransaction {
    /// Replaces the titles and positions of `read`'s publication, with url
    /// ids from `ids`, and stores its fingerprint.
    async fn replace_publication_toc(
        &mut self,
        read: &ReadPublication,
        ids: &HashMap<String, i64>,
    ) -> anyhow::Result<()> {
        for statement in [
            "DELETE FROM element_title WHERE publication_id = $1",
            "DELETE FROM element_position WHERE publication_id = $1",
        ] {
            sqlx::query(statement)
                .bind(&read.publication_id)
                .execute(&mut *self.tx)
                .await?;
        }
        let toc = &read.toc;
        let id_of = |index: usize| toc.urls.get(index).and_then(|url| ids.get(url)).copied();

        // Sorted by url id, so the rows are appended to the primary key.
        let mut title_rows: Vec<(Option<i64>, &Title)> =
            toc.titles.iter().map(|row| (id_of(row.url), row)).collect();
        title_rows
            .sort_by(|left, right| (left.0, &left.1.version).cmp(&(right.0, &right.1.version)));
        let mut titles = QueryBuilder::new(
            "INSERT INTO element_title ( url_id, publication_id, version, title ) ",
        );
        for chunk in title_rows.chunks(BATCH_SIZE) {
            titles.push_values(chunk, |mut bindings, &(url_id, row)| {
                bindings
                    .push_bind(url_id)
                    .push_bind(&read.publication_id)
                    .push_bind(&row.version)
                    .push_bind(&row.title);
            });
            titles.build().execute(&mut *self.tx).await?;
            titles.reset();
        }

        let mut positions = QueryBuilder::new(
            "INSERT INTO element_position ( url_id, parent_url_id, publication_id, version, position ) ",
        );
        let mut position_rows: Vec<(Option<i64>, Option<i64>, &Position)> = toc
            .positions
            .iter()
            .map(|row| (id_of(row.parent), id_of(row.url), row))
            .collect();
        position_rows.sort_by(|left, right| {
            (left.0, left.1, &left.2.version).cmp(&(right.0, right.1, &right.2.version))
        });
        for chunk in position_rows.chunks(BATCH_SIZE) {
            positions.push_values(chunk, |mut bindings, &(parent_id, url_id, row)| {
                bindings
                    .push_bind(url_id)
                    .push_bind(parent_id)
                    .push_bind(&read.publication_id)
                    .push_bind(&row.version)
                    .push_bind(row.position);
            });
            positions.build().execute(&mut *self.tx).await?;
            positions.reset();
        }

        sqlx::query("UPDATE publication SET toc_fingerprint = $1 WHERE id = $2")
            .bind(&read.fingerprint)
            .bind(&read.publication_id)
            .execute(&mut *self.tx)
            .await?;
        Ok(())
    }
}
