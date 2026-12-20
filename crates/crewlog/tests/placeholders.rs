use crewlog::numbered_placeholders;

#[test]
fn rewrites_each_marker_in_order() {
    assert_eq!(
        numbered_placeholders("SELECT * FROM t WHERE a = ? AND b = ?"),
        "SELECT * FROM t WHERE a = $1 AND b = $2"
    );
}

#[test]
fn leaves_statements_without_markers_alone() {
    assert_eq!(numbered_placeholders("SELECT 1"), "SELECT 1");
    assert_eq!(numbered_placeholders(""), "");
}

#[test]
fn skips_markers_inside_string_literals() {
    assert_eq!(numbered_placeholders("SELECT '?' , ?"), "SELECT '?' , $1");
}

#[test]
fn doubled_quote_stays_inside_the_literal() {
    assert_eq!(
        numbered_placeholders("SELECT 'it''s ?', ?"),
        "SELECT 'it''s ?', $1"
    );
}

#[test]
fn skips_markers_inside_quoted_identifiers() {
    assert_eq!(
        numbered_placeholders("SELECT \"a?\" FROM t WHERE x = ?"),
        "SELECT \"a?\" FROM t WHERE x = $1"
    );
}

#[test]
fn numbers_past_nine_keep_counting() {
    let sql = ["?"; 11].join(",");
    assert!(numbered_placeholders(&sql).ends_with(",$10,$11"));
}
