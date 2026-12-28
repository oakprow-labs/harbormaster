use harbormaster_client::Note;
use harbormaster_waker::ping::{count, pinged, search_pattern};
use harbormaster_waker::shown;

#[test]
fn a_ping_is_an_at_sign_and_a_whole_name_at_the_very_start() {
    for body in [
        "@pc/alice",
        "@pc/alice look",
        "@pc/alice: look",
        "@pc/alice, look",
        "@pc/alice\nlook",
        "@pc/alice\tlook",
    ] {
        assert_eq!(pinged(body), Some("pc/alice"), "{body:?}");
    }
    for (body, other) in [
        ("@pc/alice2 look", "pc/alice2"),
        ("@pc/alice/x", "pc/alice/x"),
        ("@pc/alice.", "pc/alice."),
        ("@pc/Alice", "pc/Alice"),
        ("@pc/alice\u{200f} look", "pc/alice\u{200f}"),
    ] {
        assert_eq!(pinged(body), Some(other), "{body:?}");
    }
    for body in [
        "",
        "@",
        "@ pc/alice",
        "@pc",
        "@pc/",
        "@/alice",
        "@pc//alice",
        " @pc/alice",
        "\n@pc/alice",
        "pc/alice",
        "thanks @pc/alice",
        "\u{feff}@pc/alice",
        "@@pc:/alice",
    ] {
        assert_eq!(pinged(body), None, "{body:?}");
    }
}

#[test]
fn the_pings_on_a_task_are_counted_for_every_name() {
    let notes = ["@pc/alice a", "@mac/x/y b", "done", "@bob c", "@pc/alice a"]
        .map(|body| Note::new("n", 0, "a", "k", body));
    assert_eq!(count(&notes), 3);
}

#[test]
fn one_pattern_finds_the_pings_for_all_names() {
    for (names, pattern) in [
        (&["pc/alice"][..], "@pc/alice%"),
        (&[r"pc/50%_o\ff"], r"@pc/50\%\_o\\ff%"),
        (&["pc/alice", "pc/al", "pc/albert"], "@pc/al%"),
        (&["pc/al", "pc/alice"], "@pc/al%"),
        (&["pc/a", "mac/a"], "@%"),
        (&[], "@%"),
    ] {
        assert_eq!(search_pattern(names.iter().copied()), pattern, "{names:?}");
    }
}

#[test]
fn text_from_the_board_is_shown_escaped_and_short() {
    assert_eq!(shown("t1"), "\"t1\"");
    assert_eq!(
        shown("a\n\u{1b}[2J\u{202e}\"\0"),
        r#""a\n\u{1b}[2J\u{202e}\"\0""#
    );
    assert_eq!(shown(&"x".repeat(100)), format!("\"{}\"", "x".repeat(100)));
    assert_eq!(
        shown(&"\u{eb}".repeat(101)),
        format!("\"{}\"... (202 bytes)", "\u{eb}".repeat(100))
    );
}
