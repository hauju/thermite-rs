//! Scrub event fields and secrets embedded in text before storage and grouping. Field names
//! also apply to assignments and query strings, except in stack frame source lines. Credentials,
//! private keys, URL passwords and payment cards are recognized by shape even in source.

use std::ops::Range;
use std::sync::LazyLock;

use regex::{Match, Regex};
use serde_json::Value;

/// What a scrubbed value is replaced with — the marker upstream Sentry uses.
pub const FILTERED: &str = "[Filtered]";

/// Keys scrubbed throughout the payload, except for numeric token counts.
///
/// Matching is case-insensitive, ignores `-`/`_`, and fires on substrings, so one `api_key`
/// entry catches `X-Api-Key` and `apikey`, `cookie` catches `Set-Cookie` and `cookies`, and
/// `token` catches `access_token`. Extended (never replaced) via `THERMITE_SCRUB_FIELDS`.
const DEFAULT_DENYLIST: &[&str] = &[
    "password",
    "passwd",
    "secret",
    "token",
    "api_key",
    "authorization",
    "cookie",
    "session",
    "credentials",
    "private_key",
];

/// The denylist pre-normalized for matching, built once at startup.
#[derive(Debug, Clone)]
pub struct ScrubList(Vec<String>);

impl ScrubList {
    /// The default denylist plus `extra` entries (from `THERMITE_SCRUB_FIELDS`). Entries that
    /// normalize to nothing are dropped — an empty pattern would match every key.
    pub fn new<'a>(extra: impl IntoIterator<Item = &'a str>) -> Self {
        Self(
            DEFAULT_DENYLIST
                .iter()
                .copied()
                .chain(extra)
                .map(normalize)
                .filter(|entry| !entry.is_empty())
                .collect(),
        )
    }

    fn matches(&self, key: &str, number: bool) -> bool {
        let count = number
            && key
                .split(|c: char| !c.is_alphanumeric())
                .any(|part| part.eq_ignore_ascii_case("tokens"));
        let entries = if count {
            &self.0[DEFAULT_DENYLIST.len()..]
        } else {
            &self.0[..]
        };
        // Inline names are slices of the message. Compare without allocating a normalized
        // copy for every word followed by a colon or equals sign.
        let mut bytes = key.bytes().filter(|b| !matches!(b, b'-' | b'_' | b' '));
        while let Some(first) = bytes.next() {
            if entries.iter().any(|entry| {
                first.eq_ignore_ascii_case(&entry.as_bytes()[0])
                    && bytes
                        .clone()
                        .take(entry.len() - 1)
                        .map(|b| b.to_ascii_lowercase())
                        .eq(entry.bytes().skip(1))
            }) {
                return true;
            }
        }
        false
    }

    /// Whether `key` is the secret's own name rather than one that mentions it: `access_token`
    /// and `session_id`, but not `session.rs` or `InvalidTokenError`.
    fn names_secret(&self, key: &str) -> bool {
        let reversed = key
            .bytes()
            .rev()
            .filter(|b| !matches!(b, b'-' | b'_' | b' '));
        self.0.iter().map(String::as_str).chain(["id"]).any(|end| {
            reversed
                .clone()
                .take(end.len())
                .map(|b| b.to_ascii_lowercase())
                .eq(end.bytes().rev())
        })
    }
}

fn normalize(key: &str) -> String {
    key.to_ascii_lowercase().replace(['-', '_', ' '], "")
}

/// Replaces matching fields wholesale, including headers sent as `[["Name", "value"]]`
/// pairs. In other strings only the secret itself is replaced.
pub fn scrub(payload: &mut Value, list: &ScrubList) {
    walk(payload, list, None);
}

fn walk(payload: &mut Value, list: &ScrubList, field: Option<&str>) {
    match payload {
        Value::Object(map) => {
            for (key, value) in map.iter_mut() {
                if list.matches(key, value.is_number()) {
                    *value = Value::String(FILTERED.into());
                } else if field.is_none() && key == "fingerprint" && value.is_array() {
                    // The SDK's grouping key is opaque, even when a part looks like an assignment.
                    continue;
                } else {
                    walk(value, list, Some(key));
                }
            }
        }
        Value::Array(items) => {
            for item in items.iter_mut() {
                if let Value::Array(pair) = item
                    && let [Value::String(key), value] = &mut pair[..]
                    && list.matches(key, value.is_number())
                {
                    *value = Value::String(FILTERED.into());
                }
                walk(item, list, field);
            }
        }
        Value::String(text) => {
            // A hyphenated UUID can start with what looks like a complete card number.
            if matches!(field, Some("event_id" | "trace_id" | "debug_id"))
                && uuid::Uuid::try_parse(text).is_ok()
            {
                return;
            }
            scrub_text(
                text,
                list,
                matches!(field, Some("context_line" | "pre_context" | "post_context")),
            );
        }
        _ => {}
    }
}

// Keep unbounded searches separate. With a shorter alternative in the same find_iter,
// every short match could retry a missing PEM footer or JWT signature to the end of the input.
static PEM: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?s)-----BEGIN (?:[A-Z0-9]+ )*PRIVATE KEY-----",
        r".*?-----END (?:[A-Z0-9]+ )*PRIVATE KEY-----",
    ))
    .unwrap()
});
// Tokens start a word: `keyJson.parse.value` and `task_test_connection` are code.
static JWT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?-u:\b)eyJ[A-Za-z0-9_-]{7,}\.[A-Za-z0-9_-]{4,}\.[A-Za-z0-9_-]{4,}").unwrap()
});
static TOKEN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?-u:\b)(?:(?:AKIA|ASIA)[A-Z0-9]{16}",
        // oxidt-crypto encodes 32 random bytes as unpadded base64url.
        r"|oat_[A-Za-z0-9_-]{43}",
        r"|(?:gh[pousr]_|github_pat_|[sr]k_(?:live|test)_|xox[bparse]-)[A-Za-z0-9_-]{8,})",
    ))
    .unwrap()
});
static AUTH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i-u:\b(?:authorization:[ \t]*)?(?:bearer|basic))[ \t]+[A-Za-z0-9._~+/-]+=*")
        .unwrap()
});
static USERINFO: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"://[^:/@?#\s]*:[^@/?#\s]+@").unwrap());
static CARD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b[0-9](?:[ -]?[0-9]){12,18}\b").unwrap());
static NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?:"[\w. -]+"|'[\w. -]+'|[\w.-]+)[ \t]*[=:][ \t]*"#).unwrap());

fn scrub_text(text: &mut String, list: &ScrubList, source: bool) {
    scrub_shapes(text);
    if source || !text.contains(['=', ':']) {
        return;
    }
    let changed = redact(text, &NAME, |s, m| {
        let name = m.as_str().trim_end();
        let key = name[..name.len() - 1].trim_end().trim_matches(['"', '\'']);
        let rest = &s[m.end()..];
        let colon = name.ends_with(':');
        // Neither the URL scheme, a username like "token" nor a path like `session::record`
        // names a field.
        if colon
            && (rest.starts_with(':') || rest.starts_with("//") || rest.starts_with("[Filtered]@"))
        {
            return None;
        }
        // `max_tokens=4096` is a count here too.
        let digits = rest.trim_start_matches(|c: char| c.is_ascii_digit());
        let number = digits.len() < rest.len() && !digits.starts_with(char::is_alphanumeric);
        if !list.matches(key, number) {
            return None;
        }
        // Unquoted, a colon also follows file names (`session.rs:42`) and error types.
        if colon && !name.starts_with(['"', '\'']) && !list.names_secret(key) {
            return None;
        }

        let start = m.end();
        // The shape pass already removed the credential. Keep the scheme, including
        // inside a quoted Authorization header.
        let unquoted = rest.trim_start_matches(['"', '\'']);
        let scheme = unquoted.split(|c: char| !c.is_ascii_alphabetic()).next()?;
        if (scheme.eq_ignore_ascii_case("bearer") || scheme.eq_ignore_ascii_case("basic"))
            && unquoted[scheme.len()..].trim_start().starts_with(FILTERED)
        {
            return None;
        }
        if let Some(quote @ (b'"' | b'\'')) = rest.bytes().next() {
            let mut bytes = rest.bytes().enumerate().skip(1);
            while let Some((i, b)) = bytes.next() {
                if b == quote {
                    return Some(start + 1..start + i);
                }
                if b == b'\\' {
                    bytes.next();
                }
            }
            return Some(start + 1..s.len());
        }

        let end = rest
            .find(|c: char| c.is_whitespace() || "&;#,\"'<>)}".contains(c))
            .unwrap_or(rest.len());
        let mut value = rest[..end].trim_end_matches(['.', '!']);
        while value.ends_with(']') && !value.ends_with(FILTERED) {
            value = &value[..value.len() - 1];
        }
        // A colon often introduces an explanation ("invalid token: expected 3 parts").
        if colon && value.chars().all(char::is_alphabetic) {
            return None;
        }
        Some(start..start + value.len())
    });
    // Removing an assignment can expose a boundary, as in "password=a1 4111111111111111".
    if changed {
        scrub_shapes(text);
    }
}

fn scrub_shapes(text: &mut String) {
    redact(text, &PEM, |_, m| Some(m.range()));
    redact(text, &USERINFO, |_, m| {
        let colon = m.as_str()[3..].find(':')?;
        Some(m.start() + 4 + colon..m.end() - 1)
    });
    redact(text, &AUTH, |s, m| {
        let (_, value) = m.as_str().rsplit_once([' ', '\t'])?;
        // In "bearer token=abc" the assignment owns the value.
        if value.ends_with('=')
            && s[m.end()..]
                .starts_with(|c: char| c.is_alphanumeric() || matches!(c, '[' | '"' | '\''))
        {
            return None;
        }
        let credential = value.trim_end_matches('.');
        // Short words after the scheme are usually prose ("basic support", "Bearer JWT").
        if credential.len() < 16
            && credential.bytes().all(|b| b.is_ascii_alphabetic())
            && (credential.len() < 8 || !credential.bytes().skip(1).any(|b| b.is_ascii_uppercase()))
            && !m.as_str().contains(':')
        {
            return None;
        }
        let start = m.end() - value.len();
        Some(start..start + credential.len())
    });
    redact(text, &JWT, |_, m| Some(m.range()));
    redact(text, &TOKEN, |_, m| Some(m.range()));
    redact(text, &CARD, |s, m| {
        // A word boundary also occurs at a separator inside a longer number.
        if matches!(&s.as_bytes()[..m.start()], [.., b'0'..=b'9', b' ' | b'-'])
            || matches!(&s.as_bytes()[m.end()..], [b' ' | b'-', b'0'..=b'9', ..])
        {
            return None;
        }
        card(m.as_str()).then(|| m.range())
    });
}

/// Copy only on the first replacement. A quoted value can span other apparent assignments,
/// so skip their names before looking for another closing quote.
fn redact(
    text: &mut String,
    pattern: &Regex,
    secret: impl Fn(&str, Match<'_>) -> Option<Range<usize>>,
) -> bool {
    let mut out = String::new();
    let mut copied = 0;
    for m in pattern.find_iter(text) {
        if m.start() < copied {
            continue;
        }
        if let Some(range) = secret(text, m)
            && !range.is_empty()
            && &text[range.clone()] != FILTERED
        {
            out.push_str(&text[copied..range.start]);
            out.push_str(FILTERED);
            copied = range.end;
        }
    }
    if copied != 0 {
        out.push_str(&text[copied..]);
        *text = out;
    }
    copied != 0
}

fn card(value: &str) -> bool {
    let digits = value.bytes().filter(u8::is_ascii_digit).map(|b| b - b'0');
    let prefix = digits
        .clone()
        .take(4)
        .fold(0u16, |n, d| n * 10 + u16::from(d));
    let len = digits.clone().count();
    let issuer = match prefix {
        4000..=4999 => matches!(len, 13 | 16 | 19), // Visa
        5100..=5599 | 2221..=2720 => len == 16,     // Mastercard
        3400..=3499 | 3700..=3799 => len == 15,     // Amex
        3000..=3059 | 3600..=3699 | 3800..=3999 => len == 14, // Diners Club
        6011 | 6440..=6499 | 6500..=6599 | 6200..=6299 | 3528..=3589 => len >= 16, // Discover, UnionPay, JCB
        _ => false,
    };
    // Luhn doubles every second digit, starting just left of the check digit.
    let sum = digits
        .rev()
        .enumerate()
        .map(|(i, d)| {
            if i % 2 == 0 {
                d
            } else if d >= 5 {
                d * 2 - 9
            } else {
                d * 2
            }
        })
        .sum::<u8>();
    issuer && sum.is_multiple_of(10)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn scrubbed(mut payload: Value) -> Value {
        scrub(&mut payload, &ScrubList::new([]));
        payload
    }

    #[test]
    fn filters_denylisted_keys() {
        let payload = scrubbed(json!({"password": "hunter2", "message": "boom"}));
        assert_eq!(payload["password"], FILTERED);
        assert_eq!(payload["message"], "boom");
    }

    #[test]
    fn matching_ignores_case_and_separators() {
        let payload = scrubbed(json!({
            "X-Api-Key": "k",
            "Set-Cookie": "s=1",
            "AUTHORIZATION": "Bearer x"
        }));
        assert_eq!(payload["X-Api-Key"], FILTERED);
        assert_eq!(payload["Set-Cookie"], FILTERED);
        assert_eq!(payload["AUTHORIZATION"], FILTERED);
    }

    #[test]
    fn matching_fires_on_substrings() {
        let payload = scrubbed(json!({
            "access_token": "t",
            "user_password": "p",
            "client_secret": "c"
        }));
        assert_eq!(payload["access_token"], FILTERED);
        assert_eq!(payload["user_password"], FILTERED);
        assert_eq!(payload["client_secret"], FILTERED);
    }

    #[test]
    fn walks_nested_objects() {
        let payload = scrubbed(json!({
            "request": {
                "headers": {"Authorization": "Bearer x", "Accept": "application/json"},
                "url": "https://example.com"
            }
        }));
        assert_eq!(payload["request"]["headers"]["Authorization"], FILTERED);
        assert_eq!(payload["request"]["headers"]["Accept"], "application/json");
        assert_eq!(payload["request"]["url"], "https://example.com");
    }

    #[test]
    fn matching_key_replaces_whole_value() {
        // `cookies` matches the `cookie` entry, so the entire object goes — every cookie is a
        // session credential, walking inside it would keep the names and lose nothing worth
        // keeping.
        let payload = scrubbed(json!({
            "request": {"cookies": {"session": "abc", "theme": "dark"}}
        }));
        assert_eq!(payload["request"]["cookies"], FILTERED);
    }

    #[test]
    fn filters_header_pair_lists() {
        let payload = scrubbed(json!({
            "request": {"headers": [["Authorization", "Bearer x"], ["Accept", "json"]]}
        }));
        assert_eq!(payload["request"]["headers"][0][1], FILTERED);
        assert_eq!(payload["request"]["headers"][1][1], "json");
    }

    #[test]
    fn keeps_grouping_fields_untouched() {
        let payload = scrubbed(json!({
            "exception": {"values": [{"type": "ValueError", "value": "boom"}]},
            "fingerprint": ["{{ default }}"],
            "logentry": {"message": "it broke"}
        }));
        assert_eq!(payload["exception"]["values"][0]["value"], "boom");
        assert_eq!(payload["fingerprint"][0], "{{ default }}");
        assert_eq!(payload["logentry"]["message"], "it broke");
    }

    #[test]
    fn extra_entries_extend_the_denylist() {
        let list = ScrubList::new(["ssn"]);
        let mut payload = json!({"ssn": "123-45-6789", "password": "p"});
        scrub(&mut payload, &list);
        assert_eq!(payload["ssn"], FILTERED);
        assert_eq!(payload["password"], FILTERED);
    }

    #[test]
    fn empty_extra_entries_are_dropped() {
        // A stray comma in THERMITE_SCRUB_FIELDS must not become a match-everything pattern.
        let list = ScrubList::new(["", "  "]);
        let mut payload = json!({"message": "fine"});
        scrub(&mut payload, &list);
        assert_eq!(payload["message"], "fine");
    }

    fn check(input: &str, expected: &str) {
        let once = scrubbed(json!(input));
        assert_eq!(once, expected, "{input}");
        assert_eq!(scrubbed(once), expected, "second pass over {input}");
    }

    #[test]
    fn schemes_keep_their_spelling_and_leave_prose_alone() {
        check(
            "Authorization: bEaReR abc123, then BASIC dXNlcjpwYXNz.",
            "Authorization: bEaReR [Filtered], then BASIC [Filtered].",
        );
        check(
            "Bearer live-token / Basic YTo=",
            "Bearer [Filtered] / Basic [Filtered]",
        );
        let prose = "basic support, bearer token missing, Bearer authentication";
        check(prose, prose);
    }

    #[test]
    fn recognizes_tokens_without_a_field_name() {
        check("🔑 eyJhbGciOi.a-b_c.a_Z-1!", "🔑 [Filtered]!");
        check("eyJabc.def abc.def.ghi", "eyJabc.def abc.def.ghi");
        for prefix in [
            "AKIA",
            "ASIA",
            "ghp_",
            "gho_",
            "ghu_",
            "ghs_",
            "ghr_",
            "github_pat_",
            "sk_live_",
            "rk_live_",
            "sk_test_",
            "rk_test_",
            "xoxb-",
            "xoxp-",
            "xoxa-",
            "xoxr-",
            "xoxs-",
            "xoxe-",
        ] {
            check(
                &format!("use {prefix}0123456789ABCDEF here"),
                "use [Filtered] here",
            );
            let prose = format!("prefix {prefix} here");
            check(&prose, &prose);
        }
        check(
            "xoxb-12345678-98765432-AbCdEf github_pat_11ABC_1234",
            "[Filtered] [Filtered]",
        );
        check(
            &format!("key oat_{}-__.", "a".repeat(40)),
            "key [Filtered].",
        );
        check("oat_ prefix AKIA123", "oat_ prefix AKIA123");
    }

    #[test]
    fn private_keys_and_url_passwords() {
        for kind in ["", "RSA ", "EC ", "OPENSSH ", "ENCRYPTED "] {
            check(
                &format!(
                    "before -----BEGIN {kind}PRIVATE KEY-----\nabc\ndef\n-----END {kind}PRIVATE KEY----- after"
                ),
                "before [Filtered] after",
            );
        }
        let public = "-----BEGIN PUBLIC KEY-----\nabc\n-----END PUBLIC KEY-----";
        check(public, public);
        check(
            "postgres://admin:päss:word@db/app",
            "postgres://admin:[Filtered]@db/app",
        );
        check("https://user@host:8080/a", "https://user@host:8080/a");
        check(
            "https://token:p@host/?token=abc&page=2",
            "https://token:[Filtered]@host/?token=[Filtered]&page=2",
        );
    }

    #[test]
    fn cards_need_an_issuer_length_checksum_and_boundaries() {
        for card in [
            "4111111111111111",
            "5555-5555-5555-4444",
            "3782 822463 10005",
            "6011111111111117",
            "3530111333300000",
            "2223003122003222",
        ] {
            check(&format!("pay ({card})"), "pay ([Filtered])");
        }
        for other in [
            "4111111111111112",
            "0000000000000000",
            "1234567812345670",
            "1700000000000",
            "2026-01-30T12:23:34.123Z",
            "id4111111111111111",
            "4111111111111111_x",
            "04111111111111111",
            "9-4111-1111-1111-1111",
            "4111111111111111 1234",
            "4111  1111 1111 1111",
            "é4111111111111111",
        ] {
            check(other, other);
        }
    }

    #[test]
    fn assignments_keep_the_message_and_query_parameters() {
        check(
            r#"🔒 password=hunter2, "secret": "x", api_key: abc123!"#,
            r#"🔒 password=[Filtered], "secret": "[Filtered]", api_key: [Filtered]!"#,
        );
        check(
            r#"client_secret = 'ö ä' and "password": "a\"b""#,
            r#"client_secret = '[Filtered]' and "password": "[Filtered]""#,
        );
        check(r#""Api Key": "hello""#, r#""Api Key": "[Filtered]""#);
        let prose = "invalid token: expected 3 parts, session: expired";
        check(prose, prose);
        let list = ScrubList::new(["customer_id"]);
        let mut event = json!({
            "request": {"url": "https://app/?token=abc&page=2", "query_string": "CUSTOMER-ID=ä%2B&x=3"},
            "logentry": {"message": "failed password=hunter2"},
            "breadcrumbs": [{"message": "session_id=12"}],
            "extra": ["oops secret=xyz"]
        });
        scrub(&mut event, &list);
        assert_eq!(
            event["request"]["url"],
            "https://app/?token=[Filtered]&page=2"
        );
        assert_eq!(
            event["request"]["query_string"],
            "CUSTOMER-ID=[Filtered]&x=3"
        );
        assert_eq!(event["logentry"]["message"], "failed password=[Filtered]");
        assert_eq!(event["breadcrumbs"][0]["message"], "session_id=[Filtered]");
        assert_eq!(event["extra"][0], "oops secret=[Filtered]");
    }

    #[test]
    fn source_lines_are_only_scrubbed_by_shape() {
        let line = "token = request.token; password='hunter2'; // Bearer abc123";
        let expected = "token = request.token; password='hunter2'; // Bearer [Filtered]";
        let event = scrubbed(json!({"stacktrace": {"frames": [{
            "context_line": line, "pre_context": [line], "post_context": [line],
            "vars": {"note": "token = request.token"}
        }]}}));
        let frame = &event["stacktrace"]["frames"][0];
        assert_eq!(frame["context_line"], expected);
        assert_eq!(frame["pre_context"][0], expected);
        assert_eq!(frame["post_context"][0], expected);
        assert_eq!(frame["vars"]["note"], "token = [Filtered]");
    }

    #[test]
    fn token_counts_are_numbers_and_explicit_fields_win() {
        assert_eq!(scrubbed(json!({"max_tokens": 512}))["max_tokens"], 512);
        let mut event = json!({"gen_ai.usage.input_tokens": 23, "max_tokens": 100,
            "TOKENS-used": 42, "tokens": "123", "mytokens": 4, "token": 7});
        scrub(&mut event, &ScrubList::new(["max-tokens"]));
        assert_eq!(
            event,
            json!({"gen_ai.usage.input_tokens": 23, "max_tokens": FILTERED,
            "TOKENS-used": 42, "tokens": FILTERED, "mytokens": FILTERED, "token": FILTERED})
        );
    }

    #[test]
    fn identifiers_survive() {
        let event = json!({
            "event_id": "41111111111111114111111111111111",
            "release": "4111111111111111deadbeefdeadbeefdeadbeef",
            "debug_meta": {"images": [{"debug_id": "41111111-1111-1111-aaaa-123456789012"}]},
            "contexts": {"trace": {"trace_id": "4111111111111111abcdef0123456789"}},
            "fingerprint": ["{{ default }}", "token=invalid"]
        });
        assert_eq!(scrubbed(event.clone()), event);
    }

    #[test]
    fn unfinished_keys_and_jwts_do_not_rescan_the_tail() {
        let text = format!(
            "{}{}{} {}",
            "-----BEGIN ".repeat(20000),
            "-----BEGIN PRIVATE KEY-----\n".repeat(10000),
            "eyJ".repeat(100000),
            "token://".repeat(10000)
        );
        let mut value = Value::String(text);
        let before = value.as_str().unwrap().as_ptr();
        scrub(&mut value, &ScrubList::new([]));
        assert_eq!(value.as_str().unwrap().as_ptr(), before);
    }
    #[test]
    fn overlapping_matches_stay_filtered_on_a_second_pass() {
        check("[token=abc]", "[token=[Filtered]]");
        check(
            "password=a1 4111111111111111",
            "password=[Filtered] [Filtered]",
        );
        check("bearer token=abc", "bearer token=[Filtered]");
        check(
            "Authorization: Bearer abc",
            "Authorization: Bearer [Filtered]",
        );
        check(
            r#""authorization": "Basic dXNlcjpwYXNz""#,
            r#""authorization": "Basic [Filtered]""#,
        );
        check("token=eyJabc.def.ghi&page=2", "token=[Filtered]&page=2");
    }

    #[test]
    fn code_names_and_locations_survive() {
        for text in [
            "thermite_core::session::record",
            "auth::token::verify<T>",
            "Session::start",
            "panicked at src/server/session.rs:42:10",
            "at refresh (assets/token.js:7:3)",
            "InvalidTokenError: 401 from upstream",
            "task_test_connection_pool",
            "disk_live_migration_worker",
            "app.surveyJobs.tasks.run",
            "keyJson.parse.value",
            "Missing Bearer JWT",
            "Basic HTTP auth, Bearer OAuth flow",
        ] {
            check(text, text);
        }
        check("password: /a1b2", "password: [Filtered]");
        let counts = "max_tokens=4096 exceeded, input_tokens: 5000";
        check(counts, counts);
        check("session_id: ab12", "session_id: [Filtered]");
        check(
            r#"{"token_value": "x1"}"#,
            r#"{"token_value": "[Filtered]"}"#,
        );
    }
}
