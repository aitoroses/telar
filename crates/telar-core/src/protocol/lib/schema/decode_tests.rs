use super::{TypeSchemaKind, decode_type_schema, raw_schema_node};
use crate::protocol::lib::jcs::parse_exact_json;
use serde_json::json;

#[test]
fn recursive_children_stay_in_the_exact_tree() {
    let value = parse_exact_json(
        r#"{"kind":"array","item":{"kind":"union","tag":"kind","variants":{
            "A":{"kind":"number","description":"quantity","min":9007199254740991}
        }}}"#,
    )
    .unwrap();
    let array = raw_schema_node(value.as_object().unwrap());
    assert_eq!(array, json!({"kind":"array","item":null}));
    let union = raw_schema_node(value.get("item").unwrap().as_object().unwrap());
    assert_eq!(union, json!({"kind":"union","tag":"kind","variants":null}));

    let TypeSchemaKind::Array { item, .. } = decode_type_schema(&value).unwrap().kind else {
        panic!("expected array");
    };
    let TypeSchemaKind::Union { variants, .. } = item.kind else {
        panic!("expected union");
    };
    let leaf = &variants["A"];
    let TypeSchemaKind::Number { min: Some(min), .. } = &leaf.kind else {
        panic!("expected lower bound");
    };
    assert_eq!(min.as_str(), "9007199254740991");
    let description = leaf.annotations.description.as_ref().unwrap();
    assert_eq!(description.as_str(), "quantity");
}

#[test]
fn recursive_children_remain_required_and_checked() {
    for raw in [
        r#"{"kind":"array"}"#,
        r#"{"kind":"array","item":null}"#,
        r#"{"kind":"array","item":{"kind":"string","extra":true}}"#,
        r#"{"kind":"union","tag":"kind"}"#,
        r#"{"kind":"union","tag":"kind","variants":{"A":null}}"#,
        r#"{"kind":"string","item":{"kind":"number"}}"#,
    ] {
        assert!(decode_type_schema(&parse_exact_json(raw).unwrap()).is_err());
    }
}
