//! Finds secrets by their form and by the name before them. Every search goes
//! forward only, so that the time grows in line with the length of the text.

use std::ops::Range;

const GONE: &str = "[REDACTED]";

/// Key prefixes, and whether the rest may hold `_` and `-`.
const PREFIXES: [(&str, bool); 24] = [
    ("ghp_", false),
    ("gho_", false),
    ("ghu_", false),
    ("ghs_", true),
    ("ghr_", false),
    ("github_pat_", true),
    ("sk-", true),
    ("sk_live_", true),
    ("sk_test_", true),
    ("rk_live_", true),
    ("whsec_", true),
    ("xoxa-", true),
    ("xoxb-", true),
    ("xoxp-", true),
    ("xoxr-", true),
    ("xoxs-", true),
    ("AIza", true),
    ("glpat-", true),
    ("npm_", false),
    ("pypi-", true),
    ("hf_", false),
    ("shpat_", false),
    ("AKIA", false),
    ("ASIA", false),
];

/// The fewest characters after a prefix, and in a bearer token.
const MIN_KEY: usize = 16;
const MIN_BEARER: usize = 8;

const NAMES: [&str; 5] = ["TOKEN", "SECRET", "PASSWORD", "API_KEY", "APIKEY"];

/// The types that may stand between a name and its value.
const TYPES: [&str; 4] = ["&str", "str", "string", "String"];

struct Found {
    at: Range<usize>,
    code: &'static str,
}

/// How a value after a name is read. `Plain` knows no quote that is escaped
/// after a string prefix, and a type only with a blank before its `=`.
#[derive(Clone, Copy, PartialEq)]
enum Reading {
    Plain,
    Full,
}

/// The text with each secret replaced, and how many of each kind there were.
pub(crate) fn mask(text: &str) -> (String, Vec<(&'static str, u64)>) {
    let mut found = Vec::new();
    private_keys(text, &mut found);
    passwords_in_addresses(text, &mut found);
    // What `Full` takes for the start of a string may be the end of one, and
    // would then hide the next name. So the words are read `Plain` too, and
    // what that finds is hidden unless `Full` read the same word.
    let full = words(text, Reading::Full);
    let plain = words(text, Reading::Plain)
        .into_iter()
        .filter(|(word, _)| full.binary_search_by_key(word, |(read, _)| *read).is_err())
        .filter_map(|(_, secret)| secret)
        .collect::<Vec<_>>();
    found.extend(full.into_iter().filter_map(|(_, secret)| secret));
    found.extend(plain);
    found.sort_by_key(|secret| secret.at.start);

    let mut safe = String::with_capacity(text.len());
    let mut counts: Vec<(&str, u64)> = Vec::new();
    let mut done = 0;
    for Found { at, code } in found {
        if at.start < done {
            // Part of the secret before it, or reaching beyond it.
            done = done.max(at.end);
            continue;
        }
        safe.push_str(&text[done..at.start]);
        safe.push_str(GONE);
        done = at.end;
        match counts.iter_mut().find(|(known, _)| *known == code) {
            Some((_, count)) => *count += 1,
            None => counts.push((code, 1)),
        }
    }
    safe.push_str(&text[done..]);
    (safe, counts)
}

/// Where the run of bytes that are `wanted` ends.
fn run_end(text: &str, from: usize, wanted: impl Fn(u8) -> bool) -> usize {
    let rest = &text.as_bytes()[from..];
    from + rest
        .iter()
        .position(|&byte| !wanted(byte))
        .unwrap_or(rest.len())
}

fn is_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-'
}

fn is_blank(byte: u8) -> bool {
    byte == b' ' || byte == b'\t'
}

/// Past blanks, and past the `\` that continues a line.
fn past_blanks(text: &str, mut from: usize) -> usize {
    loop {
        from = run_end(text, from, is_blank);
        let rest = &text[from..];
        let Some(next) = ["\\\n", "\\\r\n"]
            .iter()
            .find(|end| rest.starts_with(**end))
        else {
            return from;
        };
        from += next.len();
    }
}

/// A block that has no end line is masked to the end of the text.
fn private_keys(text: &str, found: &mut Vec<Found>) {
    let dashes = "-".repeat(5);
    let begin = format!("{dashes}BEGIN ");
    let end = format!("{dashes}END ");
    // The length of a header such as `RSA PRIVATE KEY-----`.
    let header = |from: usize| {
        let label = run_end(text, from, |byte| byte == b' ' || byte.is_ascii_uppercase());
        let name = &text[from..label];
        let private = name.ends_with("PRIVATE KEY") || name.ends_with("PRIVATE KEY BLOCK");
        (private && text[label..].starts_with(&dashes)).then_some(label + dashes.len() - from)
    };
    let mut done = 0;
    for (at, _) in text.match_indices(&begin) {
        if at < done {
            continue;
        }
        let Some(length) = header(at + begin.len()) else {
            continue;
        };
        let body = at + begin.len() + length;
        done = text[body..]
            .match_indices(&end)
            .find_map(|(last, _)| {
                let from = body + last + end.len();
                header(from).map(|length| from + length)
            })
            .unwrap_or(text.len());
        found.push(Found {
            at: at..done,
            code: "private_key",
        });
    }
}

/// The password of `scheme://user:password@host`, also with the slashes
/// escaped as in JSON.
fn passwords_in_addresses(text: &str, found: &mut Vec<Found>) {
    for separator in ["://", r":\/\/"] {
        for (at, _) in text.match_indices(separator) {
            let from = at + separator.len();
            let end = run_end(text, from, |byte| {
                !byte.is_ascii_whitespace() && !b"/?#\"'<>".contains(&byte)
            });
            let authority = &text[from..end];
            if let Some(host) = authority.rfind('@')
                && let Some(colon) = authority[..host].find(':')
                && colon + 1 < host
            {
                found.push(Found {
                    at: from + colon + 1..from + host,
                    code: "url_password",
                });
            }
        }
    }
}

/// Looks at each word once, for what starts there or follows it. Gives, in
/// order, each word with a secret or a value that was read, and the secret.
fn words(text: &str, reading: Reading) -> Vec<(usize, Option<Found>)> {
    let mut found = Vec::new();
    let bytes = text.as_bytes();
    let mut done = 0;
    let mut start = 0;
    while start < bytes.len() {
        if !is_word(bytes[start]) {
            start += 1;
            continue;
        }
        let end = run_end(text, start, is_word);
        if start >= done {
            let word = after_escape(text, start, end);
            let secret = key(text, word, end)
                .or_else(|| bearer(text, word, end))
                .map(Some)
                .or_else(|| named(text, word, end, reading))
                // `\token` is a whole name, not a tab and `oken`.
                .or_else(|| named(text, start, end, reading));
            if let Some(secret) = secret {
                if let Some(secret) = &secret {
                    done = secret.at.end;
                }
                found.push((start, secret));
            }
        }
        start = end;
    }
    found
}

/// Where a word starts without the end of an escape before it: the `n` of
/// `\n`, the `32m` of a colour code or the two digits of `%3D`.
fn after_escape(text: &str, start: usize, end: usize) -> usize {
    let word = &text.as_bytes()[start..end];
    let skip = match text.as_bytes()[..start].last() {
        Some(b'\\') if b"nrt".contains(&word[0]) => 1,
        Some(b'[' | b';') => {
            let digits = word.iter().take_while(|byte| byte.is_ascii_digit()).count();
            match word.get(digits) {
                Some(b'm' | b'K') => digits + 1,
                _ => 0,
            }
        }
        Some(b'%') if word.len() > 2 && word[..2].iter().all(u8::is_ascii_hexdigit) => 2,
        _ => 0,
    };
    start + skip
}

/// A key with a known prefix, or a web token.
fn key(text: &str, start: usize, end: usize) -> Option<Found> {
    let word = &text[start..end];
    let code = if PREFIXES.iter().any(|&(prefix, dashed)| {
        word.strip_prefix(prefix).is_some_and(|rest| {
            let plain = rest.bytes().take_while(u8::is_ascii_alphanumeric).count();
            let length = if dashed { rest.len() } else { plain };
            // An access key id is in capitals, unlike most long names.
            let capitals = !prefix.ends_with("IA") || !rest.bytes().any(|b| b.is_ascii_lowercase());
            length >= MIN_KEY && capitals
        })
    }) {
        "key_prefix"
    } else if word.starts_with("eyJ") {
        let second = dotted(text, end)?;
        // The signature may be empty, but its dot is there.
        text[second..].starts_with('.').then_some("web_token")?
    } else {
        return None;
    };
    let mut last = end;
    while let Some(next) = dotted(text, last) {
        last = next;
    }
    if code == "web_token" && text[last..].starts_with('.') {
        last += 1;
    }
    Some(Found {
        at: start..last,
        code,
    })
}

/// Where a further part such as `.abc` ends.
fn dotted(text: &str, from: usize) -> Option<usize> {
    let part = text[from..].starts_with('.').then_some(from + 1)?;
    let end = run_end(text, part, is_word);
    (end > part).then_some(end)
}

fn bearer(text: &str, start: usize, end: usize) -> Option<Found> {
    let from = run_end(text, end, is_blank);
    if from == end || !text[start..end].eq_ignore_ascii_case("bearer") {
        return None;
    }
    let last = run_end(text, from, |byte| {
        byte.is_ascii_alphanumeric() || b"._~+/=-".contains(&byte)
    });
    let token = &text[from..last];
    // A word such as `tokens` is not one.
    let random = !token.bytes().all(|byte| byte.is_ascii_alphabetic());
    (token.len() >= MIN_BEARER && random).then_some(Found {
        at: from..last,
        code: "bearer_token",
    })
}

fn spelled(name: &str) -> String {
    name.to_ascii_uppercase().replace('-', "_")
}

/// Whether a value under this name is masked in a text. For a caller that
/// holds the value apart from its name.
pub fn names_a_secret(name: &str) -> bool {
    let name = spelled(name);
    NAMES.iter().any(|known| name.contains(known))
}

/// The value in `NAME=value`, `name: value`, `--name value` and JSON. `None`
/// if there is no value, and `Some(None)` if the value is harmless.
fn named(text: &str, start: usize, end: usize, reading: Reading) -> Option<Option<Found>> {
    let name = spelled(&text[start..end]);
    if !names_a_secret(&name) {
        return None;
    }
    let rest = |at: usize| &text[at..];
    // The quote that closes a name in JSON, which may be escaped.
    let mut at = run_end(text, end, |byte| byte == b'\\');
    let quoted = rest(at).starts_with(['"', '\'']);
    // Without a quote after the name, one right before it may still be open.
    let before = if quoted { "" } else { &text[..start] };
    at += usize::from(quoted);
    // As in `env["API_KEY"] = …`.
    at += usize::from(rest(at).starts_with(']'));
    at = run_end(text, at, is_blank);
    let separator = [":=", "+=", "?=", "=>", "===", "==", "=", ":"]
        .into_iter()
        .find(|separator| rest(at).starts_with(separator) && !rest(at).starts_with("::"));
    let flag = separator.is_none()
        && text[start..end].starts_with("--")
        && text[end..].starts_with([' ', '\t']);
    let at = match separator {
        Some(separator) => past_blanks(text, at + separator.len()),
        None if flag => past_blanks(text, end),
        None => return None,
    };
    // The next flag or a redirection, not a value.
    // A long value may start with one dash.
    let option = rest(at).starts_with('-')
        && (rest(at).starts_with("--") || value_at(text, before, at, reading).len() < MIN_KEY);
    if flag && (option || rest(at).starts_with(['<', '|', '>', '&'])) {
        return None;
    }
    let mut value = value_at(text, before, at, reading);
    // Before the scheme words, which may also follow a type.
    if reading == Reading::Full
        && separator == Some(":")
        && let Some(typed) = typed_value(text, before, at)
        // One such as `str=abc` is masked whole.
        && typed.end > value.end
    {
        value = typed;
    }
    let first = &text[value.clone()];
    if ["bearer", "basic", "token"]
        .iter()
        .any(|scheme| first.eq_ignore_ascii_case(scheme))
    {
        // A quoted value never ends before a blank.
        if text[value.end..].starts_with([' ', '\t']) {
            value = value_at(text, before, run_end(text, value.end, is_blank), reading);
        } else if !name.contains("PASSWORD") {
            // As in `"token_type": "bearer"`.
            return Some(None);
        }
    } else if reading == Reading::Plain && separator == Some(":") && TYPES.contains(&first) {
        // As in `password: str = "…"`.
        let equals = run_end(text, value.end, is_blank);
        if text[equals..].starts_with('=') {
            value = value_at(text, before, run_end(text, equals + 1, is_blank), reading);
        }
    }
    let secret = &text[value.clone()];
    let empty = ["null", "true", "false", "None", "nil"];
    let harmless = secret.bytes().all(|byte| b"{}[]()|<>&".contains(&byte))
        // A count such as `token_count = 12`, or JSON such as `"token": null`.
        || (!name.contains("PASSWORD")
            && (secret.bytes().all(|byte| byte.is_ascii_digit())
                || (value.start == at && empty.contains(&secret))))
        || secret
            .strip_prefix(GONE.trim_end_matches(']'))
            .is_some_and(|left| left.bytes().all(|byte| b"],;)}".contains(&byte)));
    Some((!harmless).then_some(Found {
        at: value,
        code: "named_value",
    }))
}

/// The value after a type, as in `password: str = "…"`.
fn typed_value(text: &str, before: &str, from: usize) -> Option<Range<usize>> {
    let end = run_end(text, from, |byte| {
        byte == b'&' || byte.is_ascii_alphabetic()
    });
    let equals = past_blanks(text, end);
    if !TYPES.contains(&&text[from..end]) || !text[equals..].starts_with('=') {
        return None;
    }
    let after = run_end(text, equals, |byte| byte == b'=');
    let from = past_blanks(text, after);
    Some(value_at(text, before, from, Reading::Full))
}

/// Where a quoted value ends: at the quote that is escaped as often as the
/// opening one, `escapes` backslashes, or else at the end of the line.
fn closing(text: &str, from: usize, quote: u8, escapes: usize) -> usize {
    let mut slashes = 0;
    for (at, &byte) in text.as_bytes().iter().enumerate().skip(from) {
        if byte == b'\n' {
            return at;
        }
        if byte == quote && slashes % (2 * (escapes + 1)) == escapes {
            return at - escapes;
        }
        slashes = if byte == b'\\' { slashes + 1 } else { 0 };
    }
    text.len()
}

/// Where a value in triple quotes ends: at the first of those quotes that no
/// backslash escapes, or else at the end of the text.
fn closing_triple(text: &str, from: usize, quotes: &str) -> usize {
    let mut slashes = 0;
    for (at, &byte) in text.as_bytes().iter().enumerate().skip(from) {
        if slashes % 2 == 0 && text.as_bytes()[at..].starts_with(quotes.as_bytes()) {
            return at;
        }
        slashes = if byte == b'\\' { slashes + 1 } else { 0 };
    }
    text.len()
}

/// A quoted value ends at its quote or line, one in triple quotes at those or
/// at the end of the text, and any other at a blank or quote. The `f` of `f"…"`
/// and the like is not part of it. `before` is what stands before the name.
fn value_at(text: &str, before: &str, from: usize, reading: Reading) -> Range<usize> {
    let mut open = run_end(text, from, |byte| byte == b'\\');
    let mut escapes = open - from;
    let prefix = text.as_bytes()[open..]
        .iter()
        .take(3)
        .take_while(|byte| b"bfruBFRUL$#@".contains(byte))
        .count();
    // The quote may be escaped between the prefix and itself, as in `f\"…\"`.
    let quote = run_end(text, open + prefix, |byte| byte == b'\\');
    if matches!(text.as_bytes().get(quote), Some(b'"' | b'\''))
        && (reading == Reading::Full || quote == open + prefix)
    {
        // An escaped quote like the one before the name closes that string.
        let closes = quote > open + prefix
            && before
                .strip_suffix(&text[open + prefix..=quote])
                .is_some_and(|rest| !rest.ends_with('\\'));
        if !closes {
            if quote > open + prefix {
                escapes = quote - open - prefix;
            }
            open = quote;
        }
    }
    let triple = ["\"\"\"", "'''"]
        .into_iter()
        .find(|quotes| escapes == 0 && text[open..].starts_with(quotes));
    if let Some(quotes) = triple {
        let inside = open + quotes.len();
        return inside..closing_triple(text, inside, quotes);
    }
    match text.as_bytes().get(open) {
        Some(&quote @ (b'"' | b'\'')) => open + 1..closing(text, open + 1, quote, escapes),
        _ => {
            let end = run_end(text, from, |byte| {
                !byte.is_ascii_whitespace() && byte != b'"' && byte != b'\''
            });
            let value = text[from..end].trim_end_matches([',', ';', ')', '}', ']']);
            // Punctuation alone stays whole, to be seen as such.
            let length = if value.is_empty() {
                end - from
            } else {
                value.len()
            };
            from..from + length
        }
    }
}
