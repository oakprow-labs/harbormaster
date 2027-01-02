//! The made-up secrets are put together at run time, so that no scanner takes
//! this file for a leak.

use std::time::{Duration, Instant};

use harbormaster_atif::{Kept, mask_and_cut};
use serde_json::json;

const GONE: &str = "[REDACTED]";

fn masked(text: &str) -> Kept {
    mask_and_cut(text, usize::MAX, 0)
}

fn made_up(length: usize) -> String {
    "q7Rz".chars().cycle().take(length).collect()
}

fn join(parts: &[&str]) -> String {
    parts.concat()
}

fn jwt() -> String {
    join(&[
        "ey",
        "J",
        &made_up(12),
        ".",
        &made_up(20),
        ".",
        &made_up(30),
    ])
}

fn key_block(label: &str, end: bool) -> String {
    let dashes = "-".repeat(5);
    let mut block = format!("{dashes}BEGIN {label}{dashes}\n{}\n", made_up(64));
    if end {
        block += &format!("{dashes}END {label}{dashes}");
    }
    block
}

#[track_caller]
fn assert_masks(before: &str, secret: &str, after: &str, code: &str) {
    let places = [
        ("", ""),
        ("", " and then more"),
        ("some text first: ", ""),
        ("one\n", "\ntwo"),
    ];
    for (start, end) in places {
        let kept = masked(&format!("{start}{before}{secret}{after}{end}"));
        assert_eq!(kept.text, format!("{start}{before}{GONE}{after}{end}"));
        let mark = json!({"redactions":
            [{"strategy": "masked", "reason": "secret", "code": code, "count": 1}]});
        assert_eq!(kept.mark, Some(json!(mark)), "{before}");
    }
}

#[track_caller]
fn assert_keeps(text: &str) {
    let kept = masked(text);
    assert_eq!(kept.text, text);
    assert_eq!(kept.mark, None, "{text}");
}

#[test]
fn known_key_prefixes_are_masked() {
    let prefixes = [
        ["gh", "p_"],
        ["gh", "o_"],
        ["gh", "u_"],
        ["gh", "s_"],
        ["gh", "r_"],
        ["github", "_pat_"],
        ["sk", "-"],
        ["sk", "-ant-api03-"],
        ["sk", "_live_"],
        ["sk", "_test_"],
        ["rk", "_live_"],
        ["wh", "sec_"],
        ["xox", "b-"],
        ["xox", "p-"],
        ["xox", "a-"],
        ["xox", "r-"],
        ["xox", "s-"],
        ["AI", "za"],
        ["gl", "pat-"],
        ["np", "m_"],
        ["py", "pi-"],
        ["h", "f_"],
        ["shp", "at_"],
    ];
    for prefix in prefixes {
        let key = prefix.concat() + &made_up(36);
        assert_masks("use ", &key, " here", "key_prefix");
    }
    for prefix in [["AK", "IA"], ["AS", "IA"]] {
        let key = prefix.concat() + &"Q7RZ".repeat(4);
        assert_masks("use ", &key, " here", "key_prefix");
    }
}

#[test]
fn a_key_is_found_after_an_escaped_line_end_and_with_dotted_parts() {
    let key = join(&["gh", "p_", &made_up(36)]);
    assert_masks(r"a line\n", &key, "", "key_prefix");
    let long = join(&["gh", "s_12345_", &jwt()]);
    assert_masks("use ", &long, " here", "key_prefix");
}

#[test]
fn private_key_blocks_are_masked_whole_or_to_the_end() {
    for label in ["PRIVATE KEY", "RSA PRIVATE KEY", "PGP PRIVATE KEY BLOCK"] {
        assert_masks("the key:\n", &key_block(label, true), "", "private_key");
        let open = masked(&format!("head\n{}more", key_block(label, false)));
        assert_eq!(open.text, format!("head\n{GONE}"));
    }
    assert_keeps(&key_block("CERTIFICATE", true));
    let two = key_block("PRIVATE KEY", true);
    let kept = masked(&format!("{two}\nbetween\n{two}"));
    assert_eq!(kept.text, format!("{GONE}\nbetween\n{GONE}"));
    assert_eq!(kept.mark.unwrap()["redactions"][0]["count"], 2);
}

#[test]
fn passwords_in_addresses_bearer_tokens_and_web_tokens_are_masked() {
    let secret = made_up(14);
    assert_masks(
        "postgres://app:",
        &secret,
        "@db.example:5432/x",
        "url_password",
    );
    assert_masks("redis://:", &secret, "@db.example", "url_password");
    assert_masks(
        "https://me:",
        &format!("p@{secret}"),
        "@host.example",
        "url_password",
    );
    assert_masks("Authorization: Bearer ", &secret, "", "bearer_token");
    assert_masks(
        "curl -H 'authorization: bearer ",
        &secret,
        "'",
        "bearer_token",
    );
    assert_masks("cookie ", &jwt(), " end", "web_token");
}

#[test]
fn values_after_secret_names_are_masked() {
    let secret = made_up(14);
    let forms = [
        ("GITHUB_TOKEN=", ""),
        ("export AWS_SECRET_ACCESS_KEY=\"", "\""),
        ("DB_PASSWORD='", "' ./run"),
        ("api_key = ", ""),
        ("apiKey: ", ""),
        ("x-api-key: ", ""),
        ("password: \"", "\""),
        ("run --token ", " --verbose"),
        ("run --client-secret=", ""),
        ("{\"access_token\": \"", "\", \"n\": 1}"),
        ("{\\\"password\\\": \\\"", "\\\"}"),
        ("?access_token=", ""),
        ("Token := ", ""),
        ("'secret' => '", "'"),
        ("API_TOKEN: Basic ", ""),
    ];
    for (before, after) in forms {
        assert_masks(before, &secret, after, "named_value");
    }
    assert_masks("PASSWORD=", "12345678", "", "named_value");
    let spaced = "two words";
    assert_masks("password: \"", spaced, "\"", "named_value");
}

#[test]
fn a_quoted_value_goes_on_past_escaped_quotes_and_brackets() {
    let secret = made_up(14);
    let inner = format!(r#"{secret}\"{secret}"#);
    assert_masks("password: \"", &inner, "\" next", "named_value");
    let twice = format!(r#"{secret}\\\"{secret}"#);
    assert_masks(r#"{\"password\": \""#, &twice, r#"\"}"#, "named_value");
    assert_masks(
        "password: \"",
        &format!(r"{secret}\\"),
        "\" next",
        "named_value",
    );
    assert_masks("env[\"API_KEY\"] = \"", &secret, "\"", "named_value");
    assert_masks("ENV['API_KEY']='", &secret, "'", "named_value");
}

#[test]
fn near_misses_stay() {
    for text in [
        "token_count = 12",
        "max_tokens: 4096,",
        "commit 3f9c2a7b1d8e4f60a5b2c9d7e1f4a8b6c0d3e5f7",
        "open /home/me/app/src/token.rs:12: now",
        "use crate::secret::Store;",
        "if token.is_empty() { return }",
        "the password was wrong",
        "Bearer tokens are described here",
        "npm_config_registry_of_the_project",
        "task-management-and-planning-overview",
        "ASIA_PACIFIC_REGION_NAMES",
        "https://host.example:8080/a@b",
        "git@example.com:org/repo.git",
        "eyJ is how such a token starts",
        "--password-stdin < file",
        "--token --verbose",
        "password=",
        "secret: {",
        "GITHUB_TOKEN=[REDACTED]",
    ] {
        assert_keeps(text);
    }
    assert_keeps(&join(&["gh", "p_", &made_up(15)]));
}

#[test]
fn each_kind_has_its_own_count() {
    let key = join(&["gh", "p_", &made_up(36)]);
    let kept = masked(&format!("{key} {key} PASSWORD={key}x! {}", jwt()));
    assert_eq!(kept.text, format!("{GONE} {GONE} PASSWORD={GONE} {GONE}"));
    let codes: Vec<_> = kept.mark.unwrap()["redactions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| (entry["code"].clone(), entry["count"].clone()))
        .collect();
    let expected = [("key_prefix", 2), ("named_value", 1), ("web_token", 1)];
    assert_eq!(
        codes,
        expected.map(|(code, count)| (json!(code), json!(count)))
    );
}

#[test]
fn colour_codes_and_percent_codes_do_not_hide_what_follows() {
    let key = join(&["gh", "p_", &made_up(36)]);
    let secret = made_up(14);
    for before in [
        "\u{1b}[32m",
        "\u{1b}[1;32m",
        "\u{1b}[m",
        "\u{1b}[2K",
        r"\u001b[32m",
        r"\x1b[0;1m",
        r"\033[32m",
        "key%3D",
        "q=%22",
    ] {
        assert_masks(before, &key, "\u{1b}[0m", "key_prefix");
        assert_masks(before, &jwt(), r"\u001b[0m", "web_token");
    }
    assert_masks("\u{1b}[1mBearer ", &secret, "", "bearer_token");
    assert_masks(r"a line\nBearer ", &secret, "", "bearer_token");
    assert_masks("\u{1b}[1m--token ", &secret, "", "named_value");
    assert_masks(r"a line\n--token ", &secret, "", "named_value");
    assert_masks(r"a\token=", &secret, "", "named_value");
}

#[test]
fn a_scheme_word_on_its_own_is_not_followed() {
    for text in [
        r#"{"token_type":"bearer","expires_in":3600}"#,
        r#"{\"token_type\":\"Basic\",\"n\":1}"#,
        "token_type: bearer",
        "token_type: bearer\nexpires_in: 3600",
    ] {
        assert_keeps(text);
    }
    for word in ["token", "bearer"] {
        assert_masks(
            r#"{"password":""#,
            word,
            r#"","user":"bob"}"#,
            "named_value",
        );
    }
    assert_masks("API_TOKEN: token ", &made_up(14), "", "named_value");
    assert_masks("API_TOKEN: token\t", &made_up(14), "", "named_value");
}

#[test]
fn a_secret_inside_another_is_masked_with_it() {
    let block = key_block("PRIVATE KEY", true);
    assert_masks("SECRET=\"", &block, "\"", "private_key");
    // The value starts before the key and stops at the end of its first line.
    for before in ["SECRET=\"key: ", "password: \"x"] {
        let kept = masked(&format!("{before}{block}\""));
        let start = &before[..=before.find('"').unwrap()];
        assert_eq!(kept.text, format!("{start}{GONE}\""));
        assert_eq!(kept.mark.unwrap()["redactions"][0]["count"], 1);
    }
}

#[test]
fn secrets_of_different_kinds_are_masked_in_either_order() {
    let key = join(&["gh", "p_", &made_up(36)]);
    let pw = made_up(14);
    let kept = masked(&format!("{key} then postgres://u:{pw}@h/x"));
    assert_eq!(kept.text, format!("{GONE} then postgres://u:{GONE}@h/x"));
    let kept = masked(&format!("postgres://u:{pw}@h/x then {key}"));
    assert_eq!(kept.text, format!("postgres://u:{GONE}@h/x then {GONE}"));
}

#[test]
fn limits_of_each_form() {
    assert_masks("Bearer ", &made_up(8), "", "bearer_token");
    assert_keeps(&format!("Bearer {}", made_up(7)));
    assert_keeps(&join(&["AK", "IA", &made_up(16)]));
    let unsigned = join(&["ey", "J", &made_up(12), ".", &made_up(20), "."]);
    assert_masks("cookie ", &unsigned, "", "web_token");
    assert_keeps(&join(&["ey", "J", &made_up(12), ".", &made_up(20)]));
    for after in [";", ")", "}", "]", ","] {
        assert_masks("PASSWORD=", &made_up(14), after, "named_value");
    }
    assert_masks("password: \"", &made_up(14), "\nnext", "named_value");
}

#[test]
fn typed_declarations_and_strict_comparisons_hide_the_value() {
    let secret = made_up(14);
    for before in [
        "const PASSWORD: &str = \"",
        "const password: string = \"",
        "token: String = \"",
        "password: str = '",
        "password === \"",
        "password == \"",
    ] {
        assert_masks(before, &secret, &before[before.len() - 1..], "named_value");
    }
    let kept = masked(&format!("token: {secret} = x"));
    assert_eq!(kept.text, format!("token: {GONE} = x"));
}

#[test]
fn a_typed_declaration_hides_its_value_however_it_is_spaced() {
    let secret = made_up(14);
    for before in [
        "password: str=\"",
        "password:str='",
        "password: str= \"",
        "password: str =\"",
        "password: &str=\"",
        "const password:string='",
        "let password: String=\"",
        "password: str=rb\"",
        "password: string==\"",
        "password: string === '",
        "password: str = \\\n    \"",
        "password: str=\\\r\n\"",
        "password: str \\\n= \"",
    ] {
        let quote = &before[before.len() - 1..];
        assert_masks(before, &secret, quote, "named_value");
        assert_masks(before, "two words", quote, "named_value");
    }
    assert_masks("password: str= ", &secret, "", "named_value");
    assert_keeps("password: str=\"\"");
}

#[test]
fn a_scheme_word_after_a_type_is_followed() {
    let secret = made_up(14);
    for before in [
        "token: str= bearer ",
        "password: String = Basic ",
        "token: str == Bearer ",
        "api_key: &str= token ",
        "secret: string === \\\n bearer\t",
    ] {
        assert_masks(before, &secret, "", "named_value");
    }
    // One on its own is kept, with or without a blank.
    for text in [r#"token: str = "bearer""#, "token: str= basic"] {
        assert_keeps(text);
    }
}

#[test]
fn a_value_that_only_starts_like_a_type_is_masked_whole() {
    for value in ["str=q7Rz", "str=12345678", "strq7Rz=q7Rz"] {
        assert_masks("token: ", value, "", "named_value");
        assert_masks("token: \"", value, "\"", "named_value");
    }
    assert_masks("token: \"", "str=", "\"", "named_value");
    for value in ["hunter", "strong"] {
        assert_masks("token: ", value, " = x", "named_value");
    }
}

#[test]
fn a_flag_value_may_start_with_one_dash() {
    let secret = format!("-{}", made_up(15));
    assert_masks("run --token ", &secret, "", "named_value");
    assert_masks("run --password ", &secret, " -v", "named_value");
    assert_keeps(&format!("--token -{}", made_up(14)));
    assert_keeps("--token --a-very-long-flag-name");
}

#[test]
fn only_some_keys_may_hold_underscores_and_dashes() {
    let rest = format!("q7Rz_q7Rz-{}", made_up(12));
    for prefix in [
        ["gh", "s_"],
        ["github", "_pat_"],
        ["sk", "-"],
        ["sk", "_live_"],
        ["sk", "_test_"],
        ["rk", "_live_"],
        ["wh", "sec_"],
        ["xox", "b-"],
        ["xox", "p-"],
        ["xox", "a-"],
        ["xox", "r-"],
        ["xox", "s-"],
        ["AI", "za"],
        ["gl", "pat-"],
        ["py", "pi-"],
    ] {
        assert_masks("use ", &(prefix.concat() + &rest), " here", "key_prefix");
    }
    for prefix in [
        ["gh", "p_"],
        ["gh", "o_"],
        ["gh", "u_"],
        ["gh", "r_"],
        ["np", "m_"],
        ["h", "f_"],
        ["shp", "at_"],
    ] {
        assert_keeps(&(prefix.concat() + &rest));
    }
}

#[test]
fn a_password_with_a_colon_or_after_escaped_slashes_is_masked() {
    let secret = format!("{}:{}", made_up(6), made_up(8));
    assert_masks("https://u:", &secret, "@host.example", "url_password");
    let secret = made_up(14);
    assert_masks(
        r"https:\/\/u:",
        &secret,
        r"@host.example\/a",
        "url_password",
    );
    assert_keeps(r"https:\/\/host.example:8080\/a@b");
}

#[test]
fn an_address_ends_before_an_at_sign_that_is_not_its_own() {
    for end in [' ', '\t', '?', '#', '"', '\'', '<', '>'] {
        assert_keeps(&format!("https://host.example:8080{end}me@example.com"));
    }
    assert_keeps("https://me:@host.example");
}

#[test]
fn a_value_in_triple_quotes_is_masked() {
    let secret = format!("{}\n \"{}", made_up(10), made_up(10));
    for quotes in ["\"\"\"", "'''"] {
        let before = format!("password = {quotes}");
        assert_masks(&before, &secret, quotes, "named_value");
        let before = format!("token = f{quotes}");
        assert_masks(&before, &secret, quotes, "named_value");
        // With no end, it goes to the end of the text.
        let kept = masked(&format!("password = {quotes}{secret}"));
        assert_eq!(kept.text, format!("password = {quotes}{GONE}"));
        assert_keeps(&format!("password = {quotes}{quotes}"));
    }
}

#[test]
fn escaped_quotes_do_not_end_a_value_in_triple_quotes() {
    for quotes in ["\"\"\"", "'''"] {
        let before = format!("password = {quotes}");
        let secret = format!(r"{}\{quotes}{}", made_up(8), made_up(8));
        assert_masks(&before, &secret, quotes, "named_value");
        // A backslash that is itself escaped leaves the quotes as the end.
        let secret = format!(r"{}\\", made_up(8));
        assert_masks(&before, &secret, &format!("{quotes} x"), "named_value");
    }
}

#[test]
fn an_escaped_quote_before_two_more_is_not_a_triple_quote() {
    let secret = format!(r#"""{}"#, made_up(8));
    assert_masks(r#"password=\""#, &secret, r#"\" && ls"#, "named_value");
}

#[test]
fn short_forms_at_their_limits() {
    assert_masks("ftp://u:", "x", "@host.example", "url_password");
    let key = join(&["gh", "p_", &made_up(36)]);
    for before in [r"a\r", r"a\t"] {
        assert_masks(before, &key, "", "key_prefix");
    }
    for text in [
        "100%a",
        "%",
        "Bearer authentication",
        "--token <your-own-token>",
        "--token >made-up-file.txt",
        "--token |made-up-command",
        "--token &made-up-command",
    ] {
        assert_keeps(text);
    }
}

#[test]
fn a_prefixed_string_is_masked_inside_its_quotes() {
    let secret = made_up(14);
    for before in [
        "password = f\"",
        "password = b\"",
        "password = u'",
        "password = rb'",
        "PASSWORD=$'",
        "password = @\"",
        "password = L\"",
    ] {
        assert_masks(before, &secret, &before[before.len() - 1..], "named_value");
    }
    assert_masks("password = r#\"", &secret, "\"#", "named_value");
    assert_masks("password = r##\"", &secret, "\"##", "named_value");
    // Escaped quotes, as in source code inside another string.
    let secret = format!("{} {}", made_up(8), made_up(8));
    for (before, after) in [
        (r#"password = f\""#, r#"\""#),
        (r#"password: str = b\""#, r#"\""#),
        (r#"{"new":"API_TOKEN = f\""#, r#"\""}"#),
        (r#"password = f\\\""#, r#"\\\" tail"#),
        // The quote before the name is escaped differently, or does not
        // stand right before it.
        (r#"x = \\\"password=f\""#, r#"\" tail"#),
        (r#"{\"password\": f\""#, r#"\"}"#),
        // A bare quote there does not turn a bare quote of the value around.
        (r#"run "password=f""#, r#"" tail"#),
    ] {
        assert_masks(before, &secret, after, "named_value");
    }
}

#[test]
fn an_escaped_quote_that_closes_the_string_around_a_name_opens_no_value() {
    for (before, after) in [
        (r#"{"cmd":"echo \"password="#, r#"" && ls -l /x y"}"#),
        (r#"{"cmd":"echo \"--password "#, r#"" && ls -l /x y"}"#),
        (r#"{"cmd":"echo \"password: str = "#, r#"" && ls -l /x y"}"#),
        (r#"{"cmd":"echo \"password=bearer "#, r#"" && ls -l /x y"}"#),
    ] {
        assert_masks(before, r"fur\", after, "named_value");
    }
}

#[test]
fn a_quote_or_type_that_may_end_a_string_hides_no_later_value() {
    let secret = made_up(14);
    let spaced = format!(" {secret}");
    for (before, read, between, later, after) in [
        (
            r#"{"cmd":"psql \"host=h password=fur\""#,
            " && run --password ",
            r#"\""#,
            &secret,
            r#"\" now"}"#,
        ),
        (
            r#"{"cmd":"sh -c \"deploy --env a --token $@\""#,
            " && PASSWORD=",
            r#"\""#,
            &secret,
            r#"\" ./run"}"#,
        ),
        (r#"--token rb\""#, "--password=", r#"\""#, &secret, ""),
        (r#"--token rb\""#, "password: str = ", r#"\""#, &secret, ""),
        (
            r#"echo "token: str=""#,
            " && run --password ",
            r#"""#,
            &secret,
            r#"" now"#,
        ),
        (
            r#"echo \"token: str=\""#,
            " && run --password ",
            r#"\""#,
            &secret,
            r#"\" now"#,
        ),
        (
            r#"token: str = bearer ""#,
            "--password ",
            r#"""#,
            &spaced,
            "",
        ),
    ] {
        for (start, end) in [("", ""), ("one\n", "\ntwo")] {
            let kept = masked(&format!(
                "{start}{before}{read}{between}{later}{after}{end}"
            ));
            let shown = format!("{start}{before}{GONE}{between}{GONE}{after}{end}");
            assert_eq!(kept.text, shown);
            let mark = json!({"redactions":
                [{"strategy": "masked", "reason": "secret", "code": "named_value", "count": 2}]});
            assert_eq!(kept.mark, Some(json!(mark)), "{before}");
        }
    }
}

#[test]
fn a_value_on_a_continued_line_and_after_other_assignments_is_masked() {
    let secret = made_up(14);
    for before in [
        "run --password \\\n ",
        "run --token \\\r\n\t",
        "TOKEN=\\\n",
        "TOKEN+=",
        "TOKEN ?= ",
    ] {
        assert_masks(before, &secret, "", "named_value");
    }
}

#[test]
fn an_empty_or_yes_or_no_value_stays_unless_it_is_a_password() {
    for word in ["null", "true", "false", "None", "nil"] {
        assert_keeps(&format!("{{\"token\": {word}, \"n\": 1}}"));
        assert_masks("password: ", word, "", "named_value");
        assert_masks("token: \"", word, "\"", "named_value");
    }
}

/// A search that grows with the square of the length would take 64 times as
/// long for 8 times the text.
#[test]
fn hostile_text_takes_time_in_line_with_its_length() {
    let dashes = "-".repeat(5);
    let begin = format!("{dashes}BEGIN ");
    let pieces = [
        "\\--token",
        "]--token",
        "bearer=",
        "token\\\"",
        "token=\\",
        "password=\"\\",
        "a",
        " ",
        "-",
        "\\",
        "\"",
        "@",
        ":",
        "://",
        "://a:@",
        r":\/\/a:@",
        "token='''",
        "token=\"\"\"",
        "sk-",
        "sk-a ",
        "eyJ-",
        "eyJ.",
        "eyJa.a",
        "token",
        "token=",
        "token=1)",
        "token=))",
        "token=\"",
        "token \\",
        "--token -",
        "--token  ",
        "bearer ",
        "bearer.",
        "token=\\\n",
        "token:str=\\\n",
        "--token \\\n",
        "token=rb",
        "Bearer a.",
        "PASSWORD: ",
        "-----END ",
        begin.as_str(),
    ];
    let texts = |length: usize| {
        let mut texts: Vec<String> = pieces
            .iter()
            .map(|piece| piece.repeat(length / piece.len()))
            .collect();
        let header = format!("{begin}PRIVATE KEY{dashes}");
        texts.push(header.repeat(length / header.len()));
        texts.push(format!("token{}", " ".repeat(length)));
        texts.push(format!("token={}", "1".repeat(length)));
        texts
    };
    let time = |text: &str| {
        let start = Instant::now();
        mask_and_cut(text, 1024, 3072);
        start.elapsed()
    };
    for (short, long) in texts(1 << 20).iter().zip(&texts(8 << 20)) {
        // Room for a busy machine.
        let limit = time(short) * 24 + Duration::from_millis(500);
        let taken = time(long);
        let sample: String = long.chars().take(24).collect();
        assert!(taken < limit, "{sample:?} took {taken:?}, over {limit:?}");
    }
}
