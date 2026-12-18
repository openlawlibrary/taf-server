//! One recorded change to one element, as one RSS item.
//!
//! The library records three things, and an item keeps them apart:
//!
//! - `oll:status`: what happened in *this publication*. `Element added` on a
//!   document means new to the library, not newly written.
//! - `oll:reason`: the library's note, which can disagree with the status, so
//!   the item labels it rather than folding it into that sentence.
//! - `oll:buildReason`: why the document has a version on this date. Only
//!   `created` adds anything the status does not already say.
//!
//! A collection carries none of the three, so its item reports only what
//! happened to it. The text is plain language; the tokens a client filters on
//! stay in the item's categories.
use chrono::{NaiveDate, TimeZone as _, Utc};
use rss::{Category, Guid, Item};

use crate::db::models::element_change::ElementChange;
use crate::db::models::status::Status;
use crate::utils::md5;

use super::super::doc_transform::format_date_display;
use super::url;

/// The `oll:buildReason` for the date the library made the document. No
/// status gives this.
const CREATED: &str = "created";

/// The `oll:buildReason` for the date the document took effect. The status
/// `Element effective` says the same.
const EFFECTIVE: &str = "effective";

/// The words that the statuses of an element make, as a reader reads them.
struct Phrasing {
    /// The first word of the item's title, so a reader can read down the
    /// left edge of a list. Leading, because library titles hold their own
    /// dashes: "Chapter ENV.02 - Forest Resources Ordinance".
    title_prefix: &'static str,
    /// The first sentence of the description: what happened, and when.
    happened: String,
    /// True if the library added the element in this version. Two sentences
    /// of the description use it.
    was_added: bool,
    /// True if this item reports the element as removed. The link uses it.
    was_removed: bool,
}

/// The RSS category of one status, which a client filters on. A status
/// [`Status`] does not know becomes `updated` rather than being dropped.
const fn category_for(status: i64) -> &'static str {
    match Status::from_int(status) {
        Some(Status::ElementAdded) => "added",
        Some(Status::ElementEffective) => "effective",
        Some(Status::ElementChanged) => "changed",
        Some(Status::ElementRemoved) => "removed",
        None => "updated",
    }
}

/// The words for the statuses of one element.
///
/// `Element added` means different things for a document and for a section
/// in one, so each needs its own words. An element added and made effective
/// in one version is one event, and reads as one.
fn phrasing_for(change: &ElementChange, display_date: &str) -> Phrasing {
    let has = |wanted: &Status| change.statuses.contains(&wanted.to_int());
    let added = has(&Status::ElementAdded);
    let effective = has(&Status::ElementEffective);
    let removed = has(&Status::ElementRemoved);

    if change.is_collection {
        return collection_phrasing(added, removed, effective, display_date);
    }

    let root = change.is_document_root();

    let (title_prefix, happened) = if added && effective {
        (
            "New",
            if root {
                format!("This document was added on {display_date}, in effect from the same date.")
            } else {
                format!(
                    "Added to this document in the version of {display_date}, in effect from the same date."
                )
            },
        )
    } else if added {
        (
            "New",
            if root {
                format!("This document was added on {display_date}.")
            } else {
                format!("Added to this document in the version of {display_date}.")
            },
        )
    } else if removed {
        (
            "Removed",
            format!("Removed in the version of {display_date}."),
        )
    } else if effective {
        (
            "In effect",
            if root {
                format!("Took legal effect on {display_date}.")
            } else {
                format!("Took legal effect in the version of {display_date}.")
            },
        )
    } else {
        (
            "Updated",
            format!("Updated in the version of {display_date}."),
        )
    };

    Phrasing {
        title_prefix,
        happened,
        was_added: added,
        was_removed: removed && !added,
    }
}

/// The words for the statuses of one collection.
///
/// The title names the kind, because a list of titles would not otherwise
/// tell a folder from a document in it. The archive records only added and
/// changed today; the other two have words here in case that changes.
fn collection_phrasing(
    added: bool,
    removed: bool,
    effective: bool,
    display_date: &str,
) -> Phrasing {
    let (title_prefix, happened) = if added {
        ("New collection", format!("Added on {display_date}."))
    } else if removed {
        (
            "Removed collection",
            format!("Removed in the version of {display_date}."),
        )
    } else if effective {
        (
            "Collection in effect",
            format!("Took legal effect on {display_date}."),
        )
    } else {
        (
            "Updated collection",
            format!("Updated in the version of {display_date}."),
        )
    };
    Phrasing {
        title_prefix,
        happened,
        was_added: added,
        was_removed: removed && !added,
    }
}

/// The title the library recorded for the element in that version, or its
/// path where the ingest predates stored titles.
fn element_name(change: &ElementChange) -> &str {
    let recorded = change
        .title
        .as_deref()
        .map(str::trim)
        .filter(|title| !title.is_empty());
    recorded.unwrap_or_else(|| change.url.trim_start_matches('/'))
}

/// The version the link of an item points at.
///
/// `_date` serves what the archive held on a date, so the version that
/// removed an element answers 404 for it. A removal links to the version
/// before it instead, or to its own where there is none.
fn link_date<'change>(change: &'change ElementChange, phrasing: &Phrasing) -> &'change str {
    if phrasing.was_removed {
        if let Some(previous) = change.previous_date.as_deref() {
            return previous;
        }
    }
    &change.codified_date
}

/// Makes one RSS item for one change to one element in one version.
#[must_use]
pub fn build(base_url: &str, change: &ElementChange) -> Item {
    // `format_date_display` hands back whatever it was given when that is
    // not a date, and the version table is not constrained to dates.
    let display_date = escape_html(&format_date_display(&change.codified_date));
    let phrasing = phrasing_for(change, &display_date);
    let date_link = url::element_link(
        base_url,
        &["_date", link_date(change, &phrasing)],
        &change.url,
    );

    // Not the dated link: two elements can share a URL, so a reader keying
    // on the guid would drop one. Host-free too, or a reader that once saw
    // another host would see every entry again as new. The materialized path
    // is the identity, hashed to keep it opaque, so it is not a permalink.
    let mut guid = Guid::default();
    guid.set_value(format!(
        "urn:taf:{}:{}",
        change.codified_date,
        md5::compute(change.doc_mpath.clone())
    ));
    guid.set_permalink(false);

    let categories: Vec<Category> = change
        .statuses
        .iter()
        .map(|status| {
            let mut category = Category::default();
            category.set_name(category_for(*status).to_owned());
            category
        })
        .collect();

    let mut item = Item::default();
    // Not escaped here: the `rss` crate escapes a title as it writes it. It
    // writes the description in CDATA, which it does not escape.
    item.set_title(format!(
        "{}: {}",
        phrasing.title_prefix,
        element_name(change)
    ));
    item.set_link(date_link);
    item.set_guid(guid);
    if let Some(pub_date) = rfc2822_midnight_utc(&change.codified_date) {
        item.set_pub_date(pub_date);
    }
    item.set_description(description(base_url, change, &phrasing));
    item.set_categories(categories);
    item
}

/// The description: what happened and what is different, then the library's
/// note, then what it records about the document's dates.
///
/// A space as well as the markup divides the paragraphs, so a reader that
/// strips tags keeps the sentences apart. Only the first is always there.
fn description(base_url: &str, change: &ElementChange, phrasing: &Phrasing) -> String {
    let mut paragraphs = vec![format!(
        "{}{}",
        phrasing.happened,
        difference_sentence(base_url, change, phrasing)
    )];
    if let Some(note) = change
        .change_reason
        .as_deref()
        .map(str::trim)
        .filter(|note| !note.is_empty())
    {
        // Labelled, because the library's note and the status need not agree:
        // a regulation can be added to a version and noted as "Repealed".
        paragraphs.push(format!("Library note: {}.", escape_html(note)));
    }
    paragraphs.extend(build_reason_sentences(change, phrasing));
    paragraphs
        .iter()
        .map(|paragraph| format!("<p>{paragraph}</p>"))
        .collect::<Vec<String>>()
        .join(" ")
}

/// The sentence that ends the first paragraph, linking the difference the
/// library serves at `_compare/{older}/{newer}/{path}`.
///
/// With no earlier change there is nothing to compare, which the sentence
/// says for a changed element but not for a new one: it is already new.
fn difference_sentence(base_url: &str, change: &ElementChange, phrasing: &Phrasing) -> String {
    change.previous_date.as_ref().map_or_else(
        || {
            if phrasing.was_added {
                String::new()
            } else {
                " First recorded change.".to_owned()
            }
        },
        |previous| {
            let compare_link = url::element_link(
                base_url,
                &["_compare", previous, &change.codified_date],
                &change.url,
            );
            format!(
                " <a href=\"{}\">See what changed</a> since {}.",
                escape_attribute(&compare_link),
                escape_html(&format_date_display(previous))
            )
        },
    )
}

/// The sentences for `oll:buildReason`, where it says what the statuses do
/// not.
///
/// `effective` is not repeated: the status already reports it. Both the
/// presence and the absence of `created` matter, because a document can be
/// effective without being created now, which is common in these archives.
fn build_reason_sentences(change: &ElementChange, phrasing: &Phrasing) -> Vec<String> {
    if change.build_reasons.is_empty() {
        return vec![];
    }
    let mut sentences = Vec::new();
    if change.build_reasons.iter().any(|reason| reason == CREATED) {
        sentences.push("The library records this as the date the document was created.".to_owned());
    } else if phrasing.was_added {
        sentences
            .push("The library does not record this as the document's creation date.".to_owned());
    } else {
        // Recorded as effective only, on a version that reports no addition:
        // the first paragraph has already said it took effect.
    }
    if change
        .build_reasons
        .iter()
        .any(|reason| reason == EFFECTIVE)
        && !change.statuses.contains(&Status::ElementEffective.to_int())
    {
        // Where the archive records `effective` it also carries the status
        // `Element effective`, so the first paragraph covers it. If that ever
        // stops holding, say it rather than drop it.
        sentences.push(
            "The library records this as the date the document took legal effect.".to_owned(),
        );
    }
    let unrecognised: Vec<String> = change
        .build_reasons
        .iter()
        .filter(|reason| reason.as_str() != CREATED && reason.as_str() != EFFECTIVE)
        .map(|reason| escape_html(reason))
        .collect();
    if !unrecognised.is_empty() {
        // A value beyond the pair the ontology defines today is reported
        // rather than dropped, so a feed never hides what the library said.
        sentences.push(format!(
            "The library also recorded this version as {}.",
            unrecognised.join(" and ")
        ));
    }
    sentences
}

/// Replaces the characters an HTML reader of the description reads as
/// markup. `>` included, so no value can close the description's CDATA.
fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Replaces the characters that must not go into a quoted HTML attribute.
///
/// A link's host comes from a request header. If `Url::parse` rejects that
/// host, [`url::join`] does not encode it, and a quotation mark in it would
/// close the `href` attribute.
fn escape_attribute(text: &str) -> String {
    escape_html(text)
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

/// An RFC 2822 time stamp at 00:00 UTC from a `YYYY-MM-DD` date, as
/// `pubDate` needs. `None` if unreadable: an empty `pubDate` is not valid.
fn rfc2822_midnight_utc(date: &str) -> Option<String> {
    let naive_date = NaiveDate::parse_from_str(date, "%Y-%m-%d").ok()?;
    naive_date
        .and_hms_opt(0, 0, 0)
        .map(|naive_datetime| Utc.from_utc_datetime(&naive_datetime).to_rfc2822())
}

#[cfg(test)]
#[expect(clippy::inline_modules, clippy::non_ascii_literal, reason = "tests")]
mod tests {
    use super::{build, ElementChange};
    use rss::Category;

    /// A change to a section in a document.
    fn section(statuses: Vec<i64>, title: Option<&str>) -> ElementChange {
        ElementChange::new(
            "2024-03-15".to_owned(),
            "Code|1-101|".to_owned(),
            "/us/dc/council/code/1-101".to_owned(),
            title.map(ToOwned::to_owned),
            statuses,
            None,
            vec![],
        )
    }

    /// A change to a collection, which is a folder of the archive.
    fn collection(statuses: Vec<i64>) -> ElementChange {
        ElementChange::new(
            "2024-09-03".to_owned(),
            "test_org/law-rdf|us/nsn/mohican/council/bylaws|".to_owned(),
            "/us/nsn/mohican/council/bylaws".to_owned(),
            Some("Committee By-Laws.".to_owned()),
            statuses,
            None,
            vec![],
        )
        .as_collection()
    }

    /// A change to a document.
    fn document(statuses: Vec<i64>, build_reasons: Vec<&str>) -> ElementChange {
        ElementChange::new(
            "2021-01-28".to_owned(),
            "Res. No. 026-18|".to_owned(),
            "/us/nsn/mohican/council/resolutions/2018/026-18".to_owned(),
            Some("Resolution No. 026-18 — Tax".to_owned()),
            statuses,
            None,
            build_reasons.into_iter().map(ToOwned::to_owned).collect(),
        )
    }

    /// The description of the item for `change`.
    fn description_of(change: &ElementChange) -> String {
        build("https://example.com", change)
            .description()
            .unwrap_or_default()
            .to_owned()
    }

    /// The names of the categories of the item for `change`.
    fn categories_of(change: &ElementChange) -> Vec<String> {
        build("https://example.com", change)
            .categories()
            .iter()
            .map(Category::name)
            .map(ToOwned::to_owned)
            .collect()
    }

    #[test]
    fn a_document_added_and_effective_on_one_date_is_one_item() {
        // A document can carry both statuses; two items for one event
        // reads as two events.
        let change = document(vec![0, 1], vec![]);

        let item = build("https://example.com", &change);

        assert_eq!(item.title(), Some("New: Resolution No. 026-18 — Tax"));
        assert_eq!(
            item.description(),
            Some(
                "<p>This document was added on January 28, 2021, in effect from the same date.</p>"
            )
        );
        assert_eq!(categories_of(&change), vec!["added", "effective"]);
    }

    #[test]
    fn an_item_links_to_that_version_of_the_element() {
        let item = build(
            "https://example.com",
            &section(vec![2], Some("Section 1-101")),
        );

        assert_eq!(
            item.link(),
            Some("https://example.com/_date/2024-03-15/us/dc/council/code/1-101")
        );
        assert_eq!(item.pub_date(), Some("Fri, 15 Mar 2024 00:00:00 +0000"));
    }

    #[test]
    fn a_removed_element_links_to_the_last_version_that_served_it() {
        let change = section(vec![3], Some("Section 1-101"))
            .with_previous_date(Some("2023-11-02".to_owned()));

        let item = build("https://example.com", &change);

        // Not 2024-03-15: that version removed the element, and `_date`
        // answers 404 for a path it no longer serves.
        assert_eq!(
            item.link(),
            Some("https://example.com/_date/2023-11-02/us/dc/council/code/1-101")
        );
    }

    #[test]
    fn a_removed_collection_links_to_the_last_version_that_served_it() {
        let change = collection(vec![3]).with_previous_date(Some("2021-01-28".to_owned()));

        let item = build("https://example.com", &change);

        assert_eq!(
            item.link(),
            Some("https://example.com/_date/2021-01-28/us/nsn/mohican/council/bylaws")
        );
    }

    #[test]
    fn a_removal_with_no_earlier_change_keeps_its_own_version() {
        let item = build(
            "https://example.com",
            &section(vec![3], Some("Section 1-101")),
        );

        assert_eq!(
            item.link(),
            Some("https://example.com/_date/2024-03-15/us/dc/council/code/1-101")
        );
    }

    #[test]
    fn an_element_added_and_removed_in_one_version_links_to_that_version() {
        let change = section(vec![0, 3], Some("Section 1-101"))
            .with_previous_date(Some("2023-11-02".to_owned()));

        let item = build("https://example.com", &change);

        assert_eq!(
            item.link(),
            Some("https://example.com/_date/2024-03-15/us/dc/council/code/1-101")
        );
    }

    #[test]
    fn two_elements_served_at_one_url_get_different_guids() {
        // The dev archive has five such pairs, e.g. two mpaths behind
        // /us/nsn/lco/council/code/CMP.6.6.040. A reader keys on the guid, so
        // sharing one would silently drop an entry.
        let first = ElementChange::new(
            "2024-03-15".to_owned(),
            "Code|CMP|CMP.6|CMP.6.6|CMP.6.6.040|".to_owned(),
            "/code/CMP.6.6.040".to_owned(),
            Some("Section CMP.6.6.040".to_owned()),
            vec![2],
            None,
            vec![],
        );
        let second = ElementChange::new(
            "2024-03-15".to_owned(),
            "Code|CMP.6.6.040|".to_owned(),
            "/code/CMP.6.6.040".to_owned(),
            Some("Section CMP.6.6.040".to_owned()),
            vec![2],
            None,
            vec![],
        );

        assert_ne!(
            build("https://example.com", &first)
                .guid()
                .map(rss::Guid::value),
            build("https://example.com", &second)
                .guid()
                .map(rss::Guid::value)
        );
    }

    #[test]
    fn an_items_guid_does_not_depend_on_the_host_it_was_served_from() {
        let change = section(vec![2], Some("Section 1-101"));

        assert_eq!(
            build("https://example.com", &change)
                .guid()
                .map(rss::Guid::value),
            build("https://mirror.example", &change)
                .guid()
                .map(rss::Guid::value)
        );
        assert_eq!(
            build("https://example.com", &change)
                .guid()
                .map(rss::Guid::is_permalink),
            Some(false)
        );
    }

    #[test]
    fn an_element_addressed_as_a_fragment_keeps_it_in_its_links() {
        let change = ElementChange::new(
            "2021-01-28".to_owned(),
            "Charter|IV|".to_owned(),
            "/us/nsn/mohican/council/charter#IV".to_owned(),
            Some("ARTICLE IV".to_owned()),
            vec![2],
            None,
            vec![],
        );

        let item = build("https://example.com", &change);

        assert_eq!(
            item.link(),
            Some("https://example.com/_date/2021-01-28/us/nsn/mohican/council/charter#IV")
        );
    }

    #[test]
    fn what_added_means_differs_for_a_document_and_a_section() {
        let document_item = description_of(&document(vec![0], vec![]));
        let section_item = description_of(&section(vec![0], Some("Section 1-101")));

        assert!(
            document_item.contains("This document was added on January 28, 2021."),
            "{document_item}"
        );
        assert!(
            section_item.contains("Added to this document in the version of March 15, 2024."),
            "{section_item}"
        );
    }

    #[test]
    fn titles_lead_with_what_happened() {
        assert_eq!(
            build(
                "https://example.com",
                &section(vec![0], Some("Section 1-101"))
            )
            .title(),
            Some("New: Section 1-101")
        );
        assert_eq!(
            build(
                "https://example.com",
                &section(vec![2], Some("Section 1-101"))
            )
            .title(),
            Some("Updated: Section 1-101")
        );
        assert_eq!(
            build(
                "https://example.com",
                &section(vec![3], Some("Section 1-101"))
            )
            .title(),
            Some("Removed: Section 1-101")
        );
        assert_eq!(
            build(
                "https://example.com",
                &section(vec![1], Some("Section 1-101"))
            )
            .title(),
            Some("In effect: Section 1-101")
        );
    }

    #[test]
    fn a_change_links_to_a_compare_against_the_previous_one() {
        let change = section(vec![2], Some("Section 1-101"))
            .with_previous_date(Some("2023-11-02".to_owned()));

        let description = description_of(&change);

        assert!(
            description.contains("<a href=\"https://example.com/_compare/2023-11-02/2024-03-15/us/dc/council/code/1-101\">See what changed</a> since November 02, 2023."),
            "{description}"
        );
    }

    #[test]
    fn an_added_element_is_not_told_it_has_nothing_to_compare_against() {
        let description = description_of(&section(vec![0], Some("Section 1-101")));

        assert!(
            !description.contains("First recorded change."),
            "{description}"
        );
    }

    #[test]
    fn a_changed_element_with_no_earlier_version_says_so() {
        let description = description_of(&section(vec![2], Some("Section 1-101")));

        assert!(
            description.contains("First recorded change."),
            "{description}"
        );
    }

    #[test]
    fn the_librarys_note_is_labelled_as_its_own_paragraph() {
        let change = ElementChange::new(
            "2024-03-15".to_owned(),
            "Code|1-101|".to_owned(),
            "/us/dc/council/code/1-101".to_owned(),
            Some("Section 1-101".to_owned()),
            vec![2],
            Some("Repealed".to_owned()),
            vec![],
        );

        let description = description_of(&change);

        assert!(
            description.contains("<p>Library note: Repealed.</p>"),
            "{description}"
        );
    }

    #[test]
    fn a_created_build_reason_is_stated_because_a_status_cannot_say_it() {
        let description = description_of(&document(vec![0, 1], vec!["created", "effective"]));

        assert!(
            description.contains("The library records this as the date the document was created."),
            "{description}"
        );
    }

    #[test]
    fn a_withheld_creation_date_is_stated_too() {
        let description = description_of(&document(vec![0, 1], vec!["effective"]));

        assert!(
            description
                .contains("The library does not record this as the document's creation date."),
            "{description}"
        );
    }

    #[test]
    fn an_effective_build_reason_alone_is_not_repeated() {
        // The element already carries `Element effective`, and the first
        // paragraph has reported it.
        let description = description_of(&document(vec![1], vec!["effective"]));

        assert!(!description.contains("took legal effect."), "{description}");
        assert!(
            description.contains("Took legal effect on"),
            "{description}"
        );
    }

    #[test]
    fn an_effective_build_reason_the_statuses_do_not_account_for_is_stated() {
        let description = description_of(&document(vec![2], vec!["effective"]));

        assert!(
            description
                .contains("The library records this as the date the document took legal effect."),
            "{description}"
        );
    }

    #[test]
    fn an_unrecognised_build_reason_is_reported_rather_than_dropped() {
        let description = description_of(&document(vec![0], vec!["recodified"]));

        assert!(
            description.contains("The library also recorded this version as recodified."),
            "{description}"
        );
    }

    #[test]
    fn a_section_never_speaks_about_the_documents_dates() {
        let description = description_of(&section(vec![0], Some("Section 1-101")));

        assert!(!description.contains("the document"), "{description}");
    }

    #[test]
    fn an_unknown_status_is_reported_as_an_update() {
        let change = section(vec![9], Some("Section 1-101"));

        assert_eq!(categories_of(&change), vec!["updated"]);
        assert_eq!(
            build("https://example.com", &change).title(),
            Some("Updated: Section 1-101")
        );
    }

    #[test]
    fn an_item_falls_back_to_the_path_when_no_title_was_recorded() {
        let item = build("https://example.com", &section(vec![2], None));

        assert_eq!(item.title(), Some("Updated: us/dc/council/code/1-101"));
    }

    #[test]
    fn an_items_paragraphs_are_separated_by_a_space_as_well_as_by_markup() {
        let change = ElementChange::new(
            "2024-03-15".to_owned(),
            "Code|1-101|".to_owned(),
            "/us/dc/council/code/1-101".to_owned(),
            Some("Section 1-101".to_owned()),
            vec![2],
            Some("Repealed".to_owned()),
            vec![],
        );

        let description = description_of(&change);

        assert!(description.contains("</p> <p>"), "{description}");
    }

    #[test]
    fn a_title_carries_its_own_characters_and_a_note_is_escaped() {
        let change = ElementChange::new(
            "2024-03-15".to_owned(),
            "Code|1-101|".to_owned(),
            "/us/dc/council/code/1-101".to_owned(),
            Some("<script>alert(1)</script>".to_owned()),
            vec![2],
            Some("a & b".to_owned()),
            vec![],
        );

        let item = build("https://example.com", &change);
        let description = item.description().unwrap_or_default();

        // The crate escapes a title as it writes it; escaping it here too
        // would send `&amp;amp;`. CDATA is not escaped, so the description
        // escapes its own.
        assert_eq!(item.title(), Some("Updated: <script>alert(1)</script>"));
        assert!(
            description.contains("Library note: a &amp; b."),
            "{description}"
        );
    }

    #[test]
    fn pub_date_is_midnight_utc_of_the_version() {
        let item = build("https://example.com", &document(vec![0], vec![]));

        assert_eq!(item.pub_date(), Some("Thu, 28 Jan 2021 00:00:00 +0000"));
    }

    #[test]
    fn a_collection_names_its_kind_in_the_title() {
        // A reader who reads down a list of titles cannot otherwise tell a
        // folder of the archive from a document in it.
        assert_eq!(
            build("https://example.com", &collection(vec![0])).title(),
            Some("New collection: Committee By-Laws.")
        );
        assert_eq!(
            build("https://example.com", &collection(vec![2])).title(),
            Some("Updated collection: Committee By-Laws.")
        );
        assert_eq!(
            build("https://example.com", &collection(vec![3])).title(),
            Some("Removed collection: Committee By-Laws.")
        );
        assert_eq!(
            build("https://example.com", &collection(vec![1])).title(),
            Some("Collection in effect: Committee By-Laws.")
        );
    }

    #[test]
    fn a_collection_does_not_repeat_its_kind_in_the_description() {
        let added = description_of(&collection(vec![0]));
        let changed = description_of(&collection(vec![2]));

        assert_eq!(added, "<p>Added on September 03, 2024.</p>");
        // A collection that changed with no earlier version says so,
        // exactly as an element does.
        assert_eq!(
            changed,
            "<p>Updated in the version of September 03, 2024. First recorded change.</p>"
        );
    }

    #[test]
    fn a_collection_is_never_reported_as_a_document() {
        // `is_document_root` decides whether the text speaks about the
        // library or about a version, and a collection is neither.
        let change = collection(vec![0]);

        assert!(!change.is_document_root(), "{change:?}");
        assert!(
            !description_of(&change).contains("This document was added"),
            "{change:?}"
        );
    }

    #[test]
    fn a_collection_links_to_a_compare_against_its_previous_change() {
        let change = collection(vec![2]).with_previous_date(Some("2021-01-28".to_owned()));

        let description = description_of(&change);

        assert!(
            description.contains("<a href=\"https://example.com/_compare/2021-01-28/2024-09-03/us/nsn/mohican/council/bylaws\">See what changed</a> since January 28, 2021."),
            "{description}"
        );
    }

    #[test]
    fn an_unparseable_version_date_leaves_out_the_pub_date() {
        let change = ElementChange::new(
            "current".to_owned(),
            "Code|1-101|".to_owned(),
            "/us/dc/council/code/1-101".to_owned(),
            Some("Section 1-101".to_owned()),
            vec![2],
            None,
            vec![],
        );

        assert_eq!(build("https://example.com", &change).pub_date(), None);
    }
}
