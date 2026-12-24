use super::configuration::installation_call_before;
use super::js_transport::JsTransport;
use serde_json::{Map, Value, json};
use telar_powers::process::CallDeadline;

pub(super) type RowMaps = Vec<Map<String, Value>>;

pub(super) fn call_query_rows(
    transport: &mut JsTransport,
    name: &str,
    rows: &[Value],
) -> Result<Value, String> {
    const BATCH: usize = 512;
    let deadline = CallDeadline::default_call();
    let mut decode = |batch: &[Value]| {
        installation_call_before(
            transport,
            "install:query-rows",
            json!({ "name": name, "rows": batch }),
            deadline,
        )
    };
    if rows.len() <= BATCH {
        return decode(rows);
    }
    let mut result = Vec::with_capacity(rows.len());
    for batch in rows.chunks(BATCH) {
        let offset = result.len();
        let decoded = decode(batch).map_err(|e| format!("{e} (batch starts at row {offset})"))?;
        result.extend(row_array(decoded)?);
    }
    Ok(Value::Array(result))
}

fn row_array(value: Value) -> Result<Vec<Value>, String> {
    let Value::Array(items) = value else {
        return Err(String::from(
            "install:query-rows: expected an array of row objects",
        ));
    };
    Ok(items)
}

pub(super) fn decode_row_maps(value: Value) -> Result<RowMaps, String> {
    row_array(value)?
        .into_iter()
        .map(|item| match item {
            Value::Object(map) => Ok(map),
            Value::Null
            | Value::Bool(_)
            | Value::Number(_)
            | Value::String(_)
            | Value::Array(_) => Err(String::from(
                "install:query-rows: each row must be a JSON object",
            )),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{CallDeadline, JsTransport, Value, call_query_rows, json};
    use telar_core::protocol::{Sha256Hex, sha256_bytes_hex};
    use telar_js::VerifiedModule;

    #[test]
    fn query_rows_bound_each_call_and_still_validate_the_tail_in_order() {
        let src = r#"
export const declare = { type: "declare", v: 1, name: "rows", capabilities: [], opens: [], fills: [], wraps: [] };
export function call({ id, point, args: { name, rows } }) {
  if (point !== "install:query-rows" || name !== "sample" || rows.length > 512) throw Error("bad batch");
  if (rows.some(row => row.n < 0)) throw Error("invalid tail");
  return { type: "answer", id, value: rows.map(row => ({ n: row.n + 1 })) };
}
"#;
        let hash = Sha256Hex::new(sha256_bytes_hex(src.as_bytes())).unwrap();
        let module = VerifiedModule::from_bytes(src.as_bytes(), &hash).unwrap();
        let mut transport = JsTransport::open(&module, CallDeadline::default_call()).unwrap();
        let mut decode = |rows: &[Value]| call_query_rows(&mut transport, "sample", rows);
        assert_eq!(decode(&[]).unwrap(), json!([]));
        let mut rows: Vec<_> = (0..1025).map(|n| json!({ "n": n })).collect();
        let expected: Vec<_> = (1..=1025).map(|n| json!({ "n": n })).collect();
        assert_eq!(decode(&rows).unwrap(), Value::Array(expected));
        rows.push(json!({ "n": -1 }));
        let error = decode(&rows).unwrap_err();
        assert!(error.contains("invalid tail"), "{error}");
        assert!(error.contains("batch starts at row 1024"), "{error}");
    }
}
