//! Utility enum representation for the status of a document or library.

/// Enum representation for the status of a document or library.
pub enum Status {
    /// 0 - Element added.
    ElementAdded,
    /// 1 - Element effective.
    ElementEffective,
    /// 2 - Element changed.
    ElementChanged,
    /// 3 - Element removed.
    ElementRemoved,
}

impl Status {
    /// Convert a string to a `Status` enum.
    /// # Errors
    /// Returns an error if the string is not a valid status value.
    pub fn from_string(status: &str) -> anyhow::Result<Self> {
        match status {
            "Element added" => Ok(Self::ElementAdded),
            "Element changed" => Ok(Self::ElementChanged),
            "Element removed" => Ok(Self::ElementRemoved),
            "Element effective" => Ok(Self::ElementEffective),
            _ => Err(anyhow::anyhow!("Invalid status value")),
        }
    }

    /// Convert a `Status` enum to an integer.
    #[must_use]
    pub const fn to_int(&self) -> i64 {
        match *self {
            Self::ElementAdded => 0,
            Self::ElementEffective => 1,
            Self::ElementChanged => 2,
            Self::ElementRemoved => 3,
        }
    }

    /// Reads a status that [`Status::to_int`] stored as an integer.
    ///
    /// `None` for an integer no status uses, which only a later ingest can
    /// write, so the caller decides rather than being given a wrong status.
    #[must_use]
    pub const fn from_int(status: i64) -> Option<Self> {
        match status {
            0 => Some(Self::ElementAdded),
            1 => Some(Self::ElementEffective),
            2 => Some(Self::ElementChanged),
            3 => Some(Self::ElementRemoved),
            _ => None,
        }
    }

    /// Lowercase token for JSON responses.
    #[must_use]
    pub const fn as_api_str(&self) -> &'static str {
        match *self {
            Self::ElementAdded => "added",
            Self::ElementEffective => "effective",
            Self::ElementChanged => "changed",
            Self::ElementRemoved => "removed",
        }
    }
}

#[cfg(test)]
#[expect(clippy::inline_modules, reason = "tests")]
mod tests {
    use super::Status;

    #[test]
    fn from_int_round_trips_every_status() {
        for status in [
            Status::ElementAdded,
            Status::ElementEffective,
            Status::ElementChanged,
            Status::ElementRemoved,
        ] {
            let stored = status.to_int();
            let read_back = Status::from_int(stored).map(|found| found.to_int());
            assert_eq!(read_back, Some(stored));
        }
    }

    #[test]
    fn from_int_of_an_unknown_status_is_none() {
        assert!(Status::from_int(4).is_none());
        assert!(Status::from_int(-1).is_none());
    }

    #[test]
    fn from_string_agrees_with_to_int() {
        let actual: Vec<i64> = [
            "Element added",
            "Element effective",
            "Element changed",
            "Element removed",
        ]
        .into_iter()
        .filter_map(|name| Status::from_string(name).ok())
        .map(|status| status.to_int())
        .collect();

        assert_eq!(actual, vec![0, 1, 2, 3]);
    }
}
