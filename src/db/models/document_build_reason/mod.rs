//! Model for the `document_build_reason` table.
//!
//! An `oll:buildReason` on an `oll:DocumentVersion` says why the document has
//! a version on that date: `created`, `effective`, both, or neither.
//! [`element_change`](crate::db::models::element_change) joins each row to
//! the change it explains.
use async_trait::async_trait;
use serde::{Deserialize, Serialize};

pub mod manager;

/// Trait that manages the document build reasons in a transaction.
#[async_trait]
pub trait TxManager {
    /// Inserts a batch of document build reasons.
    async fn insert_bulk(&mut self, build_reasons: Vec<DocumentBuildReason>) -> anyhow::Result<()>;
}

#[derive(sqlx::FromRow, Deserialize, Serialize, Debug, Clone, Eq, PartialEq)]
/// Model for the reason why the library made a version of a document.
pub struct DocumentBuildReason {
    /// The foreign key to the id of the `publication_version` row.
    pub publication_version_id: String,
    /// The materialized path of the document that has the reason. This is
    /// always the root of a document, and never an element in it.
    pub doc_mpath: String,
    /// The reason, as `oll:buildReason` gives it. At this time the value is
    /// `created` or `effective`.
    pub reason: String,
}

impl DocumentBuildReason {
    /// Create a new document build reason.
    #[must_use]
    pub const fn new(publication_version_id: String, doc_mpath: String, reason: String) -> Self {
        Self {
            publication_version_id,
            doc_mpath,
            reason,
        }
    }
}
