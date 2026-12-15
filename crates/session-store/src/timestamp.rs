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
/// drops data or fails a scan. So is a timestamp whose UTC conversion leaves the supported year
/// range: `9999-12-31T23:59:59-01:00` is a valid RFC 3339 instant one hour into year 10000, and
/// converting it with `to_offset` panics, which would fail every harness list and transcript at
/// once.
pub(crate) fn normalize_utc_rfc3339(raw: &str) -> String {
    OffsetDateTime::parse(raw, &Rfc3339)
        .ok()
        .and_then(|timestamp| timestamp.checked_to_offset(UtcOffset::UTC))
        .and_then(|utc| utc.format(&Rfc3339).ok())
        .unwrap_or_else(|| raw.to_owned())
}

/// Rank of a missing or unparsable timestamp: unknown time always sorts before every instant.
const UNKNOWN_TIME: u8 = 0;

/// Rank of a timestamp that parses as RFC 3339.
const KNOWN_TIME: u8 = 1;

/// Compares two optional RFC 3339 timestamps chronologically.
///
/// The order is total, so `sort_by` can never panic on it: values are ranked by class — a missing
/// or unparsable timestamp is unknown time and always sorts before every parsable instant — and
/// ties inside a class are broken by the raw string. Comparing raw strings across classes is what
/// made the order cyclic before (`…00Z` < `…00.001Z` by time, `…00.001Z` < `…00.5` and
/// `…00.5` < `…00Z` by string), which panics inside `sort_by` and fails every harness at once.
///
/// Parsing to `OffsetDateTime` handles both mixed timezone offsets and mixed fractional-second
/// precision (`2026-01-01T00:00:00Z` vs `2026-01-01T00:00:00.001Z`, where ASCII `'.' < 'Z'`
/// would otherwise invert the order).
pub fn cmp_optional_timestamp(left: Option<&str>, right: Option<&str>) -> Ordering {
    /// Classifies one value into a comparable key: class first, then the parsed instant (only
    /// meaningful for known time), then the raw string so equal keys never compare as unordered.
    fn key(value: Option<&str>) -> (u8, Option<OffsetDateTime>, &str) {
        match value {
            None => (UNKNOWN_TIME, None, ""),
            Some(raw) => match OffsetDateTime::parse(raw, &Rfc3339) {
                Ok(parsed) => (KNOWN_TIME, Some(parsed), raw),
                Err(_) => (UNKNOWN_TIME, None, raw),
            },
        }
    }
    key(left).cmp(&key(right))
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

    /// A timestamp whose UTC conversion leaves the supported range falls back to the raw string
    /// instead of panicking, and still orders as a known instant (so the fallback never turns
    /// into unknown time or re-introduces a cyclic comparator).
    #[test]
    fn out_of_range_utc_conversion_falls_back_to_the_raw_string() {
        use time::OffsetDateTime;
        use time::format_description::well_known::Rfc3339;

        // Valid RFC 3339 instants that parse, while their UTC conversion leaves the supported
        // year range (year 10000) and `to_offset(UtcOffset::UTC)` panics on them.
        let latest = "9999-12-31T23:59:59-01:00";
        let widest = "9999-12-31T23:59:59-23:59";
        for raw in [latest, widest] {
            let parsed = OffsetDateTime::parse(raw, &Rfc3339).expect("must parse as RFC 3339");
            assert!(
                parsed.checked_to_offset(super::UtcOffset::UTC).is_none(),
                "{raw} must leave the supported UTC range"
            );
            assert_eq!(normalize_utc_rfc3339(raw), raw);
        }

        // The fallback stays parsable, so ordering keeps treating it as known time.
        assert_eq!(
            cmp_optional_timestamp(Some(latest), Some("2026-01-01T00:00:00Z")),
            Ordering::Greater
        );
        assert_eq!(
            cmp_optional_timestamp(Some(widest), Some(latest)),
            Ordering::Greater
        );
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

    /// Unparsable and missing timestamps form one fixed class that sorts before every parsable
    /// instant, so a mixed list keeps unknown-time rows on one side instead of interleaving them.
    #[test]
    fn unparsable_and_missing_timestamps_sort_before_every_instant() {
        let known = Some("2026-01-01T00:00:00Z");
        let unparsable = Some("not-a-timestamp");
        assert_eq!(cmp_optional_timestamp(None, known), Ordering::Less);
        assert_eq!(cmp_optional_timestamp(unparsable, known), Ordering::Less);
        assert_eq!(cmp_optional_timestamp(None, unparsable), Ordering::Less);
        assert_eq!(
            cmp_optional_timestamp(unparsable, unparsable),
            Ordering::Equal
        );
        // Inside the unknown class the raw string still breaks ties deterministically.
        assert_eq!(
            cmp_optional_timestamp(Some("a-raw"), Some("b-raw")),
            Ordering::Less
        );
    }

    /// Parsable and unparsable values mixed in one list keep a total order: the comparator is
    /// antisymmetric and transitive, and every permutation sorts to the same sequence without
    /// panicking inside `sort_by` (a cyclic comparator aborts the whole harness list).
    #[test]
    fn mixed_parsable_and_unparsable_values_form_a_total_order() {
        use time::OffsetDateTime;
        use time::format_description::well_known::Rfc3339;

        // The triple that used to form a cycle: two instants plus an unparsable string that
        // sorts between them lexicographically.
        let values: [Option<&str>; 6] = [
            None,
            Some("2026-01-01T00:00:00Z"),
            Some("2026-01-01T00:00:00.001Z"),
            Some("2026-01-01T00:00:00.5"),
            Some("not-a-timestamp"),
            Some("2026-01-01T08:00:00+08:00"),
        ];
        // Guard: these fixtures must stay unparsable or the test silently loses its teeth.
        for raw in ["2026-01-01T00:00:00.5", "not-a-timestamp"] {
            assert!(
                OffsetDateTime::parse(raw, &Rfc3339).is_err(),
                "{raw} must be unparsable"
            );
        }

        for left in values {
            for right in values {
                assert_eq!(
                    cmp_optional_timestamp(left, right),
                    cmp_optional_timestamp(right, left).reverse(),
                    "antisymmetry for {left:?} vs {right:?}"
                );
                for third in values {
                    if cmp_optional_timestamp(left, right) != Ordering::Greater
                        && cmp_optional_timestamp(right, third) != Ordering::Greater
                    {
                        assert_ne!(
                            cmp_optional_timestamp(left, third),
                            Ordering::Greater,
                            "transitivity for {left:?} <= {right:?} <= {third:?}"
                        );
                    }
                }
            }
        }

        let expected = vec![
            None,
            Some("2026-01-01T00:00:00.5"),
            Some("not-a-timestamp"),
            Some("2026-01-01T00:00:00Z"),
            Some("2026-01-01T08:00:00+08:00"),
            Some("2026-01-01T00:00:00.001Z"),
        ];
        // Every permutation of the same values must sort to the same sequence.
        let mut indices: Vec<usize> = (0..values.len()).collect();
        let mut permutations = 0usize;
        loop {
            let mut shuffled: Vec<Option<&str>> =
                indices.iter().map(|index| values[*index]).collect();
            shuffled.sort_by(|left, right| cmp_optional_timestamp(*left, *right));
            assert_eq!(shuffled, expected, "permutation {indices:?}");
            permutations += 1;
            // Next lexicographic permutation of `indices`.
            let mut position = indices.len().checked_sub(2);
            while let Some(index) = position {
                if indices[index] < indices[index + 1] {
                    break;
                }
                position = index.checked_sub(1);
            }
            let Some(index) = position else { break };
            let swap_with = (index + 1..indices.len())
                .rev()
                .find(|candidate| indices[*candidate] > indices[index])
                .expect("next permutation");
            indices.swap(index, swap_with);
            indices[index + 1..].sort_unstable();
        }
        assert_eq!(permutations, 720, "all 6! permutations must be exercised");
    }
}
