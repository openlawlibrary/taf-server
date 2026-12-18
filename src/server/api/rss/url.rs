//! Makes the URLs for the `.rss` feed.
//!
//! Each link in a feed must be absolute. A feed reader has no page against
//! which to resolve a relative link.
use actix_web::HttpRequest;
use url::Url;

/// The base URL the links are built on, with no trailing `/`.
///
/// The scheme and host come from the request. A reverse proxy must set them
/// and clear what the client sent: `connection_info` reads `Forwarded` before
/// `X-Forwarded-Host` and `Host`, so any of the three a client can reach
/// decides where the links of a feed point.
#[must_use]
pub fn base(req: &HttpRequest) -> String {
    let conn = req.connection_info();
    // The scheme goes into an `href`, and the client can set it.
    let scheme = match conn.scheme() {
        "http" => "http",
        _ => "https",
    };
    format!("{}://{}", scheme, conn.host())
        .trim_end_matches('/')
        .to_owned()
}

/// A link to one element of a document, below `prefix`.
///
/// A part of a document has its own path (`/code/23.24.020`) or is a fragment
/// of the document that holds it (`/charter#IV`). That `#` must stay a
/// fragment: encoded, it would ask for a document named `charter#IV`.
#[must_use]
pub fn element_link(base_url: &str, prefix: &[&str], element_url: &str) -> String {
    let trimmed = element_url.trim_start_matches('/');
    let Some((path, fragment)) = trimmed.split_once('#') else {
        let mut segments = prefix.to_vec();
        segments.push(trimmed);
        return join(base_url, &segments);
    };
    let mut segments = prefix.to_vec();
    segments.push(path);
    let joined = join(base_url, &segments);
    Url::parse(&joined).map_or_else(
        |_| format!("{joined}#{fragment}"),
        |mut parsed| {
            // `set_fragment` percent-encodes what a fragment may not hold,
            // so a title-derived path cannot inject URL syntax here.
            parsed.set_fragment(Some(fragment));
            parsed.into()
        },
    )
}

/// Joins `base_url` and `segments`, encoding each part between `/`
/// separately, so `#`, `?` and space are read as data and not URL syntax.
///
/// If `base_url` is not an absolute URL with a path, gives
/// `{base_url}/{segments}` and encodes nothing.
#[must_use]
pub fn join(base_url: &str, segments: &[&str]) -> String {
    let fallback = || {
        let joined = segments.join("/");
        format!("{base_url}/{joined}")
    };
    let Ok(mut url) = Url::parse(base_url) else {
        return fallback();
    };
    let Ok(mut path_segments) = url.path_segments_mut() else {
        return fallback();
    };
    path_segments.pop_if_empty();
    for segment in segments {
        path_segments.extend(segment.split('/').filter(|part| !part.is_empty()));
    }
    drop(path_segments);
    url.into()
}

#[cfg(test)]
#[expect(clippy::inline_modules, reason = "tests")]
mod tests {
    use super::{base, element_link, join};
    use actix_web::test::TestRequest;

    #[test]
    fn a_scheme_the_request_gives_that_is_not_http_becomes_https() {
        let req = TestRequest::default()
            .insert_header(("Forwarded", "host=law.example.gov;proto=javascript"))
            .to_http_request();

        assert_eq!(base(&req), "https://law.example.gov");
    }

    #[test]
    fn join_url_pushes_each_part_of_a_path_as_its_own_segment() {
        let joined = join(
            "https://example.com",
            &["_date", "2024-06-01", "us/dc/council/code"],
        );

        assert_eq!(
            joined,
            "https://example.com/_date/2024-06-01/us/dc/council/code"
        );
    }

    #[test]
    fn join_url_encodes_characters_that_would_be_read_as_url_syntax() {
        let joined = join("https://example.com", &["a b", "c?d", "e#f"]);

        assert_eq!(joined, "https://example.com/a%20b/c%3Fd/e%23f");
    }

    #[test]
    fn join_url_skips_empty_parts() {
        let joined = join("https://example.com/", &["", "code"]);

        assert_eq!(joined, "https://example.com/code");
    }

    #[test]
    fn element_link_keeps_a_fragment_a_fragment() {
        let link = element_link(
            "https://example.com",
            &["_date", "2021-01-28"],
            "/us/nsn/mohican/council/charter#IV",
        );

        assert_eq!(
            link,
            "https://example.com/_date/2021-01-28/us/nsn/mohican/council/charter#IV"
        );
    }

    #[test]
    fn element_link_encodes_a_path_without_a_fragment_as_before() {
        let link = element_link(
            "https://example.com",
            &["_date", "2024-03-15"],
            "/code/1-101",
        );

        assert_eq!(link, "https://example.com/_date/2024-03-15/code/1-101");
    }

    #[test]
    fn element_link_encodes_url_syntax_inside_a_fragment() {
        let link = element_link(
            "https://example.com",
            &["_date", "2024-03-15"],
            "/code#a b\"c",
        );

        assert!(!link.contains(' '), "{link}");
        assert!(!link.contains('"'), "{link}");
        assert!(
            link.starts_with("https://example.com/_date/2024-03-15/code#"),
            "{link}"
        );
    }

    #[test]
    fn join_url_falls_back_when_the_base_is_not_a_url() {
        let joined = join("not a url", &["code"]);

        assert_eq!(joined, "not a url/code");
    }
}
