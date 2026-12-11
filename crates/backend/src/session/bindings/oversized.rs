//! Constant-memory streaming JSON validator for oversized non-binding history lines.
//!
//! When a physical line exceeds the 1 MiB single-line buffer cap, this module streams the buffered
//! prefix followed by the remaining tail up to `\n` through `serde_json::Deserializer::from_reader`
//! so torn/glued lines, duplicate header keys, non-JSON tails, and float `seq` values all fail
//! closed without allocating the oversized payload.

use serde::Deserialize;
use serde::de::{self, DeserializeSeed, IgnoredAny, MapAccess, Visitor};
use std::cell::Cell;
use std::fmt;
use std::io::{self, BufRead, Read};

/// Upper bound on `at` timestamp strings accepted while streaming oversized non-binding headers.
const MAX_HEADER_TIMESTAMP_BYTES: usize = 128;

/// Outcome of streaming JSON syntax and header validation across one oversized line.
pub(super) enum OversizedOutcome {
    ValidNonBinding { seq: u32, tail_bytes: u64 },
    Invalid { tail_bytes: u64 },
    FileLimitExceeded { tail_bytes: u64 },
    IoError,
}

/// Validates an oversized physical line in constant memory using `serde_json`'s streaming reader.
///
/// Requires a single well-formed JSON object ending cleanly before `\n` with a known non-binding
/// `type` proven within the buffered prefix.
pub(super) fn validate_oversized_non_binding_line<R: BufRead>(
    prefix: &[u8],
    reader: &mut R,
    remaining_file_bytes: u64,
) -> OversizedOutcome {
    let passed_prefix = Cell::new(false);
    let mut line_reader = OversizedLineReader {
        prefix,
        prefix_pos: 0,
        reader,
        remaining_file_bytes,
        bytes_read_from_reader: 0,
        passed_prefix: &passed_prefix,
        terminated: false,
        file_limit_exceeded: false,
        io_error: false,
    };

    let outcome = {
        let mut deserializer = serde_json::Deserializer::from_reader(&mut line_reader);
        OversizedHeaderSeed {
            passed_prefix: &passed_prefix,
        }
        .deserialize(&mut deserializer)
        .and_then(|seq| deserializer.end().map(|()| seq))
    };

    let tail_bytes = line_reader.bytes_read_from_reader;
    if line_reader.io_error {
        return OversizedOutcome::IoError;
    }
    if line_reader.file_limit_exceeded {
        return OversizedOutcome::FileLimitExceeded { tail_bytes };
    }
    match outcome {
        Ok(seq) if line_reader.terminated => OversizedOutcome::ValidNonBinding { seq, tail_bytes },
        _ => OversizedOutcome::Invalid { tail_bytes },
    }
}

/// Line-bounded, budget-enforcing `Read` adapter over `prefix` followed by `reader` up to `\n`.
struct OversizedLineReader<'a, R> {
    prefix: &'a [u8],
    prefix_pos: usize,
    reader: &'a mut R,
    remaining_file_bytes: u64,
    bytes_read_from_reader: u64,
    passed_prefix: &'a Cell<bool>,
    terminated: bool,
    file_limit_exceeded: bool,
    io_error: bool,
}

impl<R: BufRead> Read for OversizedLineReader<'_, R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() || self.terminated {
            return Ok(0);
        }
        if self.prefix_pos < self.prefix.len() {
            let n = (self.prefix.len() - self.prefix_pos).min(out.len());
            out[..n].copy_from_slice(&self.prefix[self.prefix_pos..self.prefix_pos + n]);
            self.prefix_pos += n;
            return Ok(n);
        }
        if self.file_limit_exceeded {
            return Err(io::Error::other("file limit exceeded"));
        }
        let available = match self.reader.fill_buf() {
            Ok(buf) => buf,
            Err(error) => {
                self.io_error = true;
                return Err(error);
            }
        };
        if available.is_empty() {
            return Ok(0);
        }
        self.passed_prefix.set(true);
        let newline_pos = available.iter().position(|&byte| byte == b'\n');
        let chunk_len = newline_pos.map_or(available.len(), |pos| pos + 1);
        let budget_left = self
            .remaining_file_bytes
            .saturating_sub(self.bytes_read_from_reader);
        if budget_left == 0 {
            self.file_limit_exceeded = true;
            return Err(io::Error::other("file limit exceeded"));
        }
        let take = chunk_len.min(out.len());
        if take as u64 > budget_left {
            let allowed = budget_left as usize;
            out[..allowed].copy_from_slice(&available[..allowed]);
            self.reader.consume(allowed);
            self.bytes_read_from_reader =
                self.bytes_read_from_reader.saturating_add(allowed as u64);
            if newline_pos.is_some_and(|pos| pos < allowed) {
                self.terminated = true;
                return Ok(allowed);
            }
            self.file_limit_exceeded = true;
            return Err(io::Error::other("file limit exceeded"));
        }
        out[..take].copy_from_slice(&available[..take]);
        self.reader.consume(take);
        self.bytes_read_from_reader = self.bytes_read_from_reader.saturating_add(take as u64);
        if newline_pos.is_some_and(|pos| pos < take) {
            self.terminated = true;
        }
        Ok(take)
    }
}

/// Top-level JSON object deserializer that validates non-binding header fields and skips values
/// in constant memory via `IgnoredAny`.
struct OversizedHeaderSeed<'a> {
    passed_prefix: &'a Cell<bool>,
}

impl<'de> DeserializeSeed<'de> for OversizedHeaderSeed<'_> {
    type Value = u32;

    fn deserialize<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: de::Deserializer<'de>,
    {
        deserializer.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for OversizedHeaderSeed<'_> {
    type Value = u32;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a non-binding history JSON object")
    }

    fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
    where
        A: MapAccess<'de>,
    {
        let mut seen_at = false;
        let mut seq: Option<u32> = None;
        let mut seen_type = false;

        while let Some(key) = map.next_key::<HeaderField>()? {
            match key {
                HeaderField::At => {
                    if seen_at {
                        return Err(de::Error::duplicate_field("at"));
                    }
                    map.next_value::<BoundedTimestamp>()?;
                    seen_at = true;
                }
                HeaderField::Seq => {
                    if seq.is_some() {
                        return Err(de::Error::duplicate_field("seq"));
                    }
                    seq = Some(map.next_value::<u32>()?);
                }
                HeaderField::Type => {
                    if seen_type {
                        return Err(de::Error::duplicate_field("type"));
                    }
                    if self.passed_prefix.get() {
                        return Err(de::Error::custom("record type not provable within prefix"));
                    }
                    map.next_value::<NonBindingType>()?;
                    seen_type = true;
                }
                HeaderField::Other => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }

        if !seen_at {
            return Err(de::Error::missing_field("at"));
        }
        if !seen_type {
            return Err(de::Error::missing_field("type"));
        }
        seq.ok_or_else(|| de::Error::missing_field("seq"))
    }
}

/// Top-level field classifier for streaming oversized non-binding lines.
enum HeaderField {
    At,
    Seq,
    Type,
    Other,
}

impl<'de> Deserialize<'de> for HeaderField {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: de::Deserializer<'de>,
    {
        struct FieldVisitor;

        impl Visitor<'_> for FieldVisitor {
            type Value = HeaderField;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a JSON object key")
            }

            fn visit_str<E>(self, value: &str) -> Result<Self::Value, E>
            where
                E: de::Error,
            {
                Ok(match value {
                    "at" => HeaderField::At,
                    "seq" => HeaderField::Seq,
                    "type" => HeaderField::Type,
                    _ => HeaderField::Other,
                })
            }
        }

        deserializer.deserialize_identifier(FieldVisitor)
    }
}

/// Validates that `at` is a bounded string without retaining it.
struct BoundedTimestamp;

impl<'de> Deserialize<'de> for BoundedTimestamp {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: de::Deserializer<'de>,
    {
        struct TimestampVisitor;

        impl Visitor<'_> for TimestampVisitor {
            type Value = BoundedTimestamp;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a bounded timestamp string")
            }

            fn visit_str<E>(self, value: &str) -> Result<Self::Value, E>
            where
                E: de::Error,
            {
                if value.len() > MAX_HEADER_TIMESTAMP_BYTES {
                    return Err(de::Error::custom("timestamp exceeds header bound"));
                }
                Ok(BoundedTimestamp)
            }
        }

        deserializer.deserialize_str(TimestampVisitor)
    }
}

/// Validates that `type` names one of the four known non-binding record variants.
struct NonBindingType;

impl<'de> Deserialize<'de> for NonBindingType {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: de::Deserializer<'de>,
    {
        struct TypeVisitor;

        impl Visitor<'_> for TypeVisitor {
            type Value = NonBindingType;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a known non-binding history record type")
            }

            fn visit_str<E>(self, value: &str) -> Result<Self::Value, E>
            where
                E: de::Error,
            {
                if matches!(
                    value,
                    "update" | "turnEnded" | "promptRetried" | "handoffDelivered"
                ) {
                    Ok(NonBindingType)
                } else {
                    Err(de::Error::custom("unsupported or binding oversized type"))
                }
            }
        }

        deserializer.deserialize_str(TypeVisitor)
    }
}
