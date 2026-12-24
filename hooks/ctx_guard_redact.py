"""Replaces likely secrets in text with a marker before recall stores it.

A small table of named patterns. Each match is replaced as a whole, or only its value when the
pattern keeps a leading key or header name. The text is first folded the way the excerpt sanitiser
folds it (NFKD, no control or format characters) and is returned as NFKC, so a secret cannot hide
behind a zero-width character that is removed later. Word edges mean ASCII letters, digits and
underscore only, the same in the Rust port, so a combining mark or a superscript next to a token
does not hide it.
Standard library only.
"""

import re
import unicodedata
from typing import NamedTuple

MARKER = "[redacted]"
MIN_VALUE_CHARS = 8
MAX_CODE_CHARS = 1000
BLOCK_BODY_CHARS = 20000
HIDING_CATEGORIES = frozenset({"Cc", "Cf"})
TAG_BLOCK = range(0xE0000, 0xE0080)
QUOTES = "\"'"
KEY_CHARS = frozenset("ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789_.-")
KEY_LOOKBACK = 64
KEY_PREFIX = re.compile(
    r"""(?i)((?:password|passwd|pwd|secret|token|apikey|api[_-]?key|access[_-]?key|private[_-]?key|credential|passphrase)"""
    r"""[A-Za-z0-9_.-]{0,48})(?:\\*["'])?\s*[:=]\s*((?:\\*["'])?)"""
)
SECRET_PARTS = frozenset(
    {
        "password",
        "passwd",
        "pwd",
        "passphrase",
        "secret",
        "secrets",
        "token",
        "tokens",
        "apikey",
        "credential",
        "credentials",
    }
)
SECRET_SUFFIXES = ("password", "passwd", "secret", "apikey")
SECRET_PAIRS = frozenset({("api", "key"), ("access", "key"), ("private", "key")})
PLAIN_LAST_PARTS = frozenset(
    {
        "field",
        "count",
        "list",
        "len",
        "length",
        "type",
        "name",
        "id",
        "ids",
        "path",
        "file",
        "dir",
        "url",
        "uri",
        "label",
        "input",
        "prompt",
        "placeholder",
        "required",
        "min",
        "max",
        "regex",
        "pattern",
        "limit",
        "ttl",
        "expiry",
        "expires",
        "header",
        "env",
        "var",
    }
)
UNQUOTED_VALUE = re.compile(r"""[^\s"',;&]*""")
QUOTED_VALUE = {quote: re.compile(f"[^{quote}\\r\\n]*") for quote in QUOTES}
VALUE_STOPS = frozenset("\"',;&")
PLAIN_ASCII_RUN = re.compile(r"[^\x20-\x7e\t\n\r\x0b\x0c]+")
CODE_WORDS = frozenset({"none", "null", "nil", "true", "false", "undefined"})
CODE_SHAPE = re.compile(
    r"[A-Za-z_]+(?:\.[A-Za-z_]+)*(?:\(.*\)|\[.*\])"
    r"|(?:os|process|self|this|config|settings|env|request|form|args|kwargs|params)"
    r"(?:\.[A-Za-z_][A-Za-z0-9_]*)+(?:[(\[].*)?"
    r"|\$[A-Za-z_][A-Za-z0-9_]*|\$\{[^}]*\}|%[A-Za-z0-9_]+%"
)
BLOCK_START = re.compile(r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-----")
BLOCK_END = re.compile(r"-----END [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-----")
BLOCK_BODY = re.compile(r"[A-Za-z0-9+/=]{40}|Proc-Type:|DEK-Info:")
BLOCK_LINE_END = re.compile(r"[ \t]*(?:[\r\n]|\\+[rn])")
BLOCK_BODY_REACH = 300
BLOCK_END_CHARS = 100
WORD_START = "(?<![A-Za-z0-9_])"


class Pattern(NamedTuple):
    """A named secret shape and the text that replaces a match; \\1 keeps the part before the secret.

    word_start and word_end ask for a non-word character (or the text edge) before and after a match.
    """

    name: str
    regex: re.Pattern
    replacement: str
    word_start: bool = False
    word_end: bool = False


PATTERNS = (
    Pattern(
        "authorization_bearer",
        re.compile(
            r"(?i)(authorization(?:\\*[\"'])?\s*[:=]\s*(?:\\*[\"'])?(?:bearer|basic|token)\s+)[A-Za-z0-9._~+/=-]{8,}"
        ),
        rf"\1{MARKER}",
    ),
    Pattern(
        "url_userinfo",
        re.compile(r"(://[^\s/:@\"'<>]*:)[^\s/\"'<>]+(@)"),
        rf"\1{MARKER}\2",
    ),
    Pattern(
        "url_token",
        re.compile(r"(://)[^\s/:@?#&\"'<>]{20,}(@)"),
        rf"\1{MARKER}\2",
    ),
    Pattern(
        "cli_secret_flag",
        re.compile(
            "(?i)"
            + WORD_START
            + r"(--(?:password|passwd|token|secret|api-key|apikey|api_key)(?:=|\s+))(?:\"[^\"\r\n]*\"|'[^'\r\n]*'|[^\s\"'-][^\s\"']*)"
        ),
        rf"\1{MARKER}",
        True,
    ),
    Pattern(
        "aws_access_key_id",
        re.compile(WORD_START + r"(?:AKIA|ASIA)[A-Z0-9]{16}"),
        MARKER,
        True,
        True,
    ),
    Pattern(
        "github_token",
        re.compile(WORD_START + r"(?:gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,})"),
        MARKER,
        True,
    ),
    Pattern(
        "slack_token",
        re.compile(WORD_START + r"(?:xox[abeprs]|xapp)-[A-Za-z0-9-]{10,}"),
        MARKER,
        True,
    ),
    Pattern("sk_api_key", re.compile(WORD_START + r"sk-[A-Za-z0-9_-]{20,}"), MARKER, True),
    Pattern(
        "jwt",
        re.compile(WORD_START + r"eyJ[A-Za-z0-9_-]{5,}\.eyJ[A-Za-z0-9_-]{5,}\.[A-Za-z0-9_-]{5,}"),
        MARKER,
        True,
    ),
    Pattern(
        "slack_webhook",
        re.compile(r"(hooks\.slack\.com/(?:services|workflows|triggers)/)[A-Za-z0-9/_-]{20,}"),
        rf"\1{MARKER}",
    ),
    Pattern(
        "service_token",
        re.compile(
            WORD_START + r"(?:npm_[A-Za-z0-9]{30,}|[sr]k_(?:live|test)_[A-Za-z0-9]{16,}"
            r"|AIza[A-Za-z0-9_-]{35}|glpat-[A-Za-z0-9_-]{20,}"
            r"|SG\.[A-Za-z0-9_-]{16,}\.[A-Za-z0-9_-]{16,})"
        ),
        MARKER,
        True,
    ),
)


def hides_text(char):
    """True for a control or format character that is not whitespace, or a tag-block character."""
    if ord(char) in TAG_BLOCK:
        return True
    return unicodedata.category(char) in HIDING_CATEGORIES and not char.isspace()


def visible_run(match):
    """The run of unusual characters with hidden ones removed."""
    return "".join(char for char in match.group(0) if not hides_text(char))


def decomposed(text):
    """The text as the excerpt sanitiser will leave it, but with marks kept apart from their letters.

    A letter that a later NFKC would merge with a following mark (P and an acute) would otherwise
    stop a token from matching. Only runs outside plain ASCII are checked one character at a time.
    """
    return PLAIN_ASCII_RUN.sub(visible_run, unicodedata.normalize("NFKD", text))


def is_word(char):
    """True for an ASCII letter, digit or underscore."""
    return char.isascii() and (char.isalnum() or char == "_")


def edges_clean(text, match, pattern):
    """True when the match has the non-word neighbours the pattern asks for."""
    start, end = match.span()
    if pattern.word_start and start > 0 and is_word(text[start - 1]):
        return False
    return not (pattern.word_end and end < len(text) and is_word(text[end]))


def apply_bounded(text, pattern):
    """(text with this pattern's matches that have clean edges replaced, how many)."""
    pieces = []
    copied = at = found = 0
    while match := pattern.regex.search(text, at):
        if edges_clean(text, match, pattern):
            pieces.append(text[copied : match.start()])
            pieces.append(match.expand(pattern.replacement))
            copied = at = match.end()
            found += 1
        else:
            at = match.start() + 1
    pieces.append(text[copied:])
    return "".join(pieces), found


def has_key_body(text, body_start):
    """True when the header ends its line, as in a key file, or key text follows it on the same line."""
    if BLOCK_LINE_END.match(text, body_start):
        return True
    return bool(BLOCK_BODY.search(text, body_start, body_start + BLOCK_BODY_REACH))


def block_end(text, body_start):
    """The END line, or the text end. A header quoted inside a line (a grep pattern, a sentence) has no key
    after it and ends right there, so the text after it stays."""
    found = BLOCK_END.search(text, body_start, body_start + BLOCK_BODY_CHARS + BLOCK_END_CHARS)
    if found and found.start() - body_start <= BLOCK_BODY_CHARS:
        return found.end()
    return len(text) if has_key_body(text, body_start) else body_start


def redact_blocks(text):
    """(text with each private key block replaced, how many)."""
    pieces = []
    copied = found = 0
    while header := BLOCK_START.search(text, copied):
        pieces.append(text[copied : header.start()])
        pieces.append(MARKER)
        copied = block_end(text, header.end())
        found += 1
    pieces.append(text[copied:])
    return "".join(pieces), found


def key_parts(name):
    """The lowercase words of a key name, split on any non-alphanumeric character and on camelCase edges."""
    parts, current = [], ""
    for index, char in enumerate(name):
        if not (char.isascii() and char.isalnum()):
            parts, current = flush_part(parts, current), ""
        elif current and starts_new_word(name, index):
            parts, current = flush_part(parts, current), char
        else:
            current += char
    return flush_part(parts, current)


def flush_part(parts, current):
    """parts with the finished word added when it is not empty."""
    return parts + [current.lower()] if current else parts


def starts_new_word(name, index):
    """True when the upper-case letter at index begins a camelCase word (aB, or the last capital of ABc)."""
    char, before = name[index], name[index - 1]
    if not char.isupper():
        return False
    if before.islower() or before.isdigit():
        return True
    after = name[index + 1] if index + 1 < len(name) else ""
    return before.isupper() and after.islower()


def names_a_secret(parts):
    """True when a word of the key (or an api/access/private + key pair) names a secret."""
    if any(part in SECRET_PARTS or part.endswith(SECRET_SUFFIXES) for part in parts):
        return True
    return any(pair in SECRET_PAIRS for pair in zip(parts, parts[1:]))


def is_secret_key(name):
    """True for a key whose words name a secret, unless its last word says it is not the secret itself."""
    parts = key_parts(name)
    return bool(parts) and parts[-1] not in PLAIN_LAST_PARTS and names_a_secret(parts)


def key_name(text, match):
    """The whole key name around the matched secret word, reaching back over the characters before it."""
    first = match.start(1)
    floor = max(0, first - KEY_LOOKBACK)
    while first > floor and text[first - 1] in KEY_CHARS:
        first -= 1
    return text[first : match.end(1)]


def looks_like_code(value):
    """True when the whole value is a call, an index, an object attribute, a variable or a code word."""
    return value.lower() in CODE_WORDS or CODE_SHAPE.fullmatch(value) is not None


def value_after(text, start, quote):
    """The value that starts at start: up to the closing quote, or one run with no space or separator.

    quote is the opening quote as written. An escaped one (JSON inside JSON) closes with an escaped one.
    """
    if not quote:
        return UNQUOTED_VALUE.match(text, start).group(0)
    value = QUOTED_VALUE[quote[-1]].match(text, start).group(0)
    return value.rstrip("\\") if len(quote) > 1 else value


def resolve_value(text, start, quote):
    """(start, value, quote) of the value; an empty quoted value glued to more characters counts as a bare one."""
    value = value_after(text, start, quote)
    glued = text[start + 1 : start + 2]
    closes_empty = bool(quote) and not value and text[start : start + 1] == quote[-1]
    if closes_empty and glued and not glued.isspace() and glued not in VALUE_STOPS:
        return resolve_value(text, start + 1, "")
    return start, value, quote


def looks_like_folder(value):
    return value == "~" or value.startswith("~/") or (value.startswith("/") and "/" in value[1:])


def is_shell_folder(text, name, name_end, value):
    """True for the shell's PWD=/some/path. After a semicolon it is the password of a connection string."""
    after_semicolon = text.endswith((";", "; "), 0, name_end - len(name))
    return name == "PWD" and not after_semicolon and looks_like_folder(value)


def is_token_count(name, value):
    """True for max_tokens=200000000."""
    return key_parts(name)[-1] == "tokens" and value.isascii() and value.isdigit()


def is_plain_value(text, name, name_end, value):
    return is_token_count(name, value) or is_shell_folder(text, name, name_end, value)


def value_is_secret(text, start, value, quote):
    """True when the value is long enough, is not already a marker, and a bare one does not read as code."""
    if len(value) < MIN_VALUE_CHARS or text.startswith(MARKER, start):
        return False
    return bool(quote) or len(value) > MAX_CODE_CHARS or not looks_like_code(value)


def redact_key_values(text):
    """(text with the value after each secret-looking key replaced, how many)."""
    pieces = []
    copied = at = found = 0
    while prefix := KEY_PREFIX.search(text, at):
        at = prefix.start() + 1
        name = key_name(text, prefix)
        if not is_secret_key(name):
            continue
        start, value, quote = resolve_value(text, prefix.end(), prefix.group(2))
        if value_is_secret(text, start, value, quote) and not is_plain_value(
            text, name, prefix.end(1), value
        ):
            pieces.append(text[copied:start])
            pieces.append(MARKER)
            copied = at = start + len(value)
            found += 1
    pieces.append(text[copied:])
    return "".join(pieces), found


def redact(text):
    """(text with likely secrets replaced by MARKER, how many were replaced)."""
    text, total = redact_blocks(decomposed(text))
    for pattern in PATTERNS:
        text, found = apply_bounded(text, pattern)
        total += found
    text, found = redact_key_values(text)
    return unicodedata.normalize("NFKC", text), total + found
