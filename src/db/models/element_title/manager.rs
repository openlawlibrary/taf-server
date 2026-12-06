//! Manager for the element title model.
use async_trait::async_trait;
use sqlx::QueryBuilder;

use crate::db::{models::BATCH_SIZE, DatabaseTransaction};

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
