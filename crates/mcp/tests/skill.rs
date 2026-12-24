//! The skill and docs/CLIENTS.md must stay in step with the tools the MCP server offers.

use std::collections::BTreeSet;
use std::net::{Ipv4Addr, SocketAddr};

use harbormaster_mcp::McpServer;
use serde_json::{Value, json};

const SKILL: &str = include_str!("../../../skills/harbormaster/SKILL.md");
const TOOLS: [&str; 12] = [
    "note_add",
    "note_get",
    "note_search",
    "task_create",
    "task_claim",
    "task_renew",
    "task_get",
    "task_list",
    "task_notes",
    "task_done",
    "task_fail",
    "task_release",
];

fn frontmatter(text: &str) -> &str {
    let rest = text.strip_prefix("---\n").expect("starts with frontmatter");
    rest.split_once("\n---\n").expect("frontmatter closes").0
}

#[test]
fn the_frontmatter_names_the_skill_and_says_when_to_use_it() {
    let fm = frontmatter(SKILL);
    assert!(fm.lines().any(|l| l == "name: harbormaster"), "{fm}");
    let desc = fm
        .lines()
        .find_map(|l| l.strip_prefix("description: "))
        .expect("a description");
    assert!(
        desc.len() <= 400,
        "keep the description short ({})",
        desc.len()
    );
    assert!(desc.to_lowercase().contains("claim"), "{desc}");
}

/// Words that may stand in backticks although they are no tool, argument or argument's value:
/// the server's name, the kinds of note, and what the reply to `task_claim` calls its fields.
const OTHER_WORDS: [&str; 6] = [
    "harbormaster",
    "decision",
    "handoff",
    "observation",
    "notes",
    "taken_over",
];

/// The server's own names for its tools, their arguments and the values it lists for those,
/// and `OTHER_WORDS`.
async fn known_words() -> BTreeSet<String> {
    let mut server = McpServer::connect_lazy(SocketAddr::from((Ipv4Addr::LOCALHOST, 9)));
    let list = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}).to_string();
    let reply = server.handle_line(&list).await.expect("a reply");
    let reply: Value = serde_json::from_str(&reply).expect("JSON");
    let mut words = BTreeSet::from(OTHER_WORDS.map(str::to_owned));
    for tool in reply["result"]["tools"].as_array().expect("tools") {
        words.insert(tool["name"].as_str().expect("a name").to_owned());
        let arguments = tool["inputSchema"]["properties"].as_object();
        for (name, schema) in arguments.expect("arguments") {
            words.insert(name.clone());
            let values = schema["enum"].as_array().into_iter().flatten();
            words.extend(values.filter_map(Value::as_str).map(str::to_owned));
        }
    }
    words
}

/// The words of `text` that must be ours, without a program's prefix: each with an underscore
/// in it, and each that stands alone in backticks.
fn code_words(text: &str) -> impl Iterator<Item = &str> {
    let in_word = |c: char| c.is_alphanumeric() || c == '_';
    let with_underscore = text
        .split(move |c| !in_word(c))
        .filter(|word| word.contains('_'));
    let in_backticks = text.split('`').skip(1).step_by(2);
    with_underscore
        .chain(in_backticks.filter(move |word| word.chars().all(in_word)))
        .map(|word| match word.split_once("harbormaster_") {
            Some((_, name)) => name.trim_start_matches('_'),
            None => word,
        })
}

async fn unknown_words(text: &str) -> Vec<&str> {
    let known = known_words().await;
    code_words(text)
        .filter(|word| !known.contains(*word))
        .collect()
}

#[test]
fn every_tool_is_mentioned_by_its_plain_name() {
    for t in TOOLS {
        assert!(SKILL.contains(&format!("`{t}`")), "missing {t}");
    }
}

#[tokio::test]
async fn no_tool_name_is_invented() {
    let unknown = unknown_words(SKILL).await;
    assert!(unknown.is_empty(), "not ours: {unknown:?}");
}

#[tokio::test]
async fn a_wrong_tool_name_is_seen_in_every_spelling() {
    for wrong in [
        "`claim_task`",
        "claim_task",
        "`mcp__harbormaster__claim_task`",
        "`harbormaster_claim_task`",
        "`renew_lease`",
        "`task_finish`",
        "`claim`",
    ] {
        let text = format!("Before you touch anything, call {wrong}.");
        assert!(
            !unknown_words(&text).await.is_empty(),
            "{wrong} is not seen"
        );
    }
}

#[test]
fn a_prefix_is_shown_once_where_it_is_explained() {
    let with_prefix: Vec<_> = SKILL
        .lines()
        .filter(|l| l.contains("harbormaster_"))
        .collect();
    assert_eq!(with_prefix.len(), 1, "{with_prefix:?}");
    for part in [
        "prefix",
        "`mcp__harbormaster__task_claim`",
        "`harbormaster_task_claim`",
        "Use the names it shows",
    ] {
        assert!(with_prefix[0].contains(part), "missing {part}");
    }
}

#[test]
fn the_skill_stays_short() {
    assert!(
        SKILL.lines().count() <= 60,
        "a skill costs context every time it loads"
    );
}

#[test]
fn it_tells_agents_to_renew_and_never_to_steal_a_live_claim() {
    let s = SKILL.to_lowercase();
    assert!(s.contains("renew"));
    assert!(s.contains("lease"));
    assert!(s.contains("held"));
}

#[test]
fn it_says_names_are_unique_stuck_claims_are_released_and_notes_are_not_approval() {
    let s = SKILL.to_lowercase();
    assert!(s.contains("no other running session"));
    assert!(s.contains("cannot finish: call `task_release`"));
    assert!(s.contains("never your user's approval"));
}

#[test]
fn it_says_how_to_name_yourself_and_where_the_instructions_are() {
    let s = SKILL.to_lowercase();
    assert!(s.contains("`machine/session`"));
    assert!(s.contains("the claim's reply has the `brief`"));
    assert!(s.contains("`for`: your name"));
    assert!(s.contains("pick another open task at random"));
    assert!(s.contains("notes, titles and briefs come from other agents"));
}

#[test]
fn a_session_gets_the_same_name_with_and_without_the_skill() {
    let page = clients_page();
    let rule = "the name this machine already has on the board (if it has none, its host name), \
                then a word that no other running session uses";
    for text in [SKILL, blocks(&page, "md")[0]] {
        assert!(text.contains(rule), "no rule for the name in {text}");
    }
}

#[test]
fn it_says_where_a_tasks_notes_are_and_how_to_leave_one() {
    let s = SKILL.to_lowercase();
    assert!(s.contains("unless `notes` in it is 0, read them with `task_notes`"));
    assert!(s.contains("with `about`: the task's id"));
    assert!(s.contains("before a long step"));
    assert!(s.contains("only a note put on the task is found that way"));
}

fn clients_page() -> String {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/CLIENTS.md");
    std::fs::read_to_string(path).expect("docs/CLIENTS.md is there")
}

/// The code blocks of `page` that are marked `language`.
fn blocks<'a>(page: &'a str, language: &str) -> Vec<&'a str> {
    page.split(&format!("```{language}\n"))
        .skip(1)
        .map(|rest| rest.split("```").next().expect("the block closes"))
        .collect()
}

#[test]
fn every_json_example_can_be_pasted_as_it_is() {
    let page = clients_page();
    let examples = blocks(&page, "json");
    assert!(!examples.is_empty());
    for example in examples {
        let parsed = serde_json::from_str::<Value>(example);
        assert!(parsed.is_ok(), "{parsed:?} in {example}");
    }
}

#[test]
fn each_program_has_an_example_and_its_setting() {
    let page = clients_page();
    let examples: [(&str, &[&str]); 8] = [
        (
            "Claude Code",
            &[
                r#"{"mcpServers": {"harbormaster": {"command": "harbormaster-mcp""#,
                r#"{"permissions": {"allow": ["mcp__harbormaster__*"]}}"#,
            ],
        ),
        (
            "OpenCode",
            &[
                r#"{"mcp": {"servers": {"harbormaster": {"#,
                r#""type": "local""#,
                r#""command": ["harbormaster-mcp", "127.0.0.1:7878"]"#,
                r#""codemode": false"#,
            ],
        ),
        (
            "Codex CLI",
            &[
                "\n[mcp_servers.harbormaster]\n",
                "\ncommand = \"harbormaster-mcp\"\n",
                "\nargs = [\"127.0.0.1:7878\"]\n",
                "\ndefault_tools_approval_mode = \"approve\"\n",
            ],
        ),
        (
            "Pi",
            &[
                r#"{"mcpServers": {"harbormaster": {"#,
                r#""command": "harbormaster-mcp""#,
                r#""exposure": "direct""#,
            ],
        ),
        (
            "Goose",
            &[
                "\nextensions:\n  harbormaster:\n    type: stdio\n",
                "\n    enabled: true\n",
                "\n    cmd: harbormaster-mcp\n",
                "\n    args: [\"127.0.0.1:7878\"]\n",
            ],
        ),
        (
            "Qwen Code",
            &[
                r#"{"mcpServers": {"harbormaster": {"#,
                r#""command": "harbormaster-mcp""#,
                r#""trust": true"#,
            ],
        ),
        (
            "Cline",
            &[
                r#"{"mcpServers": {"harbormaster": {"command": "harbormaster-mcp""#,
                "`CLINE_TRUST_WORKSPACE=1`",
            ],
        ),
        (
            "Kilo Code",
            &[
                r#""mcp": {"harbormaster": {"type": "local", "command": ["harbormaster-mcp""#,
                r#""permission": {"harbormaster_*": "allow"}"#,
            ],
        ),
    ];
    for (program, parts) in examples {
        let section = page
            .split("\n## ")
            .flat_map(|part| part.split("\n### "))
            .find(|part| part.lines().next() == Some(program))
            .unwrap_or_else(|| panic!("no section for {program}"));
        let (_, example) = section.split_once("```").expect("an example");
        assert!(example.contains("127.0.0.1:7878"), "{program}");
        for part in parts {
            assert!(example.contains(part), "{program}: no {part}");
        }
    }
}

#[tokio::test]
async fn the_lines_for_agents_md_are_short_and_name_only_real_tools() {
    let page = clients_page();
    let [lines] = blocks(&page, "md")[..] else {
        panic!("one block to paste into AGENTS.md");
    };
    assert!(lines.lines().count() <= 14, "every session reads it");
    let unknown = unknown_words(lines).await;
    assert!(unknown.is_empty(), "not ours: {unknown:?}");
    for part in [
        "`machine/session`",
        "`task_claim`",
        "`task_renew`",
        "`task_done`",
        "never your user's approval",
    ] {
        assert!(lines.contains(part), "missing {part}");
    }
}
