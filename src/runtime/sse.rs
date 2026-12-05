//! Incremental server-sent-events framing, ported from `iter_sse` in `freehand/runtime/providers.py`.
//!
//! Framing only: provider semantics (which `data` payloads mean what) belong to the caller. The parser reads one
//! line at a time so a long stream is never buffered whole, decodes each line as UTF-8 with replacement, strips
//! trailing CR/LF, ignores comment lines, accepts one optional space after the colon, joins multiline `data` with
//! `\n`, and flushes a pending event at end of input.

use std::io::{self, BufRead};

/// One dispatched server-sent event: the last `event` field since the previous dispatch, and the joined `data`
/// lines. `event` is `None` when the block had no `event` field (or when a blank line reset it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseEvent {
    pub event: Option<String>,
    pub data: String,
}

/// Iterator over [`SseEvent`]s from a byte stream. Reads with a reusable line buffer; never reads ahead of the
/// current event boundary.
pub struct SseEvents<R> {
    reader: R,
    line: Vec<u8>,
    event: Option<String>,
    data: String,
    has_data: bool,
    done: bool,
}

impl<R> SseEvents<R> {
    pub fn new(reader: R) -> Self {
        Self {
            reader,
            line: Vec::new(),
            event: None,
            data: String::new(),
            has_data: false,
            done: false,
        }
    }

    /// Dispatch the pending block and reset its state. `data` keeps the exact lines, including empty ones; the
    /// caller of this method has already checked `has_data`.
    fn take_event(&mut self) -> SseEvent {
        self.has_data = false;
        SseEvent {
            event: self.event.take(),
            data: std::mem::take(&mut self.data),
        }
    }
}

impl<R: BufRead> Iterator for SseEvents<R> {
    type Item = io::Result<SseEvent>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }
        loop {
            self.line.clear();
            match self.reader.read_until(b'\n', &mut self.line) {
                Ok(0) => {
                    self.done = true;
                    return self.has_data.then(|| Ok(self.take_event()));
                }
                Ok(_) => {}
                Err(err) => {
                    // The stream cannot be resumed reliably after a read error; report it once and stop.
                    self.done = true;
                    return Some(Err(err));
                }
            }

            let decoded = String::from_utf8_lossy(&self.line);
            let line = decoded.trim_end_matches(['\r', '\n']);

            if line.is_empty() {
                if self.has_data {
                    return Some(Ok(self.take_event()));
                }
                self.event = None;
                continue;
            }
            if line.starts_with(':') {
                continue;
            }

            let (field, value) = line.split_once(':').unwrap_or((line, ""));
            let value = value.strip_prefix(' ').unwrap_or(value);
            match field {
                "event" => self.event = Some(value.to_owned()),
                "data" => {
                    if self.has_data {
                        self.data.push('\n');
                    }
                    self.data.push_str(value);
                    self.has_data = true;
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Read};

    fn parse(input: &[u8]) -> Vec<SseEvent> {
        SseEvents::new(Cursor::new(input))
            .collect::<io::Result<Vec<_>>>()
            .expect("cursor reads cannot fail")
    }

    fn event(event: Option<&str>, data: &str) -> SseEvent {
        SseEvent {
            event: event.map(str::to_owned),
            data: data.to_owned(),
        }
    }

    #[test]
    fn dispatches_events_and_resets_the_event_type() {
        let got = parse(
            b"event: delta\ndata: one\ndata: two\n\ndata: three\n\nevent: done\ndata: [DONE]\n\n",
        );
        assert_eq!(
            got,
            vec![
                event(Some("delta"), "one\ntwo"),
                event(None, "three"),
                event(Some("done"), "[DONE]"),
            ]
        );
    }

    #[test]
    fn ignores_comments_and_unknown_fields() {
        let got = parse(b": keepalive\nid: 7\nretry: 1000\ndata: kept\n: mid-block\n\n");
        assert_eq!(got, vec![event(None, "kept")]);
    }

    #[test]
    fn keeps_empty_data_lines_inside_a_block() {
        let got = parse(b"data: a\ndata:\ndata: c\n\n");
        assert_eq!(got, vec![event(None, "a\n\nc")]);
    }

    #[test]
    fn empty_data_line_dispatches_an_empty_event() {
        assert_eq!(parse(b"data:\n\n"), vec![event(None, "")]);
        assert_eq!(parse(b"data\n\n"), vec![event(None, "")]);
        assert_eq!(parse(b"data: \n\n"), vec![event(None, "")]);
    }

    #[test]
    fn strips_only_one_optional_space_after_the_colon() {
        assert_eq!(parse(b"data:one\n\n"), vec![event(None, "one")]);
        assert_eq!(parse(b"data:  two\n\n"), vec![event(None, " two")]);
        assert_eq!(parse(b"data:\tthree\n\n"), vec![event(None, "\tthree")]);
    }

    #[test]
    fn accepts_crlf_line_endings() {
        let got = parse(b"event: e\r\ndata: a\r\ndata: b\r\n\r\n");
        assert_eq!(got, vec![event(Some("e"), "a\nb")]);
    }

    #[test]
    fn blank_line_without_data_resets_a_pending_event_type() {
        let got = parse(b"event: stale\n\ndata: fresh\n\n");
        assert_eq!(got, vec![event(None, "fresh")]);
    }

    #[test]
    fn event_without_data_is_not_dispatched() {
        assert!(parse(b"event: lonely\n\n").is_empty());
    }

    #[test]
    fn empty_event_field_is_preserved() {
        assert_eq!(parse(b"event:\ndata: x\n\n"), vec![event(Some(""), "x")]);
    }

    #[test]
    fn eof_flushes_a_pending_block() {
        let mut events = SseEvents::new(Cursor::new(b"event: tail\ndata: a\ndata: b"));
        assert_eq!(events.next().unwrap().unwrap(), event(Some("tail"), "a\nb"));
        assert!(events.next().is_none());
    }

    #[test]
    fn eof_after_a_blank_line_yields_nothing() {
        let mut events = SseEvents::new(Cursor::new(b"data: x\n\n"));
        assert_eq!(events.next().unwrap().unwrap(), event(None, "x"));
        assert!(events.next().is_none());
    }

    #[test]
    fn eof_with_no_data_yields_nothing() {
        let mut events = SseEvents::new(Cursor::new(b""));
        assert!(events.next().is_none());
        let mut events = SseEvents::new(Cursor::new(b"event: only"));
        assert!(events.next().is_none());
    }

    #[test]
    fn replaces_invalid_utf8() {
        let got = parse(b"data: \xff\xfe end\n\n");
        assert_eq!(got, vec![event(None, "\u{fffd}\u{fffd} end")]);
        let got = parse(b"data: caf\xc3\xa9\n\n");
        assert_eq!(got, vec![event(None, "caf\u{e9}")]);
    }

    #[test]
    fn last_event_field_in_a_block_wins() {
        let got = parse(b"event: first\nevent: second\ndata: x\n\n");
        assert_eq!(got, vec![event(Some("second"), "x")]);
    }

    #[test]
    fn line_endings_with_trailing_crs_are_trimmed() {
        let got = parse(b"data: x\r\r\n\r\n");
        assert_eq!(got, vec![event(None, "x")]);
    }

    struct Broken {
        chunk: &'static [u8],
        pos: usize,
    }

    impl Read for Broken {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let rest = &self.chunk[self.pos..];
            let n = rest.len().min(buf.len());
            buf[..n].copy_from_slice(&rest[..n]);
            self.pos += n;
            Ok(n)
        }
    }

    impl BufRead for Broken {
        fn fill_buf(&mut self) -> io::Result<&[u8]> {
            if self.pos < self.chunk.len() {
                Ok(&self.chunk[self.pos..])
            } else {
                Err(io::Error::other("stream broke"))
            }
        }

        fn consume(&mut self, amount: usize) {
            self.pos += amount;
        }
    }

    #[test]
    fn read_error_is_reported_once_then_the_iterator_stops() {
        let mut events = SseEvents::new(Broken {
            chunk: b"data: x\n\n",
            pos: 0,
        });
        assert_eq!(events.next().unwrap().unwrap(), event(None, "x"));
        let err = events.next().expect("error is reported").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::Other);
        assert!(events.next().is_none());
    }
}
