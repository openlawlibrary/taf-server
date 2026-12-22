//! Divides the changes of a feed into pages.
//!
//! Many readers ignore the RFC 5005 `next` relation, so the first page is
//! stretched to hold the newest version where that version is larger than a
//! page, up to a cap. Every later page is one page size.
use crate::db::models::element_change::ChangeCounts;

/// A window over the changes, in their order.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct Page {
    /// The number of changes before this page.
    pub offset: usize,
    /// The number of changes in this page.
    pub limit: usize,
}

/// Divides `counts` into pages of `page_size`. The first page instead holds
/// the newest version where that version has more changes than `page_size`,
/// but no more than `first_page_cap` of them.
///
/// Never empty: with no changes the result is one empty page.
#[must_use]
pub fn pages(counts: ChangeCounts, page_size: usize, first_page_cap: usize) -> Vec<Page> {
    let size = page_size.max(1);
    let total = counts.total;
    if total == 0 {
        return vec![Page {
            offset: 0,
            limit: 0,
        }];
    }

    let first = if counts.newest_version > size {
        counts.newest_version.min(first_page_cap.max(size))
    } else {
        size
    };
    let mut offset = first.min(total);
    let mut pages = vec![Page {
        offset: 0,
        limit: offset,
    }];
    while offset < total {
        let limit = size.min(total - offset);
        pages.push(Page { offset, limit });
        offset += limit;
    }
    pages
}

#[cfg(test)]
#[expect(clippy::inline_modules, reason = "tests")]
mod tests {
    use super::{pages, ChangeCounts, Page};

    /// The counts of a run of versions, newest first.
    fn counts(changes: &[usize]) -> ChangeCounts {
        ChangeCounts {
            total: changes.iter().sum(),
            newest_version: changes.first().copied().unwrap_or(0),
        }
    }

    #[test]
    fn a_newest_version_larger_than_a_page_is_whole_on_the_first_page() {
        let pages = pages(counts(&[22, 2]), 20, 50);

        assert_eq!(
            pages,
            vec![
                Page {
                    offset: 0,
                    limit: 22
                },
                Page {
                    offset: 22,
                    limit: 2
                },
            ]
        );
    }

    #[test]
    fn a_newest_version_larger_than_the_cap_fills_the_first_page_to_the_cap() {
        let pages = pages(counts(&[60, 5]), 20, 50);

        assert_eq!(
            pages,
            vec![
                Page {
                    offset: 0,
                    limit: 50
                },
                Page {
                    offset: 50,
                    limit: 15
                },
            ]
        );
    }

    #[test]
    fn every_page_after_the_first_is_the_page_size() {
        // The 30 changes of the second version are divided, which only the
        // newest version is spared.
        let pages = pages(counts(&[50, 30, 5]), 20, 50);

        assert_eq!(
            pages,
            vec![
                Page {
                    offset: 0,
                    limit: 50
                },
                Page {
                    offset: 50,
                    limit: 20
                },
                Page {
                    offset: 70,
                    limit: 15
                },
            ]
        );
    }

    #[test]
    fn a_newest_version_that_fits_leaves_the_pages_at_the_page_size() {
        let pages = pages(counts(&[3, 4, 5, 2]), 10, 50);

        assert_eq!(
            pages,
            vec![
                Page {
                    offset: 0,
                    limit: 10
                },
                Page {
                    offset: 10,
                    limit: 4
                },
            ]
        );
    }

    #[test]
    fn changes_that_fill_no_page_are_one_page() {
        let pages = pages(counts(&[1, 1, 1]), 20, 50);

        assert_eq!(
            pages,
            vec![Page {
                offset: 0,
                limit: 3
            }]
        );
    }

    #[test]
    fn a_path_with_no_changes_has_one_empty_page() {
        let pages = pages(counts(&[]), 20, 50);

        assert_eq!(
            pages,
            vec![Page {
                offset: 0,
                limit: 0
            }]
        );
    }

    #[test]
    fn every_change_lands_on_exactly_one_page() {
        let counts = counts(&[30, 4, 5, 2, 1]);

        let pages = pages(counts, 10, 50);

        let total = counts.total;
        let mut next_offset = 0;
        for page in &pages {
            assert_eq!(page.offset, next_offset);
            next_offset += page.limit;
        }
        assert_eq!(next_offset, total);
    }

    #[test]
    fn a_page_size_of_zero_does_not_make_an_endless_list_of_pages() {
        let pages = pages(counts(&[1, 1]), 0, 50);

        assert_eq!(pages.len(), 2);
    }
}
