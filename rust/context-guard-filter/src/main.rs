//! Streams a command's output through a size cap. Used by context-guard.
//!
//! Usage: context-guard-filter <spill-file> <done-marker>
//! Behavior-parity port of hooks/context-guard-filter (Python).
//! The first HEAD bytes pass through live. If the total stays under BUDGET
//! the rest is printed at the end and the spill file is removed. Otherwise
//! the middle is replaced by a note, the error-looking lines from it, and
//! the last TAIL bytes. The done marker is written last so the shell can
//! wait for the final print before it exits.
use ctx_guard_common::crash::guard;
use regex::bytes::Regex;
use std::env;
use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Write};

const HOOK: &str = "context-guard-filter";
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
    let (spill, marker) = (args[1].clone(), args[2].clone());
    let body_spill = spill.clone();
    if !guard(HOOK, move || filter(&body_spill)) {
        recover_after_crash(&spill);
    }
    let _ = File::create(&marker);
}

fn filter(spill: &str) {
    let re = alert_regex();
    let stdout = io::stdout();
    let mut out = BufWriter::new(stdout.lock());
    let mut capped = Capped::new(&mut out);
    let mut spill_handle = File::create(spill).ok();
    copy_input(&mut capped, &mut spill_handle, &re);
    if !capped.finish(spill, &re) {
        let _ = fs::remove_file(spill);
    }
    let _ = out.flush();
}

fn copy_input(capped: &mut Capped<'_>, spill_handle: &mut Option<File>, re: &Regex) {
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
                capped.feed(&buf[..n], re);
            }
        }
    }
}

fn recover_after_crash(spill: &str) {
    let mut stdout = io::stdout();
    write_crash_note(&mut io::stdin().lock(), &mut stdout, spill);
    let _ = stdout.flush();
}

/// After a crash the command may still be writing: keep reading so it is not killed by a broken
/// pipe, save the rest to the spill file, and point at that file instead of flooding the context.
fn write_crash_note(input: &mut dyn Read, out: &mut dyn Write, spill: &str) {
    let note = if save_rest_of_input(input, spill) {
        format!("\n[context-guard: the output filter crashed. Full output so far: {}. Grep it or read only the part you need.]\n", spill)
    } else {
        "\n[context-guard: the output filter crashed and the rest of the output was dropped.]\n"
            .to_string()
    };
    let _ = out.write_all(note.as_bytes());
}

fn save_rest_of_input(input: &mut dyn Read, spill: &str) -> bool {
    match fs::OpenOptions::new().create(true).append(true).open(spill) {
        Ok(mut file) => io::copy(input, &mut file).is_ok(),
        Err(_) => {
            let _ = io::copy(input, &mut io::sink());
            false
        }
    }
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

    fn scratch_spill(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("cg-filter-{}-{}", std::process::id(), name));
        let _ = fs::create_dir_all(&dir);
        dir.join("spill.txt")
    }

    #[test]
    fn after_a_crash_the_rest_goes_to_the_spill_file_and_a_note_points_at_it() {
        let spill = scratch_spill("saved");
        fs::write(&spill, b"first part ").unwrap();
        let mut out = Vec::new();
        write_crash_note(
            &mut &b"rest of the output"[..],
            &mut out,
            spill.to_str().unwrap(),
        );
        assert_eq!(fs::read(&spill).unwrap(), b"first part rest of the output");
        let note = String::from_utf8(out).unwrap();
        assert!(note.contains("the output filter crashed"));
        assert!(note.contains(spill.to_str().unwrap()));
        let _ = fs::remove_dir_all(spill.parent().unwrap());
    }

    #[test]
    fn after_a_crash_with_no_spill_file_the_input_is_still_drained() {
        let spill = scratch_spill("missing").join("no-such-dir/spill.txt");
        let mut input: &[u8] = b"rest";
        let mut out = Vec::new();
        write_crash_note(&mut input, &mut out, spill.to_str().unwrap());
        assert!(input.is_empty());
        assert!(String::from_utf8(out).unwrap().contains("dropped"));
    }
}
