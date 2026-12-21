//! Manager for the element title model.
use async_trait::async_trait;
use sqlx::QueryBuilder;

use crate::db::{models::BATCH_SIZE, DatabaseConnection, DatabaseKind, DatabaseTransaction};

use super::ElementTitle;

#[async_trait]
impl super::TxManager for DatabaseTransaction {
    /// Upsert a bulk of element titles into the database.
    ///
    /// # Errors
    /// Errors if the element titles cannot be inserted into the database.
    async fn insert_bulk(&mut self, element_titles: Vec<ElementTitle>) -> anyhow::Result<()> {
        let mut query_builder = QueryBuilder::new(
            "INSERT OR REPLACE INTO element_title ( publication_version_id, url, title ) ",
        );
        for chunk in element_titles.chunks(BATCH_SIZE) {
            query_builder.push_values(chunk, |mut bindings, et| {
                bindings
                    .push_bind(&et.publication_version_id)
                    .push_bind(&et.url)
                    .push_bind(&et.title);
            });
            let query = query_builder.build();
            query.execute(&mut *self.tx).await?;
            query_builder.reset();
        }
        Ok(())
    }
}

/// Tail of the query that filters `wanted` URLs to elements and reads titles.
const ELEMENTS_WITH_TITLES_TAIL: &str = ") \
    SELECT w.url AS url, ( \
        SELECT et.title FROM element_title et \
        JOIN publication_version pv ON pv.id = et.publication_version_id \
        JOIN publication_has_publication_versions phpv \
            ON phpv.publication_version_id = pv.id \
        WHERE et.url = w.url AND et.title IS NOT NULL AND phpv.publication_id = ";

#[async_trait]
impl super::Manager for DatabaseConnection {
    /// Reads in chunks of [`BATCH_SIZE`] to stay under the bind limit.
    ///
    /// # Errors
    /// Errors if the connection to the database fails.
    async fn find_elements_with_titles(
        &self,
        fonds: &str,
        publication_id: &str,
        version: &str,
        urls: &[String],
    ) -> anyhow::Result<Vec<(String, Option<String>)>> {
        if urls.is_empty() {
            return Ok(Vec::new());
        }
        let mut found: Vec<(String, Option<String>)> = Vec::new();
        for chunk in urls.chunks(BATCH_SIZE) {
            let mut builder = QueryBuilder::new("WITH wanted(url) AS (VALUES ");
            let mut first = true;
            for url in chunk {
                if !first {
                    builder.push(", ");
                }
                first = false;
                builder.push("(");
                builder.push_bind(url.clone());
                builder.push(")");
            }
            builder.push(ELEMENTS_WITH_TITLES_TAIL);
            builder.push_bind(publication_id.to_owned());
            builder.push(" AND pv.version <= ");
            builder.push_bind(version.to_owned());
            builder.push(" ORDER BY pv.version DESC LIMIT 1) AS title FROM wanted w WHERE EXISTS (SELECT 1 FROM library l WHERE l.url = w.url AND l.fonds = ");
            builder.push_bind(fonds.to_owned());
            builder.push(
                ") OR EXISTS (SELECT 1 FROM document_element d WHERE d.url = w.url AND d.fonds = ",
            );
            builder.push_bind(fonds.to_owned());
            builder.push(")");

            let rows = match self.kind {
                DatabaseKind::Sqlite => {
                    let mut connection = self.pool.acquire().await?;
                    builder
                        .build_query_as::<(String, Option<String>)>()
                        .fetch_all(&mut *connection)
                        .await?
                }
            };
            found.extend(rows);
        }
        Ok(found)
    }
}
