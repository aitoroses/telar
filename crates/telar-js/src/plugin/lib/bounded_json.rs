use super::JsError;
use rquickjs::{Array, Ctx, Error as QuickError, Function, Object, Persistent, Type, Value};

const MAX_DEPTH: usize = 64;
const MAX_ERR_BYTES: usize = 256;
const HOST_HELPERS_GLOBAL: &str = "__telar_host_bounded_helpers";

const HELPERS_JS: &str = r#"(() => {
  const NEEDS_SLOW = /[^\x20-\x7e]|["\\]/;
  const strPreflight = (s, maxRoom) => {
    if (typeof s !== "string") return -2;
    const n = s.length;
    if (n + 2 > maxRoom) return -1;
    if (!NEEDS_SLOW.test(s)) return n + 2;
    let bytes = 2;
    for (let i = 0; i < n; i += 1) {
      const c = s.charCodeAt(i);
      if (c >= 0xd800 && c <= 0xdbff) {
        if (i + 1 < n) {
          const lo = s.charCodeAt(i + 1);
          if (lo >= 0xdc00 && lo <= 0xdfff) {
            bytes += 4;
            i += 1;
            if (bytes > maxRoom) return -1;
            continue;
          }
        }
        return -3;
      }
      if (c >= 0xdc00 && c <= 0xdfff) return -3;
      if (c === 0x22 || c === 0x5c || c === 0x08 || c === 0x0c || c === 0x0a || c === 0x0d || c === 0x09) bytes += 2;
      else if (c < 0x20) bytes += 6;
      else if (c <= 0x7f) bytes += 1;
      else if (c <= 0x7ff) bytes += 2;
      else bytes += 3;
      if (bytes > maxRoom) return -1;
    }
    return bytes;
  };
  const isPlainObject = (v) => {
    if (typeof v !== "object" || v === null || Array.isArray(v)) return false;
    const p = Object.getPrototypeOf(v);
    return p === Object.prototype || p === null;
  };
  const ownKeys = (v) => Object.keys(v);
  const clipUtf8 = (s, maxBytes) => {
    if (maxBytes <= 0 || s.length === 0) return "";
    let used = 0;
    let pos = 0;
    while (pos < s.length) {
      const c = s.charCodeAt(pos);
      let step = 1;
      let cost = 3;
      if (c >= 0xd800 && c <= 0xdbff && pos + 1 < s.length) {
        const lo = s.charCodeAt(pos + 1);
        if (lo >= 0xdc00 && lo <= 0xdfff) { step = 2; cost = 4; }
      } else if (c <= 0x7f) cost = 1;
      else if (c <= 0x7ff) cost = 2;
      if (used + cost > maxBytes) break;
      used += cost;
      pos += step;
    }
    return s.slice(0, pos);
  };
  const formatCaught = (v, maxBytes) => {
    if (maxBytes <= 0) return "";
    try {
      if (v instanceof Error) {
        const name = typeof v.name === "string" ? clipUtf8(v.name, Math.min(64, maxBytes)) : "Error";
        const msg = typeof v.message === "string" ? clipUtf8(v.message, maxBytes) : "";
        return clipUtf8(msg ? `${name}: ${msg}` : name, maxBytes);
      }
      if (typeof v === "string") return clipUtf8(v, maxBytes);
      if (v === null || v === undefined || typeof v === "number" || typeof v === "boolean") {
        return clipUtf8(String(v), maxBytes);
      }
      return clipUtf8("thrown non-Error value", maxBytes);
    } catch {
      return clipUtf8("thrown exception", maxBytes);
    }
  };
  return Object.freeze({ strPreflight, isPlainObject, ownKeys, formatCaught });
})()"#;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BoundedProduction {
    pub sink: usize,
    pub converted_str: usize,
    pub converted_key: usize,
    pub converted_err: usize,
    pub error_message: usize,
}

pub(super) type BoundedOutcome = (usize, BoundedProduction, Result<String, JsError>);

impl BoundedProduction {
    #[must_use]
    pub const fn total_produced(self) -> usize {
        self.sink
            .saturating_add(self.converted_str)
            .saturating_add(self.converted_key)
            .saturating_add(self.converted_err)
            .saturating_add(self.error_message)
    }
}

pub(super) fn eval_helpers(ctx: &Ctx<'_>) -> Result<Persistent<Object<'static>>, JsError> {
    let obj: Object<'_> = ctx.eval(HELPERS_JS).map_err(|err| JsError::Runtime {
        message: truncate_utf8(&err.to_string(), MAX_ERR_BYTES),
    })?;
    Ok(Persistent::save(ctx, obj))
}

pub(super) fn store_helpers(
    ctx: &Ctx<'_>,
    saved: Persistent<Object<'static>>,
) -> Result<(), JsError> {
    let obj = saved.restore(ctx).map_err(|err| JsError::Runtime {
        message: truncate_utf8(&err.to_string(), MAX_ERR_BYTES),
    })?;
    ctx.globals()
        .set(HOST_HELPERS_GLOBAL, obj)
        .map_err(|err| JsError::Runtime {
            message: truncate_utf8(&err.to_string(), MAX_ERR_BYTES),
        })
}

pub(super) fn load_helpers(ctx: &Ctx<'_>) -> Result<Persistent<Object<'static>>, JsError> {
    let obj: Object<'_> =
        ctx.globals()
            .get(HOST_HELPERS_GLOBAL)
            .map_err(|err| JsError::Runtime {
                message: truncate_utf8(&err.to_string(), MAX_ERR_BYTES),
            })?;
    Ok(Persistent::save(ctx, obj))
}

pub(super) struct Helpers<'js> {
    str_preflight: Function<'js>,
    is_plain_object: Function<'js>,
    own_keys: Function<'js>,
    format_caught: Function<'js>,
}

impl<'js> Helpers<'js> {
    pub(super) fn restore(
        ctx: &Ctx<'js>,
        saved: &Persistent<Object<'static>>,
    ) -> Result<Self, JsError> {
        let obj = saved
            .clone()
            .restore(ctx)
            .map_err(|_err| JsError::Runtime {
                message: String::from("failed to restore bounded helpers"),
            })?;
        let get_fn = |name: &str| -> Result<Function<'js>, JsError> {
            obj.get(name).map_err(|_err| JsError::Runtime {
                message: String::from("missing bounded helper"),
            })
        };
        Ok(Self {
            str_preflight: get_fn("strPreflight")?,
            is_plain_object: get_fn("isPlainObject")?,
            own_keys: get_fn("ownKeys")?,
            format_caught: get_fn("formatCaught")?,
        })
    }

    fn preflight_str(&self, val: &Value<'js>, max_room: usize) -> Result<i64, JsError> {
        let room = i64::try_from(max_room).unwrap_or(i64::MAX);
        self.str_preflight
            .call((val.clone(), room))
            .map_err(|_err| JsError::InvalidReply {
                message: String::from("string preflight failed"),
            })
    }

    fn is_plain(&self, val: &Value<'js>) -> Result<bool, JsError> {
        self.is_plain_object
            .call((val.clone(),))
            .map_err(|_err| JsError::InvalidReply {
                message: String::from("plain object check failed"),
            })
    }

    fn keys_of(
        &self,
        ctx: &Ctx<'js>,
        val: &Value<'js>,
        cap: usize,
        prod: &mut BoundedProduction,
    ) -> Result<Array<'js>, JsError> {
        self.own_keys
            .call((val.clone(),))
            .map_err(|err| self.map_quick_err(ctx, &err, cap, prod))
    }

    pub(super) fn map_quick_err(
        &self,
        ctx: &Ctx<'js>,
        err: &QuickError,
        max_err_bytes: usize,
        prod: &mut BoundedProduction,
    ) -> JsError {
        let cap = max_err_bytes.min(MAX_ERR_BYTES);
        if matches!(err, QuickError::Exception) {
            let caught = ctx.catch();
            let lim = i64::try_from(cap).unwrap_or(i64::MAX);
            let msg: String = self
                .format_caught
                .call((caught, lim))
                .unwrap_or_else(|_| truncate_utf8("thrown exception", cap));
            prod.converted_err = prod.converted_err.saturating_add(msg.len());
            return JsError::Runtime {
                message: truncate_utf8(&msg, cap),
            };
        }
        JsError::Runtime {
            message: truncate_utf8(&err.to_string(), cap),
        }
    }
}

struct CappedJsonSink {
    buf: Vec<u8>,
    cap: usize,
    reserved: usize,
    prod: BoundedProduction,
}

impl CappedJsonSink {
    fn new(cap: usize) -> Self {
        Self {
            buf: Vec::with_capacity(cap.min(4_096)),
            cap,
            reserved: 0,
            prod: BoundedProduction::default(),
        }
    }

    const fn written(&self) -> usize {
        self.buf.len()
    }

    const fn rem(&self) -> usize {
        self.cap
            .saturating_sub(self.buf.len())
            .saturating_sub(self.reserved)
    }

    const fn err_room(&self) -> usize {
        self.cap.saturating_sub(self.buf.len())
    }

    fn overflow(&self) -> JsError {
        JsError::InvalidReply {
            message: truncate_utf8(
                &format!("reply exceeded bounded byte limit {}", self.cap),
                self.err_room().min(MAX_ERR_BYTES),
            ),
        }
    }

    fn write_raw(&mut self, bytes: &[u8]) -> Result<(), JsError> {
        if bytes.len() > self.rem() {
            return Err(self.overflow());
        }
        self.buf.extend_from_slice(bytes);
        Ok(())
    }

    fn reserve_close(&mut self, count: usize) -> Result<(), JsError> {
        if count > self.rem() {
            return Err(self.overflow());
        }
        self.reserved = self.reserved.saturating_add(count);
        Ok(())
    }

    fn close_with(&mut self, byte: u8) {
        self.reserved = self.reserved.saturating_sub(1);
        self.buf.push(byte);
    }

    fn write_json_str(&mut self, s: &str) -> Result<(), JsError> {
        if s.len().saturating_add(2) > self.rem() {
            return Err(self.overflow());
        }
        self.write_raw(b"\"")?;
        let bytes = s.as_bytes();
        let mut run_start = 0_usize;
        for (idx, &b) in bytes.iter().enumerate() {
            if b >= 0x20 && b != b'"' && b != b'\\' {
                continue;
            }
            if idx > run_start
                && let Some(chunk) = bytes.get(run_start..idx)
            {
                self.write_raw(chunk)?;
            }
            self.write_escaped_byte(b)?;
            run_start = idx.saturating_add(1);
        }
        if run_start < bytes.len()
            && let Some(tail) = bytes.get(run_start..)
        {
            self.write_raw(tail)?;
        }
        self.write_raw(b"\"")
    }

    fn write_escaped_byte(&mut self, b: u8) -> Result<(), JsError> {
        match b {
            b'"' => self.write_raw(b"\\\""),
            b'\\' => self.write_raw(b"\\\\"),
            0x08 => self.write_raw(b"\\b"),
            0x0c => self.write_raw(b"\\f"),
            b'\n' => self.write_raw(b"\\n"),
            b'\r' => self.write_raw(b"\\r"),
            b'\t' => self.write_raw(b"\\t"),
            c => {
                let hex = b"0123456789abcdef";
                let hi = usize::from(c >> 4);
                let lo = usize::from(c & 0x0f);
                let buf = [
                    b'\\',
                    b'u',
                    b'0',
                    b'0',
                    hex.get(hi).copied().unwrap_or(b'0'),
                    hex.get(lo).copied().unwrap_or(b'0'),
                ];
                self.write_raw(&buf)
            }
        }
    }

    fn into_string(self) -> Result<String, JsError> {
        String::from_utf8(self.buf).map_err(|err| JsError::InvalidReply {
            message: truncate_utf8(&err.to_string(), MAX_ERR_BYTES),
        })
    }
}

pub(super) fn truncate_utf8(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let mut end = 0_usize;
    for (idx, ch) in text.char_indices() {
        let next = idx.saturating_add(ch.len_utf8());
        if next > max_bytes {
            break;
        }
        end = next;
    }
    text.get(..end).unwrap_or_default().to_owned()
}

pub(super) fn bound_js_error_to(err: JsError, max_bytes: usize) -> JsError {
    let cap = max_bytes.min(MAX_ERR_BYTES);
    match err {
        JsError::Runtime { message } => JsError::Runtime {
            message: truncate_utf8(&message, cap),
        },
        JsError::InvalidReply { message } => JsError::InvalidReply {
            message: truncate_utf8(&message, cap),
        },
        JsError::InvalidDeclare { message } => JsError::InvalidDeclare {
            message: truncate_utf8(&message, cap),
        },
        JsError::InvalidUtf8 { message } => JsError::InvalidUtf8 {
            message: truncate_utf8(&message, cap),
        },
        other @ (JsError::HashMismatch { .. }
        | JsError::TimedOut
        | JsError::MissingExport { .. }) => other,
    }
}

pub(super) const fn error_message_bytes(err: &JsError) -> usize {
    match err {
        JsError::Runtime { message }
        | JsError::InvalidReply { message }
        | JsError::InvalidDeclare { message }
        | JsError::InvalidUtf8 { message } => message.len(),
        JsError::HashMismatch { .. } | JsError::TimedOut | JsError::MissingExport { .. } => 0,
    }
}

fn check_preflight_code(code: i64, sink: &CappedJsonSink) -> Result<(), JsError> {
    if code >= 0 {
        return Ok(());
    }
    if code == -1 {
        return Err(sink.overflow());
    }
    let msg = if code == -3 {
        "lone surrogate in string reply"
    } else {
        "expected string reply token"
    };
    Err(JsError::InvalidReply {
        message: truncate_utf8(msg, sink.err_room().min(MAX_ERR_BYTES)),
    })
}

fn encode_array<'js>(
    ctx: &Ctx<'js>,
    helpers: &Helpers<'js>,
    value: &Value<'js>,
    sink: &mut CappedJsonSink,
    depth: usize,
) -> Result<(), JsError> {
    let Some(arr) = value.as_array() else {
        return Err(JsError::InvalidReply {
            message: String::from("expected array value"),
        });
    };
    sink.reserve_close(1)?;
    sink.write_raw(b"[")?;
    for idx in 0..arr.len() {
        if idx > 0 {
            sink.write_raw(b",")?;
        }
        let err_room = sink.err_room();
        let item: Value<'js> = arr
            .get(idx)
            .map_err(|err| helpers.map_quick_err(ctx, &err, err_room, &mut sink.prod))?;
        encode_value(ctx, helpers, &item, sink, depth.saturating_add(1))?;
    }
    sink.close_with(b']');
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum KeyPos {
    First,
    Rest,
}

fn encode_object_key<'js>(
    helpers: &Helpers<'js>,
    key_val: &Value<'js>,
    pos: KeyPos,
    sink: &mut CappedJsonSink,
) -> Result<(), JsError> {
    let sep_bytes = if pos == KeyPos::First {
        1_usize
    } else {
        2_usize
    };
    let key_room = sink.rem().saturating_sub(sep_bytes);
    check_preflight_code(helpers.preflight_str(key_val, key_room)?, sink)?;
    let Some(js_key) = key_val.as_string() else {
        return Err(JsError::InvalidReply {
            message: String::from("expected string object key"),
        });
    };
    let key = js_key.to_string().map_err(|err| JsError::InvalidReply {
        message: truncate_utf8(&err.to_string(), sink.err_room().min(MAX_ERR_BYTES)),
    })?;
    sink.prod.converted_key = sink.prod.converted_key.saturating_add(key.len());
    if pos == KeyPos::Rest {
        sink.write_raw(b",")?;
    }
    sink.write_json_str(&key)?;
    sink.write_raw(b":")
}

fn encode_object<'js>(
    ctx: &Ctx<'js>,
    helpers: &Helpers<'js>,
    value: &Value<'js>,
    sink: &mut CappedJsonSink,
    depth: usize,
) -> Result<(), JsError> {
    if value.is_function()
        || value.is_promise()
        || value.is_constructor()
        || !helpers.is_plain(value)?
    {
        return Err(JsError::InvalidReply {
            message: String::from("non-plain object cannot be serialized"),
        });
    }
    let Some(obj) = value.as_object() else {
        return Err(JsError::InvalidReply {
            message: String::from("expected object value"),
        });
    };
    let err_room = sink.err_room();
    let keys = helpers.keys_of(ctx, value, err_room, &mut sink.prod)?;
    sink.reserve_close(1)?;
    sink.write_raw(b"{")?;
    let mut pos = KeyPos::First;
    for idx in 0..keys.len() {
        let key_val: Value<'js> = keys
            .get(idx)
            .map_err(|err| helpers.map_quick_err(ctx, &err, sink.err_room(), &mut sink.prod))?;
        let val: Value<'js> = obj
            .get(key_val.clone())
            .map_err(|err| helpers.map_quick_err(ctx, &err, sink.err_room(), &mut sink.prod))?;
        if val.is_undefined() {
            continue;
        }
        encode_object_key(helpers, &key_val, pos, sink)?;
        pos = KeyPos::Rest;
        encode_value(ctx, helpers, &val, sink, depth.saturating_add(1))?;
    }
    sink.close_with(b'}');
    Ok(())
}

fn encode_number(value: &Value<'_>, sink: &mut CappedJsonSink) -> Result<(), JsError> {
    if let Some(i) = value.as_int() {
        let text = i.to_string();
        return sink.write_raw(text.as_bytes());
    }
    let Some(f) = value.as_float() else {
        return Err(JsError::InvalidReply {
            message: String::from("invalid numeric reply token"),
        });
    };
    if !f.is_finite() {
        return Err(JsError::InvalidReply {
            message: String::from("non-finite float in reply"),
        });
    }
    let text = if f == 0.0 {
        String::from("0")
    } else {
        f.to_string()
    };
    sink.write_raw(text.as_bytes())
}

fn encode_string<'js>(
    helpers: &Helpers<'js>,
    value: &Value<'js>,
    sink: &mut CappedJsonSink,
) -> Result<(), JsError> {
    check_preflight_code(helpers.preflight_str(value, sink.rem())?, sink)?;
    let Some(js_str) = value.as_string() else {
        return Err(JsError::InvalidReply {
            message: String::from("expected string reply token"),
        });
    };
    let text = js_str.to_string().map_err(|err| JsError::InvalidReply {
        message: truncate_utf8(&err.to_string(), sink.err_room().min(MAX_ERR_BYTES)),
    })?;
    sink.prod.converted_str = sink.prod.converted_str.saturating_add(text.len());
    sink.write_json_str(&text)
}

fn encode_value<'js>(
    ctx: &Ctx<'js>,
    helpers: &Helpers<'js>,
    value: &Value<'js>,
    sink: &mut CappedJsonSink,
    depth: usize,
) -> Result<(), JsError> {
    if depth > MAX_DEPTH {
        return Err(JsError::InvalidReply {
            message: format!("reply exceeded max depth {MAX_DEPTH}"),
        });
    }
    match value.type_of() {
        Type::Null => sink.write_raw(b"null"),
        Type::Bool => sink.write_raw(if value.as_bool() == Some(true) {
            b"true"
        } else {
            b"false"
        }),
        Type::Int | Type::Float => encode_number(value, sink),
        Type::String => encode_string(helpers, value, sink),
        Type::Array => encode_array(ctx, helpers, value, sink, depth),
        Type::Object => encode_object(ctx, helpers, value, sink, depth),
        Type::Uninitialized
        | Type::Undefined
        | Type::BigInt
        | Type::Symbol
        | Type::Function
        | Type::Constructor
        | Type::Exception
        | Type::Promise
        | Type::Proxy
        | Type::Module
        | Type::Unknown => Err(JsError::InvalidReply {
            message: String::from("unsupported JS value type in bounded reply"),
        }),
    }
}

pub(super) fn encode_js_value_bounded<'js>(
    ctx: &Ctx<'js>,
    helpers: &Helpers<'js>,
    value: &Value<'js>,
    max_bytes: usize,
) -> BoundedOutcome {
    let mut sink = CappedJsonSink::new(max_bytes);
    match encode_value(ctx, helpers, value, &mut sink, 0) {
        Ok(()) => {
            let written = sink.written();
            let mut prod = sink.prod;
            prod.sink = written;
            (written, prod, sink.into_string())
        }
        Err(err) => {
            let written = sink.written();
            let mut prod = sink.prod;
            prod.sink = written;
            let err_room = max_bytes.saturating_sub(written);
            let err = bound_js_error_to(err, err_room);
            let msg_bytes = error_message_bytes(&err);
            prod.error_message = msg_bytes;
            let accounted = written.saturating_add(prod.converted_err.max(msg_bytes));
            (accounted, prod, Err(err))
        }
    }
}
