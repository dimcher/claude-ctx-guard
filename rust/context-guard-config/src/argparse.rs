use ctx_guard_common::pyint::PyInt;
use ctx_guard_common::pyobj::repr_text;

/// What one `recall` subcommand accepts, as the Python script declares it to argparse.
pub struct Spec {
    pub prog: String,
    pub number_option: &'static str,
    pub number_name: &'static str,
    pub has_all: bool,
    pub has_words: bool,
}

/// The values the command line gave.
pub struct Parsed {
    pub show_all: bool,
    pub number: Option<PyInt>,
    pub words: Vec<String>,
}

/// What argparse does with a bad command line: a message on stderr and exit status 2.
pub enum Stop {
    Error(String),
    Help,
}

#[derive(Clone, Copy)]
enum Kind {
    Positional,
    Help,
    All,
    Number,
    Unknown,
}

fn is_negative_number(token: &str) -> bool {
    let Some(rest) = token.strip_prefix('-') else {
        return false;
    };
    match rest.split_once('.') {
        None => !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()),
        Some((whole, fraction)) => {
            whole.bytes().all(|b| b.is_ascii_digit())
                && !fraction.is_empty()
                && fraction.bytes().all(|b| b.is_ascii_digit())
        }
    }
}

fn long_options(spec: &Spec) -> Vec<(&'static str, Kind)> {
    let mut options = vec![("--help", Kind::Help)];
    if spec.has_all {
        options.push(("--all", Kind::All));
    }
    options.push((spec.number_option, Kind::Number));
    options
}

fn option_name(token: &str) -> &str {
    token.split_once('=').map_or(token, |(name, _)| name)
}

fn kind_of_name(spec: &Spec, name: &str) -> Option<Kind> {
    if name == "-h" {
        return Some(Kind::Help);
    }
    if !name.starts_with("--") {
        return None;
    }
    let options = long_options(spec);
    if let Some((_, kind)) = options.iter().find(|(full, _)| *full == name) {
        return Some(*kind);
    }
    let mut matching = options.iter().filter(|(full, _)| full.starts_with(name));
    match (matching.next(), matching.next()) {
        (Some((_, kind)), None) => Some(*kind),
        _ => None,
    }
}

fn classify(spec: &Spec, token: &str) -> Kind {
    if !token.starts_with('-') || token == "-" {
        return Kind::Positional;
    }
    if let Some(kind) = kind_of_name(spec, option_name(token)) {
        return kind;
    }
    if is_negative_number(token) || token.contains(' ') {
        return Kind::Positional;
    }
    Kind::Unknown
}

fn invalid_int(spec: &Spec, text: &str) -> Stop {
    Stop::Error(format!(
        "argument {}: invalid int value: {}",
        spec.number_option,
        repr_text(text)
    ))
}

fn number_value(spec: &Spec, text: &str) -> Result<PyInt, Stop> {
    PyInt::parse(text).ok_or_else(|| invalid_int(spec, text))
}

fn take_number(
    spec: &Spec,
    token: &str,
    rest: &mut std::slice::Iter<String>,
) -> Result<PyInt, Stop> {
    if let Some((_, value)) = token.split_once('=') {
        return number_value(spec, value);
    }
    match rest.as_slice().first() {
        Some(next) if matches!(classify(spec, next), Kind::Positional) => {
            rest.next();
            number_value(spec, next)
        }
        _ => Err(Stop::Error(format!(
            "argument {}: expected one argument",
            spec.number_option
        ))),
    }
}

fn reject_explicit_value(token: &str) -> Result<(), Stop> {
    match token.split_once('=') {
        Some((name, value)) if name.starts_with("--") => Err(Stop::Error(format!(
            "argument {name}: ignored explicit argument {}",
            repr_text(value)
        ))),
        _ => Ok(()),
    }
}

fn finish(spec: &Spec, parsed: Parsed, extras: Vec<String>) -> Result<Parsed, Stop> {
    if spec.has_words && parsed.words.is_empty() {
        return Err(Stop::Error(
            "the following arguments are required: query".into(),
        ));
    }
    if extras.is_empty() {
        return Ok(parsed);
    }
    Err(Stop::Error(format!(
        "unrecognized arguments: {}",
        extras.join(" ")
    )))
}

struct Walk {
    parsed: Parsed,
    extras: Vec<String>,
    block_done: bool,
    only_words: bool,
}

fn take_word(spec: &Spec, walk: &mut Walk, token: &str) {
    if spec.has_words && !walk.block_done {
        walk.parsed.words.push(token.to_string());
    } else {
        walk.extras.push(token.to_string());
    }
}

fn step(
    spec: &Spec,
    walk: &mut Walk,
    token: &str,
    rest: &mut std::slice::Iter<String>,
) -> Result<(), Stop> {
    if walk.only_words {
        take_word(spec, walk, token);
        return Ok(());
    }
    if token == "--" {
        walk.only_words = true;
        return Ok(());
    }
    match classify(spec, token) {
        Kind::Positional => take_word(spec, walk, token),
        Kind::Help => return Err(Stop::Help),
        Kind::All => {
            reject_explicit_value(token)?;
            walk.parsed.show_all = true;
            walk.block_done = !walk.parsed.words.is_empty();
        }
        Kind::Number => {
            walk.parsed.number = Some(take_number(spec, token, rest)?);
            walk.block_done = !walk.parsed.words.is_empty();
        }
        Kind::Unknown => {
            walk.extras.push(token.to_string());
            walk.block_done = !walk.parsed.words.is_empty();
        }
    }
    Ok(())
}

/// Read the arguments the way the script's argparse parser does.
pub fn parse(spec: &Spec, args: &[String]) -> Result<Parsed, Stop> {
    let mut walk = Walk {
        parsed: Parsed {
            show_all: false,
            number: None,
            words: Vec::new(),
        },
        extras: Vec::new(),
        block_done: false,
        only_words: false,
    };
    let mut rest = args.iter();
    while let Some(token) = rest.next() {
        step(spec, &mut walk, token, &mut rest)?;
    }
    finish(spec, walk.parsed, walk.extras)
}

const USAGE_PREFIX: &str = "usage: ";
const DEFAULT_COLUMNS: usize = 80;

#[cfg(unix)]
fn terminal_columns() -> Option<usize> {
    let mut size = libc::winsize {
        ws_row: 0,
        ws_col: 0,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    let status = unsafe { libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, &mut size) };
    (status == 0 && size.ws_col > 0).then_some(usize::from(size.ws_col))
}

#[cfg(not(unix))]
fn terminal_columns() -> Option<usize> {
    None
}

fn columns() -> usize {
    let from_env = std::env::var("COLUMNS")
        .ok()
        .and_then(|text| text.trim().parse::<usize>().ok())
        .filter(|count| *count > 0);
    from_env
        .or_else(terminal_columns)
        .unwrap_or(DEFAULT_COLUMNS)
}

fn text_width() -> usize {
    columns().saturating_sub(2).max(11)
}

fn option_parts(spec: &Spec) -> Vec<String> {
    let mut parts = vec!["[-h]".to_string()];
    if spec.has_all {
        parts.push("[--all]".to_string());
    }
    parts.push(format!("[{} {}]", spec.number_option, spec.number_name));
    parts
}

fn positional_parts(spec: &Spec) -> Vec<String> {
    if spec.has_words {
        vec!["query".to_string(), "[query ...]".to_string()]
    } else {
        Vec::new()
    }
}

fn wrapped_lines(
    parts: &[String],
    indent: &str,
    prefix_len: Option<usize>,
    width: usize,
) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line: Vec<&str> = Vec::new();
    let mut length = prefix_len
        .unwrap_or(indent.chars().count())
        .saturating_sub(1);
    for part in parts {
        let size = part.chars().count();
        if length + 1 + size > width && !line.is_empty() {
            lines.push(format!("{indent}{}", line.join(" ")));
            line.clear();
            length = indent.chars().count().saturating_sub(1);
        }
        line.push(part);
        length += size + 1;
    }
    if !line.is_empty() {
        lines.push(format!("{indent}{}", line.join(" ")));
    }
    if prefix_len.is_some() {
        if let Some(first) = lines.first_mut() {
            *first = first[indent.len()..].to_string();
        }
    }
    lines
}

fn short_prog_lines(
    spec: &Spec,
    opts: &[String],
    positionals: &[String],
    width: usize,
) -> Vec<String> {
    let indent = " ".repeat(USAGE_PREFIX.len() + spec.prog.chars().count() + 1);
    let mut first = vec![spec.prog.clone()];
    first.extend_from_slice(opts);
    let mut lines = wrapped_lines(&first, &indent, Some(USAGE_PREFIX.len()), width);
    lines.extend(wrapped_lines(positionals, &indent, None, width));
    lines
}

fn long_prog_lines(
    spec: &Spec,
    opts: &[String],
    positionals: &[String],
    width: usize,
) -> Vec<String> {
    let indent = " ".repeat(USAGE_PREFIX.len());
    let all: Vec<String> = opts.iter().chain(positionals).cloned().collect();
    let mut lines = wrapped_lines(&all, &indent, None, width);
    if lines.len() > 1 {
        lines = wrapped_lines(opts, &indent, None, width);
        lines.extend(wrapped_lines(positionals, &indent, None, width));
    }
    let mut result = vec![spec.prog.clone()];
    result.extend(lines);
    result
}

fn usage_lines(spec: &Spec) -> Vec<String> {
    let opts = option_parts(spec);
    let positionals = positional_parts(spec);
    let width = text_width();
    let joined: Vec<&str> = opts
        .iter()
        .chain(&positionals)
        .map(String::as_str)
        .collect();
    let single = format!("{} {}", spec.prog, joined.join(" "));
    if USAGE_PREFIX.len() + single.chars().count() <= width {
        return vec![single];
    }
    if (USAGE_PREFIX.len() + spec.prog.chars().count()) as f64 <= 0.75 * width as f64 {
        return short_prog_lines(spec, &opts, &positionals, width);
    }
    long_prog_lines(spec, &opts, &positionals, width)
}

fn usage_line(spec: &Spec) -> String {
    format!("{USAGE_PREFIX}{}", usage_lines(spec).join("\n"))
}

/// The text argparse prints for a command line error, ending in a newline.
pub fn error_text(spec: &Spec, message: &str) -> String {
    format!("{}\n{}: error: {message}\n", usage_line(spec), spec.prog)
}

fn number_invocation(spec: &Spec) -> String {
    format!("{} {}", spec.number_option, spec.number_name)
}

fn help_padding(spec: &Spec) -> usize {
    let longest = number_invocation(spec).len().max("-h, --help".len());
    let position = (longest + 4).min(24);
    position - ("  -h, --help".len())
}

/// The text `--help` prints.
pub fn help_text(spec: &Spec) -> String {
    let mut text = format!("{}\n\n", usage_line(spec));
    if spec.has_words {
        text.push_str("positional arguments:\n  query\n\n");
    }
    text.push_str(&format!(
        "options:\n  -h, --help{}show this help message and exit\n",
        " ".repeat(help_padding(spec))
    ));
    if spec.has_all {
        text.push_str("  --all\n");
    }
    text.push_str(&format!("  {}\n", number_invocation(spec)));
    text
}
