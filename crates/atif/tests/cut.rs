use harbormaster_atif::{left_out, mask_and_cut};
use serde_json::json;

fn cut_mark(bytes: usize) -> serde_json::Value {
    json!({"truncation": {"strategy": "head_tail", "original_bytes": bytes}})
}

#[test]
fn text_is_cut_only_above_the_limit() {
    for whole in ["abcdefghi", "abcdefghij"] {
        let kept = mask_and_cut(whole, 5, 5);
        assert_eq!((kept.text.as_str(), kept.mark), (whole, None));
    }
    let kept = mask_and_cut("abcdefghijk", 5, 5);
    assert_eq!(kept.text, "abcdeghijk");
    assert_eq!(kept.mark, Some(cut_mark(11)));
}

#[test]
fn either_end_may_be_empty() {
    assert_eq!(mask_and_cut("abcdef", 2, 0).text, "ab");
    assert_eq!(mask_and_cut("abcdef", 0, 2).text, "ef");
    assert_eq!(mask_and_cut("abcdef", 0, 0).text, "");
    assert_eq!(
        mask_and_cut("abcdef", usize::MAX, usize::MAX).text,
        "abcdef"
    );
    // The two limits together are more than the largest number.
    assert_eq!(mask_and_cut("abcdef", usize::MAX, 10).text, "abcdef");
    assert_eq!(mask_and_cut("", 0, 0).mark, None);
}

#[test]
fn characters_stay_whole() {
    // Each of these four characters has three bytes.
    let text = "€€€€";
    for (limit, expected) in [(2, ""), (3, "€€"), (4, "€€"), (5, "€€")] {
        let kept = mask_and_cut(text, limit, limit);
        assert_eq!(kept.text, expected, "{limit}");
        assert_eq!(kept.mark, Some(cut_mark(12)));
    }
}

#[test]
fn a_secret_across_the_cut_leaves_no_part_behind() {
    let secret = "q7Rz".repeat(9);
    let text = format!("{}PASSWORD={secret} {}", "a".repeat(20), "b".repeat(40));
    for limit in 0..50 {
        let kept = mask_and_cut(&text, limit, limit);
        assert!(
            !kept.text.contains("q7") && !kept.text.contains("Rz"),
            "{limit}"
        );
    }
    let kept = mask_and_cut(&text, 8, 8);
    let after_masking = text.len() - secret.len() + "[REDACTED]".len();
    let mark = kept.mark.unwrap();
    assert_eq!(mark["truncation"], cut_mark(after_masking)["truncation"]);
    assert_eq!(mark["redactions"][0]["count"], 1);
}

#[test]
fn what_is_left_out_is_marked_with_its_size() {
    let mark = json!({
        "redactions": [{"strategy": "omitted", "reason": "policy"}],
        "extensions": {"dev.oakprow.harbormaster": {"bytes": 812}},
    });
    assert_eq!(left_out(812), mark);
}
