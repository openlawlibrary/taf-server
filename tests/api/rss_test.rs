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
const ROOT_MPATH: &str = "test_org/law-rdf|";
const COLLECTION_URL: &str = "/test/rss/shelf";
const COLLECTION_MPATH: &str = "test_org/law-rdf|test/rss/shelf|";
const DOCS_URL: &str = "/test/rss/docs";
const DOCS_MPATH: &str = "test_org/law-rdf|test/rss/docs|";
const MANUAL_URL: &str = "/test/rss/docs/manual";
const MANUAL_MPATH: &str = "Docs Manual|";
const QUIET_URL: &str = "/test/rss/quiet";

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

/// Records the name of an element from one version on, as the table of
/// contents read from the HTML does.
async fn insert_title(db: &DatabaseConnection, date: &str, url: &str, title: &str) {
    sqlx::query("INSERT OR IGNORE INTO element_url (fonds, url) VALUES (?, ?)")
        .bind(FONDS)
        .bind(url)
        .execute(&db.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT OR REPLACE INTO element_title (url_id, publication_id, version, title) \
         VALUES ((SELECT id FROM element_url WHERE fonds = ? AND url = ?), ?, ?, ?)",
    )
    .bind(FONDS)
    .bind(url)
    .bind(PUBLICATION)
    .bind(date)
    .bind(title)
    .execute(&db.pool)
    .await
    .unwrap();
}

/// Lists `children` under `parent` in the test publication's table of
/// contents, from its first version on.
async fn insert_toc_children(db: &DatabaseConnection, parent: &str, children: &[&str]) {
    for (position, child) in children.iter().enumerate() {
        for url in [parent, child] {
            sqlx::query("INSERT OR IGNORE INTO element_url (fonds, url) VALUES (?, ?)")
                .bind(FONDS)
                .bind(url)
                .execute(&db.pool)
                .await
                .unwrap();
        }
        sqlx::query(
            "INSERT INTO element_position (url_id, parent_url_id, publication_id, version, position) \
             VALUES ((SELECT id FROM element_url WHERE fonds = ? AND url = ?), \
                     (SELECT id FROM element_url WHERE fonds = ? AND url = ?), ?, ?, ?)",
        )
        .bind(FONDS)
        .bind(child)
        .bind(FONDS)
        .bind(parent)
        .bind(PUBLICATION)
        .bind("2024-03-15")
        .bind(i64::try_from(position).unwrap())
        .execute(&db.pool)
        .await
        .unwrap();
    }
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

/// Record that a change to a document is why a collection changed.
async fn insert_changed_library_document(
    db: &DatabaseConnection,
    date: &str,
    library_mpath: &str,
    doc_mpath: &str,
    status: i64,
) {
    sqlx::query(
        "INSERT OR IGNORE INTO changed_library_document (library_mpath, document_change_id) VALUES (?, ?)",
    )
    .bind(library_mpath)
    .bind(format!("{date}|{doc_mpath}|{status}"))
    .execute(&db.pool)
    .await
    .unwrap();
}

/// An archive with one publication: two versions of a document at
/// `/test/rss/feed` and two of its sections, plus `/test/rss/feedback`, whose
/// path starts with the same characters.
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

    // A collection holding a document that changes in each version, with the
    // collection recorded as changed because of it.
    insert_library(&db, DOCS_MPATH, DOCS_URL).await;
    insert_element(&db, MANUAL_MPATH, MANUAL_URL).await;
    for (date, status) in [("2024-03-15", 0), ("2024-06-01", 2)] {
        insert_change(&db, date, MANUAL_MPATH, status, None).await;
        insert_library_change(&db, date, DOCS_MPATH, status).await;
        insert_changed_library_document(&db, date, DOCS_MPATH, MANUAL_MPATH, status).await;
        insert_title(&db, date, DOCS_URL, "Docs").await;
        insert_title(&db, date, MANUAL_URL, "The Manual").await;
    }

    // A path the archive holds that no version of this publication changed.
    insert_element(&db, "Quiet|", QUIET_URL).await;

    // A sibling path that starts with the same characters, but is not under it.
    insert_change(&db, "2024-06-01", "Feedback|", 0, None).await;
    insert_title(&db, "2024-06-01", "/test/rss/feedback", "Feedback Form").await;

    // The collection at the fonds root.
    insert_library(&db, ROOT_MPATH, "/").await;

    // The table of contents: the root lists every path, the collection of
    // documents its manual, and the document its sections.
    insert_toc_children(
        &db,
        "/",
        &[
            FEED_URL,
            "/test/rss/feedback",
            COLLECTION_URL,
            DOCS_URL,
            QUIET_URL,
        ],
    )
    .await;
    insert_toc_children(&db, DOCS_URL, &[MANUAL_URL]).await;
    insert_toc_children(
        &db,
        FEED_URL,
        &[
            "/test/rss/feed/1-101",
            "/test/rss/feed/1-102",
            "/test/rss/feed#IV",
        ],
    )
    .await;

    archive_path
}

/// Sends a request for `uri` to an app that uses `archive_path`.
async fn get_feed(archive_path: &Path, uri: &str) -> (StatusCode, Option<String>, String) {
    get_feed_with_headers(archive_path, uri, &[]).await
}

/// Sends a request for `uri`, with `headers` beside the usual `X-Fonds`.
async fn get_feed_with_headers(
    archive_path: &Path,
    uri: &str,
    headers: &[(&str, &str)],
) -> (StatusCode, Option<String>, String) {
    let archive = Archive::parse(archive_path.to_path_buf(), archive_path, false).unwrap();
    let db = common::get_db(archive_path).await;
    let repos_with_redirects = db.repos_with_redirects().await.unwrap_or_default();
    let state = App {
        archive,
        db,
        repos_with_redirects: Arc::new(RwLock::new(repos_with_redirects)),
    };
    let app = test::init_service(app::init(&state).unwrap()).await;
    let mut builder = test::TestRequest::get()
        .uri(uri)
        .insert_header(("X-Fonds", FONDS));
    for (name, value) in headers {
        builder = builder.insert_header((*name, *value));
    }
    let req = builder.to_request();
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
async fn test_feed_of_an_element_covers_dotted_descendants_but_not_siblings() {
    let archive_path = initialize_feed_archive().await;
    let db = common::get_db(archive_path.path()).await;
    // `/ENV.02` is below `/ENV` by mpath, not by URL; `/ENV-other` is a
    // sibling whose URL starts with the same characters.
    insert_element(&db, "Test Feed|ENV|", "/test/rss/feed/ENV").await;
    insert_element(&db, "Test Feed|ENV|ENV.02|", "/test/rss/feed/ENV.02").await;
    insert_element(&db, "Test Feed|ENV-other|", "/test/rss/feed/ENV-other").await;
    insert_change(&db, "2024-06-01", "Test Feed|ENV|ENV.02|", 0, None).await;
    insert_change(&db, "2024-06-01", "Test Feed|ENV-other|", 0, None).await;

    let (status, _, body) = get_feed(archive_path.path(), "/test/rss/feed/ENV.rss").await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body.matches("<item>").count(), 1, "{body}");
    assert!(
        body.contains("/_date/2024-06-01/test/rss/feed/ENV.02<"),
        "{body}"
    );
    assert!(!body.contains("ENV-other"), "{body}");
}

#[actix_web::test]
async fn test_feed_keeps_the_newest_version_whole_on_the_first_page() {
    let archive_path = initialize_feed_archive().await;
    let db = common::get_db(archive_path.path()).await;
    // 4 changes in the newer version and 2 in the older. 18 more make the
    // newer version 22, which is more than a page.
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
    // The first page runs to the end of the newest version, not to the
    // twentieth change.
    assert_eq!(first_page.matches("<item>").count(), 22, "{first_page}");
    assert_eq!(second_page.matches("<item>").count(), 2, "{second_page}");
    // The division falls between the versions.
    assert!(
        !first_page.contains("<pubDate>Fri, 15 Mar 2024"),
        "{first_page}"
    );
    assert!(
        !second_page.contains("<pubDate>Sat, 1 Jun 2024"),
        "{second_page}"
    );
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
async fn test_feed_of_a_path_that_has_not_changed_is_empty_and_not_missing() {
    let archive_path = initialize_feed_archive().await;

    let (status, content_type, body) = get_feed(archive_path.path(), "/test/rss/quiet.rss").await;

    // Readers drop a feed that 404s. This path is in the archive, only quiet.
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        content_type.as_deref(),
        Some("application/rss+xml; charset=utf-8")
    );
    assert!(
        body.contains("<title>test/rss/quiet — Changes</title>"),
        "{body}"
    );
    assert_eq!(body.matches("<item>").count(), 0, "{body}");
}

#[actix_web::test]
async fn test_feed_leaves_out_a_collection_that_only_echoes_a_document_below_it() {
    let archive_path = initialize_feed_archive().await;

    let (status, _, body) = get_feed(archive_path.path(), "/test/rss/docs.rss").await;

    assert_eq!(status, StatusCode::OK);
    // The newer version changed the collection only because of the document
    // in it. The older version added it, which no document can report.
    assert_eq!(
        titles(&body),
        vec![
            "test/rss/docs — Changes",
            "Updated: The Manual",
            "New collection: Docs",
            "New: The Manual",
        ],
        "{body}"
    );
}

#[actix_web::test]
async fn test_feed_links_take_their_host_from_the_request() {
    let archive_path = initialize_feed_archive().await;

    // `Forwarded` is read before `X-Forwarded-Host` and `Host`, so a client
    // that reaches the server directly decides where the links point. The
    // reverse proxy in front of a deployment has to clear it.
    let (status, _, body) = get_feed_with_headers(
        archive_path.path(),
        "/test/rss/feed.rss",
        &[("Forwarded", "host=other.example;proto=javascript")],
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("://other.example/"), "{body}");
    // Whatever the host, the scheme is never one a reader would run.
    assert!(!body.contains("javascript"), "{body}");
}

#[actix_web::test]
async fn test_feed_rejects_a_page_that_is_not_a_number() {
    let archive_path = initialize_feed_archive().await;

    let (status, _, body) = get_feed(archive_path.path(), "/test/rss/feed.rss?page=x").await;

    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body, "Feed unavailable.");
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
async fn test_feed_of_the_fonds_root_covers_every_path() {
    let archive_path = initialize_feed_archive().await;

    let (status, _, body) = get_feed(archive_path.path(), "/.rss").await;

    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("<title>Changes</title>"), "{body}");
    assert!(body.contains("New: Feedback Form"), "{body}");
    // Six document changes, the sibling, the two changes to the collection
    // that holds no document, the two changes to the document in the other
    // collection, and the one change of that collection the feed keeps.
    assert_eq!(body.matches("<item>").count(), 12, "{body}");
}

#[actix_web::test]
async fn test_feed_of_a_collection_covers_what_its_table_of_contents_lists() {
    let archive_path = initialize_feed_archive().await;
    let db = common::get_db(archive_path.path()).await;
    // A document whose url is not below the collection's, listed under it.
    insert_toc_children(&db, COLLECTION_URL, &["/test/rss/feedback"]).await;

    let (status, _, body) = get_feed(archive_path.path(), "/test/rss/shelf.rss").await;

    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("New: Feedback Form"), "{body}");
    assert!(body.contains("New collection: Shelf of Things"), "{body}");
    assert!(!body.contains("Test Feed"), "{body}");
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
