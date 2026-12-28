use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::error::LspError;

/// Default maximum `Content-Length` frame payload size (64 MiB).
pub const DEFAULT_MAX_FRAME_BYTES: usize = 64 * 1024 * 1024;
/// Maximum allowed header block size before `\r\n\r\n`.
pub const MAX_HEADER_BYTES: usize = 16 * 1024;
const READ_SCRATCH_BYTES: usize = 8 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReadState {
    Header,
    Body { content_length: usize },
}

/// Cancellation-safe `Content-Length` frame reader shared by LSP and DAP transports.
///
/// All partially received bytes are stored inside `self.pending` outside any cancellable
/// future. Each `read()` call is cancellation-safe in Tokio and appends immediately to
/// `self.pending` before yielding again, so dropping `read_frame` inside `tokio::select!`
/// or `tokio::time::timeout` never loses or duplicates bytes.
pub struct LspFrameReader {
    pending: Vec<u8>,
    state: ReadState,
    max_frame_bytes: usize,
    max_header_bytes: usize,
}

impl Default for LspFrameReader {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_FRAME_BYTES)
    }
}

impl LspFrameReader {
    /// Creates a new reader enforcing `max_frame_bytes` before allocating/accepting bodies.
    #[must_use]
    pub fn new(max_frame_bytes: usize) -> Self {
        Self {
            pending: Vec::new(),
            state: ReadState::Header,
            max_frame_bytes,
            max_header_bytes: MAX_HEADER_BYTES,
        }
    }

    /// Returns the number of buffered bytes currently retained across attempts.
    #[must_use]
    pub fn buffered_len(&self) -> usize {
        self.pending.len()
    }

    /// Reads the next framed message payload, returning `Ok(None)` only on clean EOF at a
    /// frame boundary. Truncated headers or partial bodies at EOF return
    /// [`LspError::UnexpectedEof`].
    pub async fn read_frame(
        &mut self,
        reader: &mut (impl AsyncRead + Unpin),
    ) -> Result<Option<Vec<u8>>, LspError> {
        let mut scratch = [0u8; READ_SCRATCH_BYTES];

        loop {
            match self.state {
                ReadState::Header => {
                    if let Some(header_end) = find_header_end(&self.pending) {
                        if header_end > self.max_header_bytes {
                            return Err(LspError::InvalidHeader(format!(
                                "header exceeded {} bytes",
                                self.max_header_bytes
                            )));
                        }
                        let header_bytes = &self.pending[..header_end];
                        let content_length = parse_content_length(header_bytes)?;
                        if content_length > self.max_frame_bytes {
                            return Err(LspError::FrameTooLarge {
                                size: content_length,
                                max: self.max_frame_bytes,
                            });
                        }
                        self.pending.drain(..header_end + 4);
                        self.state = ReadState::Body { content_length };
                        continue;
                    }
                    // The separator can straddle reads even for a header exactly at the limit.
                    if self.pending.len() >= self.max_header_bytes.saturating_add(4) {
                        return Err(LspError::InvalidHeader(format!(
                            "header exceeded {} bytes without terminator",
                            self.max_header_bytes
                        )));
                    }
                }
                ReadState::Body { content_length } => {
                    if self.pending.len() >= content_length {
                        let payload = self.pending.drain(..content_length).collect();
                        self.state = ReadState::Header;
                        return Ok(Some(payload));
                    }
                }
            }

            let read = reader.read(&mut scratch).await?;
            if read == 0 {
                return if self.state == ReadState::Header && self.pending.is_empty() {
                    Ok(None)
                } else {
                    Err(LspError::UnexpectedEof)
                };
            }
            self.pending.extend_from_slice(&scratch[..read]);
        }
    }
}

/// Cancellation-safe `Content-Length` frame writer preserving write progress across retries.
#[derive(Default)]
pub struct LspFrameWriter {
    buf: Vec<u8>,
    written: usize,
    flushing: bool,
}

impl LspFrameWriter {
    /// Creates an idle frame writer.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns `true` if a frame write or flush is still in progress.
    #[must_use]
    pub fn has_pending(&self) -> bool {
        self.flushing || !self.buf.is_empty()
    }

    /// Returns the byte offset already written for the current frame.
    #[must_use]
    pub const fn bytes_written(&self) -> usize {
        self.written
    }

    /// Encodes a payload as a `Content-Length` frame into the internal buffer.
    pub fn begin_frame(&mut self, payload: &[u8]) -> Result<(), LspError> {
        if self.has_pending() {
            return Err(LspError::WriteInProgress);
        }
        let header = format!("Content-Length: {}\r\n\r\n", payload.len());
        self.buf.clear();
        self.buf.reserve(header.len() + payload.len());
        self.buf.extend_from_slice(header.as_bytes());
        self.buf.extend_from_slice(payload);
        self.written = 0;
        self.flushing = false;
        Ok(())
    }

    /// Drives the currently queued frame until every byte is written and flushed.
    ///
    /// Safe to cancel and re-invoke on the same writer without duplicating written bytes.
    pub async fn drive(&mut self, writer: &mut (impl AsyncWrite + Unpin)) -> Result<(), LspError> {
        while !self.flushing && self.written < self.buf.len() {
            let n = writer.write(&self.buf[self.written..]).await?;
            if n == 0 {
                return Err(LspError::WriteZero);
            }
            self.written += n;
        }
        if !self.buf.is_empty() || self.flushing {
            self.flushing = true;
            writer.flush().await?;
            self.buf.clear();
            self.written = 0;
            self.flushing = false;
        }
        Ok(())
    }

    /// Convenience helper encoding and writing a complete frame in one call.
    pub async fn write_frame(
        &mut self,
        writer: &mut (impl AsyncWrite + Unpin),
        payload: &[u8],
    ) -> Result<(), LspError> {
        self.begin_frame(payload)?;
        self.drive(writer).await
    }
}

/// Combined cancellation-safe `Content-Length` codec for LSP and DAP streams.
#[derive(Default)]
pub struct LspFrameCodec {
    pub reader: LspFrameReader,
    pub writer: LspFrameWriter,
}

impl LspFrameCodec {
    #[must_use]
    pub fn new(max_frame_bytes: usize) -> Self {
        Self { reader: LspFrameReader::new(max_frame_bytes), writer: LspFrameWriter::new() }
    }

    /// Reads the next framed message payload (cancellation-safe).
    pub async fn read_frame(
        &mut self,
        stream: &mut (impl AsyncRead + Unpin),
    ) -> Result<Option<Vec<u8>>, LspError> {
        self.reader.read_frame(stream).await
    }

    /// Writes a complete framed message payload (cancellation-safe via internal progress buffer).
    pub async fn write_frame(
        &mut self,
        stream: &mut (impl AsyncWrite + Unpin),
        payload: &[u8],
    ) -> Result<(), LspError> {
        self.writer.write_frame(stream, payload).await
    }
}

/// Encodes raw JSON bytes with a `Content-Length` header.
#[must_use]
pub fn encode_frame(payload: &[u8]) -> Vec<u8> {
    let header = format!("Content-Length: {}\r\n\r\n", payload.len());
    let mut out = Vec::with_capacity(header.len() + payload.len());
    out.extend_from_slice(header.as_bytes());
    out.extend_from_slice(payload);
    out
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

fn parse_content_length(header_bytes: &[u8]) -> Result<usize, LspError> {
    let header_str = std::str::from_utf8(header_bytes)
        .map_err(|e| LspError::InvalidHeader(format!("non-UTF-8 header: {e}")))?;
    let mut content_length = None;

    for line in header_str.split("\r\n") {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some((name, value)) = trimmed.split_once(':') else {
            return Err(LspError::InvalidHeader(format!("malformed header line: {trimmed}")));
        };
        if name.trim().eq_ignore_ascii_case("content-length") {
            let parsed = value.trim().parse::<usize>().map_err(|e| {
                LspError::InvalidHeader(format!("invalid Content-Length '{}': {e}", value.trim()))
            })?;
            content_length = Some(parsed);
        }
    }

    content_length.ok_or_else(|| LspError::InvalidHeader("missing Content-Length header".into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::ready;
    use tokio::io::{duplex, AsyncWriteExt};

    #[tokio::test]
    async fn header_at_limit_allows_a_split_separator() {
        let (mut tx, mut rx) = duplex(64);
        let mut reader =
            LspFrameReader { max_header_bytes: b"Content-Length: 2".len(), ..Default::default() };

        tx.write_all(b"Content-Length: 2\r\n").await.expect("header");
        tokio::select! {
            biased;
            res = reader.read_frame(&mut rx) => panic!("incomplete separator: {res:?}"),
            _ = ready(()) => {}
        }
        tx.write_all(b"\r\n{}").await.expect("separator and body");

        assert_eq!(reader.read_frame(&mut rx).await.expect("read"), Some(b"{}".to_vec()));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn resumes_partial_header_and_body_after_cancellation() {
        let (mut tx, mut rx) = duplex(64);
        let mut reader = LspFrameReader::default();

        // Phase 1: send partial header and cancel while waiting for more bytes.
        tx.write_all(b"Content-Len").await.expect("write partial header");
        tokio::select! {
            biased;
            res = reader.read_frame(&mut rx) => panic!("should not finish yet: {res:?}"),
            _ = ready(()) => {}
        }
        assert!(reader.buffered_len() > 0);

        // Phase 2: finish header + partial body and cancel again.
        let body1 = br#"{"id":1,"ok":true}"#;
        let partial_body_len = 5;
        let rest_of_frame1 = format!(
            "gth: {}\r\n\r\n{}",
            body1.len(),
            std::str::from_utf8(&body1[..partial_body_len]).expect("utf8")
        );
        tx.write_all(rest_of_frame1.as_bytes()).await.expect("write partial body");
        tokio::select! {
            biased;
            res = reader.read_frame(&mut rx) => panic!("should not finish yet: {res:?}"),
            _ = ready(()) => {}
        }
        assert_eq!(reader.buffered_len(), partial_body_len);

        // Phase 3: finish frame 1, send frame 2, and close cleanly.
        let body2 = br#"{"id":2}"#;
        tx.write_all(&body1[partial_body_len..]).await.expect("write body1 tail");
        tx.write_all(&encode_frame(body2)).await.expect("write frame2");
        tx.shutdown().await.expect("shutdown tx");

        assert_eq!(reader.read_frame(&mut rx).await.expect("frame1"), Some(body1.to_vec()));
        assert_eq!(reader.read_frame(&mut rx).await.expect("frame2"), Some(body2.to_vec()));
        assert_eq!(reader.read_frame(&mut rx).await.expect("clean eof"), None);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn reports_truncated_frame_at_eof() {
        let (mut tx, mut rx) = duplex(64);
        tx.write_all(b"Content-Length: 10\r\n\r\nabc").await.expect("write truncated");
        tx.shutdown().await.expect("shutdown");

        let mut reader = LspFrameReader::default();
        let err = reader.read_frame(&mut rx).await.expect_err("must reject truncated frame");
        assert!(matches!(err, LspError::UnexpectedEof));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn enforces_max_frame_size_before_buffering_body() {
        let (mut tx, mut rx) = duplex(64);
        tx.write_all(b"Content-Length: 1000\r\n\r\n").await.expect("write header");
        tx.shutdown().await.expect("shutdown");

        let mut reader = LspFrameReader::new(64);
        let err = reader.read_frame(&mut rx).await.expect_err("must reject oversized frame");
        assert!(matches!(err, LspError::FrameTooLarge { size: 1000, max: 64 }));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn resumes_writer_without_duplicating_bytes() {
        let (mut tx, mut rx) = duplex(16);
        let mut writer = LspFrameWriter::new();
        let payload = br#"{"hello":"cancellation-safe-world"}"#;
        writer.begin_frame(payload).expect("begin");

        // Duplex capacity is 16 bytes, so the first drive attempt fills the buffer and blocks.
        tokio::select! {
            biased;
            res = writer.drive(&mut tx) => panic!("expected backpressure block: {res:?}"),
            _ = ready(()) => {}
        }
        assert!(writer.bytes_written() > 0 && writer.bytes_written() < encode_frame(payload).len());

        let reader_task = tokio::spawn(async move {
            let mut reader = LspFrameReader::default();
            reader.read_frame(&mut rx).await
        });

        writer.drive(&mut tx).await.expect("resume write");
        tx.shutdown().await.expect("shutdown tx");
        let received = reader_task.await.expect("join").expect("read");
        assert_eq!(received, Some(payload.to_vec()));
        assert!(!writer.has_pending());
    }
}
