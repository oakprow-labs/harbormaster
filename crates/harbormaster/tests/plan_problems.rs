//! What the reader of a plan file says about a problem, and the edges of its circles and texts.

use harbormaster::plan::{Item, Plan, read};

fn item<'a>(plan: &'a Plan, id: &str) -> &'a Item {
    plan.items.iter().find(|item| item.id == id).unwrap()
}

fn lines(plan: &Plan) -> Vec<usize> {
    plan.problems.iter().map(|problem| problem.line).collect()
}

/// An item with this ID that depends on these.
fn entry(id: &str, on: &str) -> String {
    format!("- [ ] **{id}. T.** x\n  _Depends on: {on}._\n")
}

#[test]
fn says_what_is_wrong_in_each_problem() {
    let long = format!("- [ ] **A. T.** {}\n", "a".repeat(32_769));
    let circle = [entry("A", "B"), entry("B", "C"), entry("C", "A")].concat();
    let cases: [(&str, &[&str]); 12] = [
        ("```\n", &["code fences and comments are not supported"]),
        ("- [ ] A. T.\n", &["not an item: `- [ ] **ID. Title.**`"]),
        (
            "_Depends on: nothing._\n",
            &["a dependency line outside an item"],
        ),
        ("- [ ] **A. .** x\n", &["the item has no title"]),
        ("- [ ] **A. T.**\n", &["the item has no text"]),
        (&long, &["the text is over 32768 bytes"]),
        (
            "- [ ] **A. T.** x\n- [ ] **A. U.** y\n",
            &["A is used twice", "A is used twice"],
        ),
        (&entry("A", "Z-9"), &["unknown ID Z-9"]),
        (&entry("A", "A"), &["the item depends on itself"]),
        (
            "- [ ] **A. T.** x\n  _Depends on: nothing_\n",
            &["bad dependency line"],
        ),
        (
            "- [ ] **A. T.** Depends on: x.\n",
            &["`Depends on:` belongs in the last line"],
        ),
        (
            &circle,
            &[
                "A is in a circle of dependencies",
                "B is in a circle of dependencies",
                "C is in a circle of dependencies",
            ],
        ),
    ];
    for (text, expected) in cases {
        let plan = read(text);
        let said = plan.problems.iter().map(|problem| &problem.message);
        assert_eq!(said.collect::<Vec<_>>(), expected);
    }
}

#[test]
fn reports_a_circle_of_two() {
    let plan = read(&[entry("A", "B"), entry("B", "A")].concat());
    assert_eq!(lines(&plan), [2, 4]);
    assert!(plan.items.iter().all(|item| !item.importable));
}

/// `A` reaches `C` directly and through `B`, so its second dependency is one the search has seen.
#[test]
fn keeps_every_item_of_a_circle_with_a_shortcut() {
    let plan = read(&[entry("A", "B, C"), entry("B", "C"), entry("C", "A")].concat());
    assert_eq!(lines(&plan), [2, 4, 6]);
    assert_eq!(plan.items.len(), 3);
    assert!(plan.items.iter().all(|item| !item.importable));
}

#[test]
fn takes_the_space_around_a_title_and_a_text_away() {
    let plan = read("- [ ] **A.  Spaced  .**\n\n  Body.\n\n- [ ] **B. T.** First.\n  Body.\n\n");
    assert!(plan.problems.is_empty(), "{:?}", plan.problems);
    assert_eq!(item(&plan, "A").title, "Spaced");
    assert_eq!(item(&plan, "A").text, "Body.");
    assert_eq!(item(&plan, "B").text, "First.\nBody.");
}
