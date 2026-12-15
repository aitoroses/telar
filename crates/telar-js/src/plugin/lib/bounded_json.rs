use super::JsError;
use rquickjs::{CatchResultExt, CaughtError, Ctx, Filter, Type, Value};

const MAX_DEPTH: usize = 64;
const MAX_ERR_BYTES: usize = 256;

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

    fn overflow(&self) -> JsError {
        JsError::InvalidReply {
            message: format!("reply exceeded bounded byte limit {}", self.cap),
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

pub(super) fn bound_js_error(err: JsError) -> JsError {
    match err {
        JsError::Runtime { message } => JsError::Runtime {
            message: truncate_utf8(&message, MAX_ERR_BYTES),
        },
        JsError::InvalidReply { message } => JsError::InvalidReply {
            message: truncate_utf8(&message, MAX_ERR_BYTES),
        },
        JsError::InvalidDeclare { message } => JsError::InvalidDeclare {
            message: truncate_utf8(&message, MAX_ERR_BYTES),
        },
        JsError::InvalidUtf8 { message } => JsError::InvalidUtf8 {
            message: truncate_utf8(&message, MAX_ERR_BYTES),
        },
        other @ (JsError::HashMismatch { .. }
        | JsError::TimedOut
        | JsError::MissingExport { .. }) => other,
    }
}

fn map_bounded_caught(err: CaughtError<'_>) -> JsError {
    bound_js_error(super::map_caught(err))
}

fn encode_array<'js>(
    ctx: &Ctx<'js>,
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
        let item: Value<'js> = arr.get(idx).catch(ctx).map_err(map_bounded_caught)?;
        encode_value(ctx, &item, sink, depth.saturating_add(1))?;
    }
    sink.close_with(b']');
    Ok(())
}

fn encode_object<'js>(
    ctx: &Ctx<'js>,
    value: &Value<'js>,
    sink: &mut CappedJsonSink,
    depth: usize,
) -> Result<(), JsError> {
    if value.is_function() || value.is_promise() || value.is_constructor() {
        return Err(JsError::InvalidReply {
            message: String::from("non-data object cannot be serialized"),
        });
    }
    let Some(obj) = value.as_object() else {
        return Err(JsError::InvalidReply {
            message: String::from("expected object value"),
        });
    };
    sink.reserve_close(1)?;
    sink.write_raw(b"{")?;
    let mut first = true;
    let props = obj.own_props::<String, Value<'js>>(Filter::new().string().enum_only());
    for entry in props {
        let (key, val) = entry.catch(ctx).map_err(map_bounded_caught)?;
        sink.prod.converted_key = sink.prod.converted_key.saturating_add(key.len());
        if val.is_undefined() {
            continue;
        }
        if !first {
            sink.write_raw(b",")?;
        }
        first = false;
        sink.write_json_str(&key)?;
        sink.write_raw(b":")?;
        encode_value(ctx, &val, sink, depth.saturating_add(1))?;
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

fn encode_string(value: &Value<'_>, sink: &mut CappedJsonSink) -> Result<(), JsError> {
    let Some(js_str) = value.as_string() else {
        return Err(JsError::InvalidReply {
            message: String::from("expected string reply token"),
        });
    };
    let text = js_str.to_string().map_err(|err| JsError::InvalidReply {
        message: truncate_utf8(&err.to_string(), MAX_ERR_BYTES),
    })?;
    sink.prod.converted_str = sink.prod.converted_str.saturating_add(text.len());
    sink.write_json_str(&text)
}

fn encode_value<'js>(
    ctx: &Ctx<'js>,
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
        Type::String => encode_string(value, sink),
        Type::Array => encode_array(ctx, value, sink, depth),
        Type::Object => encode_object(ctx, value, sink, depth),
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
    value: &Value<'js>,
    max_bytes: usize,
) -> BoundedOutcome {
    let mut sink = CappedJsonSink::new(max_bytes);
    match encode_value(ctx, value, &mut sink, 0) {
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
            let err = bound_js_error(err);
            let err_len = err.to_string().len();
            prod.error_message = err_len;
            let accounted = written.max(err_len.min(max_bytes)).min(max_bytes);
            (accounted, prod, Err(err))
        }
    }
}
