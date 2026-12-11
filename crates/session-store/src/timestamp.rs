//! UTC RFC 3339 timestamp normalization and chronological ordering for native session stores.
//!
//! Native stores can record timestamps with mixed timezone offsets (for example `+08:00` and
//! `-05:00`) or varying fractional-second precision. Root ADR D3 normalizes native session
//! timestamps to UTC RFC 3339 so display and sorting stay consistent across harnesses.

use std::cmp::Ordering;

use time::format_description::well_known::Rfc3339;
use time::{OffsetDateTime, UtcOffset};

/// Normalizes an RFC 3339 timestamp string to canonical UTC (`Z`).
///
/// Unparseable strings are returned unchanged so a non-standard timestamp in one record never
/// drops data or fails a scan.
pub(crate) fn normalize_utc_rfc3339(raw: &str) -> String {
    OffsetDateTime::parse(raw, &Rfc3339)
        .ok()
        .and_then(|timestamp| timestamp.to_offset(UtcOffset::UTC).format(&Rfc3339).ok())
        .unwrap_or_else(|| raw.to_owned())
}

/// Compares two optional RFC 3339 timestamps chronologically (`None < Some(...)`).
///
/// Parsing to `OffsetDateTime` handles both mixed timezone offsets and mixed fractional-second
/// precision (`2026-01-01T00:00:00Z` vs `2026-01-01T00:00:00.001Z`, where ASCII `'.' < 'Z'`
/// would otherwise invert the order). Unparseable values fall back to string comparison.
pub fn cmp_optional_timestamp(left: Option<&str>, right: Option<&str>) -> Ordering {
    match (left, right) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Less,
        (Some(_), None) => Ordering::Greater,
        (Some(lhs), Some(rhs)) => {
            match (
                OffsetDateTime::parse(lhs, &Rfc3339),
                OffsetDateTime::parse(rhs, &Rfc3339),
            ) {
                (Ok(a), Ok(b)) => a.cmp(&b),
                _ => lhs.cmp(rhs),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{cmp_optional_timestamp, normalize_utc_rfc3339};
    use pretty_assertions::assert_eq;
    use std::cmp::Ordering;

    /// Mixed timezone offsets normalize to canonical UTC RFC 3339 (`Z`) and sort chronologically
    /// even when raw lexicographical order disagrees with wall-clock time.
    #[test]
    fn normalizes_mixed_timezone_offsets_to_utc() {
        // 2026-01-01T02:00:00+08:00 is 2025-12-31T18:00:00Z (earlier)
        // 2025-12-31T20:00:00-05:00 is 2026-01-01T01:00:00Z (later)
        let earlier = normalize_utc_rfc3339("2026-01-01T02:00:00+08:00");
        let later = normalize_utc_rfc3339("2025-12-31T20:00:00-05:00");
        assert_eq!(earlier, "2025-12-31T18:00:00Z");
        assert_eq!(later, "2026-01-01T01:00:00Z");
        assert!(earlier < later);
        assert_eq!(
            cmp_optional_timestamp(Some(&earlier), Some(&later)),
            Ordering::Less
        );

        // Fractional seconds are preserved when non-zero and normalized to UTC.
        assert_eq!(
            normalize_utc_rfc3339("2026-11-27T10:22:16.039+08:00"),
            "2026-11-27T02:22:16.039Z"
        );
        // Unparseable inputs pass through verbatim rather than disappearing.
        assert_eq!(normalize_utc_rfc3339("not-a-timestamp"), "not-a-timestamp");
    }

    /// Whole-second UTC timestamps sort before sub-second timestamps in the same second.
    #[test]
    fn orders_whole_second_before_fractional_second() {
        assert_eq!(
            cmp_optional_timestamp(
                Some("2026-01-01T00:00:00Z"),
                Some("2026-01-01T00:00:00.001Z")
            ),
            Ordering::Less
        );
    }
}
