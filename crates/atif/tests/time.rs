use harbormaster_atif::{canonical_time, time_from_millis};

#[test]
fn milliseconds_as_text() {
    for (millis, text) in [
        (0, "1970-01-01T00:00:00.000Z"),
        (1, "1970-01-01T00:00:00.001Z"),
        (951_782_400_000, "2000-02-29T00:00:00.000Z"),
        (1_709_251_199_999, "2024-02-29T23:59:59.999Z"),
        (1_798_761_599_999, "2026-12-31T23:59:59.999Z"),
        (1_798_761_600_000, "2027-01-01T00:00:00.000Z"),
        (4_107_542_399_999, "2100-02-28T23:59:59.999Z"),
        (4_107_542_400_000, "2100-03-01T00:00:00.000Z"),
        (253_402_300_799_999, "9999-12-31T23:59:59.999Z"),
    ] {
        assert_eq!(time_from_millis(millis).as_deref(), Some(text));
        assert_eq!(canonical_time(text).as_deref(), Some(text));
    }
    assert_eq!(time_from_millis(253_402_300_800_000), None);
    assert_eq!(time_from_millis(u64::MAX), None);
}

#[test]
fn every_day_of_four_centuries_follows_the_one_before() {
    let mut last = String::new();
    for day in 0..146_097_u64 {
        let text = time_from_millis(day * 86_400_000).unwrap();
        assert!(text > last, "{text} after {last}");
        assert_eq!(canonical_time(&text).as_ref(), Some(&text));
        last = text;
    }
    assert_eq!(last, "2369-12-31T00:00:00.000Z");
}

#[test]
fn a_fraction_is_brought_to_three_digits() {
    for (fraction, three) in [
        ("", "000"),
        (".1", "100"),
        (".12", "120"),
        (".123", "123"),
        (".1239", "123"),
        (".12345", "123"),
        (".123456", "123"),
        (".1234567", "123"),
        (".12345678", "123"),
        (".999999999", "999"),
    ] {
        let text = format!("2026-12-30T09:00:00{fraction}Z");
        let expected = format!("2026-12-30T09:00:00.{three}Z");
        assert_eq!(canonical_time(&text), Some(expected), "{text}");
    }
}

#[test]
fn near_misses_are_refused() {
    for text in [
        "",
        "Z",
        "2026-12-30T09:00:00",
        "2026-12-30T09:00:00z",
        "2026-12-30t09:00:00Z",
        "2026-12-30 09:00:00Z",
        "2026-12-30T09:00:00+00:00",
        "2026-12-30T09:00:00.Z",
        "2026-12-30T09:00:00.1234567890Z",
        "2026-12-30T09:00:00.12aZ",
        "2026-12-30T09:00:00,123Z",
        "2026-12-30T09:00Z",
        "26-12-30T09:00:00Z",
        "+026-12-30T09:00:00Z",
        "2026-00-30T09:00:00Z",
        "2026-13-30T09:00:00Z",
        "2026-12-00T09:00:00Z",
        "2026-12-32T09:00:00Z",
        "2026-04-31T09:00:00Z",
        "2026-06-31T09:00:00Z",
        "2026-09-31T09:00:00Z",
        "2026-11-31T09:00:00Z",
        "2026-02-29T09:00:00Z",
        "2100-02-29T09:00:00Z",
        "2026-12-30T24:00:00Z",
        "2026-12-30T09:60:00Z",
        "2026-12-30T09:00:60Z",
        "2026-12-30T09:00:00Z ",
        "2026-12-3\u{e9}T09:00:00Z",
    ] {
        assert_eq!(canonical_time(text), None, "{text:?}");
    }
    assert!(canonical_time("2000-02-29T09:00:00Z").is_some());
}
