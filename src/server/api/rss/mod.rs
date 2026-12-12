//! API endpoint that serves the changes recorded under a path as an RSS feed.
//!
//! To get an RSS 2.0 feed for a path, add a `.rss` extension to the path. An
//! example is `GET /us/dc/council/code.rss`. The feed reports each change
//! recorded in the current publication for that path and for each path below
//! it. The newest version is first. The feed for `/us/dc/council/code` also
//! contains `/us/dc/council/code/1-101`.
//!
//! One item is one recorded change to one element. The item gives the name of
//! the element in that version. It also tells what happened to the element:
//! the library added it, changed it, removed it, or made it effective. If the
//! library recorded why it made the version (`oll:buildReason`), the
//! description of the item also gives that reason.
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
/// Module that maps the HTTP request to structures.
pub mod request;
/// Module that makes the absolute URLs for the links in a feed.
pub mod url;

/// The content type of an RSS 2.0 feed.
const RSS_CONTENT_TYPE: &str = "application/rss+xml; charset=utf-8";

/// The body for each request that this endpoint cannot answer.
///
/// The log keeps the reason: an unknown fonds, a path with no recorded
/// changes, a page after the last page, or a database error. The status code
/// gives a client all that it needs. The body gives no new data to a caller
/// that probes the archive.
const UNAVAILABLE_BODY: &str = "Feed unavailable.";

/// The number of changes in one page of a feed.
///
/// This limit removes no change. If a path has more recorded changes, the
/// feed has more pages. The `atom:link` `next` and `previous` relations
/// connect the pages, and each change stays available. A smaller limit makes
/// more pages, and each page is smaller.
const PAGE_SIZE: usize = 20;

/// Handler for the `.rss` feed endpoint.
#[tracing::instrument(skip(req, data))]
pub async fn feed(
    req: HttpRequest,
    data: web::Data<AppState>,
    params: web::Path<request::Feed>,
    query: web::Query<request::FeedQuery>,
) -> impl Responder {
    let fonds = match get_fonds_from_request(&req, data.archive()) {
        Ok(fonds) => fonds,
        Err(err) => {
            tracing::error!(error = %err, "Error getting fonds from request");
            return HttpResponse::BadRequest().body(UNAVAILABLE_BODY);
        }
    };
    let url = clean_url_path(&params.path);
    let page = query.page.unwrap_or(1).max(1);
    let base_url = url::absolute(&req, "/").trim_end_matches('/').to_owned();

    let (status, body) = fetch_feed_body(&data, &fonds, &url, &base_url, page).await;

    let mut response = HttpResponse::build(status);
    if status == StatusCode::OK {
        response.content_type(RSS_CONTENT_TYPE);
    }
    response.body(body)
}

/// Gets one page of the changes recorded at `url` and below it, and makes the
/// `.rss` feed for that page.
///
/// Returns the status and the body to serve.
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

    let total_changes = match element_change::Manager::count_changes_under_url(
        db,
        url,
        fonds,
        &current_publication.id,
    )
    .await
    {
        Ok(total) => total,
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
    if total_changes == 0 {
        tracing::warn!("No changes found under '{url}' in fonds: {fonds}");
        return (StatusCode::NOT_FOUND, UNAVAILABLE_BODY.to_owned());
    }

    let total_pages = total_changes.div_ceil(PAGE_SIZE).max(1);
    if page > total_pages {
        tracing::warn!(
            "Page {page} out of range (1..={total_pages}) for '{url}' in fonds: {fonds}"
        );
        return (StatusCode::NOT_FOUND, UNAVAILABLE_BODY.to_owned());
    }

    let changes = match element_change::Manager::find_changes_under_url(
        db,
        url,
        fonds,
        &current_publication.id,
        PAGE_SIZE,
        (page - 1) * PAGE_SIZE,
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
