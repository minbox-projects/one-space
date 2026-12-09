use crate::tool::{Tool, ToolCapabilities};

#[test]
fn known_tool_names_parse_and_render_unchanged() {
    let cases = [
        ("codex", "codex"),
        ("claude", "claude"),
        ("opencode", "opencode"),
        ("antigravity", "antigravity"),
    ];

    for (value, expected_id) in cases {
        let parsed = Tool::parse(value);
        assert!(
            !matches!(&parsed, Tool::Unknown(_)),
            "{value} should resolve to a recognized tool"
        );
        assert_eq!(parsed.id(), expected_id);
    }
}

#[test]
fn unknown_and_empty_values_are_preserved_verbatim() {
    let cases = [("gemini", "gemini"), ("", "")];

    for (value, expected_id) in cases {
        let parsed = Tool::parse(value);
        assert!(
            matches!(&parsed, Tool::Unknown(_)),
            "{value:?} should stay unrecognized"
        );
        assert_eq!(parsed.id(), expected_id);
    }
}

#[test]
fn only_codex_reports_cache_inclusive_input_tokens() {
    let cases = [
        ("codex", true),
        ("claude", false),
        ("opencode", false),
        ("antigravity", false),
        ("gemini", false),
        ("", false),
    ];

    for (value, expected) in cases {
        let capabilities: ToolCapabilities = Tool::parse(value).capabilities();
        assert_eq!(
            capabilities.input_tokens_include_cache, expected,
            "cache-inclusive input tokens for {value:?}"
        );
    }
}

#[test]
fn unrecognized_values_with_whitespace_or_non_ascii_round_trip_verbatim() {
    let cases = [
        ("future-cli", "future-cli"),
        (" gemini ", " gemini "),
        (" 未来-cli ", " 未来-cli "),
    ];

    for (value, expected_id) in cases {
        let parsed = Tool::parse(value);
        assert!(
            matches!(&parsed, Tool::Unknown(_)),
            "{value:?} should stay unrecognized"
        );
        assert_eq!(parsed.id(), expected_id);
    }
}
