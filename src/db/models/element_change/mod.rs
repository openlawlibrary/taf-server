//! A read-only view of each change recorded at one URL and below it.
//!
//! Reads both streams a library records: `document_change` for the elements
//! of a document, and `library_change` for a collection, a folder of the
//! archive with a url of its own.
//!
//! One row is one element in one version, not one status: a document added
//! and made effective on one day is one event.
use async_trait::async_trait;

pub mod manager;

/// Trait that reads the changes recorded at a URL and below it.
#[async_trait]
pub trait Manager {
    /// What a feed of `url` covers in a publication: what is at `url` and
    /// below it in the publication's table of contents. Empty if the archive
    /// holds no collection and no element there.
    ///
    /// # Errors
    /// Errors if the connection to the database fails.
    async fn scope_of_url(
        &self,
        url: &str,
        fonds: &str,
        publication_id: &str,
    ) -> anyhow::Result<FeedScope>;

    /// How many changes [`Manager::find_changes_in_scope`] would return, and
    /// how many of them are in the newest version.
    ///
    /// # Errors
    /// Errors if the connection to the database fails.
    async fn count_changes_in_scope(
        &self,
        scope: &FeedScope,
        publication_id: &str,
    ) -> anyhow::Result<ChangeCounts>;

    /// One page of the changes in `scope`, newest version first, then by URL.
    ///
    /// # Errors
    /// Errors if the connection to the database fails.
    async fn find_changes_in_scope(
        &self,
        scope: &FeedScope,
        publication_id: &str,
        limit: usize,
        offset: usize,
    ) -> anyhow::Result<Vec<ElementChange>>;

    /// Every change in `scope` in `version`, ordered by URL.
    ///
    /// # Errors
    /// Errors if the connection to the database fails.
    async fn find_changes_in_version_in_scope(
        &self,
        scope: &FeedScope,
        publication_id: &str,
        version: &str,
    ) -> anyhow::Result<Vec<ElementChange>>;

    /// Every change in `scope` in the versions after `after`, up to and
    /// including `up_to`: what changed from one to the other. Ordered by URL;
    /// an element changed in several of them comes once for each, newest
    /// first.
    ///
    /// # Errors
    /// Errors if the connection to the database fails.
    async fn find_changes_between_versions_in_scope(
        &self,
        scope: &FeedScope,
        publication_id: &str,
        after: &str,
        up_to: &str,
    ) -> anyhow::Result<Vec<ElementChange>>;

    /// The mpath and URL of each element in `doc_mpaths`.
    ///
    /// # Errors
    /// Errors if the connection to the database fails.
    async fn find_element_urls(
        &self,
        doc_mpaths: &[String],
    ) -> anyhow::Result<Vec<(String, String)>>;

    /// Each place `urls` and every URL above them had in a publication's
    /// table of contents, in any version.
    ///
    /// # Errors
    /// Errors if the connection to the database fails.
    async fn find_places_above(
        &self,
        urls: &[String],
        fonds: &str,
        publication_id: &str,
    ) -> anyhow::Result<Vec<TocPlace>>;

    /// What the menu shows for each of `urls`, titles as of `version`.
    ///
    /// # Errors
    /// Errors if the connection to the database fails.
    async fn find_menu_nodes(
        &self,
        urls: &[String],
        fonds: &str,
        publication_id: &str,
        version: &str,
    ) -> anyhow::Result<Vec<MenuNode>>;
}

/// Every collection and element a feed covers, by materialized path.
#[derive(Debug)]
pub struct FeedScope {
    /// The collections at the URL and below it in the table of contents.
    pub library_mpaths: Vec<String>,
    /// The elements at the URL and below it in the table of contents, with
    /// every element below them by mpath, such as the sections of a document
    /// the table of contents lists without them.
    pub doc_mpaths: Vec<String>,
}

impl FeedScope {
    /// True if the archive holds nothing at the URL.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.library_mpaths.is_empty() && self.doc_mpaths.is_empty()
    }
}

/// The place of a URL under one parent in a table of contents.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct TocPlace {
    /// The URL.
    pub url: String,
    /// Its parent's URL.
    pub parent_url: String,
    /// The version the place is from.
    pub version: String,
    /// Its position among the parent's children.
    pub position: i64,
}

/// What the menu shows for a URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuNode {
    /// The URL.
    pub url: String,
    /// A collection is at it.
    pub is_collection: bool,
    /// Its title, if the table of contents has one.
    pub title: Option<String>,
}

/// How many changes a feed holds, and how many are in its newest version.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct ChangeCounts {
    /// Every change recorded at the URL and below it.
    pub total: usize,
    /// Those of them in the newest version.
    pub newest_version: usize,
}

/// What happened to one element of a document in one version.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct ElementChange {
    /// The codified date of the version of the change, in `%Y-%m-%d` format.
    pub codified_date: String,
    /// The materialized path, which identifies the element: two elements can
    /// share a url. A collection holds its own path here, and the two kinds
    /// never collide.
    pub doc_mpath: String,
    /// The url of the element that changed.
    pub url: String,
    /// The url's title in this version, from the publication's table of
    /// contents. `None` if the table of contents has none for it.
    pub title: Option<String>,
    /// All that happened to the element in this version, as
    /// [`Status`](crate::db::models::status::Status) integers, sorted and
    /// deduplicated. Usually one; a document added and made effective on one
    /// date holds two.
    pub statuses: Vec<i64>,
    /// The library's note about the element (`oll:reason`), for example
    /// "Repealed". It can disagree with [`ElementChange::statuses`].
    pub change_reason: Option<String>,
    /// Why the library made this version of the document (`oll:buildReason`),
    /// sorted and deduplicated. Recorded against a document root only, so an
    /// element below one holds an empty list.
    pub build_reasons: Vec<String>,
    /// The version before this one in which the element changed. `None` for
    /// its first recorded change.
    pub previous_date: Option<String>,
    /// True if this change is to a collection: a folder of the archive with
    /// a url of its own, whose history is in `library_change`.
    pub is_collection: bool,
}

impl ElementChange {
    /// Create a new element change.
    #[cfg(test)]
    #[must_use]
    pub const fn new(
        codified_date: String,
        doc_mpath: String,
        url: String,
        title: Option<String>,
        statuses: Vec<i64>,
        change_reason: Option<String>,
        build_reasons: Vec<String>,
    ) -> Self {
        Self {
            codified_date,
            doc_mpath,
            url,
            title,
            statuses,
            change_reason,
            build_reasons,
            previous_date: None,
            is_collection: false,
        }
    }

    /// Returns a copy of this change, marked as a change to a collection.
    #[cfg(test)]
    #[must_use]
    pub fn as_collection(self) -> Self {
        Self {
            is_collection: true,
            ..self
        }
    }

    /// Returns a copy holding the date the element changed before this.
    #[must_use]
    pub fn with_previous_date(self, previous_date: Option<String>) -> Self {
        Self {
            previous_date,
            ..self
        }
    }

    /// True if this change is to a document, not to an element in one or to
    /// a collection: its materialized path is a name and one separator.
    ///
    /// `Element added` means different things for the two: the library adds a
    /// document to the *library*, but a section to the *document*.
    #[must_use]
    pub fn is_document_root(&self) -> bool {
        !self.is_collection && !self.doc_mpath.trim_end_matches('|').contains('|')
    }
}
