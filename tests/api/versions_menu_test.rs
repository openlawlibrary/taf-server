//! End-to-end tests for the changes menu of `/_api/versions`, with a real
//! database: one version, and the span between two compared versions.
use std::sync::{Arc, RwLock};

use actix_http::StatusCode;
use actix_web::test;
use serde_json::Value;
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
const CODE_URL: &str = "/test/menu/code";
const CODE_MPATH: &str = "Menu Code|";
const OLDEST: &str = "2024-01-10";
const MIDDLE: &str = "2024-03-15";
const NEWEST: &str = "2024-06-01";

/// Runs one statement with its text binds.
async fn execute(db: &DatabaseConnection, sql: &'static str, binds: &[&str]) {
    let mut query = sqlx::query(sql);
    for bind in binds {
        query = query.bind(*bind);
    }
    query.execute(&db.pool).await.unwrap();
}

/// Adds a codified date as a version of the test publication.
async fn insert_version(db: &DatabaseConnection, date: &str) {
    let id = format!("pv-{date}");
    execute(
        db,
        "INSERT OR IGNORE INTO version (codified_date) VALUES (?)",
        &[date],
    )
    .await;
    execute(
        db,
        "INSERT OR IGNORE INTO publication_version (id, version, publication_id) VALUES (?, ?, ?)",
        &[&id, date, PUBLICATION],
    )
    .await;
    execute(
        db,
        "INSERT OR IGNORE INTO publication_has_publication_versions (publication_id, publication_version_id) VALUES (?, ?)",
        &[PUBLICATION, &id],
    )
    .await;
}

/// Adds an element of the test document, at the url that serves it.
async fn insert_element(db: &DatabaseConnection, mpath: &str, url: &str) {
    execute(
        db,
        "INSERT OR IGNORE INTO document (doc_id) VALUES (?)",
        &[CODE_MPATH],
    )
    .await;
    execute(
        db,
        "INSERT OR IGNORE INTO document_element (doc_mpath, url, doc_id, fonds) VALUES (?, ?, ?, ?)",
        &[mpath, url, CODE_MPATH, FONDS],
    )
    .await;
}

/// Adds a collection of the test fonds at `url`.
async fn insert_library(db: &DatabaseConnection, mpath: &str, url: &str) {
    execute(
        db,
        "INSERT OR IGNORE INTO library (mpath, url, fonds) VALUES (?, ?, ?)",
        &[mpath, url, FONDS],
    )
    .await;
}

/// Records one change to one element in one version, with its title then.
async fn insert_change(db: &DatabaseConnection, date: &str, mpath: &str, status: i64, title: &str) {
    let id = format!("{date}|{mpath}|{status}");
    let version_id = format!("pv-{date}");
    let status_text = status.to_string();
    execute(
        db,
        "INSERT OR IGNORE INTO document_change (id, status, change_reason, publication_version_id, doc_mpath) VALUES (?, ?, NULL, ?, ?)",
        &[&id, &status_text, &version_id, mpath],
    )
    .await;
    let url: String = sqlx::query_scalar("SELECT url FROM document_element WHERE doc_mpath = ?")
        .bind(mpath)
        .fetch_one(&db.pool)
        .await
        .unwrap();
    insert_url(db, &url).await;
    execute(
        db,
        "INSERT OR REPLACE INTO element_title (url_id, publication_id, version, title) \
         VALUES ((SELECT id FROM element_url WHERE fonds = ? AND url = ?), ?, ?, ?)",
        &[FONDS, &url, PUBLICATION, date, title],
    )
    .await;
}

/// Adds a url of the test fonds to its table of contents.
async fn insert_url(db: &DatabaseConnection, url: &str) {
    execute(
        db,
        "INSERT OR IGNORE INTO element_url (fonds, url) VALUES (?, ?)",
        &[FONDS, url],
    )
    .await;
}

/// Lists `children` under `parent` in the test publication's table of
/// contents, from its first version on.
async fn insert_toc_children(db: &DatabaseConnection, parent: &str, children: &[&str]) {
    insert_url(db, parent).await;
    for (position, child) in children.iter().enumerate() {
        insert_url(db, child).await;
        execute(
            db,
            "INSERT INTO element_position (url_id, parent_url_id, publication_id, version, position) \
             VALUES ((SELECT id FROM element_url WHERE fonds = ? AND url = ?), \
                     (SELECT id FROM element_url WHERE fonds = ? AND url = ?), \
                     ?, ?, CAST(? AS INTEGER))",
            &[FONDS, child, FONDS, parent, PUBLICATION, OLDEST, &position.to_string()],
        )
        .await;
    }
}

/// A collection at `/test/menu` holding a document with three sections,
/// each changed in different versions:
///
/// | element | 2024-01-10 | 2024-03-15         | 2024-06-01            |
/// |---------|------------|--------------------|-----------------------|
/// | code    | added      |                    | changed               |
/// | 1-101   | added      |                    |                       |
/// | 1-102   |            | added ("Old name") | effective ("Scope")   |
/// | 1-103   |            |                    | added                 |
async fn initialize_menu_archive() -> TempDir {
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
    for date in [OLDEST, MIDDLE, NEWEST] {
        insert_version(&db, date).await;
    }

    insert_library(&db, "test_org/law-rdf|", "/").await;
    insert_library(&db, "test_org/law-rdf|test/menu|", "/test/menu").await;
    insert_element(&db, CODE_MPATH, CODE_URL).await;
    insert_element(&db, "Menu Code|1-101|", "/test/menu/code/1-101").await;
    insert_element(&db, "Menu Code|1-102|", "/test/menu/code/1-102").await;
    insert_element(&db, "Menu Code|1-103|", "/test/menu/code/1-103").await;

    insert_toc_children(&db, "/", &["/test/menu"]).await;
    insert_toc_children(&db, "/test/menu", &[CODE_URL]).await;
    insert_toc_children(
        &db,
        CODE_URL,
        &[
            "/test/menu/code/1-101",
            "/test/menu/code/1-102",
            "/test/menu/code/1-103",
        ],
    )
    .await;

    insert_change(&db, OLDEST, CODE_MPATH, 0, "Code").await;
    insert_change(&db, OLDEST, "Menu Code|1-101|", 0, "Definitions").await;
    insert_change(&db, MIDDLE, "Menu Code|1-102|", 0, "Old name").await;
    insert_change(&db, NEWEST, CODE_MPATH, 2, "Code").await;
    insert_change(&db, NEWEST, "Menu Code|1-102|", 1, "Scope").await;
    insert_change(&db, NEWEST, "Menu Code|1-103|", 0, "Penalties").await;

    archive_path
}

/// Sends a GET for `uri` and returns the status and the JSON body.
async fn get_json(archive_path: &TempDir, uri: &str) -> (StatusCode, Value) {
    let path = archive_path.path();
    let archive = Archive::parse(path.to_path_buf(), path, false).unwrap();
    let db = common::get_db(path).await;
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
    let body = test::read_body(resp).await;
    (status, serde_json::from_slice(&body).unwrap())
}

/// `(url, title, statuses)` of each child of the one top-level menu node.
fn sections(body: &Value) -> Vec<(String, String, Vec<String>)> {
    let nodes = body["menu"]["nodes"].as_array().expect("menu nodes");
    assert_eq!(nodes.len(), 1, "one node for the document: {body}");
    summarize(&nodes[0]["children"])
}

/// `(url, title, statuses)` of each node in `nodes`.
fn summarize(nodes: &Value) -> Vec<(String, String, Vec<String>)> {
    nodes
        .as_array()
        .expect("nodes")
        .iter()
        .map(|node| {
            let statuses = node["statuses"]
                .as_array()
                .unwrap()
                .iter()
                .map(|status| status.as_str().unwrap().to_owned())
                .collect();
            (
                node["url"].as_str().unwrap().to_owned(),
                node["title"].as_str().unwrap().to_owned(),
                statuses,
            )
        })
        .collect()
}

/// A section, as [`sections`] gives it.
fn section(url: &str, title: &str, statuses: &[&str]) -> (String, String, Vec<String>) {
    (
        url.to_owned(),
        title.to_owned(),
        statuses.iter().map(|status| (*status).to_owned()).collect(),
    )
}

#[actix_web::test]
async fn test_menu_of_one_version_lists_only_that_versions_changes() {
    let archive_path = initialize_menu_archive().await;

    let (status, body) = get_json(&archive_path, "/_api/versions/_date/2024-06-01/test/menu").await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["menu"]["version"], NEWEST);
    assert!(body["menu"].get("since").is_none(), "{body}");
    assert_eq!(
        sections(&body),
        vec![
            section("/test/menu/code/1-102", "Scope", &["effective"]),
            section("/test/menu/code/1-103", "Penalties", &["added"]),
        ]
    );
}

#[actix_web::test]
async fn test_compare_menu_lists_every_change_after_the_older_date_up_to_the_newer() {
    let archive_path = initialize_menu_archive().await;

    let (status, body) = get_json(
        &archive_path,
        "/_api/versions/_compare/2024-01-10/2024-06-01/test/menu",
    )
    .await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["menu"]["version"], NEWEST);
    assert_eq!(body["menu"]["since"], OLDEST);
    assert_eq!(
        sections(&body),
        vec![
            section("/test/menu/code/1-102", "Scope", &["added", "effective"]),
            section("/test/menu/code/1-103", "Penalties", &["added"]),
        ],
        "1-101 changed on the older date itself, which the compare starts from"
    );
}

#[actix_web::test]
async fn test_compare_menu_is_the_same_whichever_date_comes_first() {
    let archive_path = initialize_menu_archive().await;

    let (_, forward) = get_json(
        &archive_path,
        "/_api/versions/_compare/2024-01-10/2024-06-01/test/menu",
    )
    .await;
    let (_, backward) = get_json(
        &archive_path,
        "/_api/versions/_compare/2024-06-01/2024-01-10/test/menu",
    )
    .await;

    assert_eq!(forward["menu"], backward["menu"]);
}

#[actix_web::test]
async fn test_compare_menu_ends_at_the_newer_date() {
    let archive_path = initialize_menu_archive().await;

    let (status, body) = get_json(
        &archive_path,
        "/_api/versions/_compare/2024-01-10/2024-03-15/test/menu",
    )
    .await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["menu"]["version"], MIDDLE);
    assert_eq!(
        sections(&body),
        vec![section("/test/menu/code/1-102", "Old name", &["added"])]
    );
}

#[actix_web::test]
async fn test_compare_menu_against_current_runs_to_the_newest_version() {
    let archive_path = initialize_menu_archive().await;

    let (status, body) = get_json(
        &archive_path,
        "/_api/versions/_compare/2024-03-15/current/test/menu/code",
    )
    .await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["menu"]["version"], NEWEST);
    assert_eq!(body["menu"]["since"], MIDDLE);
    assert_eq!(
        summarize(&body["menu"]["nodes"]),
        vec![
            section("/test/menu/code/1-102", "Scope", &["effective"]),
            section("/test/menu/code/1-103", "Penalties", &["added"]),
        ]
    );
}

#[actix_web::test]
async fn test_compare_menu_of_a_date_with_itself_is_empty() {
    let archive_path = initialize_menu_archive().await;

    let (status, body) = get_json(
        &archive_path,
        "/_api/versions/_compare/2024-06-01/2024-06-01/test/menu",
    )
    .await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["menu"]["nodes"], Value::Array(vec![]), "{body}");
}

#[actix_web::test]
async fn test_current_menu_of_a_path_without_versions_of_its_own_is_the_newest_version() {
    let archive_path = initialize_menu_archive().await;

    let (status, body) = get_json(&archive_path, "/_api/versions/test/menu").await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["menu"]["version"], NEWEST, "{body}");
    assert_eq!(
        sections(&body),
        vec![
            section("/test/menu/code/1-102", "Scope", &["effective"]),
            section("/test/menu/code/1-103", "Penalties", &["added"]),
        ]
    );
}

#[actix_web::test]
async fn test_current_menu_is_the_publications_newest_version_not_the_paths() {
    let archive_path = initialize_menu_archive().await;

    let (status, body) = get_json(&archive_path, "/_api/versions/test/menu/code/1-101").await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["menu"]["version"], NEWEST,
        "1-101 last changed on {OLDEST}, but current is the publication's newest version"
    );
    assert_eq!(body["menu"]["nodes"], Value::Array(vec![]), "{body}");
}

#[actix_web::test]
async fn test_menu_of_a_named_publication_is_its_newest_version() {
    let archive_path = initialize_menu_archive().await;

    let (status, body) = get_json(
        &archive_path,
        "/_api/versions/_publication/2024-06-01/test/menu",
    )
    .await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["menu"]["version"], NEWEST, "{body}");
}

#[actix_web::test]
async fn test_menu_of_an_unknown_publication_is_the_current_publications() {
    let archive_path = initialize_menu_archive().await;

    let (status, body) = get_json(
        &archive_path,
        "/_api/versions/_publication/nonsense/test/menu",
    )
    .await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["menu"]["version"], NEWEST, "{body}");
}

#[actix_web::test]
async fn test_historical_publication_without_a_date_is_at_its_newest_version_not_the_paths() {
    const OLDER_PUBLICATION: &str = "2024-04-01";
    let archive_path = initialize_menu_archive().await;
    let db = common::get_db(archive_path.path()).await;
    insert_publication(
        &db,
        OLDER_PUBLICATION,
        OLDER_PUBLICATION,
        OLDER_PUBLICATION,
        FONDS,
        false,
        Some("test_org/law-html"),
    )
    .await;
    for date in [OLDEST, MIDDLE] {
        let version_id = format!("pv-{date}");
        execute(
            &db,
            "INSERT OR IGNORE INTO publication_has_publication_versions (publication_id, publication_version_id) VALUES (?, ?)",
            &[OLDER_PUBLICATION, &version_id],
        )
        .await;
    }

    let (status, body) = get_json(
        &archive_path,
        "/_api/versions/_publication/2024-04-01/test/menu/code/1-101",
    )
    .await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["activeVersion"], MIDDLE,
        "1-101 last changed on {OLDEST}, but the publication's newest version is {MIDDLE}"
    );
    assert_eq!(body["menu"]["version"], MIDDLE, "{body}");
    let dates: Vec<&str> = body["publications"][OLDER_PUBLICATION]["versions"]
        .as_array()
        .expect("versions of the active publication")
        .iter()
        .filter_map(|version| version["date"].as_str())
        .collect();
    assert!(
        dates.contains(&MIDDLE),
        "the picker lists the active version: {dates:?}"
    );
}

#[actix_web::test]
async fn test_a_date_between_versions_is_the_version_on_or_before_it() {
    let archive_path = initialize_menu_archive().await;

    let (status, body) = get_json(
        &archive_path,
        "/_api/versions/_date/2024-02-01/test/menu/code",
    )
    .await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["activeVersion"], OLDEST, "{body}");
    assert_eq!(body["menu"]["version"], OLDEST, "{body}");
    assert_eq!(
        summarize(&body["menu"]["nodes"]),
        vec![section("/test/menu/code/1-101", "Definitions", &["added"])]
    );
}

#[actix_web::test]
async fn test_without_a_date_the_active_version_is_the_publications_newest() {
    let archive_path = initialize_menu_archive().await;

    let (status, body) = get_json(&archive_path, "/_api/versions/test/menu/code/1-101").await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["activeVersion"], NEWEST, "{body}");
}

#[actix_web::test]
async fn test_a_date_before_the_first_version_is_not_found() {
    let archive_path = initialize_menu_archive().await;

    let path = archive_path.path();
    let archive = Archive::parse(path.to_path_buf(), path, false).unwrap();
    let db = common::get_db(path).await;
    let repos_with_redirects = db.repos_with_redirects().await.unwrap_or_default();
    let state = App {
        archive,
        db,
        repos_with_redirects: Arc::new(RwLock::new(repos_with_redirects)),
    };
    let app = test::init_service(app::init(&state).unwrap()).await;
    let req = test::TestRequest::get()
        .uri("/_api/versions/_date/2023-01-01/test/menu")
        .insert_header(("X-Fonds", FONDS))
        .to_request();

    assert_eq!(
        test::call_service(&app, req).await.status(),
        StatusCode::NOT_FOUND
    );
}

#[actix_web::test]
async fn test_a_container_still_in_force_holds_its_changed_parts() {
    let archive_path = initialize_menu_archive().await;
    let db = common::get_db(archive_path.path()).await;
    insert_element(&db, "Menu Code|part|", "/test/menu/code/part").await;
    insert_element(&db, "Menu Code|part|1|", "/test/menu/code/part/1").await;
    insert_change(&db, OLDEST, "Menu Code|part|", 0, "Part").await;
    insert_change(&db, NEWEST, "Menu Code|part|1|", 0, "New section").await;

    let (status, body) = get_json(
        &archive_path,
        "/_api/versions/_date/2024-06-01/test/menu/code",
    )
    .await;

    assert_eq!(status, StatusCode::OK, "{body}");
    let part = body["menu"]["nodes"]
        .as_array()
        .expect("menu nodes")
        .iter()
        .find(|node| node["url"] == "/test/menu/code/part")
        .unwrap_or_else(|| panic!("the part holds the section: {body}"));
    assert_eq!(
        summarize(&part["children"]),
        vec![section("/test/menu/code/part/1", "New section", &["added"])]
    );
}
