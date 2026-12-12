// Anchor format and schema tests.
//
// Test bodies moved verbatim from the former monolith (#3441).
use super::harness::*;

#[test]
fn anchored_line_format_uses_single_opaque_anchor() {
    let rendered = format_as_hashlines("alpha\nbeta");
    let first_line = rendered.lines().next().unwrap();
    let parts: Vec<&str> = first_line.splitn(2, '|').collect();
    assert_eq!(parts.len(), 2);

    let line_prefix = parts[0];
    let first_colon = line_prefix.find(':').unwrap();
    let anchor = &line_prefix[first_colon + 1..];

    assert_eq!(anchor.len(), 6);
    assert!(anchor.chars().all(|c| c.is_ascii_hexdigit()));
}

#[test]
fn later_prefix_hash_changes_when_earlier_content_changes() {
    let original = format_as_hashlines("alpha\nbeta\ngamma");
    let changed = format_as_hashlines("alpha changed\nbeta\ngamma");

    let original_third = original.lines().nth(2).unwrap();
    let changed_third = changed.lines().nth(2).unwrap();

    assert_ne!(original_third, changed_third);
}

#[test]
fn edit_file_schema_uses_flat_start_anchor_variants() {
    let schema_json =
        serde_json::to_value(create_edit_file_input_schema()).expect("serialize editFile schema");
    let one_of = schema_json
        .get("oneOf")
        .and_then(|value| value.as_array())
        .expect("root oneOf array");
    assert_eq!(
        one_of.len(),
        3,
        "expected prepend, line-edit, and insert-after variants"
    );

    let prepend_variant = &one_of[0];
    let prepend_required = prepend_variant
        .get("required")
        .and_then(|value| value.as_array())
        .expect("prepend required");
    assert!(prepend_required
        .iter()
        .any(|value| value.as_str() == Some("path")));
    assert!(prepend_required
        .iter()
        .any(|value| value.as_str() == Some("content")));
    assert!(
        !prepend_required
            .iter()
            .any(|value| value.as_str() == Some("start")),
        "prepend variant should not require start"
    );

    let line_edit_variant = &one_of[1];
    let line_edit_required = line_edit_variant
        .get("required")
        .and_then(|value| value.as_array())
        .expect("line edit required");
    assert!(line_edit_required
        .iter()
        .any(|value| value.as_str() == Some("path")));
    assert!(line_edit_required
        .iter()
        .any(|value| value.as_str() == Some("start")));
    assert!(
        line_edit_variant
            .get("properties")
            .and_then(|properties| properties.get("start"))
            .is_some(),
        "line-edit variant should expose start"
    );
    assert!(
        line_edit_variant
            .get("properties")
            .and_then(|properties| properties.get("end"))
            .is_some(),
        "line-edit variant should expose end"
    );
    assert!(
        !schema_json
            .get("properties")
            .and_then(|properties| properties.get("edits"))
            .is_some(),
        "discovery schema should not expose edits array"
    );

    let insert_after_variant = &one_of[2];
    let insert_after_required = insert_after_variant
        .get("required")
        .and_then(|value| value.as_array())
        .expect("insert_after required");
    assert!(insert_after_required
        .iter()
        .any(|value| value.as_str() == Some("op")));
    assert!(insert_after_required
        .iter()
        .any(|value| value.as_str() == Some("start")));

    let start_description = line_edit_variant
        .get("properties")
        .and_then(|properties| properties.get("start"))
        .and_then(|value| value.get("description"))
        .and_then(|value| value.as_str())
        .expect("start description");
    assert!(
        start_description.contains("42:a31f2c")
            || start_description.contains("N:anchor")
            || start_description.contains("|content"),
        "start description should map to readFile line format: {start_description}"
    );
}
