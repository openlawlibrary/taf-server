//! API endpoint that serves the changes recorded under a path as an RSS feed.
//!
//! `GET /us/dc/council/code.rss` reports each change recorded in the current
//! publication for that path and every path below it, newest version first,
//! so it also covers `/us/dc/council/code/1-101`.
//!
//! One item is one change to one element: its name in that version, what
//! happened to it, and any `oll:buildReason` the library recorded.
//!
//! The links are absolute and take their host from the request, so a reverse
//! proxy has to set that host and clear what the client sent. A path the
//! archive holds but has not changed gets an empty feed; only a path it does
//! not hold gets a 404.
use actix_web::http::StatusCode;
use actix_web::{web, HttpRequest, HttpResponse, Responder};

use crate::db::models::element_change;
use crate::db::models::publication;

use super::state::{App as AppState, Global as _};
use super::versions::{clean_url_path, get_fonds_from_request};

/// Module that makes one page of changes into an RSS channel.
pub mod channel;
/// Module that makes one recorded change into an RSS item.
pub mod item;
/// Module that divides the changes into pages.
pub mod paging;
/// Module that maps the HTTP request to structures.
pub mod request;
/// Module that makes the absolute URLs for the links in a feed.
pub mod url;

/// The content type of an RSS 2.0 feed.
const RSS_CONTENT_TYPE: &str = "application/rss+xml; charset=utf-8";

/// The body for each request this endpoint cannot answer. The log keeps the
/// reason; the status code tells a client all it needs, and the body tells a
/// caller probing the archive nothing.
const UNAVAILABLE_BODY: &str = "Feed unavailable.";

/// The number of changes in one page of a feed. The first page is larger
/// where the newest version is; see [`paging`]. No change is lost:
/// `atom:link` connects the pages.
const PAGE_SIZE: usize = 20;

/// Handler for the `.rss` feed endpoint.
#[tracing::instrument(skip(req, data))]
pub async fn feed(
    req: HttpRequest,
    data: web::Data<AppState>,
    params: web::Path<request::Feed>,
    query: Result<web::Query<request::FeedQuery>, actix_web::Error>,
) -> impl Responder {
    // A `Result`, so that `?page=x` answers in the words of this endpoint.
    let Ok(feed_query) = query else {
        tracing::warn!("Unreadable query string for '{}'", params.path);
        return HttpResponse::BadRequest().body(UNAVAILABLE_BODY);
    };
    let fonds = match get_fonds_from_request(&req, data.archive()) {
        Ok(fonds) => fonds,
        Err(err) => {
            tracing::error!(error = %err, "Error getting fonds from request");
            return HttpResponse::BadRequest().body(UNAVAILABLE_BODY);
        }
    };
    let url = clean_url_path(&params.path);
    let page = feed_query.page.unwrap_or(1).max(1);
    let base_url = url::base(&req);

    let (status, body) = fetch_feed_body(&data, &fonds, &url, &base_url, page).await;

    let mut response = HttpResponse::build(status);
    if status == StatusCode::OK {
        response.content_type(RSS_CONTENT_TYPE);
    }
    response.body(body)
}

/// One page of the changes at `url` and below it, as the status and body of
/// an `.rss` feed.
async fn fetch_feed_body(
    data: &web::Data<AppState>,
    fonds: &str,
    url: &str,
    base_url: &str,
    page: usize,
) -> (StatusCode, String) {
    let db = data.db();
    let publications =
        match publication::Manager::find_all_non_revoked_publications(db, fonds).await {
            Ok(publications) => publications,
            Err(err) => {
                // A failed lookup is not an empty archive: reporting it as one
                // would tell a reader this feed is gone, and readers unsubscribe
                // from a feed that 404s.
                tracing::error!(error = %err, "Could not read publications for fonds: {fonds}");
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    UNAVAILABLE_BODY.to_owned(),
                );
            }
        };

    let Some(current_publication) = publications.first() else {
        tracing::warn!("No publications found for fonds: {fonds}");
        return (StatusCode::NOT_FOUND, UNAVAILABLE_BODY.to_owned());
    };

    let counts = match element_change::Manager::count_changes_under_url(
        db,
        url,
        fonds,
        &current_publication.id,
    )
    .await
    {
        Ok(counts) => counts,
        Err(err) => {
            // Most likely an unapplied migration. It has to fail loudly:
            // serving an empty feed would tell a reader nothing changed, and
            // a 404 would tell it the feed is gone.
            tracing::error!(error = %err, "Could not count changes under '{url}' in fonds: {fonds}");
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                UNAVAILABLE_BODY.to_owned(),
            );
        }
    };

    if counts.total == 0 {
        match element_change::Manager::url_exists(db, url, fonds).await {
            // An empty feed, not a 404: readers drop a feed that 404s, and
            // a new publication would otherwise end a working subscription.
            Ok(true) => tracing::debug!("No changes found under '{url}' in fonds: {fonds}"),
            Ok(false) => {
                tracing::warn!("Nothing recorded at '{url}' in fonds: {fonds}");
                return (StatusCode::NOT_FOUND, UNAVAILABLE_BODY.to_owned());
            }
            Err(err) => {
                tracing::error!(error = %err, "Could not look up '{url}' in fonds: {fonds}");
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    UNAVAILABLE_BODY.to_owned(),
                );
            }
        }
    }

    let pages = paging::pages(counts, PAGE_SIZE);
    let total_pages = pages.len();
    let Some(window) = pages.get(page - 1) else {
        tracing::warn!(
            "Page {page} out of range (1..={total_pages}) for '{url}' in fonds: {fonds}"
        );
        return (StatusCode::NOT_FOUND, UNAVAILABLE_BODY.to_owned());
    };

    let changes = match element_change::Manager::find_changes_under_url(
        db,
        url,
        fonds,
        &current_publication.id,
        window.limit,
        window.offset,
    )
    .await
    {
        Ok(changes) => changes,
        Err(err) => {
            tracing::error!(error = %err, "Could not read changes under '{url}' in fonds: {fonds}");
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                UNAVAILABLE_BODY.to_owned(),
            );
        }
    };

    let channel = channel::build(base_url, url, &changes, page, total_pages);

    match channel.write_to(Vec::new()) {
        Ok(bytes) => (StatusCode::OK, String::from_utf8_lossy(&bytes).into_owned()),
        Err(err) => {
            tracing::error!(error = %err, "Failed to serialize RSS feed for '{url}' in fonds: {fonds}");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                UNAVAILABLE_BODY.to_owned(),
            )
        }
    }
}
