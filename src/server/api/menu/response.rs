//! Menu response types.
use serde::Serialize;

/// Menu for one version, below one path.
#[derive(Serialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Menu {
    /// Codified date of the version. For a compare, the newer date.
    pub version: String,
    /// For a compare, the older date: the menu then holds every change after
    /// it, up to and including `version`. Absent for a single version.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since: Option<String>,
    /// Requested path.
    pub path: String,
    /// Levels below `path` included.
    pub depth: usize,
    /// Top-level nodes.
    pub nodes: Vec<Node>,
}

/// One menu element.
#[derive(Serialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Node {
    /// Recorded title, or the last URL segment, HTML-escaped.
    pub title: String,
    /// Element URL.
    pub url: String,
    /// Statuses in this version, or for a compare in any version of it;
    /// empty if only a descendant changed.
    pub statuses: Vec<String>,
    /// Collection or document element.
    pub is_collection: bool,
    /// Nothing below changed. `false` with no children means changes exist
    /// beyond the requested depth.
    #[serde(rename = "final")]
    pub is_final: bool,
    /// Child nodes, in the order of the table of contents.
    pub children: Vec<Node>,
}
