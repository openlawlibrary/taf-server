//! Menu response types.
use serde::Serialize;

/// Menu for one version, below one path.
#[derive(Serialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Menu {
    /// Codified date of the version.
    pub version: String,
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
    /// Recorded title, or the last URL segment.
    pub title: String,
    /// Element URL.
    pub url: String,
    /// Statuses in this version; empty if only a descendant changed.
    pub statuses: Vec<String>,
    /// Collection or document element.
    pub is_collection: bool,
    /// Nothing below changed. `false` with no children means changes exist
    /// beyond the requested depth.
    #[serde(rename = "final")]
    pub is_final: bool,
    /// Child nodes, in URL order.
    pub children: Vec<Node>,
}
