//! Streams a command's output through a size cap. Used by context-guard.
//!
//! Usage: context-guard-filter <spill-file> <done-marker>
//! Behavior-parity port of hooks/context-guard-filter (Python).
//! The first HEAD bytes pass through live. If the total stays under BUDGET
//! the rest is printed at the end and the spill file is removed. Otherwise
//! the middle is replaced by a note, the error-looking lines from it, and
//! the last TAIL bytes. The done marker is written last so the shell can
//! wait for the final print before it exits.
use regex::bytes::Regex;
use std::env;
use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Write};

const BUDGET: usize = 8000;
const HEAD: usize = 3000;
const TAIL: usize = 2000;
const CHUNK: usize = 65536;
const MAX_HITS: usize = 20;
const HIT_LINE_BYTES: usize = 300;

fn alert_regex() -> Regex {
    Regex::new(r"(?i)\b(error|errors|fail|failed|failure|exception|traceback|fatal|denied|panic|not found|warning)\b")
        .expect("static regex")
}

struct Capped<'a> {
    out: &'a mut dyn Write,
    total: usize,
    pending: Vec<u8>,
    tail: Vec<u8>,
    partial: Vec<u8>,
    hits: Vec<Vec<u8>>,
}

impl<'a> Capped<'a> {
    fn new(out: &'a mut dyn Write) -> Self {
        Capped {
            out,
            total: 0,
            pending: Vec::new(),
            tail: Vec::new(),
            partial: Vec::new(),
            hits: Vec::new(),
        }
    }

    fn feed(&mut self, data: &[u8], re: &Regex) {
        let data = self.pass_head(data);
        if data.is_empty() {
            return;
        }
        self.total += data.len();
        if self.overflowed() {
            let mut combined = std::mem::take(&mut self.pending);
            combined.extend_from_slice(data);
            self.keep_tail(combined, re);
        } else {
            self.pending.extend_from_slice(data);
        }
    }

    fn pass_head<'b>(&mut self, data: &'b [u8]) -> &'b [u8] {
        let room = HEAD.saturating_sub(self.total);
        if room == 0 {
            return data;
        }
        let take = room.min(data.len());
        let _ = self.out.write_all(&data[..take]);
        let _ = self.out.flush();
        self.total += take;
        &data[take..]
    }

    fn overflowed(&self) -> bool {
        self.total > BUDGET
    }

    fn keep_tail(&mut self, data: Vec<u8>, re: &Regex) {
        self.tail.extend_from_slice(&data);
        if self.tail.len() > TAIL {
            let dropped = self.tail[..self.tail.len() - TAIL].to_vec();
            self.scan_middle(&dropped, re);
            self.tail.drain(..self.tail.len() - TAIL);
        }
        let _ = data;
    }

    fn scan_middle(&mut self, dropped: &[u8], re: &Regex) {
        let mut buf = std::mem::take(&mut self.partial);
        buf.extend_from_slice(dropped);
        let lines = buf.split(|b| *b == b'\n').peekable();
        // last element is the partial line
        let last_is_partial = !buf.ends_with(b"\n");
        let n = lines.clone().count();
        for (i, line) in lines.enumerate() {
            if last_is_partial && i == n - 1 {
                let mut p = std::mem::take(&mut self.partial);
                p.extend_from_slice(&line[..line.len().min(HIT_LINE_BYTES)]);
                self.partial = p;
            } else if self.hits.len() < MAX_HITS && re.is_match(line) {
                let mut h = line.to_vec();
                h.truncate(HIT_LINE_BYTES);
                self.hits.push(h);
            }
        }
    }

    fn scan_partial(&mut self, re: &Regex) {
        if self.hits.len() < MAX_HITS && re.is_match(&self.partial) {
            let mut h = std::mem::take(&mut self.partial);
            h.truncate(HIT_LINE_BYTES);
            self.hits.push(h);
        }
        self.partial.clear();
    }

    fn finish(&mut self, spill: &str, re: &Regex) -> bool {
        if !self.overflowed() {
            let _ = self.out.write_all(&self.pending);
            return false;
        }
        self.scan_partial(re);
        let _ = self.out.write_all(&self.note(spill));
        let _ = self.out.write_all(&self.tail);
        true
    }

    fn note(&self, spill: &str) -> Vec<u8> {
        let mut text = format!(
            "\n\n[context-guard: {} bytes of output. Showing the first {} and last {}. Full output: {}. Grep it or read only the part you need.]\n",
            self.total, HEAD, TAIL, spill
        );
        if !self.hits.is_empty() {
            text += &format!(
                "[context-guard: error-looking lines from the hidden middle, first {} at most:]\n",
                MAX_HITS
            );
            text += &String::from_utf8_lossy(&self.hits.join(&b'\n'));
            text += "\n";
        }
        let mut out = text.into_bytes();
        out.push(b'\n');
        out
    }
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 3 {
        eprintln!("Usage: context-guard-filter <spill-file> <done-marker>");
        std::process::exit(2);
    }
    let spill = &args[1];
    let marker = &args[2];
    let re = alert_regex();

    let stdout = io::stdout();
    let mut out = BufWriter::new(stdout.lock());
    let mut capped = Capped::new(&mut out);

    let mut spill_handle = File::create(spill).ok();
    {
        let stdin = io::stdin();
        let mut input = stdin.lock();
        let mut buf = vec![0u8; CHUNK];
        loop {
            match input.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if let Some(h) = spill_handle.as_mut() {
                        let _ = h.write_all(&buf[..n]);
                    }
                    capped.feed(&buf[..n], &re);
                }
            }
        }
    }
    if !capped.finish(spill, &re) {
        let _ = fs::remove_file(spill);
    }
    let _ = out.flush();
    // Done marker written last so the shell can wait for the final print.
    let _ = File::create(marker);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_filter(payload: &[u8]) -> String {
        let re = alert_regex();
        let mut out: Vec<u8> = Vec::new();
        {
            let mut capped = Capped::new(&mut out);
            capped.feed(payload, &re);
            capped.finish("spill.txt", &re);
        }
        String::from_utf8_lossy(&out).into_owned()
    }

    fn payload_with_error_in_cut_line() -> Vec<u8> {
        let mut data = vec![b'h'; HEAD];
        data.extend(b"ok\n".repeat(2000));
        data.extend(b"fatal boom ");
        data.extend(vec![b'z'; TAIL]);
        data
    }

    #[test]
    fn leftover_partial_line_is_scanned_at_finish() {
        let shown = run_filter(&payload_with_error_in_cut_line());
        assert!(shown.contains("error-looking lines"));
        assert!(shown.contains("fatal boom"));
    }
}
