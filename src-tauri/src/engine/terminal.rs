//! Single shared terminal line-buffer semantics and UTF-8 chunk streaming
//! across all engine subprocesses (`catalog`, `installer`, `serve`, `daemon`,
//! `nibux`).
//!
//! - `\r\n` commits the current line and starts a new one.
//! - Bare `\r` (not followed by `\n`) returns to column 0 of the active line so
//!   subsequent non-empty text replaces it in place (e.g. `tqdm` progress bars).
//! - A trailing bare `\r` keeps the current visible line until overwritten by
//!   subsequent text or committed by `\n`.

use std::io::Read;

/// One incremental UI line update produced by [`TerminalLogBuffer::push_chunk_events`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalLineUpdate {
    pub text: String,
    pub replace: bool,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct TerminalLogBuffer {
    lines: Vec<String>,
    max_lines: Option<usize>,
    line_open: bool,
    replace_on_next_write: bool,
}

impl TerminalLogBuffer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Create a buffer that retains at most `max_lines` most-recent lines.
    pub fn with_max_lines(max_lines: usize) -> Self {
        Self {
            max_lines: Some(max_lines),
            ..Self::default()
        }
    }

    pub fn push_chunk(&mut self, chunk: &str) {
        self.push_chunk_inner(chunk, None);
    }

    /// Feed a raw UTF-8 chunk and return the exact UI line updates needed to
    /// reflect this chunk (with `replace: true` when updating the open line in
    /// place and `replace: false` when appending a new line).
    pub fn push_chunk_events(&mut self, chunk: &str) -> Vec<TerminalLineUpdate> {
        let mut updates = Vec::new();
        self.push_chunk_inner(chunk, Some(&mut updates));
        updates
    }

    fn push_chunk_inner(&mut self, chunk: &str, mut updates: Option<&mut Vec<TerminalLineUpdate>>) {
        if chunk.is_empty() {
            return;
        }

        let mut open_line_already_emitted = self.line_open;
        let mut active_update_idx: Option<usize> = None;

        let bytes = chunk.as_bytes();
        let mut start = 0usize;

        for (i, &b) in bytes.iter().enumerate() {
            if b != b'\r' && b != b'\n' {
                continue;
            }
            if i > start {
                self.write_segment(
                    &chunk[start..i],
                    &mut updates,
                    &mut open_line_already_emitted,
                    &mut active_update_idx,
                );
            }
            if b == b'\r' {
                self.replace_on_next_write = true;
            } else {
                if !self.line_open {
                    self.push_stored_line(String::new());
                    if let Some(list) = updates.as_deref_mut() {
                        list.push(TerminalLineUpdate {
                            text: String::new(),
                            replace: false,
                        });
                    }
                }
                self.line_open = false;
                self.replace_on_next_write = false;
                open_line_already_emitted = false;
                active_update_idx = None;
            }
            start = i + 1;
        }

        if start < chunk.len() {
            self.write_segment(
                &chunk[start..],
                &mut updates,
                &mut open_line_already_emitted,
                &mut active_update_idx,
            );
        }
    }

    fn push_stored_line(&mut self, line: String) {
        if self.max_lines == Some(0) {
            return;
        }
        self.lines.push(line);
        if let Some(max) = self.max_lines {
            if self.lines.len() > max {
                let overflow = self.lines.len() - max;
                self.lines.drain(..overflow);
            }
        }
    }

    fn write_segment(
        &mut self,
        segment: &str,
        updates: &mut Option<&mut Vec<TerminalLineUpdate>>,
        open_line_already_emitted: &mut bool,
        active_update_idx: &mut Option<usize>,
    ) {
        if self.line_open {
            let current_text = if let Some(last) = self.lines.last_mut() {
                if self.replace_on_next_write {
                    last.clear();
                    last.push_str(segment);
                } else {
                    last.push_str(segment);
                }
                last.clone()
            } else {
                self.push_stored_line(segment.to_owned());
                segment.to_owned()
            };
            if let Some(list) = updates.as_deref_mut() {
                if let Some(idx) = *active_update_idx {
                    list[idx].text = current_text;
                } else {
                    *active_update_idx = Some(list.len());
                    list.push(TerminalLineUpdate {
                        text: current_text,
                        replace: *open_line_already_emitted,
                    });
                }
            }
        } else {
            self.push_stored_line(segment.to_owned());
            self.line_open = true;
            *open_line_already_emitted = false;
            if let Some(list) = updates.as_deref_mut() {
                *active_update_idx = Some(list.len());
                list.push(TerminalLineUpdate {
                    text: segment.to_owned(),
                    replace: false,
                });
            }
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

    #[test]
    fn emits_exact_line_updates_for_single_and_streaming_cr_chunks() {
        let mut single = TerminalLogBuffer::new();
        let updates = single.push_chunk_events(
            "0%| | 0.00/14.8G\r50%|█████ | 7.4G/14.8G\r100%|██████████| 14.8G/14.8G\n",
        );
        assert_eq!(
            updates,
            vec![TerminalLineUpdate {
                text: "100%|██████████| 14.8G/14.8G".into(),
                replace: false,
            }]
        );
        assert_eq!(single.lines(), &["100%|██████████| 14.8G/14.8G"]);

        let mut streaming = TerminalLogBuffer::with_max_lines(1);
        assert_eq!(
            streaming.push_chunk_events("0%\r"),
            vec![TerminalLineUpdate {
                text: "0%".into(),
                replace: false,
            }]
        );
        assert_eq!(
            streaming.push_chunk_events("50%\r"),
            vec![TerminalLineUpdate {
                text: "50%".into(),
                replace: true,
            }]
        );
        assert_eq!(
            streaming.push_chunk_events("100%\nDone.\n"),
            vec![
                TerminalLineUpdate {
                    text: "100%".into(),
                    replace: true,
                },
                TerminalLineUpdate {
                    text: "Done.".into(),
                    replace: false,
                },
            ]
        );
        assert_eq!(streaming.lines(), &["Done."]);
    }

    #[test]
    fn emits_replace_update_when_partial_line_continues_across_chunks() {
        let mut buf = TerminalLogBuffer::with_max_lines(1);
        assert_eq!(
            buf.push_chunk_events("Loading mod"),
            vec![TerminalLineUpdate {
                text: "Loading mod".into(),
                replace: false,
            }]
        );
        assert_eq!(
            buf.push_chunk_events("el weights...\n"),
            vec![TerminalLineUpdate {
                text: "Loading model weights...".into(),
                replace: true,
            }]
        );
    }

    #[test]
    fn bounded_buffer_retains_only_latest_max_lines() {
        let mut buf = TerminalLogBuffer::with_max_lines(10);
        for i in 1..=25 {
            buf.push_chunk(&format!("line {i}\n"));
        }
        assert_eq!(buf.lines().len(), 10);
        assert_eq!(buf.lines().first().map(String::as_str), Some("line 16"));
        assert_eq!(buf.lines().last().map(String::as_str), Some("line 25"));

        // Bare CR updates overwrite the latest line without growing past cap.
        buf.push_chunk("0%\r50%\r100%\n");
        assert_eq!(buf.lines().len(), 10);
        assert_eq!(buf.lines().first().map(String::as_str), Some("line 17"));
        assert_eq!(buf.lines().last().map(String::as_str), Some("100%"));
    }
}
