use async_trait::async_trait;
use serde::{Deserialize, Serialize};

pub mod manager;

/// Trait for reading element titles.
#[async_trait]
pub trait Manager {
    /// Which of `urls` are elements of `fonds`, each with its newest title
    /// at or before `version`.
    ///
    /// # Errors
    /// Errors if the connection to the database fails.
    async fn find_elements_with_titles(
        &self,
        fonds: &str,
        publication_id: &str,
        version: &str,
        urls: &[String],
    ) -> anyhow::Result<Vec<(String, Option<String>)>>;
}

/// Trait for managing transactional element titles.
#[async_trait]
pub trait TxManager {
    /// Insert a bulk of element titles.
    async fn insert_bulk(&mut self, element_titles: Vec<ElementTitle>) -> anyhow::Result<()>;
}

#[derive(sqlx::FromRow, Deserialize, Serialize)]
/// Title of a document element or collection as of one publication version.
pub struct ElementTitle {
    /// Reference to the publication version.
    pub publication_version_id: String,
    /// Url of the element at this version.
    pub url: String,
    /// Human readable title of the element at this version.
    pub title: Option<String>,
}

impl ElementTitle {
    /// Create a new element title.
    #[must_use]
    pub const fn new(publication_version_id: String, url: String, title: Option<String>) -> Self {
        Self {
            publication_version_id,
            url,
            title,
        }
    }
}
