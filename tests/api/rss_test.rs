//! End-to-end tests for the `.rss` change feed, with a real database.
use std::path::Path;
use std::sync::{Arc, RwLock};

use actix_http::StatusCode;
use actix_web::test;
use taf_server::db::models::redirects::Manager as _;
use taf_server::db::DatabaseConnection;
use taf_server::fonds::archive::Archive;
use taf_server::server::api::state::App;
use taf_server::server::app;
use tempfile::TempDir;

use crate::archive_testtools::config::{ArchiveType, Jurisdiction};
use crate::common;
use crate::common::db_data::{insert_fonds, insert_publication};

const FONDS: &str = "test_org/law";
const PUBLICATION: &str = "2024-06-01";
const FEED_URL: &str = "/test/rss/feed";
const FEED_MPATH: &str = "Test Feed|";
const COLLECTION_URL: &str = "/test/rss/shelf";
const COLLECTION_MPATH: &str = "test_org/law-rdf|test/rss/shelf|";

/// Adds a codified date as a version of the test publication.
async fn insert_version(db: &DatabaseConnection, date: &str) {
    sqlx::query("INSERT OR IGNORE INTO version (codified_date) VALUES (?)")
        .bind(date)
        .execute(&db.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT OR IGNORE INTO publication_version (id, version, publication_id) VALUES (?, ?, ?)",
    )
    .bind(format!("pv-{date}"))
    .bind(date)
    .bind(PUBLICATION)
    .execute(&db.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT OR IGNORE INTO publication_has_publication_versions (publication_id, publication_version_id) VALUES (?, ?)",
    )
    .bind(PUBLICATION)
    .bind(format!("pv-{date}"))
    .execute(&db.pool)
    .await
    .unwrap();
}

/// Adds an element of a document, at the url that serves it.
async fn insert_element(db: &DatabaseConnection, mpath: &str, url: &str) {
    sqlx::query("INSERT OR IGNORE INTO document (doc_id) VALUES (?)")
        .bind(FEED_MPATH)
        .execute(&db.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT OR IGNORE INTO document_element (doc_mpath, url, doc_id, fonds) VALUES (?, ?, ?, ?)",
    )
    .bind(mpath)
    .bind(url)
    .bind(FEED_MPATH)
    .bind(FONDS)
    .execute(&db.pool)
    .await
    .unwrap();
}

/// Records the name of an element in one version.
async fn insert_title(db: &DatabaseConnection, date: &str, url: &str, title: &str) {
    sqlx::query("INSERT OR REPLACE INTO element_title (publication_version_id, url, title) VALUES (?, ?, ?)")
        .bind(format!("pv-{date}"))
        .bind(url)
        .bind(title)
        .execute(&db.pool)
        .await
        .unwrap();
}

/// Records one change to one element in one version.
async fn insert_change(
    db: &DatabaseConnection,
    date: &str,
    mpath: &str,
    status: i64,
    change_reason: Option<&str>,
) {
    sqlx::query(
        "INSERT OR IGNORE INTO document_change (id, status, change_reason, publication_version_id, doc_mpath) VALUES (?, ?, ?, ?, ?)",
    )
    .bind(format!("{date}|{mpath}|{status}"))
    .bind(status)
    .bind(change_reason)
    .bind(format!("pv-{date}"))
    .bind(mpath)
    .execute(&db.pool)
    .await
    .unwrap();
}

/// Records why the library made a version of a document.
async fn insert_build_reason(db: &DatabaseConnection, date: &str, mpath: &str, reason: &str) {
    sqlx::query("INSERT OR IGNORE INTO document_build_reason (publication_version_id, doc_mpath, reason) VALUES (?, ?, ?)")
        .bind(format!("pv-{date}"))
        .bind(mpath)
        .bind(reason)
        .execute(&db.pool)
        .await
        .unwrap();
}

/// Register a collection of the library, at the url it is served from.
async fn insert_library(db: &DatabaseConnection, mpath: &str, url: &str) {
    sqlx::query("INSERT OR IGNORE INTO library (mpath, url, fonds) VALUES (?, ?, ?)")
        .bind(mpath)
        .bind(url)
        .bind(FONDS)
        .execute(&db.pool)
        .await
        .unwrap();
}

/// Record one change to one collection, in one version.
async fn insert_library_change(db: &DatabaseConnection, date: &str, mpath: &str, status: i64) {
    sqlx::query(
        "INSERT OR IGNORE INTO library_change (publication_version_id, status, library_mpath) VALUES (?, ?, ?)",
    )
    .bind(format!("pv-{date}"))
    .bind(status.to_string())
    .bind(mpath)
    .execute(&db.pool)
    .await
    .unwrap();
}

/// An archive with one publication in its database. The publication holds
/// two versions of a document at `/test/rss/feed` and two of its sections. It
/// also holds a different document at `/test/rss/feedback`. The path of that
/// document starts with the same characters.
async fn initialize_feed_archive() -> TempDir {
    let archive_path =
        common::initialize_archive_without_bare(ArchiveType::Basic(Jurisdiction::Single)).unwrap();
    let db = common::get_db(archive_path.path()).await;
    insert_fonds(&db, FONDS).await;
    insert_publication(
        &db,
        PUBLICATION,
        PUBLICATION,
        PUBLICATION,
        FONDS,
        false,
        Some("test_org/law-html"),
    )
    .await;

    for date in ["2024-03-15", "2024-06-01"] {
        insert_version(&db, date).await;
    }
    insert_element(&db, FEED_MPATH, FEED_URL).await;
    insert_element(&db, "Test Feed|1-101|", "/test/rss/feed/1-101").await;
    insert_element(&db, "Test Feed|1-102|", "/test/rss/feed/1-102").await;
    insert_element(&db, "Test Feed|IV|", "/test/rss/feed#IV").await;
    insert_element(&db, "Feedback|", "/test/rss/feedback").await;

    // The document and its first section are created in the older version.
    insert_change(&db, "2024-03-15", FEED_MPATH, 0, None).await;
    insert_change(&db, "2024-03-15", "Test Feed|1-101|", 0, None).await;
    insert_build_reason(&db, "2024-03-15", FEED_MPATH, "created").await;
    insert_title(&db, "2024-03-15", FEED_URL, "Test Feed").await;
    insert_title(
        &db,
        "2024-03-15",
        "/test/rss/feed/1-101",
        "Section 1-101. Definitions",
    )
    .await;

    // The newer version takes effect, changes one section and adds another.
    insert_change(&db, "2024-06-01", FEED_MPATH, 1, None).await;
    insert_change(
        &db,
        "2024-06-01",
        "Test Feed|1-101|",
        2,
        Some("D.C. Law 25-1"),
    )
    .await;
    insert_change(&db, "2024-06-01", "Test Feed|1-102|", 0, None).await;
    insert_change(&db, "2024-06-01", "Test Feed|IV|", 2, None).await;
    insert_title(
        &db,
        "2024-06-01",
        "/test/rss/feed#IV",
        "ARTICLE IV. Period of Duration",
    )
    .await;
    insert_build_reason(&db, "2024-06-01", FEED_MPATH, "created").await;
    insert_build_reason(&db, "2024-06-01", FEED_MPATH, "effective").await;
    insert_title(&db, "2024-06-01", FEED_URL, "Test Feed").await;
    insert_title(
        &db,
        "2024-06-01",
        "/test/rss/feed/1-101",
        "Section 1-101. Definitions",
    )
    .await;
    insert_title(
        &db,
        "2024-06-01",
        "/test/rss/feed/1-102",
        "Section 1-102. Scope",
    )
    .await;

    // A collection with no document under it at all. Its history lives in
    // `library_change`, which is the only place the feed can find it.
    insert_library(&db, COLLECTION_MPATH, COLLECTION_URL).await;
    insert_library_change(&db, "2024-03-15", COLLECTION_MPATH, 0).await;
    insert_library_change(&db, "2024-06-01", COLLECTION_MPATH, 2).await;
    insert_title(&db, "2024-03-15", COLLECTION_URL, "Shelf of Things").await;
    insert_title(&db, "2024-06-01", COLLECTION_URL, "Shelf of Things").await;

    // A sibling path that starts with the same characters, but is not under it.
    insert_change(&db, "2024-06-01", "Feedback|", 0, None).await;
    insert_title(&db, "2024-06-01", "/test/rss/feedback", "Feedback Form").await;

    archive_path
}

/// Sends a request for `uri` to an app that uses `archive_path`.
async fn get_feed(archive_path: &Path, uri: &str) -> (StatusCode, Option<String>, String) {
    let archive = Archive::parse(archive_path.to_path_buf(), archive_path, false).unwrap();
    let db = common::get_db(archive_path).await;
    let repos_with_redirects = db.repos_with_redirects().await.unwrap_or_default();
    let state = App {
        archive,
        db,
        repos_with_redirects: Arc::new(RwLock::new(repos_with_redirects)),
    };
    let app = test::init_service(app::init(&state).unwrap()).await;
    let req = test::TestRequest::get()
        .uri(uri)
        .insert_header(("X-Fonds", FONDS))
        .to_request();
    let resp = test::call_service(&app, req).await;
    let status = resp.status();
    let content_type = resp
        .headers()
        .get("content-type")
        .map(|value| value.to_str().unwrap().to_owned());
    let body = String::from_utf8(test::read_body(resp).await.to_vec()).unwrap();
    (status, content_type, body)
}

/// Each `<title>` in `body`. The title of the channel is first.
fn titles(body: &str) -> Vec<String> {
    body.split("<title>")
        .skip(1)
        .filter_map(|chunk| chunk.split("</title>").next())
        .map(ToOwned::to_owned)
        .collect()
}

#[actix_web::test]
async fn test_feed_reports_every_change_under_the_path_newest_first() {
    let archive_path = initialize_feed_archive().await;

    let (status, content_type, body) = get_feed(archive_path.path(), "/test/rss/feed.rss").await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        content_type.as_deref(),
        Some("application/rss+xml; charset=utf-8")
    );
    assert_eq!(
        titles(&body),
        vec![
            "test/rss/feed — Changes",
            "In effect: Test Feed",
            "Updated: ARTICLE IV. Period of Duration",
            "Updated: Section 1-101. Definitions",
            "New: Section 1-102. Scope",
            "New: Test Feed",
            "New: Section 1-101. Definitions",
        ],
        "{body}"
    );
}

#[actix_web::test]
async fn test_feed_links_each_change_to_that_version_of_its_own_path() {
    let archive_path = initialize_feed_archive().await;

    let (_, _, body) = get_feed(archive_path.path(), "/test/rss/feed.rss").await;

    assert!(
        body.contains("<link>http://localhost:8080/_date/2024-06-01/test/rss/feed/1-102</link>"),
        "{body}"
    );
    assert!(
        body.contains("<link>http://localhost:8080/_date/2024-03-15/test/rss/feed/1-101</link>"),
        "{body}"
    );
}

#[actix_web::test]
async fn test_feed_excludes_a_path_that_merely_shares_a_prefix() {
    let archive_path = initialize_feed_archive().await;

    let (status, _, body) = get_feed(archive_path.path(), "/test/rss/feed.rss").await;

    assert_eq!(status, StatusCode::OK);
    assert!(!body.contains("feedback"), "{body}");
    assert!(!body.contains("Feedback Form"), "{body}");
}

#[actix_web::test]
async fn test_feed_states_the_change_reason_and_the_documents_build_reason() {
    let archive_path = initialize_feed_archive().await;

    let (_, _, body) = get_feed(archive_path.path(), "/test/rss/feed.rss").await;

    assert!(
        body.contains("Updated in the version of June 01, 2024."),
        "{body}"
    );
    assert!(body.contains("Library note: D.C. Law 25-1."), "{body}");
    assert!(
        body.contains("The library records this as the date the document was created."),
        "{body}"
    );
    // The document took effect on a later date than it was created, and the
    // library recorded a build reason for each.
    assert!(body.contains("<title>New: Test Feed</title>"), "{body}");
}

#[actix_web::test]
async fn test_feed_of_a_section_covers_only_that_section() {
    let archive_path = initialize_feed_archive().await;

    let (status, _, body) = get_feed(archive_path.path(), "/test/rss/feed/1-101.rss").await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        titles(&body),
        vec![
            "test/rss/feed/1-101 — Changes",
            "Updated: Section 1-101. Definitions",
            "New: Section 1-101. Definitions",
        ],
        "{body}"
    );
}

#[actix_web::test]
async fn test_feed_pages_at_twenty_changes() {
    let archive_path = initialize_feed_archive().await;
    let db = common::get_db(archive_path.path()).await;
    // 6 changes under this path exist already (the seventh is the sibling the
    // feed excludes); add 18 more, for 24 in total: a full page and a short
    // one.
    for index in 0..18 {
        let mpath = format!("Test Feed|2-{index:03}|");
        insert_element(&db, &mpath, &format!("/test/rss/feed/2-{index:03}")).await;
        insert_change(&db, "2024-06-01", &mpath, 0, None).await;
    }

    let (first_status, _, first_page) = get_feed(archive_path.path(), "/test/rss/feed.rss").await;
    let (second_status, _, second_page) =
        get_feed(archive_path.path(), "/test/rss/feed.rss?page=2").await;
    let (out_of_range, _, _) = get_feed(archive_path.path(), "/test/rss/feed.rss?page=3").await;

    assert_eq!(first_status, StatusCode::OK);
    assert_eq!(second_status, StatusCode::OK);
    assert_eq!(first_page.matches("<item>").count(), 20, "{first_page}");
    assert_eq!(second_page.matches("<item>").count(), 4, "{second_page}");
    assert!(
        first_page.contains(
            r#"<atom:link href="http://localhost:8080/test/rss/feed.rss?page=2" rel="next">"#
        ),
        "{first_page}"
    );
    assert!(
        second_page.contains(
            r#"<atom:link href="http://localhost:8080/test/rss/feed.rss" rel="previous">"#
        ),
        "{second_page}"
    );
    assert_eq!(out_of_range, StatusCode::NOT_FOUND);
}

#[actix_web::test]
async fn test_feed_failures_say_nothing_about_why() {
    let archive_path = initialize_feed_archive().await;

    // A path with no changes, a page past the end, and a fonds that holds no
    // publication: three different reasons, one body.
    let (missing, _, missing_body) =
        get_feed(archive_path.path(), "/test/rss/nothing-here.rss").await;
    let (out_of_range, _, range_body) =
        get_feed(archive_path.path(), "/test/rss/feed.rss?page=99").await;

    let archive = Archive::parse(
        archive_path.path().to_path_buf(),
        archive_path.path(),
        false,
    )
    .unwrap();
    let db = common::get_db(archive_path.path()).await;
    let repos_with_redirects = db.repos_with_redirects().await.unwrap_or_default();
    let state = App {
        archive,
        db,
        repos_with_redirects: Arc::new(RwLock::new(repos_with_redirects)),
    };
    let app = test::init_service(app::init(&state).unwrap()).await;
    let req = test::TestRequest::get()
        .uri("/test/rss/feed.rss")
        .insert_header(("X-Fonds", "no_such_org/law"))
        .to_request();
    let resp = test::call_service(&app, req).await;
    let unknown_fonds = resp.status();
    let fonds_body = String::from_utf8(test::read_body(resp).await.to_vec()).unwrap();

    for (status, body, case) in [
        (missing, missing_body, "missing path"),
        (out_of_range, range_body, "page out of range"),
        (unknown_fonds, fonds_body, "unknown fonds"),
    ] {
        assert_eq!(status, StatusCode::NOT_FOUND, "{case}");
        assert_eq!(body, "Feed unavailable.", "{case}");
        // Nothing about the request or the archive is echoed back.
        assert!(!body.contains("nothing-here"), "{case}");
        assert!(!body.contains("publication"), "{case}");
        assert!(!body.contains("page"), "{case}");
        assert!(!body.to_lowercase().contains("fonds"), "{case}");
    }
}

#[actix_web::test]
async fn test_feed_of_a_path_with_no_recorded_changes_is_not_found() {
    let archive_path = initialize_feed_archive().await;

    let (status, _, _) = get_feed(archive_path.path(), "/test/rss/nothing-here.rss").await;

    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[actix_web::test]
async fn test_feed_links_a_change_to_a_compare_against_that_elements_previous_change() {
    let archive_path = initialize_feed_archive().await;

    let (_, _, body) = get_feed(archive_path.path(), "/test/rss/feed.rss").await;

    // 1-101 changed on 2024-06-01 and was added on 2024-03-15: the newer entry
    // compares against the older one, and the older one has nothing to compare to.
    assert!(
        body.contains(
            "<a href=\"http://localhost:8080/_compare/2024-03-15/2024-06-01/test/rss/feed/1-101\">See what changed</a> since March 15, 2024."
        ),
        "{body}"
    );
    assert!(
        body.contains("Added to this document in the version of June 01, 2024."),
        "{body}"
    );
}

#[actix_web::test]
async fn test_feed_covers_elements_addressed_as_fragments_of_the_document() {
    let archive_path = initialize_feed_archive().await;

    let (status, _, body) = get_feed(archive_path.path(), "/test/rss/feed.rss").await;

    assert_eq!(status, StatusCode::OK);
    assert!(
        body.contains("<title>Updated: ARTICLE IV. Period of Duration</title>"),
        "{body}"
    );
    assert!(
        body.contains("<link>http://localhost:8080/_date/2024-06-01/test/rss/feed#IV</link>"),
        "{body}"
    );
}

#[actix_web::test]
async fn test_feed_does_not_read_a_requested_path_as_a_wildcard() {
    let archive_path = initialize_feed_archive().await;

    // `_` and `%` are LIKE wildcards: matched as such, `/test/rss/fee_` would
    // pull in every change under `/test/rss/feed`.
    for uri in [
        "/test/rss/fee_.rss",
        "/test/rss/fee%25.rss",
        "/test/rss/%25.rss",
    ] {
        let (status, _, body) = get_feed(archive_path.path(), uri).await;

        assert_eq!(status, StatusCode::NOT_FOUND, "uri {uri}: {body}");
    }
}

#[actix_web::test]
async fn test_feed_of_the_fonds_root_covers_every_path() {
    let archive_path = initialize_feed_archive().await;

    let (status, _, body) = get_feed(archive_path.path(), "/.rss").await;

    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("<title>Changes</title>"), "{body}");
    assert!(body.contains("New: Feedback Form"), "{body}");
    // Six document changes, the sibling, and the two changes to the
    // collection that holds no document.
    assert_eq!(body.matches("<item>").count(), 9, "{body}");
}

#[actix_web::test]
async fn test_feed_of_a_collection_with_no_documents_reports_its_changes() {
    let archive_path = initialize_feed_archive().await;

    let (status, _, body) = get_feed(archive_path.path(), "/test/rss/shelf.rss").await;

    // Without `library_change` this path answers 404, and a reader is told
    // the archive holds nothing for it.
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        titles(&body),
        vec![
            "test/rss/shelf — Changes",
            "Updated collection: Shelf of Things",
            "New collection: Shelf of Things",
        ],
        "{body}"
    );
    assert!(body.contains("<p>Added on March 15, 2024.</p>"), "{body}");
    assert!(
        body.contains("<link>http://localhost:8080/_date/2024-06-01/test/rss/shelf</link>"),
        "{body}"
    );
    // The collection changed before, so the newer item compares against it.
    assert!(
        body.contains(
            "<a href=\"http://localhost:8080/_compare/2024-03-15/2024-06-01/test/rss/shelf\">See what changed</a> since March 15, 2024."
        ),
        "{body}"
    );
}
