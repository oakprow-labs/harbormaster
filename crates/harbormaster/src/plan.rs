//! The reader of a plan file, a list of tasks read line by line.
//!
//! An item starts at the left margin with `- [ ] **ID. Title.**`, or `[x]`
//! when it is done. An ID is ASCII letters, digits and `-`. The lines below
//! that are indented or blank belong to it. The last thing in an item may be
//! its dependency line, which may go over several lines:
//!
//! ```text
//! - [ ] **IMPORT-2. Put a plan on the board.**
//!   A client command.
//!   _Depends on: IMPORT-1 (the reader), REL-1._
//! ```
//!
//! Without dependencies it is `_Depends on: nothing._`. A note in parentheses
//! is skipped if no word in it is an ID of the file.
//!
//! This is not a Markdown reader. A file with a code fence or an HTML comment
//! is not supported, and what the reader does not know it reports.

use std::collections::{HashMap, HashSet};

const MAX_TEXT_BYTES: usize = 32_768;
const DEPENDS: &str = "Depends on:";

/// What [`read`] found in a file.
#[derive(Debug)]
#[non_exhaustive]
pub struct Plan {
    /// The items in file order, except that what an item depends on comes
    /// before it. Items in a circle cannot all come after each other.
    pub items: Vec<Item>,
    /// What is wrong with the file, by line.
    pub problems: Vec<Problem>,
}

/// One item of a plan.
#[derive(Debug)]
#[non_exhaustive]
pub struct Item {
    pub id: String,
    pub title: String,
    pub done: bool,
    /// The words after the title and the lines below, without their common
    /// indent and without the dependency line.
    pub text: String,
    /// `None` if the item has no dependency line. A line that cannot be read
    /// gives an empty list and a problem.
    pub depends_on: Option<Vec<String>>,
    /// The line of the item's first line, counted from 1.
    pub line: usize,
    /// False if the item has a problem, or the file is not supported.
    pub importable: bool,
}

/// Something the reader does not accept.
#[derive(Debug)]
#[non_exhaustive]
pub struct Problem {
    /// Counted from 1.
    pub line: usize,
    pub message: String,
}

/// Reads a plan. It never fails: see [`Plan::problems`].
pub fn read(text: &str) -> Plan {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = text.lines().map(str::trim_end).collect();
    let mut problems = Vec::new();
    // Each item with the words after its title and where its lines end.
    let mut found: Vec<(Item, &str, usize)> = Vec::new();
    // Whether the line may belong to the last item, and whether no heading or
    // broken box has come since that item began.
    let (mut inside, mut near) = (false, false);
    let mut supported = true;
    for (line, &raw) in (1..).zip(&lines) {
        let trimmed = raw.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") || raw.contains("<!--") {
            supported = false;
            report(
                &mut problems,
                line,
                "code fences and comments are not supported",
            );
        }
        let at_margin = !trimmed.is_empty() && !raw.starts_with([' ', '\t']);
        near &= !raw.starts_with('#');
        if is_near_dependency_line(raw) {
            report(&mut problems, line, "bad dependency line");
            if let Some((item, ..)) = found.last_mut().filter(|_| near) {
                item.importable = false;
            }
        }
        if (at_margin || !inside) && trimmed.starts_with("_Depends on:") {
            report(&mut problems, line, "a dependency line outside an item");
            if let Some((item, ..)) = found.last_mut().filter(|_| near) {
                item.importable = false;
            }
        }
        if !at_margin {
            if let Some((.., end)) = found.last_mut().filter(|_| inside) {
                *end = line;
            } else if is_box(unmarked(raw)) {
                // `near` stays: a dependency line below may still be the last item's.
                report(&mut problems, line, "not an item: `- [ ] **ID. Title.**`");
            }
        } else if let Some((item, words)) = header(raw, line) {
            found.push((item, words, line));
            (inside, near) = (true, true);
        } else {
            inside = false;
            let starts = ["- [", "* [", "+ ["];
            let broken = starts.iter().any(|start| raw.starts_with(start));
            if broken || is_box(unmarked(raw)) {
                // A box of another shape may be a step, as in the indented case.
                near &= !broken;
                report(&mut problems, line, "not an item: `- [ ] **ID. Title.**`");
            }
        }
    }
    resolve(&lines, found, problems, supported)
}

fn report(problems: &mut Vec<Problem>, line: usize, message: impl Into<String>) {
    let message = message.into();
    problems.push(Problem { line, message });
}

/// Spaces, also those of no width, which `trim_start` leaves.
fn is_space(c: char) -> bool {
    c.is_whitespace() || matches!(c, '\u{200b}'..='\u{200d}' | '\u{2060}' | '\u{feff}')
}

/// The line without the spaces and block quote marks before it.
fn unmarked(line: &str) -> &str {
    line.trim_start_matches(|c| c == '>' || is_space(c))
}

/// Whether the line starts like a dependency line but not in its exact form.
fn is_near_dependency_line(line: &str) -> bool {
    let words = line.trim_start_matches(is_space);
    let starts = words
        .get(.."_depends".len())
        .is_some_and(|start| start.eq_ignore_ascii_case("_depends"));
    // The exact form after a space of no width is not read either.
    starts && !line.trim_start().starts_with("_Depends on:")
}

/// Whether the line starts a bulleted or numbered entry with a checkbox, however it is spaced.
/// A digit between the brackets makes a reference, not a checkbox.
fn is_box(line: &str) -> bool {
    let number = line.trim_start_matches(|c: char| c.is_ascii_digit());
    let after_marker = if number.len() < line.len() {
        number.strip_prefix(['.', ')'])
    } else {
        line.strip_prefix(['-', '*', '+'])
    };
    after_marker
        .and_then(|rest| rest.trim_start().strip_prefix('['))
        .and_then(|rest| rest.split_once(']'))
        .is_some_and(|(mark, rest)| {
            let mark = mark.trim();
            mark.chars().count() <= 1
                && !mark.starts_with(|c: char| c.is_ascii_digit())
                && !rest.starts_with('(')
        })
}

/// The item whose first line is `raw`, and the words after its title.
fn header(raw: &str, line: usize) -> Option<(Item, &str)> {
    let (done, rest) = match raw.strip_prefix("- [ ] **") {
        Some(rest) => (false, rest),
        None => {
            let rest = raw.strip_prefix("- [x] **");
            (true, rest.or_else(|| raw.strip_prefix("- [X] **"))?)
        }
    };
    let (name, words) = rest.split_once("**")?;
    let (id, title) = name.strip_suffix('.')?.split_once(". ")?;
    if id.is_empty() || !id.chars().all(is_id_char) {
        return None;
    }
    let item = Item {
        id: id.to_string(),
        title: title.trim().to_string(),
        done,
        text: String::new(),
        depends_on: None,
        line,
        importable: true,
    };
    Some((item, words.trim()))
}

fn is_id_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '-'
}

/// The item's text: the words of its first line, then the lines below.
fn join_text(first: &str, body: &[&str]) -> String {
    let indent = |line: &&str| line.len() - line.trim_start_matches([' ', '\t']).len();
    let lines = body.iter().filter(|line| !line.is_empty());
    let common = lines.map(indent).min().unwrap_or(0);
    let mut text = first.to_string();
    for line in body {
        text.push('\n');
        text.push_str(line.get(common..).unwrap_or(""));
    }
    text.trim_matches('\n').to_string()
}

/// The IDs a dependency line names, or `None` if it is not in the exact form.
/// `known` says whether a word is an ID of the file.
fn dependencies(line: &str, known: impl Fn(&str) -> bool) -> Option<Vec<&str>> {
    let mut rest = line.strip_prefix("_Depends on: ")?.strip_suffix("._")?;
    let mut ids = Vec::new();
    if rest == "nothing" {
        return Some(ids);
    }
    loop {
        let end = rest.find(|c| !is_id_char(c)).unwrap_or(rest.len());
        let (id, after) = rest.split_at(end);
        if id.is_empty() || id == "nothing" {
            return None;
        }
        ids.push(id);
        rest = after;
        if let Some(open) = rest.strip_prefix(" (").or_else(|| rest.strip_prefix('(')) {
            let (note, after) = open.split_once(')')?;
            if note.contains(['(', '_']) || note.split(|c| !is_id_char(c)).any(&known) {
                return None;
            }
            rest = after;
        }
        if rest.is_empty() {
            return Some(ids);
        }
        rest = rest.strip_prefix(", ")?;
    }
}

/// Finishes the items: what needs all IDs of the file, and the order.
fn resolve(
    lines: &[&str],
    found: Vec<(Item, &str, usize)>,
    mut problems: Vec<Problem>,
    supported: bool,
) -> Plan {
    let mut index = HashMap::new();
    let mut twice = HashSet::new();
    for (at, (item, ..)) in found.iter().enumerate() {
        if *index.entry(item.id.clone()).or_insert(at) != at {
            twice.insert(item.id.clone());
        }
    }
    let mut items = Vec::with_capacity(found.len());
    let mut edges = Vec::with_capacity(found.len());
    let mut dep_lines = Vec::with_capacity(found.len());
    for (mut item, words, end) in found {
        let before = problems.len();
        let body = &lines[item.line..end];
        let starts_tail = |line: &&str| line.trim_start().starts_with("_Depends on:");
        let split = body.iter().position(starts_tail).unwrap_or(body.len());
        let (body, tail) = body.split_at(split);
        let dep_line = item.line + split + 1;
        let mut misplaced_in_tail = false;
        for (line, raw) in (item.line..).zip(&lines[item.line - 1..end]) {
            let allowed = usize::from(line == dep_line);
            if raw.matches(DEPENDS).count() > allowed {
                let message = "`Depends on:` belongs in the last line";
                report(&mut problems, line, message);
                misplaced_in_tail |= line >= dep_line;
            }
        }
        item.text = join_text(words, body);
        if item.title.is_empty() {
            report(&mut problems, item.line, "the item has no title");
        }
        if item.text.is_empty() {
            report(&mut problems, item.line, "the item has no text");
        }
        if item.text.len() > MAX_TEXT_BYTES {
            report(&mut problems, item.line, "the text is over 32768 bytes");
        }
        if twice.contains(&item.id) {
            let message = format!("{} is used twice", item.id);
            report(&mut problems, item.line, message);
        }
        let mut on = Vec::new();
        if !tail.is_empty() {
            let parts = tail.iter().map(|line| line.trim_start());
            let joined = parts.filter(|line| !line.is_empty()).collect::<Vec<_>>();
            let joined = joined.join(" ");
            let mut names = Vec::new();
            // A second one may be split over two lines, so no line shows it.
            let once = joined.matches(DEPENDS).count() == 1;
            let ids = dependencies(&joined, |word| index.contains_key(word));
            match ids.filter(|_| once) {
                Some(ids) => names = ids,
                None if misplaced_in_tail => {}
                None => report(&mut problems, dep_line, "bad dependency line"),
            }
            let mut seen = HashSet::new();
            names.retain(|id| seen.insert(*id));
            for &id in &names {
                match index.get(id) {
                    _ if id == item.id => {
                        report(&mut problems, dep_line, "the item depends on itself");
                    }
                    Some(&other) => on.push(other),
                    None => report(&mut problems, dep_line, format!("unknown ID {id}")),
                }
            }
            item.depends_on = Some(names.into_iter().map(String::from).collect());
        }
        item.importable &= supported && problems.len() == before;
        items.push(item);
        edges.push(on);
        dep_lines.push(dep_line);
    }

    let mut order = Vec::with_capacity(items.len());
    for group in groups(&edges) {
        for &at in group.iter().filter(|_| group.len() > 1) {
            let message = format!("{} is in a circle of dependencies", items[at].id);
            report(&mut problems, dep_lines[at], message);
            items[at].importable = false;
        }
        order.extend(group);
    }
    problems.sort_by_key(|problem| problem.line);
    let mut slots: Vec<_> = items.into_iter().map(Some).collect();
    let items = order.into_iter();
    let items = items.filter_map(|at| slots[at].take()).collect();
    Plan { items, problems }
}

/// The nodes in groups: two are in one group exactly if each depends on the
/// other, directly or not. A group comes after the groups it depends on
/// (Tarjan's algorithm, without recursion).
fn groups(edges: &[Vec<usize>]) -> Vec<Vec<usize>> {
    let unset = usize::MAX;
    let mut seen = vec![unset; edges.len()];
    let mut low = vec![0; edges.len()];
    let mut grouped = vec![false; edges.len()];
    let (mut stack, mut path, mut groups) = (Vec::new(), Vec::new(), Vec::new());
    let mut count = 0;
    for start in 0..edges.len() {
        if seen[start] == unset {
            path.push((start, 0));
        }
        while let Some((node, next)) = path.pop() {
            if next == 0 {
                seen[node] = count;
                low[node] = count;
                count += 1;
                stack.push(node);
            }
            if let Some(&other) = edges[node].get(next) {
                path.push((node, next + 1));
                if seen[other] == unset {
                    path.push((other, 0));
                } else if !grouped[other] {
                    low[node] = low[node].min(seen[other]);
                }
                continue;
            }
            if low[node] == seen[node] {
                let mut group = Vec::new();
                while let Some(member) = stack.pop() {
                    grouped[member] = true;
                    group.push(member);
                    if member == node {
                        break;
                    }
                }
                groups.push(group);
            }
            if let Some(&(parent, _)) = path.last() {
                low[parent] = low[parent].min(low[node]);
            }
        }
    }
    groups
}
