//! Manager for the document build reason model.
use super::DocumentBuildReason;
use crate::db::{models::BATCH_SIZE, DatabaseTransaction};
use async_trait::async_trait;
use sqlx::QueryBuilder;

#[async_trait]
impl super::TxManager for DatabaseTransaction {
    /// Inserts a batch of document build reasons into the database. The
    /// database ignores a row that it already holds.
    ///
    /// # Errors
    /// Errors if the database cannot insert the document build reasons.
    async fn insert_bulk(&mut self, build_reasons: Vec<DocumentBuildReason>) -> anyhow::Result<()> {
        if build_reasons.is_empty() {
            return Ok(());
        }
        let mut query_builder = QueryBuilder::new(
            "INSERT OR IGNORE INTO document_build_reason ( publication_version_id, doc_mpath, reason ) ",
        );
        for chunk in build_reasons.chunks(BATCH_SIZE) {
            query_builder.push_values(chunk, |mut bindings, reason| {
                bindings
                    .push_bind(&reason.publication_version_id)
                    .push_bind(&reason.doc_mpath)
                    .push_bind(&reason.reason);
            });
            let query = query_builder.build();
            query.execute(&mut *self.tx).await?;
            query_builder.reset();
        }
        Ok(())
    }
}
