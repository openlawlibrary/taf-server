//! Makes the URLs for the `.rss` feed.
//!
//! Each link in a feed must be absolute. A feed reader has no page against
//! which to resolve a relative link.
use actix_web::HttpRequest;
use url::Url;

/// Makes an absolute URL from a path and from the scheme and the host of the
/// request.
///
/// The scheme and the host come from the `Host` or `X-Forwarded-Host` header.
/// The reverse proxy sets these headers, and it removes the values that a
/// client sends. A server that runs with no such proxy gets the values of the
/// client, and the links of its feeds point where the client says.
#[must_use]
pub fn absolute(req: &HttpRequest, path: &str) -> String {
    let conn = req.connection_info();
    // The scheme comes from `X-Forwarded-Proto` or `Forwarded`. A server that
    // runs with no reverse proxy takes the scheme from the client, and the
    // scheme goes into an `href`. `javascript:` in an `href` is a script in
    // the reader's page.
    let scheme = match conn.scheme() {
        "http" => "http",
        _ => "https",
    };
    let absolute_path = if path.starts_with('/') {
        path.to_owned()
    } else {
        format!("/{path}")
    };
    format!("{}://{}{}", scheme, conn.host(), absolute_path)
}

/// Makes a link to one element of a document, below `prefix`.
///
/// A library gives an address to the parts of a document in two forms. A part
/// can have its own path, for example `/code/23.24.020`. A part can also be a
/// fragment of the document that contains it, for example `/charter#IV`. The
/// `#` of the second form must stay a fragment. If this function encodes the
/// `#`, the link asks the server for a document with the name `charter#IV`.
/// The fragment opens the document and moves the reader to the part.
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

/// Joins `base_url` and `segments`, and encodes each path segment.
///
/// An entry in `segments` can contain parts that a `/` divides, for example a
/// document path. This function encodes each part and adds it alone. A feed
/// reader or a browser then reads the characters `#`, `?` and space as data.
/// It does not read them as URL syntax.
///
/// If `base_url` is not an absolute URL with a path, this function gives
/// `{base_url}/{segments}`. It puts a `/` between the segments and encodes
/// nothing.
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
    use super::{element_link, join};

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
        // 1,961 elements in the dev archive are addressed this way.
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
