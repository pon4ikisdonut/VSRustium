//! Incremental UTF-8 byte decoder with BOM and malformed-sequence handling.
//!
//! Decodes arbitrary byte chunks (including splits inside 2-, 3-, or 4-byte
//! UTF-8 scalar values) without corrupting valid neighboring text. Supports
//! both strict error reporting and Unicode maximal-subpart `U+FFFD` replacement.

use crate::error::{EditorError, Result};
use std::borrow::Cow;

/// UTF-8 Byte Order Mark bytes (`U+FEFF`).
pub const UTF8_BOM: [u8; 3] = [0xEF, 0xBB, 0xBF];

/// Policy for handling a leading UTF-8 BOM (`U+FEFF`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BomPolicy {
    /// Keep a leading BOM as `'\u{FEFF}'`.
    Preserve,
    /// Strip a leading BOM if present at the very start of the stream.
    #[default]
    Strip,
}

/// Policy for handling malformed UTF-8 byte sequences.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MalformedPolicy {
    /// Replace each maximal subpart of an ill-formed subsequence with `U+FFFD`.
    #[default]
    Replace,
    /// Return [`EditorError::InvalidUtf8`] on malformed input and
    /// [`EditorError::IncompleteUtf8AtEof`] if bytes remain at EOF.
    Strict,
}

/// Summary of decoding one input chunk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodeChunkResult {
    /// Decoded UTF-8 text emitted from this chunk.
    pub text: String,
    /// Number of malformed subsequences encountered (replaced with `U+FFFD`).
    pub malformed_count: usize,
    /// True if trailing bytes form an unfinished multi-byte sequence.
    pub has_pending: bool,
    /// True if a leading UTF-8 BOM was detected at byte 0 of the stream.
    pub bom_detected: bool,
}

/// Summary of finalizing the decoder at EOF.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodeFinishResult {
    /// Any final replacement emitted for a truncated trailing sequence.
    pub text: String,
    /// True if an incomplete sequence was truncated at EOF.
    pub had_incomplete_eof: bool,
    /// Total stream bytes fed to the decoder.
    pub total_bytes_read: usize,
    /// Total malformed subsequences seen across the entire stream.
    pub total_malformed: usize,
    /// True if a leading UTF-8 BOM was present in the stream.
    pub bom_detected: bool,
}

/// Streaming, stateful UTF-8 decoder.
///
/// Implements the Unicode Standard (Table 3-7) maximal subpart algorithm so
/// malformed bytes are isolated cleanly without swallowing valid bytes that
/// follow them.
#[derive(Debug, Clone)]
pub struct IncrementalUtf8Decoder {
    pending: [u8; 4],
    pending_len: usize,
    bom_policy: BomPolicy,
    malformed_policy: MalformedPolicy,
    checked_bom: bool,
    bom_detected: bool,
    bytes_read: usize,
    total_malformed: usize,
    finished: bool,
}

impl Default for IncrementalUtf8Decoder {
    fn default() -> Self {
        Self::new(BomPolicy::Strip, MalformedPolicy::Replace)
    }
}

impl IncrementalUtf8Decoder {
    /// Creates a new incremental decoder with the given policies.
    pub fn new(bom_policy: BomPolicy, malformed_policy: MalformedPolicy) -> Self {
        Self {
            pending: [0; 4],
            pending_len: 0,
            bom_policy,
            malformed_policy,
            checked_bom: false,
            bom_detected: false,
            bytes_read: 0,
            total_malformed: 0,
            finished: false,
        }
    }

    /// Creates a strict decoder that fails on malformed bytes or EOF truncation.
    pub fn strict(bom_policy: BomPolicy) -> Self {
        Self::new(bom_policy, MalformedPolicy::Strict)
    }

    /// Creates a lossy decoder that replaces ill-formed subsequences with `U+FFFD`.
    pub fn lossy(bom_policy: BomPolicy) -> Self {
        Self::new(bom_policy, MalformedPolicy::Replace)
    }

    /// Returns whether a leading UTF-8 BOM was seen so far.
    pub fn bom_detected(&self) -> bool {
        self.bom_detected
    }

    /// Returns the number of buffered bytes awaiting continuation bytes.
    pub fn pending_len(&self) -> usize {
        self.pending_len
    }

    /// Resets the decoder to its initial state for a new stream.
    pub fn reset(&mut self) {
        self.pending = [0; 4];
        self.pending_len = 0;
        self.checked_bom = false;
        self.bom_detected = false;
        self.bytes_read = 0;
        self.total_malformed = 0;
        self.finished = false;
    }

    /// Feeds a chunk of raw bytes into the decoder.
    ///
    /// Valid multi-byte sequences split across chunk boundaries are buffered
    /// internally and emitted as soon as their remaining bytes arrive.
    pub fn decode_chunk(&mut self, input: &[u8]) -> Result<DecodeChunkResult> {
        let mut out = String::with_capacity(input.len() + self.pending_len);
        let mut malformed_in_chunk = 0usize;
        let base_stream_offset = self.bytes_read.saturating_sub(self.pending_len);

        // Combine any buffered trailing bytes with the start of `input` so we
        // can validate the boundary cleanly without losing state on errors.
        let mut combined_buf = Vec::with_capacity(self.pending_len + input.len());
        combined_buf.extend_from_slice(&self.pending[..self.pending_len]);
        combined_buf.extend_from_slice(input);

        self.bytes_read += input.len();
        self.pending_len = 0;

        let mut pos = 0usize;

        // Handle BOM detection/stripping once enough bytes arrive.
        if !self.checked_bom {
            if combined_buf.is_empty() {
                return Ok(DecodeChunkResult {
                    text: out,
                    malformed_count: 0,
                    has_pending: false,
                    bom_detected: false,
                });
            }
            if starts_with_partial_bom(&combined_buf) && combined_buf.len() < UTF8_BOM.len() {
                self.pending[..combined_buf.len()].copy_from_slice(&combined_buf);
                self.pending_len = combined_buf.len();
                return Ok(DecodeChunkResult {
                    text: out,
                    malformed_count: 0,
                    has_pending: true,
                    bom_detected: false,
                });
            }
            self.checked_bom = true;
            if combined_buf.starts_with(&UTF8_BOM) {
                self.bom_detected = true;
                if self.bom_policy == BomPolicy::Strip {
                    pos = UTF8_BOM.len();
                }
            }
        }

        while pos < combined_buf.len() {
            let slice = &combined_buf[pos..];
            match std::str::from_utf8(slice) {
                Ok(valid) => {
                    out.push_str(valid);
                    pos = combined_buf.len();
                }
                Err(err) => {
                    let valid_up_to = err.valid_up_to();
                    if valid_up_to > 0 {
                        if let Ok(valid) = std::str::from_utf8(&slice[..valid_up_to]) {
                            out.push_str(valid);
                        }
                        pos += valid_up_to;
                    }
                    let remaining = &combined_buf[pos..];
                    match err.error_len() {
                        None => {
                            // Incomplete valid prefix at the end of the chunk.
                            // Buffer it for the next chunk (or EOF).
                            let len = remaining.len().min(self.pending.len());
                            self.pending[..len].copy_from_slice(&remaining[..len]);
                            self.pending_len = len;
                            pos = combined_buf.len();
                        }
                        Some(invalid_len) => {
                            let stream_offset = base_stream_offset + pos;
                            match self.malformed_policy {
                                MalformedPolicy::Strict => {
                                    // Restore unconsumed state? Callers on strict failure
                                    // abort the stream; mark finished to make intent clear.
                                    self.finished = true;
                                    return Err(EditorError::InvalidUtf8 {
                                        offset: stream_offset,
                                        message: format!(
                                            "malformed byte sequence of length {invalid_len}"
                                        ),
                                    });
                                }
                                MalformedPolicy::Replace => {
                                    out.push(char::REPLACEMENT_CHARACTER);
                                    malformed_in_chunk += 1;
                                    self.total_malformed += 1;
                                    pos += invalid_len;
                                }
                            }
                        }
                    }
                }
            }
        }

        Ok(DecodeChunkResult {
            text: out,
            malformed_count: malformed_in_chunk,
            has_pending: self.pending_len > 0,
            bom_detected: self.bom_detected,
        })
    }

    /// Finishes decoding at the logical EOF boundary.
    ///
    /// If an incomplete multi-byte UTF-8 sequence remained buffered:
    /// - Under [`MalformedPolicy::Strict`], returns [`EditorError::IncompleteUtf8AtEof`].
    /// - Under [`MalformedPolicy::Replace`], emits `U+FFFD` and reports `had_incomplete_eof = true`.
    pub fn finish(&mut self) -> Result<DecodeFinishResult> {
        self.finished = true;
        let mut out = String::new();
        let mut had_incomplete_eof = false;

        if self.pending_len > 0 {
            let pending_slice = &self.pending[..self.pending_len];
            let pending_len = self.pending_len;
            let offset = self.bytes_read.saturating_sub(pending_len);

            // If BOM stripping was pending on a 1- or 2-byte file `[0xEF]` or `[0xEF, 0xBB]`,
            // those bytes are simply an incomplete UTF-8 sequence at EOF.
            self.pending_len = 0;
            had_incomplete_eof = true;

            match self.malformed_policy {
                MalformedPolicy::Strict => {
                    return Err(EditorError::IncompleteUtf8AtEof {
                        offset,
                        pending_bytes: pending_len,
                    });
                }
                MalformedPolicy::Replace => {
                    // Check maximal subpart count (e.g. partial valid prefix yields 1 U+FFFD).
                    let mut idx = 0;
                    while idx < pending_slice.len() {
                        let step = match std::str::from_utf8(&pending_slice[idx..]) {
                            Ok(s) => {
                                out.push_str(s);
                                break;
                            }
                            Err(e) => {
                                if e.valid_up_to() > 0 {
                                    e.valid_up_to()
                                } else {
                                    e.error_len().unwrap_or(pending_slice.len() - idx)
                                }
                            }
                        };
                        out.push(char::REPLACEMENT_CHARACTER);
                        self.total_malformed += 1;
                        idx += step.max(1);
                    }
                }
            }
        }

        Ok(DecodeFinishResult {
            text: out,
            had_incomplete_eof,
            total_bytes_read: self.bytes_read,
            total_malformed: self.total_malformed,
            bom_detected: self.bom_detected,
        })
    }
}

fn starts_with_partial_bom(bytes: &[u8]) -> bool {
    let check_len = bytes.len().min(UTF8_BOM.len());
    bytes[..check_len] == UTF8_BOM[..check_len]
}

/// Returns `true` if `bytes` begins with the 3-byte UTF-8 BOM.
pub fn has_utf8_bom(bytes: &[u8]) -> bool {
    bytes.starts_with(&UTF8_BOM)
}

/// Decodes a complete byte slice strictly as UTF-8 with the given BOM policy.
pub fn decode_utf8_strict(bytes: &[u8], bom_policy: BomPolicy) -> Result<(String, bool)> {
    let mut decoder = IncrementalUtf8Decoder::strict(bom_policy);
    let mut chunk = decoder.decode_chunk(bytes)?;
    let finish = decoder.finish()?;
    chunk.text.push_str(&finish.text);
    Ok((chunk.text, finish.bom_detected))
}

/// Decodes a complete byte slice lossily as UTF-8, returning text, BOM flag, and malformed count.
pub fn decode_utf8_lossy(bytes: &[u8], bom_policy: BomPolicy) -> (String, bool, usize) {
    let (text, bom, malformed) = decode_utf8_text(bytes, bom_policy);
    (text.into_owned(), bom, malformed)
}

/// Complete, valid input can be fed straight into the rope. Keep the
/// incremental decoder's maximal-subpart recovery for malformed files.
pub(crate) fn decode_utf8_text(bytes: &[u8], bom_policy: BomPolicy) -> (Cow<'_, str>, bool, usize) {
    if let Ok(text) = std::str::from_utf8(bytes) {
        let bom = has_utf8_bom(bytes);
        let text =
            if bom && bom_policy == BomPolicy::Strip { &text[UTF8_BOM.len()..] } else { text };
        return (Cow::Borrowed(text), bom, 0);
    }
    let mut decoder = IncrementalUtf8Decoder::lossy(bom_policy);
    let mut out = String::new();
    let mut bom = false;
    let mut malformed = 0;

    if let Ok(chunk) = decoder.decode_chunk(bytes) {
        out = chunk.text;
        bom = chunk.bom_detected;
        malformed = chunk.malformed_count;
    }
    if let Ok(finish) = decoder.finish() {
        out.push_str(&finish.text);
        bom |= finish.bom_detected;
        malformed = finish.total_malformed;
    }
    (Cow::Owned(out), bom, malformed)
}
