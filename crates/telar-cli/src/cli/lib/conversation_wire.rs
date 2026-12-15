use super::conversation_auth::Binding;
use super::sdk::sdk_js_modules;
use serde_json::{Value, json};
use telar_core::protocol::{Sha256Hex, sha256_bytes_hex};
use telar_js::{JsPlugin, Limits, VerifiedModule};

pub(super) const MAX_LINE: usize = 1_048_576;
const ENTRY: &str = concat!(
    "import { decodeConversationFrame } from \"telar/conversation.js\";\n",
    "export const call = (a) => decodeConversationFrame(a.line, a);\n",
    "export const validate = (line, expected) => {\n",
    "  const r = decodeConversationFrame(line, expected);\n",
    "  return r.ok ? { ok: true } : { ok: false, code: r.code };\n",
    "};\n",
);

pub(super) struct Decoder(JsPlugin);

impl Decoder {
    pub(super) fn load() -> Result<Self, String> {
        let unavailable = |e: String| format!("CONVERSATION_UNAVAILABLE: {e}");
        let hash = Sha256Hex::new(sha256_bytes_hex(ENTRY.as_bytes()))
            .map_err(|e| unavailable(e.to_string()))?;
        let module = VerifiedModule::from_bytes(ENTRY.as_bytes(), &hash)
            .map_err(|e| unavailable(e.to_string()))?;
        let modules = sdk_js_modules().map_err(unavailable)?;
        JsPlugin::load_with_modules(&module, modules, Limits::standard(), || false)
            .map(Self)
            .map_err(|e| unavailable(e.to_string()))
    }

    pub(super) fn decode(&mut self, line: &str, binding: &Binding) -> Result<Value, String> {
        let arg = json!({ "line": line, "binding": binding, "direction": "client-to-host" });
        let req = arg.to_string();
        #[cfg(test)]
        super::conversation_budget::observe::record_bridge_req(req.len());
        let reply = self.0.call_line(&req, || false);
        #[cfg(test)]
        super::conversation_budget::observe::record_bridge_resp(
            reply
                .as_ref()
                .map_or_else(|e| e.to_string().len(), String::len),
        );
        let reply: Value = reply
            .ok()
            .and_then(|r| serde_json::from_str(&r).ok())
            .unwrap_or(Value::Null);
        match (reply.get("ok"), reply.get("frame"), reply.get("code")) {
            (Some(Value::Bool(true)), Some(frame), _) => Ok(frame.clone()),
            (_, _, Some(Value::String(code))) => Err(code.clone()),
            _ => Err(String::from("INVALID_FRAME")),
        }
    }

    pub(super) fn validate_outbound(&mut self, line: &str, binding: &Binding) -> bool {
        let meta = json!({ "binding": binding, "direction": "host-to-client" }).to_string();
        #[cfg(test)]
        super::conversation_budget::observe::record_bridge_req(
            line.len().saturating_add(meta.len()),
        );
        let reply = self.0.call_raw_str("validate", line, &meta, || false);
        #[cfg(test)]
        super::conversation_budget::observe::record_bridge_resp(
            reply
                .as_ref()
                .map_or_else(|e| e.to_string().len(), String::len),
        );
        let parsed: Value = reply
            .ok()
            .and_then(|r| serde_json::from_str(&r).ok())
            .unwrap_or(Value::Null);
        parsed.get("ok") == Some(&Value::Bool(true))
    }

    pub(super) fn encode(&mut self, binding: &Binding, kind: &str, body: &Value) -> Option<String> {
        let mut frame = json!({ "format": "telar.conversation/1", "kind": kind });
        let head = serde_json::to_value(binding).ok()?;
        let fields = head.as_object()?.iter().chain(body.as_object()?.iter());
        let obj = frame.as_object_mut()?;
        obj.extend(fields.map(|(k, v)| (k.clone(), v.clone())));
        let line = frame.to_string();
        #[cfg(test)]
        super::conversation_budget::observe::record_encode(line.len());
        self.validate_outbound(&line, binding).then_some(line)
    }
}
