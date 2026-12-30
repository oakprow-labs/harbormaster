use harbormaster_atif::{OwnFields, has_more_values, names_a_secret};
use serde_json::json;

#[test]
fn values_are_counted_against_the_callers_limit() {
    let line = br#"{"a":[1,2,3],"b":"[,,,,,,]"}"#;
    assert!(!has_more_values(line, 6));
    assert!(has_more_values(line, 5));
}

#[test]
fn a_name_tells_of_a_secret_as_it_does_in_a_text() {
    for name in [
        "token",
        "GH_TOKEN",
        "client-secret",
        "password",
        "apiKey",
        "api-key",
    ] {
        assert!(names_a_secret(name), "{name}");
    }
    for name in ["command", "tokio", "pass", "key"] {
        assert!(!names_a_secret(name), "{name}");
    }
}

#[test]
fn a_session_that_is_not_known_is_not_written() {
    let extensions = OwnFields::default().extensions();
    assert_eq!(extensions["dev.oakprow.harbormaster"].get("session"), None);
    let named = OwnFields {
        session: "fix".to_owned(),
        ..OwnFields::default()
    };
    assert_eq!(
        named.extensions()["dev.oakprow.harbormaster"]["session"],
        json!("fix")
    );
}
