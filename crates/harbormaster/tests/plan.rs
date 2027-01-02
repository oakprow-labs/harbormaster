//! The reader of a plan file.

use std::collections::HashMap;

use harbormaster::plan::{Item, Plan, read};

fn item<'a>(plan: &'a Plan, id: &str) -> &'a Item {
    plan.items.iter().find(|item| item.id == id).unwrap()
}

fn ids(plan: &Plan) -> Vec<&str> {
    plan.items.iter().map(|item| item.id.as_str()).collect()
}

fn lines(plan: &Plan) -> Vec<usize> {
    plan.problems.iter().map(|problem| problem.line).collect()
}

fn deps(plan: &Plan, id: &str) -> Option<Vec<String>> {
    item(plan, id).depends_on.clone()
}

/// An item `A-1` with these lines below its first line, after an item `B-1`.
fn after_b(body: &str) -> Plan {
    read(&format!(
        "- [x] **B-1. Base.** Text.\n- [ ] **A-1. Next.** Do.\n{body}\n"
    ))
}

#[test]
fn reads_an_item_and_where_it_ends() {
    let plan = read(
        "# Plan\n\n- [ ] **A-1. First.** Words.\n  More.\n\n    - [ ] **C-1. Text.**\n  \
         _Depends on: nothing._\n\nProse, Depends on: nobody.\n- [x] **B-1. Second.**\n  Body.\n\
         - [X] **b2. Third.** T.\n## Next\n  not ours\n",
    );
    assert!(plan.problems.is_empty(), "{:?}", plan.problems);
    assert_eq!(ids(&plan), ["A-1", "B-1", "b2"]);
    let first = item(&plan, "A-1");
    assert_eq!(
        (first.title.as_str(), first.line, first.done),
        ("First", 3, false)
    );
    assert_eq!(first.text, "Words.\nMore.\n\n  - [ ] **C-1. Text.**");
    assert_eq!(first.depends_on, Some(vec![]));
    assert!(first.importable);
    assert!(item(&plan, "B-1").done && item(&plan, "b2").done);
    assert_eq!(item(&plan, "b2").text, "T.");
    assert_eq!(deps(&plan, "B-1"), None);
}

#[test]
fn reads_the_dependency_line() {
    for (body, expected) in [
        ("  _Depends on: B-1._", vec!["B-1"]),
        ("  _Depends on:\n  B-1,\n\n  C-1._\n", vec!["B-1", "C-1"]),
        (
            "  _Depends on: B-1 (the store, v2), C-1(too)._",
            vec!["B-1", "C-1"],
        ),
        ("  _Depends on: B-1, B-1._", vec!["B-1"]),
    ] {
        let plan = after_b(&format!("{body}\n- [ ] **C-1. Other.** T."));
        assert!(plan.problems.is_empty(), "{body}: {:?}", plan.problems);
        assert_eq!(deps(&plan, "A-1").unwrap(), expected, "{body}");
    }
}

#[test]
fn refuses_any_other_dependency_line() {
    for tail in [
        "_Depends on: B-1_",
        "_Depends on: B-1._ And more.",
        "_Depends on: B-1._\n  More.",
        "_Depends on: B-1 and B-1._",
        "_Depends on: B-1,B-1._",
        "_Depends on:  B-1._",
        "_Depends on: ._",
        "_Depends on: B-1, nothing._",
        "_Depends on: nothing (yet)._",
        "_Depends on: B-1 (a) (b)._",
        "_Depends on: B-1 (a (b))._",
        "_Depends on: B-1 (a (b)._",
        "_Depends on: B-1 (a_b)._",
        "_Depends on: B-1 (open._",
        "_Depends on: B-1 (after B-1)._",
        "_Depends on: B-1 (see A-1, maybe)._",
    ] {
        let plan = after_b(&format!("  Text.\n  {tail}"));
        assert_eq!(lines(&plan), [4], "{tail}");
        assert!(!item(&plan, "A-1").importable, "{tail}");
        assert!(item(&plan, "B-1").importable, "{tail}");
        assert_eq!(deps(&plan, "A-1"), Some(vec![]), "{tail}");
    }
}

#[test]
fn reports_depends_on_anywhere_else() {
    for (body, line) in [
        ("  Text. _Depends on: B-1._", 3),
        ("  Depends on: B-1.\n  _Depends on: B-1._", 3),
        ("  Text.\n  _Depends on: B-1._\n  _Depends on: B-1._", 5),
        ("  Text.\n  _Depends on: B-1. Depends on: B-1._", 4),
        ("  _Depends on: B-1 (Depends\n  on: x)._", 3),
        ("  _Depends on: B-1. Depends\n  on: garbage", 3),
    ] {
        let plan = after_b(body);
        assert_eq!(lines(&plan), [line], "{body}");
        assert!(!item(&plan, "A-1").importable);
    }
    let plan = after_b("  Depends on: q.\n  _Depends on: B-1_");
    assert_eq!(lines(&plan), [3, 4]);
    let plan = read("- [ ] **A-1. T.** Depends on: x.\n");
    assert_eq!(lines(&plan), [1]);
    assert!(!item(&plan, "A-1").importable);
    assert!(after_b("  It depends on: nothing.").problems.is_empty());
}

#[test]
fn reports_a_dependency_line_that_no_item_holds() {
    for body in [
        "  Text.\n_Depends on: B-1._",
        "  Text,\nwrapped.\n  _Depends on: B-1._",
    ] {
        let plan = after_b(body);
        assert_eq!(plan.problems.len(), 1, "{body}");
        assert!(!item(&plan, "A-1").importable, "{body}");
        assert_eq!(deps(&plan, "A-1"), None, "{body}");
    }
    for between in [
        "## Next",
        "- [ ] **C-1. A title that",
        "- [ ] C-1. No bold.",
    ] {
        let plan = after_b(&format!("  Text.\n{between}\n  _Depends on: B-1._"));
        assert_eq!(*lines(&plan).last().unwrap(), 5, "{between}");
        assert!(item(&plan, "A-1").importable, "{between}");
    }
}

#[test]
fn does_not_import_a_file_with_fences_or_comments() {
    for mark in [
        "```",
        "  ~~~text",
        "\t````",
        "text <!-- note",
        "  <!-- x -->",
    ] {
        let plan = read(&format!("- [ ] **A-1. T.** Text.\n{mark}\n\n{mark}\n"));
        assert_eq!(lines(&plan), [2, 4], "{mark}");
        assert!(!item(&plan, "A-1").importable);
    }
    assert!(read("Use `` or ~~ here.\n").problems.is_empty());
}

#[test]
fn reports_a_box_that_is_not_an_item() {
    for line in [
        "- [ ] A-1. No bold.",
        "- [] **A-1. T.**",
        "- [y] **A-1. T.**",
        "- [ ]**A-1. T.**",
        "* [ ] **A-1. T.**",
        "+ [x] **A-1. T.**",
        "- [ ] **A_1. T.**",
        "- [ ] **é-1. T.**",
        "- [ ] **A-1 T.**",
        "- [ ] **A-1.**",
        "- [ ] **. T.**",
        "- [ ] **A-1. T**.",
        "- [ ] **A-1. T.",
        "-  [ ] **A-1. T.**",
        "- \t[x] **A-1. T.**",
        "-[ ] **A-1. T.**",
        "*  [] **A-1. T.**",
        "1. [ ] **A-1. T.**",
        "10) [x] A step.",
    ] {
        let plan = read(&format!("{line}\n  Text.\n"));
        assert_eq!(lines(&plan), [1], "{line}");
        assert!(plan.items.is_empty(), "{line}");
    }
}

#[test]
fn reports_an_indented_box_outside_an_item() {
    for line in [
        "  - [ ] **A-1. T.** Text.",
        "\t- [x] **A-1. T.** Text.",
        "  *  [ ] **A-1. T.** Text.",
        " + [ ] A step.",
        "  1. [ ] A step.",
    ] {
        let plan = read(&format!("# Plan\n\n{line}\n"));
        assert_eq!(lines(&plan), [3], "{line}");
        assert!(plan.items.is_empty(), "{line}");
    }
    let plan = read("- Links\n  - [docs](x)\n  -[a](b)\n  - text [ ]\n1. [docs](x)\n1.5 [x] up\n");
    assert!(plan.problems.is_empty(), "{:?}", plan.problems);
    let plan =
        read("Notes\n  - [1] a footnote\n1. [1] a source\n  - [docs] text\n1. [docs] text\n");
    assert!(plan.problems.is_empty(), "{:?}", plan.problems);
    let plan = after_b("  Text.\n  - [ ] **C-1. Text.**");
    assert!(plan.problems.is_empty(), "{:?}", plan.problems);
    assert_eq!(item(&plan, "A-1").text, "Do.\nText.\n- [ ] **C-1. Text.**");
}

/// The text went on at the margin, so the dependency line may be the item's.
#[test]
fn an_indented_box_does_not_hide_that_an_item_lost_its_dependencies() {
    let plan = after_b("  Text,\nwrapped.\n  - [ ] A step.\n  _Depends on: B-1._");
    assert_eq!(lines(&plan), [5, 6]);
    assert!(!item(&plan, "A-1").importable);
}

/// The dependency line below such a box may be the item's.
#[test]
fn a_box_at_the_margin_does_not_hide_that_an_item_lost_its_dependencies() {
    for line in ["1. [ ] step", "10) [x] step", "-  [ ] step", "-[ ] step"] {
        let plan = after_b(&format!("  Text.\n{line}\n  _Depends on: B-1._"));
        assert_eq!(lines(&plan), [4, 5], "{line}");
        assert!(!item(&plan, "A-1").importable, "{line}");
    }
}

#[test]
fn reports_an_empty_title_or_text() {
    for text in [
        "- [ ] **A-1. .** Text.\n",
        "- [ ] **A-1. T.**\n\n  _Depends on: nothing._\n",
    ] {
        let plan = read(text);
        assert_eq!(lines(&plan), [1], "{text}");
        assert!(!item(&plan, "A-1").importable);
    }
}

#[test]
fn reports_ids_used_twice_unknown_ids_and_self() {
    let plan = read("- [ ] **A-1. T.** x\n- [ ] **A-1. U.** y\n");
    assert_eq!(lines(&plan), [1, 2]);
    assert!(plan.items.iter().all(|item| !item.importable));
    let plan = read("- [ ] **A-1. T.** x\n- [ ] **A-1. U.** y\n  _Depends on: A-1._\n");
    assert_eq!(lines(&plan), [1, 2, 3]);
    for tail in [
        "_Depends on: Z-9._",
        "_Depends on: A-1._",
        "_Depends on: b-1._",
    ] {
        let plan = after_b(&format!("  Text.\n  {tail}"));
        assert_eq!(lines(&plan), [4], "{tail}");
        assert!(!item(&plan, "A-1").importable);
    }
}

#[test]
fn reports_circles_and_keeps_the_order() {
    let entry = |id: &str, on: &str| format!("- [ ] **{id}. T.** x\n  _Depends on: {on}._\n");
    let plan = read(
        &[
            entry("A", "C"),
            entry("B", "nothing"),
            entry("C", "nothing"),
        ]
        .concat(),
    );
    assert_eq!(ids(&plan), ["C", "A", "B"]);
    let plan = read(
        &[
            entry("D", "A"),
            entry("A", "B"),
            entry("B", "C"),
            entry("C", "A, E"),
            entry("E", "nothing"),
        ]
        .concat(),
    );
    assert_eq!(lines(&plan), [4, 6, 8]);
    assert!(item(&plan, "D").importable && item(&plan, "E").importable);
    assert!(["A", "B", "C"].iter().all(|id| !item(&plan, id).importable));
    let at = |id| ids(&plan).iter().position(|other| *other == id).unwrap();
    assert!(at("A") < at("D") && at("E") < at("C"));
}

#[test]
fn allows_32768_bytes_of_text_and_no_more() {
    for (bytes, fits) in [(32_768, true), (32_769, false)] {
        let text = format!("é{}", "a".repeat(bytes - 4));
        let plan = read(&format!(
            "- [ ] **A-1. T.** x\n  {text}\n  _Depends on: nothing._\n"
        ));
        assert_eq!(item(&plan, "A-1").text.len(), bytes);
        assert_eq!(item(&plan, "A-1").importable, fits);
        assert_eq!(plan.problems.len(), usize::from(!fits));
    }
}

#[test]
fn takes_crlf_bom_tabs_and_no_final_newline() {
    let plan = read("\u{feff}- [ ] **A-1. Ünï.** 語\r\n\tmore \u{a0}\r\n\t_Depends on: nothing._");
    assert!(plan.problems.is_empty(), "{:?}", plan.problems);
    assert_eq!(item(&plan, "A-1").title, "Ünï");
    assert_eq!(item(&plan, "A-1").text, "語\nmore");
}

struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
}

#[test]
fn reads_random_plans_and_survives_damage() {
    let mut random = Random(0x9e37_79b9);
    for _ in 0..500 {
        let count = 1 + random.below(12);
        let mut rank: Vec<usize> = (0..count).collect();
        for i in 1..count {
            rank.swap(i, random.below(i + 1));
        }
        let mut text = String::new();
        let mut expected = HashMap::new();
        for i in 0..count {
            let done = random.below(2) == 0;
            let mut on: Vec<String> = (0..count)
                .filter(|&j| rank[j] < rank[i] && random.below(3) == 0)
                .map(|j| format!("N-{j}"))
                .collect();
            let mark = if done { "x" } else { " " };
            text += &format!("- [{mark}] **N-{i}. Title {i}.**\n  Body {i}.\n\n");
            let line = match random.below(4) {
                0 if on.is_empty() => None,
                _ if on.is_empty() => Some("nothing".to_string()),
                _ => Some(on.join([", ", ",\n  "][random.below(2)])),
            };
            if let Some(line) = &line {
                text += &format!("  _Depends on: {line}._\n");
            } else {
                on.clear();
            }
            expected.insert(format!("N-{i}"), (done, line.map(|_| on)));
        }
        let plan = read(&text);
        assert!(plan.problems.is_empty(), "{text}{:?}", plan.problems);
        assert_eq!(plan.items.len(), count);
        for (at, item) in plan.items.iter().enumerate() {
            assert_eq!(
                (item.done, item.depends_on.clone()),
                expected[&item.id],
                "{text}"
            );
            for dep in item.depends_on.iter().flatten() {
                assert!(ids(&plan)[..at].contains(&dep.as_str()), "{text}");
            }
        }

        let mut damaged: Vec<char> = text.chars().collect();
        for _ in 0..1 + random.below(8) {
            let at = random.below(damaged.len() + 1);
            let pieces = [
                "\n",
                " ",
                "_",
                "(",
                ")",
                "*",
                "-",
                "[",
                ".",
                ",",
                "é",
                "`",
                "Depends on:",
            ];
            if random.below(3) == 0 && at < damaged.len() {
                damaged.remove(at);
            } else {
                damaged.splice(at..at, pieces[random.below(pieces.len())].chars());
            }
        }
        let damaged: String = damaged.into_iter().collect();
        let last = damaged.lines().count();
        for problem in read(&damaged).problems {
            assert!((1..=last).contains(&problem.line), "{damaged}");
        }
    }
}

#[test]
fn reads_large_files_of_each_repeated_unit() {
    let head = "- [ ] **A. T.** x\n";
    for unit in [
        "- [ ] **A. T.** x\n",
        "- [ ] bad\n",
        "  text\n",
        "\n",
        "```\n",
        "  Depends on: A.\n",
        "  _Depends on: A._\n",
        "_Depends on: A._\n",
    ] {
        read(&format!("{head}{}", unit.repeat(100_000)));
    }
    for unit in ["Depends on:", "<!--", "**", "(", " "] {
        read(&format!("{head}  {}\n", unit.repeat(100_000)));
    }
    for unit in ["A, ", "A (", "A (x), ", "Z, "] {
        read(&format!(
            "{head}  _Depends on: {}A._\n",
            unit.repeat(100_000)
        ));
    }
    let mut chain = String::new();
    for i in 0..100_000 {
        chain += &format!(
            "- [ ] **A-{i}. T.** x\n  _Depends on: A-{}._\n",
            (i + 1) % 100_000
        );
    }
    assert_eq!(read(&chain).problems.len(), 100_000);
}

#[test]
fn reads_the_plan_of_this_repository() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/plan.md");
    let text = std::fs::read_to_string(path).unwrap();
    let plan = read(&text);
    assert!(plan.problems.is_empty(), "{:?}", plan.problems);
    let boxes = text.lines().filter(|line| line.starts_with("- [")).count();
    assert_eq!(plan.items.len(), boxes);
    assert!(plan.items.iter().all(|item| item.importable));
}

fn said(plan: &Plan) -> Vec<(usize, &str)> {
    let problems = plan.problems.iter();
    problems
        .map(|problem| (problem.line, problem.message.as_str()))
        .collect()
}

#[test]
fn reports_a_near_miss_of_a_dependency_line() {
    for tail in [
        "  _depends on: B-1._",
        "  _DEPENDS ON: B-1._",
        "  _Depends on B-1._",
        "  _Depends  on: B-1._",
        "  _Depends\u{a0}on: B-1._",
        "  _Depends\n  on: B-1._",
        "\u{200b}_Depends on: B-1._",
        "_depends on: B-1._",
    ] {
        let plan = after_b(&format!("  Text.\n{tail}"));
        assert_eq!(said(&plan), [(4, "bad dependency line")], "{tail}");
        assert!(!item(&plan, "A-1").importable, "{tail}");
        assert!(item(&plan, "B-1").importable, "{tail}");
    }
    // Indented, it was already reported as misplaced.
    let plan = after_b("  Text.\n  \u{200b}_Depends on: B-1._");
    assert!(!item(&plan, "A-1").importable);
    let plan = read("_depends on: nothing._\n");
    assert_eq!(said(&plan), [(1, "bad dependency line")]);
    assert!(
        after_b("  _Dependencies_ are listed.\n  It _depends on you.")
            .problems
            .is_empty()
    );
}

#[test]
fn reports_a_box_that_is_hidden_or_spaced_inside() {
    for line in [
        "\u{a0}- [ ] A step.",
        "\u{200b}- [ ] **A-1. T.** x",
        "  \u{200b}- [ ] A step.",
        "> - [ ] **A-1. T.** x",
        ">- [x] A step.",
        "  > 1. [ ] A step.",
        "> > - [ ] A step.",
        "  - [x ] A step.",
        "  -  [ x] A step.",
        "  - [  ] A step.",
        "1. [ x ] A step.",
    ] {
        let plan = read(&format!("# Plan\n\n{line}\n"));
        let expected = [(3, "not an item: `- [ ] **ID. Title.**`")];
        assert_eq!(said(&plan), expected, "{line}");
        assert!(plan.items.is_empty(), "{line}");
    }
    let plan = read("> [docs](x)\n> - [docs](x)\n> 1. [1] a source\n  - [ 1] a footnote\n");
    assert!(plan.problems.is_empty(), "{:?}", plan.problems);
}

#[test]
fn ends_a_line_at_a_bare_carriage_return() {
    let plan = read(
        "- [ ] **A-1. T.** x\r  _Depends on: nothing._\r- [ ] **B-1. U.** y\r\n  _Depends on: A-1._\r",
    );
    assert!(plan.problems.is_empty(), "{:?}", plan.problems);
    assert_eq!(ids(&plan), ["A-1", "B-1"]);
    assert_eq!(item(&plan, "A-1").text, "x");
    assert_eq!(deps(&plan, "B-1").unwrap(), ["A-1"]);
    let plan = read("- [ ] **A-1. T.** x\r- [ ] B-1. No bold.\r");
    assert_eq!(said(&plan), [(2, "not an item: `- [ ] **ID. Title.**`")]);
}
