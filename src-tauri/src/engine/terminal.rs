//! Terminal line-buffer semantics and UTF-8 chunk streaming shared across
//! engine subprocesses (`catalog`, `installer`, `serve`, `daemon`, `nibux`).
//!
//! Mirrors `src/lib/utils/terminal-output.ts`:
//! - `\r\n` commits the current line and starts a new one.
//! - Bare `\r` (not followed by `\n`) returns to column 0 of the active line so
//!   subsequent non-empty text replaces it in place (e.g. `tqdm` progress bars).
//! - A trailing bare `\r` keeps the current visible line until overwritten by
//!   subsequent text or committed by `\n`.

use std::io::Read;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct TerminalLogBuffer {
    lines: Vec<String>,
    line_open: bool,
    replace_on_next_write: bool,
}

impl TerminalLogBuffer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push_chunk(&mut self, chunk: &str) {
        if chunk.is_empty() {
            return;
        }

        let bytes = chunk.as_bytes();
        let mut start = 0usize;

        for (i, &b) in bytes.iter().enumerate() {
            if b != b'\r' && b != b'\n' {
                continue;
            }
            if i > start {
                self.write_segment(&chunk[start..i]);
            }
            if b == b'\r' {
                self.replace_on_next_write = true;
            } else {
                if !self.line_open {
                    self.lines.push(String::new());
                }
                self.line_open = false;
                self.replace_on_next_write = false;
            }
            start = i + 1;
        }

        if start < chunk.len() {
            self.write_segment(&chunk[start..]);
        }
    }

    fn write_segment(&mut self, segment: &str) {
        if self.line_open {
            if let Some(last) = self.lines.last_mut() {
                if self.replace_on_next_write {
                    last.clear();
                    last.push_str(segment);
                } else {
                    last.push_str(segment);
                }
            } else {
                self.lines.push(segment.to_owned());
            }
        } else {
            self.lines.push(segment.to_owned());
            self.line_open = true;
        }
        self.replace_on_next_write = false;
    }

    pub fn lines(&self) -> &[String] {
        &self.lines
    }

    pub fn into_text(self) -> String {
        self.lines.join("\n")
    }
}

/// Normalize a captured engine output string using terminal `\r` semantics.
pub fn normalize_terminal_output(raw: &str) -> String {
    let mut buf = TerminalLogBuffer::new();
    buf.push_chunk(raw);
    buf.into_text()
}

/// Stream UTF-8 chunks from a subprocess pipe as soon as bytes arrive, without
/// buffering until `\n` (so `\r`-based progress bars update live) and without
/// splitting multi-byte UTF-8 sequences (such as `█▌`) across read boundaries.
pub fn stream_terminal_chunks<R: Read>(mut reader: R, mut on_chunk: impl FnMut(String)) {
    let mut buf = [0u8; 4096];
    let mut pending: Vec<u8> = Vec::new();

    loop {
        match reader.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                pending.extend_from_slice(&buf[..n]);
                emit_valid_utf8_prefix(&mut pending, &mut on_chunk);
            }
        }
    }

    if !pending.is_empty() {
        on_chunk(String::from_utf8_lossy(&pending).into_owned());
    }
}

fn emit_valid_utf8_prefix(pending: &mut Vec<u8>, on_chunk: &mut impl FnMut(String)) {
    let mut out = String::new();
    let mut cursor = 0usize;

    while cursor < pending.len() {
        match std::str::from_utf8(&pending[cursor..]) {
            Ok(valid) => {
                out.push_str(valid);
                cursor = pending.len();
                break;
            }
            Err(err) => {
                let valid_len = err.valid_up_to();
                if valid_len > 0 {
                    // Safety: `from_utf8` verified this prefix is valid UTF-8.
                    let valid = std::str::from_utf8(&pending[cursor..cursor + valid_len])
                        .expect("valid utf8 prefix");
                    out.push_str(valid);
                    cursor += valid_len;
                }
                match err.error_len() {
                    Some(invalid_len) => {
                        out.push('\u{FFFD}');
                        cursor += invalid_len;
                    }
                    None => {
                        // Incomplete multi-byte UTF-8 sequence at end of buffer;
                        // wait for the next read.
                        break;
                    }
                }
            }
        }
    }

    if cursor > 0 {
        pending.drain(..cursor);
    }
    if !out.is_empty() {
        on_chunk(out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io;

    #[test]
    fn collapses_multiple_bare_cr_progress_updates_to_latest_segment() {
        let raw = "0%|          | 0.00/14.8G [00:00<?, ?B/s]\r\
                   15%|█▌        | 2.22/14.8G [00:05<00:28, 440MB/s]\r\
                   100%|██████████| 14.8G/14.8G [00:33<00:00, 448MB/s]";
        assert_eq!(
            normalize_terminal_output(raw),
            "100%|██████████| 14.8G/14.8G [00:33<00:00, 448MB/s]"
        );
    }

    #[test]
    fn preserves_crlf_newlines_while_collapsing_bare_cr() {
        let raw = "Downloading...\r\n\
                   0%| | 0/14G\r50%|█████| 7/14G\r100%|██████████| 14/14G\r\n\
                   Done.\r\n";
        assert_eq!(
            normalize_terminal_output(raw),
            "Downloading...\n100%|██████████| 14/14G\nDone."
        );
    }

    #[test]
    fn streams_trailing_and_leading_cr_across_chunk_boundaries() {
        let mut buf = TerminalLogBuffer::new();
        buf.push_chunk("0%| | 0.00/14.8G\r");
        assert_eq!(buf.lines(), &["0%| | 0.00/14.8G"]);

        buf.push_chunk("50%|█████ | 7.4G/14.8G\r");
        assert_eq!(buf.lines(), &["50%|█████ | 7.4G/14.8G"]);

        buf.push_chunk("100%|██████████| 14.8G/14.8G\nDone.\n");
        assert_eq!(buf.lines(), &["100%|██████████| 14.8G/14.8G", "Done."]);

        let mut tqdm = TerminalLogBuffer::new();
        tqdm.push_chunk("Fetching...\n");
        tqdm.push_chunk("\r  0%|          | 0/10");
        tqdm.push_chunk("\r100%|██████████| 10/10\n");
        assert_eq!(tqdm.lines(), &["Fetching...", "100%|██████████| 10/10"]);
    }

    struct ChunkedReader<'a> {
        chunks: Vec<&'a [u8]>,
        index: usize,
    }

    impl Read for ChunkedReader<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.index >= self.chunks.len() {
                return Ok(0);
            }
            let src = self.chunks[self.index];
            self.index += 1;
            let len = src.len().min(buf.len());
            buf[..len].copy_from_slice(&src[..len]);
            Ok(len)
        }
    }

    #[test]
    fn streams_utf8_progress_chunks_live_without_waiting_for_newline() {
        // '█' is 3 UTF-8 bytes: [0xE2, 0x96, 0x88]. Split it across two reads!
        let reader = ChunkedReader {
            chunks: vec![b"50%|\xE2\x96", b"\x88\r", b"100%|\xE2\x96\x88\n"],
            index: 0,
        };
        let mut emitted = Vec::new();
        stream_terminal_chunks(reader, |chunk| emitted.push(chunk));

        assert_eq!(emitted, vec!["50%|", "█\r", "100%|█\n"]);

        let mut buf = TerminalLogBuffer::new();
        for chunk in &emitted {
            buf.push_chunk(chunk);
        }
        assert_eq!(buf.lines(), &["100%|█"]);
    }
}
