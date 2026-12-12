//! Constant-memory, linear-time streaming JSON validator for oversized non-binding history lines.
//!
//! When a physical line exceeds the 1 MiB single-line buffer cap, this module streams the buffered
//! prefix followed by the remaining tail up to `\n` through `serde_json::Deserializer::from_reader`
//! so torn/glued lines, duplicate header keys, non-JSON tails, and float `seq` values all fail
//! closed without allocating the oversized payload.
//!
//! The reader itself enforces the resource bounds serde_json cannot: every byte it hands out is
//! checked for valid UTF-8, the first non-whitespace byte must open an object, nesting depth and
//! top-level string/number tokens are capped, and the peak parser-side allocation estimate is
//! reported back so callers can observe it. Newline searches never look past the bytes one `read`
//! call can return, keeping tail validation linear in the line length even though serde_json's
//! reader requests one byte at a time.

use serde::Deserialize;
use serde::de::{self, DeserializeSeed, IgnoredAny, MapAccess, Visitor};
use std::cell::Cell;
use std::fmt;
use std::io::{self, BufRead, Read};

/// Upper bound on `at` timestamp strings accepted while streaming oversized non-binding headers.
const MAX_HEADER_TIMESTAMP_BYTES: usize = 128;
/// Maximum JSON nesting depth accepted in an oversized line; matches serde_json's default
/// recursion limit so the guard trips no later than the parser's own stack bound.
pub(crate) const MAX_NESTING_DEPTH: usize = 128;
/// Maximum length of one top-level string (object key or direct value) in an oversized line.
/// serde_json buffers whole strings for keys, `at`, and `type` before the visitor sees them, so
/// the cap must live in the reader, ahead of the parser's allocation.
pub(crate) const MAX_TOP_LEVEL_STRING_BYTES: usize = 64 * 1024;
/// Maximum length of one number token in an oversized line; serde_json accumulates long numeric
/// literals into its scratch buffer, so digits are bounded in the reader as well.
pub(crate) const MAX_NUMBER_TOKEN_BYTES: usize = 1024;

/// Outcome of streaming JSON syntax and header validation across one oversized line.
pub(super) enum OversizedOutcome {
    ValidNonBinding { seq: u32, tail_bytes: u64 },
    Invalid { tail_bytes: u64 },
    FileLimitExceeded { tail_bytes: u64 },
    IoError,
}

/// Validation outcome plus observable resource usage of one oversized-line validation.
pub(super) struct OversizedValidation {
    pub outcome: OversizedOutcome,
    /// Upper bound on parser-side allocation, derived from the reader-enforced caps rather than
    /// measured: the longest top-level string or number token seen (serde_json's scratch holds one
    /// token at a time) plus the deepest nesting level (about one byte of parser state per level).
    /// Bounded by the reader's caps regardless of line length.
    pub peak_bytes: usize,
    /// Total bytes examined by newline searches while streaming the tail. Stays O(tail length);
    /// a regression to whole-buffer searches per one-byte read would multiply this by the buffer
    /// size, which the throughput regression test asserts against.
    pub newline_search_bytes: u64,
}

/// Validates an oversized physical line in constant memory using `serde_json`'s streaming reader.
///
/// Requires a single well-formed JSON object ending cleanly before `\n` with a known non-binding
/// `type` proven within the buffered prefix, valid UTF-8 throughout, and nesting/token sizes within
/// the reader-enforced caps.
pub(super) fn validate_oversized_non_binding_line<R: BufRead>(
    prefix: &[u8],
    reader: &mut R,
    remaining_file_bytes: u64,
) -> OversizedValidation {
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
        guard: LineStructureGuard::default(),
        newline_search_bytes: 0,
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
    let outcome = if line_reader.io_error {
        OversizedOutcome::IoError
    } else if line_reader.file_limit_exceeded {
        OversizedOutcome::FileLimitExceeded { tail_bytes }
    } else {
        match outcome {
            Ok(seq) if line_reader.terminated => {
                OversizedOutcome::ValidNonBinding { seq, tail_bytes }
            }
            _ => OversizedOutcome::Invalid { tail_bytes },
        }
    };
    OversizedValidation {
        outcome,
        peak_bytes: line_reader.guard.peak_bytes(),
        newline_search_bytes: line_reader.newline_search_bytes,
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
    guard: LineStructureGuard,
    newline_search_bytes: u64,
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
            if !self.guard.observe(&out[..n]) {
                return Err(structure_error());
            }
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
        // Only search as far as this call can return: serde_json reads one byte at a time, and
        // scanning the whole buffered chunk per byte made tail validation quadratic. The searched
        // slice is bound once so the observable counter cannot drift from the work actually done.
        let searched = &available[..available.len().min(out.len())];
        self.newline_search_bytes = self
            .newline_search_bytes
            .saturating_add(searched.len() as u64);
        let newline_pos = searched.iter().position(|&byte| byte == b'\n');
        let chunk_len = newline_pos.map_or(searched.len(), |pos| pos + 1);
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
            if !self.guard.observe(&out[..allowed]) {
                return Err(structure_error());
            }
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
        if !self.guard.observe(&out[..take]) {
            return Err(structure_error());
        }
        if newline_pos.is_some_and(|pos| pos < take) {
            self.terminated = true;
        }
        Ok(take)
    }
}

/// Error returned when a byte stream violates the reader-enforced structure caps; surfaces to the
/// caller as `OversizedOutcome::Invalid` (never `IoError`, which is reserved for the source reader).
fn structure_error() -> io::Error {
    io::Error::other("oversized line structure limit exceeded")
}

/// Per-byte structural guard over everything the reader hands to serde_json.
///
/// Validates UTF-8 incrementally (serde_json skips this for ignored strings), requires the first
/// non-whitespace byte to be `{` (rejecting positional arrays), and caps nesting depth plus
/// top-level string and number tokens before the parser can allocate for them.
#[derive(Default)]
struct LineStructureGuard {
    utf8: Utf8State,
    seen_non_whitespace: bool,
    depth: usize,
    in_string: bool,
    escaped: bool,
    string_len: usize,
    number_len: usize,
    max_depth: usize,
    max_token_len: usize,
}

impl LineStructureGuard {
    /// Feeds every byte about to be returned to the parser; false means the line must fail closed.
    fn observe(&mut self, bytes: &[u8]) -> bool {
        for &byte in bytes {
            if !self.utf8.push(byte) {
                return false;
            }
            if !self.seen_non_whitespace {
                if matches!(byte, b' ' | b'\t' | b'\r' | b'\n') {
                    continue;
                }
                if byte != b'{' {
                    return false;
                }
                self.seen_non_whitespace = true;
            }
            if self.in_string {
                // Only string content counts: the unescaped closing quote terminates the token and
                // is not buffered by serde_json, while an escaped quote is content.
                if self.depth == 1 && (byte != b'"' || self.escaped) {
                    self.string_len += 1;
                    if self.string_len > MAX_TOP_LEVEL_STRING_BYTES {
                        return false;
                    }
                    self.max_token_len = self.max_token_len.max(self.string_len);
                }
                if self.escaped {
                    self.escaped = false;
                } else if byte == b'\\' {
                    self.escaped = true;
                } else if byte == b'"' {
                    self.in_string = false;
                }
                continue;
            }
            match byte {
                b'"' => {
                    self.in_string = true;
                    self.escaped = false;
                    self.string_len = 0;
                    self.number_len = 0;
                }
                b'{' | b'[' => {
                    self.depth += 1;
                    if self.depth > MAX_NESTING_DEPTH {
                        return false;
                    }
                    self.max_depth = self.max_depth.max(self.depth);
                    self.number_len = 0;
                }
                b'}' | b']' => {
                    self.depth = self.depth.saturating_sub(1);
                    self.number_len = 0;
                }
                b'0'..=b'9' | b'-' | b'+' | b'.' | b'e' | b'E' => {
                    self.number_len += 1;
                    if self.number_len > MAX_NUMBER_TOKEN_BYTES {
                        return false;
                    }
                    self.max_token_len = self.max_token_len.max(self.number_len);
                }
                _ => {
                    self.number_len = 0;
                }
            }
        }
        true
    }

    /// Upper bound on parser-side allocation, derived from the reader's caps: one buffered token
    /// plus the nesting stack.
    fn peak_bytes(&self) -> usize {
        self.max_token_len + self.max_depth
    }
}

/// Incremental UTF-8 validator (RFC 3629): tracks the continuation bytes still expected and the
/// allowed range of the next one, rejecting overlong forms, surrogates, and > U+10FFFF.
#[derive(Default)]
struct Utf8State {
    remaining: u8,
    lower: u8,
    upper: u8,
}

impl Utf8State {
    fn push(&mut self, byte: u8) -> bool {
        if self.remaining == 0 {
            match byte {
                0x00..=0x7F => true,
                0xC2..=0xDF => {
                    self.remaining = 1;
                    self.lower = 0x80;
                    self.upper = 0xBF;
                    true
                }
                0xE0..=0xEF => {
                    self.remaining = 2;
                    self.lower = if byte == 0xE0 { 0xA0 } else { 0x80 };
                    self.upper = if byte == 0xED { 0x9F } else { 0xBF };
                    true
                }
                0xF0..=0xF4 => {
                    self.remaining = 3;
                    self.lower = if byte == 0xF0 { 0x90 } else { 0x80 };
                    self.upper = if byte == 0xF4 { 0x8F } else { 0xBF };
                    true
                }
                _ => false,
            }
        } else if byte < self.lower || byte > self.upper {
            false
        } else {
            self.remaining -= 1;
            self.lower = 0x80;
            self.upper = 0xBF;
            true
        }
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
