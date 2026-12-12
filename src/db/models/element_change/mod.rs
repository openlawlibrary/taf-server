//! A read-only view of each change recorded at one URL and below it.
//!
//! The `document_change` table holds a change against the materialized path
//! of the element that changed. This module joins that row to three other
//! tables. `document_element` gives the URL of the element. `element_title`
//! gives the title of the element in that publication version.
//! `document_build_reason` gives the reasons for that version of the
//! document. The library records a build reason against the root of a
//! document only.
//!
//! One row is one element in one version, and not one status. A document can
//! be added and become legally effective on one day. It then has the status
//! `Element added` and the status `Element effective`. This is one event to
//! report, and not two.
//!
//! A library records two streams of change, and this module reads both. The
//! first is `document_change`: what happened to the elements of a document.
//! The second is `library_change`: what happened to a collection, which is a
//! folder of the archive with a url of its own. A collection carries no
//! change reason and no build reason.
use async_trait::async_trait;
use serde::{Deserialize, Serialize};

pub mod manager;

/// Trait that reads the changes recorded at a URL and below it.
#[async_trait]
pub trait Manager {
    /// The number of changes recorded for `url` and for each path below it.
    ///
    /// This method counts the same rows that
    /// [`Manager::find_changes_under_url`] returns: one row for each element
    /// in each version. A caller can then calculate the number of pages
    /// before it reads a page.
    ///
    /// # Errors
    /// Errors if the connection to the database fails.
    async fn count_changes_under_url(
        &self,
        url: &str,
        fonds: &str,
        publication_id: &str,
    ) -> anyhow::Result<usize>;

    /// One page of the changes recorded for `url` and for each path below
    /// it. The newest version is first, then the order is by URL.
    ///
    /// A library gives an address to a path below another path in two forms.
    /// This method matches the two forms. A request for `/code` matches
    /// `/code`, `/code/1-101` and `/code#IV`. It does not match
    /// `/code-of-conduct`.
    ///
    /// # Errors
    /// Errors if the connection to the database fails.
    async fn find_changes_under_url(
        &self,
        url: &str,
        fonds: &str,
        publication_id: &str,
        limit: usize,
        offset: usize,
    ) -> anyhow::Result<Vec<ElementChange>>;
}

/// What happened to one element of a document in one version.
#[derive(Deserialize, Serialize, Debug, Clone, Eq, PartialEq)]
pub struct ElementChange {
    /// The codified date of the version of the change, in `%Y-%m-%d` format.
    pub codified_date: String,
    /// The materialized path of the element that changed. This path
    /// identifies the element. Two elements can have one url, but each
    /// element has its own materialized path.
    ///
    /// A collection holds its own materialized path here. The two kinds of
    /// path never collide: a document path starts with the title of its
    /// document, and a collection path with the name of the RDF repository.
    pub doc_mpath: String,
    /// The url of the element that changed.
    pub url: String,
    /// The title of the element in this version, if the library recorded one.
    /// A version that the ingest took before the server stored titles has
    /// `None`.
    pub title: Option<String>,
    /// All that happened to the element in this version, as
    /// [`Status`](crate::db::models::status::Status) integers. The list is in
    /// order and holds no repeated value.
    ///
    /// The list usually holds one status. A document that the library adds
    /// and makes legally effective on one date holds two. In the archive,
    /// only the root of a document holds these two statuses together.
    pub statuses: Vec<i64>,
    /// The reason recorded for this change (`oll:reason`), if there is one.
    ///
    /// This is the note of the library about the element, for example
    /// "Repealed" or "Recodified". The note and [`ElementChange::statuses`]
    /// can disagree. The library can add a regulation in a version and record
    /// the note "Repealed".
    pub change_reason: Option<String>,
    /// Why the library made this version of the document that contains the
    /// element (`oll:buildReason`). The list is in order and holds no
    /// repeated value.
    ///
    /// The library records a reason against the root of a document only. An
    /// element in a document holds an empty list, also when its document
    /// holds reasons.
    pub build_reasons: Vec<String>,
    /// The codified date of the version before this one in which this element
    /// changed, if there is one.
    ///
    /// The first recorded change to an element has `None`, because there is
    /// no earlier version to compare.
    pub previous_date: Option<String>,
    /// True if this change is to a collection, and false if it is to an
    /// element of a document.
    ///
    /// A collection is a folder of the archive, for example
    /// `/us/nsn/mohican/council/resolutions`. It has a url and a title of its
    /// own, and `library_change` records what each version did to it.
    pub is_collection: bool,
}

impl ElementChange {
    /// Create a new element change.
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
    #[must_use]
    pub fn as_collection(self) -> Self {
        Self {
            is_collection: true,
            ..self
        }
    }

    /// Returns a copy of this change. The copy holds the date on which the
    /// element changed before this version.
    #[must_use]
    pub fn with_previous_date(self, previous_date: Option<String>) -> Self {
        Self {
            previous_date,
            ..self
        }
    }

    /// True if this change is to a document, and false if it is to an element
    /// in a document or to a collection.
    ///
    /// The materialized path of a document is its name and one separator. The
    /// path of each element below it has one or more additional separators.
    /// The meaning of `Element added` changes with the type. The library adds
    /// a document to the *library*, but it adds a section to the *document*.
    #[must_use]
    pub fn is_document_root(&self) -> bool {
        !self.is_collection && !self.doc_mpath.trim_end_matches('|').contains('|')
    }
}
