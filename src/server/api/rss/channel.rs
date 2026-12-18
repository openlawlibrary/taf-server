//! One page of the changes to a path, as an RSS channel.
use rss::extension::Extension;
use rss::{Channel, Item};

use crate::db::models::element_change::ElementChange;

use super::item;
use super::url;

/// The XML namespace URI of the Atom elements that hold the page links.
const ATOM_NAMESPACE: &str = "http://www.w3.org/2005/Atom";

/// The RSS channel for one page of the changes at `path` and below it, in
/// the order the database gave. `page` and `total_pages` set only the links.
#[must_use]
pub fn build(
    base_url: &str,
    path: &str,
    changes: &[ElementChange],
    page: usize,
    total_pages: usize,
) -> Channel {
    let trimmed_path = path.trim_start_matches('/');
    let items: Vec<Item> = changes
        .iter()
        .map(|change| item::build(base_url, change))
        .collect();

    let mut channel = Channel::default();
    channel.set_title(channel_title(trimmed_path));
    channel.set_link(url::join(base_url, &[trimmed_path]));
    channel.set_description(channel_description(trimmed_path));
    channel.set_items(items);
    add_pagination_links(&mut channel, base_url, trimmed_path, page, total_pages);
    channel
}

/// The title of the channel. `trimmed_path` is empty for the fonds root.
fn channel_title(trimmed_path: &str) -> String {
    if trimmed_path.is_empty() {
        "Changes".to_owned()
    } else {
        format!("{trimmed_path} — Changes")
    }
}

/// The description, naming the paths the feed covers.
fn channel_description(trimmed_path: &str) -> String {
    if trimmed_path.is_empty() {
        "Changes to this library and every path under it.".to_owned()
    } else {
        format!("Changes to {trimmed_path} and every path under it.")
    }
}

/// Adds the RFC 5005 `self`, `previous` and `next` links, so a client reads
/// the whole history without calculating a page number.
fn add_pagination_links(
    channel: &mut Channel,
    base_url: &str,
    trimmed_path: &str,
    page: usize,
    total_pages: usize,
) {
    channel
        .namespaces
        .insert("atom".to_owned(), ATOM_NAMESPACE.to_owned());

    let mut links = vec![atom_link(
        "self",
        feed_page_url(base_url, trimmed_path, page),
    )];
    if page > 1 {
        links.push(atom_link(
            "previous",
            feed_page_url(base_url, trimmed_path, page - 1),
        ));
    }
    if page < total_pages {
        links.push(atom_link(
            "next",
            feed_page_url(base_url, trimmed_path, page + 1),
        ));
    }

    channel
        .extensions
        .entry("atom".to_owned())
        .or_default()
        .insert("link".to_owned(), links);
}

/// Makes an `<atom:link rel="{rel}" href="{href}"/>` element.
fn atom_link(rel: &str, href: String) -> Extension {
    let mut extension = Extension::default();
    extension.set_name("atom:link");
    extension.attrs.insert("rel".to_owned(), rel.to_owned());
    extension.attrs.insert("href".to_owned(), href);
    extension
}

/// The URL of one page. Page 1 has no query string, so the plain feed URL is
/// the first page.
fn feed_page_url(base_url: &str, trimmed_path: &str, page: usize) -> String {
    let feed_url = url::join(base_url, &[&format!("{trimmed_path}.rss")]);
    if page > 1 {
        format!("{feed_url}?page={page}")
    } else {
        feed_url
    }
}

#[cfg(test)]
#[expect(
    clippy::indexing_slicing,
    clippy::inline_modules,
    clippy::non_ascii_literal,
    clippy::unwrap_used,
    reason = "tests"
)]
mod tests {
    use super::{build, ElementChange};
    use rss::Channel;

    /// Three changes below `/us/dc/council/code`, as the database gives one
    /// page of them. The newest version is first.
    fn sample_changes() -> Vec<ElementChange> {
        vec![
            ElementChange::new(
                "2024-06-01".to_owned(),
                "Code|".to_owned(),
                "/us/dc/council/code".to_owned(),
                Some("Code".to_owned()),
                vec![2],
                None,
                vec![],
            ),
            ElementChange::new(
                "2024-06-01".to_owned(),
                "Code|1-101|".to_owned(),
                "/us/dc/council/code/1-101".to_owned(),
                Some("Section 1-101. Definitions".to_owned()),
                vec![0],
                None,
                vec![],
            ),
            ElementChange::new(
                "2024-03-15".to_owned(),
                "Code|1-102|".to_owned(),
                "/us/dc/council/code/1-102".to_owned(),
                Some("Section 1-102. Scope".to_owned()),
                vec![3],
                None,
                vec![],
            ),
        ]
    }

    /// Makes a channel for a path that has one page of changes.
    fn single_page(base_url: &str, path: &str, changes: &[ElementChange]) -> Channel {
        build(base_url, path, changes, 1, 1)
    }

    /// Gives the `(rel, href)` pair of each `atom:link` element of `channel`.
    fn pagination_links(channel: &Channel) -> Vec<(&str, &str)> {
        channel
            .extensions()
            .get("atom")
            .and_then(|local_names| local_names.get("link"))
            .into_iter()
            .flatten()
            .map(|link| {
                (
                    link.attrs().get("rel").map_or("", String::as_str),
                    link.attrs().get("href").map_or("", String::as_str),
                )
            })
            .collect()
    }

    #[test]
    fn build_channel_describes_the_path_and_everything_under_it() {
        let channel = single_page("https://example.com", "/us/dc/council/code", &[]);

        assert_eq!(channel.title(), "us/dc/council/code — Changes");
        assert_eq!(channel.link(), "https://example.com/us/dc/council/code");
        assert_eq!(
            channel.description(),
            "Changes to us/dc/council/code and every path under it."
        );
        assert!(channel.items().is_empty());
    }

    #[test]
    fn build_channel_titles_the_fonds_root_without_a_leading_separator() {
        let channel = single_page("https://example.com", "/", &sample_changes());

        assert_eq!(channel.title(), "Changes");
        assert_eq!(channel.link(), "https://example.com/");
        assert_eq!(
            channel.description(),
            "Changes to this library and every path under it."
        );
    }

    #[test]
    fn build_channel_emits_one_item_per_change_including_sub_paths() {
        let changes = sample_changes();

        let channel = single_page("https://example.com", "/us/dc/council/code", &changes);

        let items = channel.items();
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].title(), Some("Updated: Code"));
        assert_eq!(items[1].title(), Some("New: Section 1-101. Definitions"));
        assert_eq!(items[2].title(), Some("Removed: Section 1-102. Scope"));
        assert_eq!(
            items[1].link(),
            Some("https://example.com/_date/2024-06-01/us/dc/council/code/1-101")
        );
    }

    #[test]
    fn a_title_is_escaped_once_in_the_written_feed() {
        let change = ElementChange::new(
            "2024-06-01".to_owned(),
            "Code|1-101|".to_owned(),
            "/code/1-101".to_owned(),
            Some("Smith & Co".to_owned()),
            vec![2],
            None,
            vec![],
        );

        let channel = single_page("https://example.com", "/code", &[change]);
        let xml = String::from_utf8(channel.write_to(Vec::new()).unwrap()).unwrap();

        assert!(
            xml.contains("<title>Updated: Smith &amp; Co</title>"),
            "{xml}"
        );
        assert!(!xml.contains("&amp;amp;"), "{xml}");
    }

    #[test]
    fn build_channel_renders_only_the_page_it_was_given() {
        let changes = sample_changes();

        let channel = build("https://example.com", "/code", &changes[..1], 2, 3);

        assert_eq!(channel.items().len(), 1);
    }

    #[test]
    fn pagination_links_on_first_page_of_many_has_self_and_next_only() {
        let channel = build("https://example.com", "/code", &sample_changes(), 1, 2);

        assert_eq!(
            pagination_links(&channel),
            vec![
                ("self", "https://example.com/code.rss"),
                ("next", "https://example.com/code.rss?page=2"),
            ]
        );
    }

    #[test]
    fn pagination_links_on_a_middle_page_has_self_previous_and_next() {
        let channel = build("https://example.com", "/code", &sample_changes(), 2, 3);

        assert_eq!(
            pagination_links(&channel),
            vec![
                ("self", "https://example.com/code.rss?page=2"),
                ("previous", "https://example.com/code.rss"),
                ("next", "https://example.com/code.rss?page=3"),
            ]
        );
    }

    #[test]
    fn pagination_links_on_last_page_has_self_and_previous_only() {
        let channel = build("https://example.com", "/code", &sample_changes(), 2, 2);

        assert_eq!(
            pagination_links(&channel),
            vec![
                ("self", "https://example.com/code.rss?page=2"),
                ("previous", "https://example.com/code.rss"),
            ]
        );
    }

    #[test]
    fn pagination_links_on_only_page_has_self_only() {
        let channel = single_page("https://example.com", "/code", &sample_changes());

        assert_eq!(
            pagination_links(&channel),
            vec![("self", "https://example.com/code.rss")]
        );
    }
}
