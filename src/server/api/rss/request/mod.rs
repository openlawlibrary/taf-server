use serde::Deserialize;

/// The request for the RSS feed endpoint.
#[derive(Deserialize, Debug)]
pub struct Feed {
    /// The path of the document or of the collection. The route pattern
    /// removed the `.rss` extension at the end of it.
    pub path: String,
}

/// The query parameters for the RSS feed endpoint.
#[derive(Deserialize, Debug)]
pub struct FeedQuery {
    /// The page of changes to return. The first page is page 1. If the
    /// request gives no page, the server returns the first page.
    pub page: Option<usize>,
}
