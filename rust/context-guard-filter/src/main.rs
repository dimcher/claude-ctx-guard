//! Streams a command's output through a size cap. Used by context-guard.
//!
//! Usage: context-guard-filter <spill-file> <done-marker>
//! Behavior-parity port of hooks/context-guard-filter (Python).
//! The first HEAD bytes pass through live. If the total stays under BUDGET
//! the rest is printed at the end and the spill file is removed. Otherwise
//! the middle is replaced by a note, the error-looking lines from it, and
//! the last TAIL bytes. The done marker is written last so the shell can
//! wait for the final print before it exits. A marker that is already there means the shell
//! stopped waiting and printed the held back part itself, so nothing more is printed.
use ctx_guard_common::crash::guard;
use regex::bytes::Regex;
use std::env;
use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Write};
use std::path::Path;
use std::sync::OnceLock;

const HOOK: &str = "context-guard-filter";
const BUDGET: usize = 8000;
const HEAD: usize = 3000;
const TAIL: usize = 2000;
const CHUNK: usize = 65536;
const MAX_HITS: usize = 20;
const HIT_LINE_BYTES: usize = 300;

/// Built on first use, so the common under-budget call never compiles it. ASCII-only (`-u`) to
/// match the Python twin's bytes regex: Unicode word boundaries and case folding would differ.
fn alert_regex() -> &'static Regex {
    static ALERT: OnceLock<Regex> = OnceLock::new();
    ALERT.get_or_init(|| {
        Regex::new(r"(?i-u)\b(error|errors|fail|failed|failure|exception|traceback|fatal|denied|panic|not found|warning)\b")
            .expect("static regex")
    })
}

fn utf8_length(byte: u8) -> usize {
    match byte {
        0xC0..=0xDF => 2,
        0xE0..=0xEF => 3,
        0xF0..=0xF7 => 4,
        _ => 1,
    }
}

fn is_continuation(byte: u8) -> bool {
    byte & 0xC0 == 0x80
}

/// The largest cut at or before `at` that does not split a UTF-8 character, judged from the bytes before `at`.
fn char_start_before(data: &[u8], at: usize) -> usize {
    for back in 1..=3usize {
        let Some(index) = at.checked_sub(back) else {
            return at;
        };
        if !is_continuation(data[index]) {
            return if utf8_length(data[index]) > back {
                index
            } else {
                at
            };
        }
    }
    at
}

/// The smallest cut at or after `at` that does not start inside a UTF-8 character.
fn char_start_after(data: &[u8], at: usize) -> usize {
    let mut cut = at;
    for _ in 0..3 {
        if cut < data.len() && is_continuation(data[cut]) {
            cut += 1;
        }
    }
    cut
}

struct Capped<'a> {
    out: &'a mut dyn Write,
    total: usize,
    head_bytes: usize,
    head_open: bool,
    held: Vec<u8>,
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
            head_bytes: 0,
            head_open: true,
            held: Vec::new(),
            pending: Vec::new(),
            tail: Vec::new(),
            partial: Vec::new(),
            hits: Vec::new(),
        }
    }

    fn feed(&mut self, data: &[u8]) {
        self.total += data.len();
        let data = self.pass_head(data);
        if data.is_empty() {
            return;
        }
        if self.overflowed() {
            let mut combined = std::mem::take(&mut self.pending);
            combined.extend_from_slice(&data);
            self.keep_tail(combined);
        } else {
            self.pending.extend_from_slice(&data);
        }
    }

    fn pass_head(&mut self, data: &[u8]) -> Vec<u8> {
        if !self.head_open {
            return data.to_vec();
        }
        let mut data = std::mem::take(&mut self.held)
            .into_iter()
            .chain(data.iter().copied())
            .collect::<Vec<u8>>();
        let room = HEAD - self.head_bytes;
        if data.len() < room {
            let cut = char_start_before(&data, data.len());
            self.held = data.split_off(cut);
            self.write_head(&data);
            return Vec::new();
        }
        let cut = char_start_before(&data, room);
        let rest = data.split_off(cut);
        self.write_head(&data);
        self.head_open = false;
        rest
    }

    fn write_head(&mut self, data: &[u8]) {
        let _ = self.out.write_all(data);
        let _ = self.out.flush();
        self.head_bytes += data.len();
    }

    fn overflowed(&self) -> bool {
        self.total > BUDGET
    }

    fn keep_tail(&mut self, data: Vec<u8>) {
        self.tail.extend_from_slice(&data);
        if self.tail.len() > TAIL {
            let cut = char_start_after(&self.tail, self.tail.len() - TAIL);
            let dropped = self.tail[..cut].to_vec();
            self.scan_middle(&dropped);
            self.tail.drain(..cut);
        }
    }

    fn scan_middle(&mut self, dropped: &[u8]) {
        let mut buf = std::mem::take(&mut self.partial);
        buf.extend_from_slice(dropped);
        let mut lines: Vec<&[u8]> = buf.split(|b| *b == b'\n').collect();
        let unfinished = lines.pop().unwrap_or_default();
        self.partial = unfinished[..unfinished.len().min(HIT_LINE_BYTES)].to_vec();
        for line in lines {
            let shown = &line[..line.len().min(HIT_LINE_BYTES)];
            if self.hits.len() < MAX_HITS && alert_regex().is_match(shown) {
                self.hits.push(shown.to_vec());
            }
        }
    }

    fn scan_partial(&mut self) {
        if self.hits.len() < MAX_HITS && alert_regex().is_match(&self.partial) {
            let mut h = std::mem::take(&mut self.partial);
            h.truncate(HIT_LINE_BYTES);
            self.hits.push(h);
        }
        self.partial.clear();
    }

    fn finish(&mut self, spill: &str) -> bool {
        if !self.overflowed() {
            let _ = self.out.write_all(&self.held);
            let _ = self.out.write_all(&self.pending);
            return false;
        }
        self.scan_partial();
        let _ = self.out.write_all(&self.note(spill));
        let _ = self.out.write_all(&self.tail);
        true
    }

    /// Say that more output came after the shell printed the rest, so it does not go missing unseen.
    fn write_later_note(&mut self, spill: &str, shown: Option<usize>) {
        let seen = shown.map_or(self.total, |size| size.max(self.head_bytes));
        let more = self.total.saturating_sub(seen);
        if more > 0 {
            let _ = write!(
                self.out,
                "\n[context-guard: {more} more bytes came from a background process after the command ended. Full output: {spill}. Grep it or read only the part you need.]\n"
            );
        }
    }

    /// Print everything still held back: without a spill file nothing may be hidden.
    fn release(&mut self) {
        let _ = self.out.write_all(&self.held);
        let _ = self.out.write_all(&self.pending);
        let _ = self.out.write_all(&self.tail);
        let _ = self.out.flush();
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
    let body_marker = marker.clone();
    if !guard(HOOK, move || filter(&body_spill, &body_marker)) {
        recover_after_crash(&spill);
    }
    if fs::remove_file(&marker).is_err() {
        let _ = File::create(&marker);
    }
}

/// How many bytes the shell had on record when it stopped waiting and printed the rest itself.
fn size_shown(marker: &str) -> Option<usize> {
    fs::read_to_string(marker).ok()?.parse().ok()
}

fn filter(spill: &str, marker: &str) {
    let stdout = io::stdout();
    let mut out = BufWriter::new(stdout.lock());
    let mut capped = Capped::new(&mut out);
    let saved = File::create(spill).is_ok_and(|mut file| copy_input(&mut capped, &mut file));
    if !saved {
        capped.release();
        let _ = io::copy(&mut io::stdin().lock(), &mut out);
    } else if Path::new(marker).exists() {
        capped.write_later_note(spill, size_shown(marker));
    } else if !capped.finish(spill) {
        let _ = fs::remove_file(spill);
    }
    let _ = out.flush();
}

/// False when the spill file could not take the output, so nothing may be hidden from here on.
fn copy_input(capped: &mut Capped<'_>, spill_file: &mut File) -> bool {
    let stdin = io::stdin();
    let mut input = stdin.lock();
    let mut buf = vec![0u8; CHUNK];
    loop {
        match input.read(&mut buf) {
            Ok(0) | Err(_) => return true,
            Ok(n) => {
                let written = spill_file.write_all(&buf[..n]).is_ok();
                capped.feed(&buf[..n]);
                if !written {
                    return false;
                }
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
        let mut out: Vec<u8> = Vec::new();
        {
            let mut capped = Capped::new(&mut out);
            capped.feed(payload);
            capped.finish("spill.txt");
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

    fn hits_after(chunks: &[&[u8]]) -> Vec<Vec<u8>> {
        let mut sink: Vec<u8> = Vec::new();
        let mut capped = Capped::new(&mut sink);
        for chunk in chunks {
            capped.scan_middle(chunk);
        }
        capped.scan_partial();
        capped.hits
    }

    #[test]
    fn a_long_error_line_keeps_its_start_when_it_crosses_a_chunk() {
        let first = [b"fatal: disk gone ".to_vec(), vec![b'a'; 400]].concat();
        let second = [vec![b'b'; 100], b"\nrest\n".to_vec()].concat();
        let hits = hits_after(&[&first, &second]);
        assert_eq!(hits, vec![first[..HIT_LINE_BYTES].to_vec()]);
    }

    #[test]
    fn an_error_line_split_over_three_chunks_is_reported_once_from_its_start() {
        let first = [b"error: bad ".to_vec(), vec![b'a'; 400]].concat();
        let hits = hits_after(&[&first, &[b'c'; 400], b"d\n"]);
        assert_eq!(hits.len(), 1);
        assert!(hits[0].starts_with(b"error: bad "));
    }

    #[test]
    fn a_keyword_right_after_a_non_ascii_letter_is_found_like_in_python() {
        let hits = hits_after(&["caf\u{e9}error here\n".as_bytes()]);
        assert_eq!(hits, vec!["caf\u{e9}error here".as_bytes().to_vec()]);
    }

    #[test]
    fn a_keyword_past_the_first_300_bytes_of_a_line_is_not_a_hit() {
        let line = [vec![b'b'; 400], b" fatal late\n".to_vec()].concat();
        assert!(hits_after(&[&line]).is_empty());
    }

    #[test]
    fn a_cut_line_is_not_glued_to_a_later_piece_of_itself() {
        let first = [vec![b'a'; HIT_LINE_BYTES - 1], b" zzzzz".to_vec()].concat();
        assert!(hits_after(&[&first, b"error\n"]).is_empty());
    }

    fn mixed_payload() -> Vec<u8> {
        let lines = [
            b"plain line\n".to_vec(),
            [vec![b'a'; HIT_LINE_BYTES - 1], b" zzzzzerror\n".to_vec()].concat(),
            [vec![b'b'; 400], b" fatal late\n".to_vec()].concat(),
            "caf\u{e9}error here\n".as_bytes().to_vec(),
            b"Error: early\n".to_vec(),
            ["\u{4e2d}".repeat(150).into_bytes(), b" panic\n".to_vec()].concat(),
        ]
        .concat();
        [
            vec![b'h'; HEAD],
            lines.repeat(30),
            b"\nend\n".to_vec(),
            vec![b't'; 2500],
        ]
        .concat()
    }

    #[test]
    fn the_output_is_the_same_however_the_input_is_split() {
        let payload = mixed_payload();
        let whole = run_chunks(&[&payload]);
        for size in [7, 299, 300, 301, 4096, CHUNK] {
            let chunks: Vec<&[u8]> = payload.chunks(size).collect();
            assert_eq!(run_chunks(&chunks), whole, "chunk size {size}");
        }
        let shown = String::from_utf8_lossy(&whole);
        assert!(shown.contains("caf\u{e9}error here"));
        assert!(!shown.contains("zzzzzerror"));
        assert!(!shown.contains("fatal late"));
    }

    fn run_chunks(chunks: &[&[u8]]) -> Vec<u8> {
        let mut out: Vec<u8> = Vec::new();
        {
            let mut capped = Capped::new(&mut out);
            for chunk in chunks {
                capped.feed(chunk);
            }
            capped.finish("spill.txt");
        }
        out
    }

    #[test]
    fn a_character_straddling_the_head_limit_is_not_split() {
        let text = format!("{}{}", "a".repeat(HEAD - 1), "\u{e9}".repeat(5000));
        let shown = run_chunks(&[text.as_bytes()]);
        assert!(String::from_utf8(shown).is_ok());
    }

    #[test]
    fn a_character_split_between_chunks_at_the_head_limit_is_not_split() {
        let head = format!("{}\u{20ac}", "a".repeat(HEAD - 2)).into_bytes();
        let rest = "\u{20ac}".repeat(5000).into_bytes();
        let second = [head[head.len() - 1..].to_vec(), rest].concat();
        let shown = run_chunks(&[&head[..head.len() - 1], &second]);
        assert!(String::from_utf8(shown).is_ok());
    }

    #[test]
    fn a_character_straddling_the_tail_start_is_not_split() {
        let text = format!(
            "{}{}{}x",
            "a".repeat(HEAD),
            "b".repeat(6000),
            "\u{1f600}".repeat(1000)
        );
        assert!(String::from_utf8(run_chunks(&[text.as_bytes()])).is_ok());
    }

    #[test]
    fn short_multibyte_output_split_across_chunks_comes_back_whole() {
        let text = "\u{20ac}".repeat(100).into_bytes();
        let shown = run_chunks(&[&text[..1], &text[1..2], &text[2..]]);
        assert_eq!(shown, text);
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
