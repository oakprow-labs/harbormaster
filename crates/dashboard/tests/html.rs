use harbormaster_dashboard::html::Html;

fn text(s: &str, limit: usize) -> String {
    let mut html = Html::new();
    html.text(s, limit);
    html.into_string()
}

#[test]
fn fixed_markup_is_kept_and_text_is_escaped() {
    let mut html = Html::new();
    html.fixed("<td class=\"id\">")
        .text("<script>alert(\"1\" & '2')</script>", 100)
        .fixed("</td>");
    assert_eq!(
        html.as_str(),
        "<td class=\"id\"><bdi>&lt;script&gt;alert(&quot;1&quot; &amp; &#39;2&#39;)\
         &lt;/script&gt;</bdi></td>"
    );
}

#[test]
fn text_that_is_escaped_already_is_escaped_again() {
    assert_eq!(text("&lt;", 10), "<bdi>&amp;lt;</bdi>");
}

#[test]
fn text_cannot_leave_its_own_element() {
    assert_eq!(text("</bdi><b>", 100), "<bdi>&lt;/bdi&gt;&lt;b&gt;</bdi>");
}

#[test]
fn plain_and_non_latin_text_is_unchanged() {
    for s in ["fix the build", "é 漢字 שלום", "👩\u{200d}🔧"] {
        assert_eq!(text(s, 100), format!("<bdi>{s}</bdi>"));
    }
    assert_eq!(text("", 100), "<bdi></bdi>");
}

#[test]
fn line_breaks_and_tabs_become_spaces() {
    assert_eq!(
        text("a\tb\nc\rd\u{85}e\u{2028}f\u{2029}g", 100),
        "<bdi>a b c d e f g</bdi>"
    );
}

#[test]
fn control_characters_are_replaced() {
    for c in (0u8..=0x1f).chain(0x7f..=0x9f).map(char::from) {
        let expected = match c {
            '\t' | '\n' | '\r' | '\u{85}' => ' ',
            _ => '\u{fffd}',
        };
        assert_eq!(
            text(&c.to_string(), 100),
            format!("<bdi>{expected}</bdi>"),
            "{c:?}"
        );
    }
    assert_eq!(text(" ~\u{a0}", 100), "<bdi> ~\u{a0}</bdi>");
}

#[test]
fn characters_that_reorder_text_are_replaced_and_their_neighbours_are_not() {
    for c in [
        '\u{61c}', '\u{200e}', '\u{200f}', '\u{202a}', '\u{202b}', '\u{202c}', '\u{202d}',
        '\u{202e}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    ] {
        assert_eq!(text(&c.to_string(), 100), "<bdi>\u{fffd}</bdi>", "{c:?}");
    }
    for c in [
        '\u{61b}', '\u{61d}', '\u{200d}', '\u{2010}', '\u{202f}', '\u{2065}', '\u{206a}',
    ] {
        assert_eq!(
            text(&c.to_string(), 100),
            format!("<bdi>{c}</bdi>"),
            "{c:?}"
        );
    }
}

/// Otherwise a title could look empty, and two ids could look the same.
#[test]
fn characters_that_show_nothing_and_shape_nothing_are_replaced() {
    let single = ['\u{200b}', '\u{2800}', '\u{3164}', '\u{feff}', '\u{ffa0}'];
    let blank_signs = [
        '\u{303f}',
        '\u{13441}',
        '\u{13442}',
        '\u{1d159}',
        '\u{1da7f}',
        '\u{1da80}',
    ];
    for c in single
        .into_iter()
        .chain(blank_signs)
        .chain('\u{115f}'..='\u{1160}')
        .chain('\u{2060}'..='\u{2064}')
        .chain('\u{e0000}'..='\u{e007f}')
    {
        assert_eq!(text(&c.to_string(), 100), "<bdi>\u{fffd}</bdi>", "{c:?}");
        assert_eq!(
            text(&format!("t{c}1"), 100),
            "<bdi>t\u{fffd}1</bdi>",
            "{c:?}"
        );
    }
}

#[test]
fn characters_that_shape_the_text_around_them_are_unchanged() {
    for s in [
        "\u{2764}\u{fe0f}",
        "1\u{fe0f}\u{20e3}",
        "\u{845b}\u{e0100}",
        "\u{645}\u{6cc}\u{200c}\u{62e}",
        "co\u{ad}operate",
        "\u{1820}\u{180b}\u{1821}",
        "\u{1820}\u{180e}\u{1821}",
        "\u{115e}\u{1161}",
        "\u{27ff}\u{2801}",
        "\u{3163}\u{3165}",
        "\u{303e}\u{13440}\u{13443}",
        "\u{1d158}\u{1d15a}\u{1da7e}\u{1da81}",
    ] {
        assert_eq!(text(s, 100), format!("<bdi>{s}</bdi>"), "{s:?}");
    }
}

#[test]
fn text_is_cut_only_when_it_is_longer_than_the_limit() {
    assert_eq!(text("abcd", 5), "<bdi>abcd</bdi>");
    assert_eq!(text("abcde", 5), "<bdi>abcde</bdi>");
    assert_eq!(text("abcdef", 5), "<bdi>abcde</bdi>… (cut)");
    assert_eq!(text("a", 0), "<bdi></bdi>… (cut)");
    assert_eq!(text("", 0), "<bdi></bdi>");
}

#[test]
fn the_limit_counts_characters_before_they_are_escaped() {
    assert_eq!(text("漢字漢", 2), "<bdi>漢字</bdi>… (cut)");
    assert_eq!(text("<<<", 2), "<bdi>&lt;&lt;</bdi>… (cut)");
}

#[test]
fn a_title_of_a_mebibyte_is_cut() {
    let title = "<".repeat(1024 * 1024);
    assert_eq!(
        text(&title, 200),
        format!("<bdi>{}</bdi>… (cut)", "&lt;".repeat(200))
    );
}

#[test]
fn a_piece_is_added_without_escaping_it_twice() {
    let mut row = Html::new();
    row.fixed("<li>").text("a & b", 100).fixed("</li>");
    let mut list = Html::new();
    list.fixed("<ul>").append(&row).append(&row).fixed("</ul>");
    assert_eq!(
        list.as_str(),
        "<ul><li><bdi>a &amp; b</bdi></li><li><bdi>a &amp; b</bdi></li></ul>"
    );
}
