use crate::Crash;
use ctx_guard_common::pyout;
use std::io::{self, BufRead};

/// Python's `input(prompt)` on a pipe: the prompt goes to stdout, one line comes back from stdin.
pub struct Prompt {
    reader: io::BufReader<io::Stdin>,
}

impl Prompt {
    pub fn new() -> Prompt {
        Prompt {
            reader: io::BufReader::new(io::stdin()),
        }
    }

    pub fn ask(&mut self, prompt: &str) -> Result<String, Crash> {
        pyout::put(prompt);
        pyout::flush();
        match read_line(&mut self.reader) {
            Some(line) => Ok(line),
            None => Err(Crash("EOFError: EOF when reading a line".into())),
        }
    }
}

/// One line as Python's text stdin reads it: split at `\n`, and on Windows at `\r` too; `None` at end of input.
fn read_line(reader: &mut impl BufRead) -> Option<String> {
    let mut bytes = Vec::new();
    let mut ended = false;
    loop {
        let buffer = reader.fill_buf().ok()?;
        let Some(&byte) = buffer.first() else {
            break;
        };
        reader.consume(1);
        if byte == b'\n' {
            ended = true;
            break;
        }
        if byte == b'\r' && cfg!(windows) {
            ended = true;
            skip_newline_after_return(reader);
            break;
        }
        bytes.push(byte);
    }
    (ended || !bytes.is_empty()).then(|| String::from_utf8_lossy(&bytes).into_owned())
}

fn skip_newline_after_return(reader: &mut impl BufRead) {
    if reader.fill_buf().ok().and_then(|b| b.first().copied()) == Some(b'\n') {
        reader.consume(1);
    }
}

#[cfg(test)]
mod tests {
    use super::read_line;
    use std::io::Cursor;

    #[test]
    fn reads_lines_like_python_text_stdin() {
        let mut input = Cursor::new(b"one\ntwo\r\n\nlast".to_vec());
        let lines: Vec<Option<String>> = (0..5).map(|_| read_line(&mut input)).collect();
        let second = if cfg!(windows) { "two" } else { "two\r" };
        assert_eq!(
            lines,
            [
                Some("one".into()),
                Some(second.into()),
                Some(String::new()),
                Some("last".into()),
                None
            ]
        );
    }
}
