/// Where Python's posix `shlex` reader is inside a word.
#[derive(Clone, Copy, PartialEq)]
enum State {
    Between,
    Word,
    Quoted(char),
    Escaped(EscapeFrom),
}

/// The state an escape returns to: a bare word or a double-quoted run.
#[derive(Clone, Copy, PartialEq)]
enum EscapeFrom {
    Word,
    DoubleQuote,
}

struct Splitter {
    tokens: Vec<String>,
    token: String,
    quoted: bool,
    state: State,
}

const SHLEX_WHITESPACE: [char; 4] = [' ', '\t', '\r', '\n'];

/// `shlex.split(text)`; `None` where Python raises `ValueError` (an open quote or a trailing `\`).
pub fn split(text: &str) -> Option<Vec<String>> {
    let mut splitter = Splitter {
        tokens: Vec::new(),
        token: String::new(),
        quoted: false,
        state: State::Between,
    };
    for c in text.chars() {
        splitter.feed(c);
    }
    splitter.finish()
}

impl Splitter {
    fn feed(&mut self, c: char) {
        match self.state {
            State::Between => self.between(c),
            State::Word => self.word(c),
            State::Quoted(quote) => self.in_quotes(quote, c),
            State::Escaped(from) => self.escaped(from, c),
        }
    }

    fn between(&mut self, c: char) {
        match c {
            c if SHLEX_WHITESPACE.contains(&c) => {}
            '\\' => self.state = State::Escaped(EscapeFrom::Word),
            '\'' | '"' => self.state = State::Quoted(c),
            c => {
                self.token.push(c);
                self.state = State::Word;
            }
        }
    }

    fn word(&mut self, c: char) {
        match c {
            c if SHLEX_WHITESPACE.contains(&c) => {
                self.state = State::Between;
                self.emit();
            }
            '\'' | '"' => self.state = State::Quoted(c),
            '\\' => self.state = State::Escaped(EscapeFrom::Word),
            c => self.token.push(c),
        }
    }

    fn in_quotes(&mut self, quote: char, c: char) {
        self.quoted = true;
        if c == quote {
            self.state = State::Word;
        } else if c == '\\' && quote == '"' {
            self.state = State::Escaped(EscapeFrom::DoubleQuote);
        } else {
            self.token.push(c);
        }
    }

    fn escaped(&mut self, from: EscapeFrom, c: char) {
        if from == EscapeFrom::DoubleQuote && c != '\\' && c != '"' {
            self.token.push('\\');
        }
        self.token.push(c);
        self.state = match from {
            EscapeFrom::Word => State::Word,
            EscapeFrom::DoubleQuote => State::Quoted('"'),
        };
    }

    fn emit(&mut self) {
        if !self.token.is_empty() || self.quoted {
            self.tokens.push(std::mem::take(&mut self.token));
        }
        self.quoted = false;
    }

    fn finish(mut self) -> Option<Vec<String>> {
        match self.state {
            State::Quoted(_) | State::Escaped(_) => None,
            _ => {
                self.emit();
                Some(self.tokens)
            }
        }
    }
}

/// `str.split()`: runs of Python whitespace, which adds U+001C to U+001F to Rust's set.
pub fn split_whitespace(text: &str) -> Vec<String> {
    text.split(is_py_space)
        .filter(|part| !part.is_empty())
        .map(str::to_string)
        .collect()
}

pub fn is_py_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// `shlex.quote(text)`.
pub fn quote(text: &str) -> String {
    if text.is_empty() {
        return "''".to_string();
    }
    if text.chars().all(is_shell_safe) {
        return text.to_string();
    }
    format!("'{}'", text.replace('\'', "'\"'\"'"))
}

fn is_shell_safe(c: char) -> bool {
    c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c)
}

#[cfg(test)]
mod tests {
    use super::{quote, split};

    fn words(text: &str) -> Vec<String> {
        split(text).expect("splits")
    }

    #[test]
    fn split_handles_quotes_and_escapes_like_posix_shlex() {
        assert_eq!(
            words("a 'b c' \"d\\\"e\" f\\ g"),
            ["a", "b c", "d\"e", "f g"]
        );
        assert_eq!(words("'' x"), ["", "x"]);
        assert_eq!(words("\"a\\b\""), ["a\\b"]);
        assert_eq!(words("a''b"), ["ab"]);
    }

    #[test]
    fn an_open_quote_or_trailing_backslash_does_not_split() {
        assert!(split("'abc").is_none());
        assert!(split("abc\\").is_none());
    }

    #[test]
    fn quote_matches_shlex_quote() {
        assert_eq!(quote(""), "''");
        assert_eq!(quote("/a/b-c.d"), "/a/b-c.d");
        assert_eq!(quote("it's here"), "'it'\"'\"'s here'");
        assert_eq!(quote("é"), "'é'");
    }
}
