//! Table of contents read from the HTML: every url of a fonds
//! (`element_url`), its titles (`element_title`) and its positions among its
//! siblings (`element_position`), per publication.
use std::collections::HashMap;

use async_trait::async_trait;

pub mod manager;

/// Trait for reading the HTML versions and storing the table of contents.
#[async_trait]
pub trait TxManager {
    /// The HTML commits of the fonds' publications that are not revoked,
    /// oldest version first within each publication.
    async fn find_html_commits(&mut self, fonds: &str) -> anyhow::Result<Vec<HtmlCommit>>;

    /// Fingerprint of the commits each of the fonds' publications that are
    /// not revoked was last read from, by publication id.
    async fn find_toc_fingerprints(
        &mut self,
        fonds: &str,
    ) -> anyhow::Result<HashMap<String, Option<String>>>;

    /// Delete the titles and positions of the fonds' revoked publications.
    async fn delete_revoked_tocs(&mut self, fonds: &str) -> anyhow::Result<u64>;

    /// Replace the titles and positions of each of `tocs`' publications and
    /// store its fingerprint.
    async fn replace_publication_tocs(
        &mut self,
        fonds: &str,
        tocs: &[ReadPublication],
    ) -> anyhow::Result<()>;
}

/// The table of contents read for one publication.
#[derive(Debug, PartialEq, Eq)]
pub struct ReadPublication {
    /// The publication.
    pub publication_id: String,
    /// What was read.
    pub toc: Toc,
    /// Fingerprint of the commits it was read from, `None` if one of them
    /// could not be read, so it is read again on the next update.
    pub fingerprint: Option<String>,
}

/// One commit of an HTML repository and the version it holds.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct HtmlCommit {
    /// Publication the commit belongs to.
    pub publication_id: String,
    /// Name of the HTML repository, e.g. `cityofsanmateo/law-html`.
    pub repo: String,
    /// Commit hash.
    pub commit: String,
    /// Codified date of the version.
    pub version: String,
}

/// A title of the url at index `url` from `version` on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Title {
    /// Index in [`Toc::urls`].
    pub url: usize,
    /// Publication of the version.
    pub publication_id: String,
    /// First version with this title, since the previous title.
    pub version: String,
    /// The title; empty when the HTML gives none.
    pub title: String,
}

/// Position of the url at index `url` among the children of `parent`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Position {
    /// Index in [`Toc::urls`].
    pub url: usize,
    /// Index in [`Toc::urls`] of the parent.
    pub parent: usize,
    /// Publication the position belongs to.
    pub publication_id: String,
    /// First version this position applies from.
    pub version: String,
    /// On a url's last row under the parent: the first version it is no
    /// longer listed under the parent in, `None` if it still is in the
    /// publication's last version. `None` on any earlier row, which ends
    /// where the next begins.
    pub valid_until: Option<String>,
    /// Index among the parent's children, from 0.
    pub position: i64,
}

/// The table of contents of one publication.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Toc {
    /// Every url, each once.
    pub urls: Vec<String>,
    /// Titles, a row only when one changes within a publication.
    pub titles: Vec<Title>,
    /// Positions, a row only when one starts or changes.
    pub positions: Vec<Position>,
}
