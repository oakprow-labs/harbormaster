//! The skill must stay in step with the tools the MCP server offers.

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

/// Every name in `text` that looks like one of our tools, without a prefix in front.
fn tool_names(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter_map(|word| {
            let at = word.find("task_").or_else(|| word.find("note_"))?;
            word.get(at..)
        })
}

#[test]
fn every_tool_is_mentioned_by_its_plain_name() {
    for t in TOOLS {
        assert!(SKILL.contains(&format!("`{t}`")), "missing {t}");
    }
}

#[test]
fn no_tool_name_is_invented() {
    for tool in tool_names(SKILL) {
        assert!(TOOLS.contains(&tool), "unknown tool {tool}");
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
fn it_says_where_a_tasks_notes_are_and_how_to_leave_one() {
    let s = SKILL.to_lowercase();
    assert!(s.contains("unless `notes` in it is 0, read them with `task_notes`"));
    assert!(s.contains("with `about`: the task's id"));
    assert!(s.contains("before a long step"));
    assert!(s.contains("only a note put on the task is found that way"));
}
