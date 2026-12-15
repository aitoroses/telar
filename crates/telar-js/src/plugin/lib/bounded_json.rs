use super::JsError;
use rquickjs::{Array, Ctx, Error as QuickError, Function, Object, Persistent, Value};

const MAX_ERR_BYTES: usize = 256;
const HOST_HELPERS_GLOBAL: &str = "__telar_host_bounded_helpers";

const HELPERS_JS: &str = r#"(() => {
  const ObjectProto = Object.prototype;
  const getProto = Object.getPrototypeOf;
  const getOwnDesc = Object.getOwnPropertyDescriptor;
  const ownKeys = Object.keys;
  const isArr = Array.isArray;
  const isFiniteNum = Number.isFinite;
  const strOf = String;
  const safeInt = Number.isSafeInteger;
  const absOf = Math.abs;
  const numericRoom = (v, room) => {
    if (room >= 25) return true;
    if (!safeInt(v)) return false;
    let digits = v < 0 ? 2 : 1;
    const magnitude = absOf(v);
    for (let next = 10; magnitude >= next; next *= 10) digits++;
    return room >= digits;
  };
  const maxOf = Math.max;
  const ErrorCtor = Error;
  const callFn = Function.prototype.call;
  const charCodeAt = String.prototype.charCodeAt;
  const strSlice = String.prototype.slice;
  const arrPush = Array.prototype.push;
  const arrJoin = Array.prototype.join;
  const regTest = RegExp.prototype.test;
  const NEEDS_SLOW = /[^\x20-\x7e]|["\\]/;
  const HEX = "0123456789abcdef";

  const clipUtf8 = (s, maxBytes) => {
    if (maxBytes <= 0 || s.length === 0) return "";
    let used = 0;
    let pos = 0;
    while (pos < s.length) {
      const c = callFn.call(charCodeAt, s, pos);
      let step = 1;
      let cost = 3;
      if (c >= 0xd800 && c <= 0xdbff && pos + 1 < s.length) {
        const lo = callFn.call(charCodeAt, s, pos + 1);
        if (lo >= 0xdc00 && lo <= 0xdfff) { step = 2; cost = 4; }
      } else if (c <= 0x7f) cost = 1;
      else if (c <= 0x7ff) cost = 2;
      if (used + cost > maxBytes) break;
      used += cost;
      pos += step;
    }
    return callFn.call(strSlice, s, 0, pos);
  };

  const formatCaught = (v, maxBytes) => {
    if (maxBytes <= 0) return "";
    try {
      if (v instanceof ErrorCtor) {
        const desc = getOwnDesc(v, "message");
        const msg = desc && typeof desc.value === "string" && desc.value ? desc.value : "Error";
        return clipUtf8(msg, maxBytes);
      }
      if (typeof v === "string") return clipUtf8(v, maxBytes);
      if (v === null) return clipUtf8("null", maxBytes);
      if (v === undefined) return clipUtf8("undefined", maxBytes);
      if (typeof v === "boolean") return clipUtf8(v ? "true" : "false", maxBytes);
      if (typeof v === "number") return numericRoom(v, maxBytes) ? strOf(v) : "";
      return clipUtf8("thrown non-Error value", maxBytes);
    } catch {
      return clipUtf8("thrown exception", maxBytes);
    }
  };

  const serializeBounded = (rootVal, maxBytes, isProxy) => {
    const parts = [];
    let used = 0;
    let reserved = 0;
    const rem = () => maxBytes - used - reserved;
    const pushRaw = (s, len) => {
      if (len > rem()) return false;
      callFn.call(arrPush, parts, s);
      used += len;
      return true;
    };
    const reserveClose = (n) => {
      if (n > rem()) return false;
      reserved += n;
      return true;
    };
    const closeWith = (s) => {
      reserved -= 1;
      callFn.call(arrPush, parts, s);
      used += 1;
    };
    const emitStr = (s) => {
      const n = s.length;
      const maxRoom = rem();
      if (n + 2 > maxRoom) return -1;
      if (!callFn.call(regTest, NEEDS_SLOW, s)) {
        callFn.call(arrPush, parts, "\"");
        callFn.call(arrPush, parts, s);
        callFn.call(arrPush, parts, "\"");
        used += n + 2;
        return 0;
      }
      let bytes = 2;
      for (let i = 0; i < n; i += 1) {
        const c = callFn.call(charCodeAt, s, i);
        if (c >= 0xd800 && c <= 0xdbff) {
          if (i + 1 < n) {
            const lo = callFn.call(charCodeAt, s, i + 1);
            if (lo >= 0xdc00 && lo <= 0xdfff) {
              bytes += 4;
              if (bytes > maxRoom) return -1;
              i += 1;
              continue;
            }
          }
          return -3;
        }
        if (c >= 0xdc00 && c <= 0xdfff) return -3;
        if (c >= 0x20 && c !== 0x22 && c !== 0x5c) {
          bytes += c <= 0x7f ? 1 : c <= 0x7ff ? 2 : 3;
          if (bytes > maxRoom) return -1;
          continue;
        }
        bytes += (c === 0x22 || c === 0x5c || c === 8 || c === 12 || c === 10 || c === 13 || c === 9) ? 2 : 6;
        if (bytes > maxRoom) return -1;
      }
      used += bytes;
      callFn.call(arrPush, parts, "\"");
      let runStart = 0;
      for (let i = 0; i < n; i += 1) {
        const c = callFn.call(charCodeAt, s, i);
        if (c >= 0x20 && c !== 0x22 && c !== 0x5c) continue;
        if (i > runStart) callFn.call(arrPush, parts, callFn.call(strSlice, s, runStart, i));
        let esc = "";
        if (c === 0x22) esc = "\\\"";
        else if (c === 0x5c) esc = "\\\\";
        else if (c === 0x08) esc = "\\b";
        else if (c === 0x0c) esc = "\\f";
        else if (c === 0x0a) esc = "\\n";
        else if (c === 0x0d) esc = "\\r";
        else if (c === 0x09) esc = "\\t";
        else esc = "\\u00" + HEX[(c >> 4) & 0xf] + HEX[c & 0xf];
        callFn.call(arrPush, parts, esc);
        runStart = i + 1;
      }
      if (runStart < n) callFn.call(arrPush, parts, callFn.call(strSlice, s, runStart, n));
      callFn.call(arrPush, parts, "\"");
      return 0;
    };
    const emitVal = (v, depth) => {
      if (depth > 64) return "bounded reply exceeded maximum nesting depth";
      if (v === null) return pushRaw("null", 4) ? null : "overflow";
      const t = typeof v;
      if (t === "boolean") return pushRaw(v ? "true" : "false", v ? 4 : 5) ? null : "overflow";
      if (t === "number") {
        if (!isFiniteNum(v)) return "non-finite number in bounded reply";
        if (!numericRoom(v, rem())) return "overflow";
        const ns = strOf(v === 0 ? 0 : v);
        return pushRaw(ns, ns.length) ? null : "overflow";
      }
      if (t === "string") {
        const rc = emitStr(v);
        return rc === 0 ? null : rc === -3 ? "lone surrogate in bounded reply" : "overflow";
      }
      if (t !== "object") return "unsupported JS value type in bounded reply";
      if (isProxy(v)) return "proxy object is not allowed in bounded reply";
      if (isArr(v)) {
        if (!pushRaw("[", 1) || !reserveClose(1)) return "overflow";
        const len = v.length;
        for (let i = 0; i < len; i += 1) {
          if (i > 0 && !pushRaw(",", 1)) return "overflow";
          const el = v[i];
          const err = el === undefined ? (pushRaw("null", 4) ? null : "overflow") : emitVal(el, depth + 1);
          if (err !== null) return err;
        }
        closeWith("]");
        return null;
      }
      const proto = getProto(v);
      if (proto !== ObjectProto && proto !== null) return "non-plain object in bounded reply";
      if (!pushRaw("{", 1) || !reserveClose(1)) return "overflow";
      const keys = ownKeys(v);
      let wrote = 0;
      for (let i = 0; i < keys.length; i += 1) {
        const k = keys[i];
        const val = v[k];
        if (val === undefined) continue;
        if (wrote > 0 && !pushRaw(",", 1)) return "overflow";
        const krc = emitStr(k);
        if (krc !== 0) return krc === -3 ? "lone surrogate in bounded reply" : "overflow";
        if (!pushRaw(":", 1)) return "overflow";
        const err = emitVal(val, depth + 1);
        if (err !== null) return err;
        wrote += 1;
      }
      closeWith("}");
      return null;
    };
    try {
      const err = emitVal(rootVal, 0);
      if (err === null) return [0, used, callFn.call(arrJoin, parts, "")];
      const room = maxOf(0, maxBytes - used);
      const msg = err === "overflow" ? "bounded reply exceeded byte limit" : err;
      return [1, used, clipUtf8(msg, room)];
    } catch (e) {
      const room = maxOf(0, maxBytes - used);
      return [2, used, formatCaught(e, room)];
    }
  };

  return Object.freeze({ serializeBounded, formatCaught });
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
    serialize_bounded: Function<'js>,
    format_caught: Function<'js>,
}

impl<'js> Helpers<'js> {
    pub(super) fn restore(
        ctx: &Ctx<'js>,
        saved: &Persistent<Object<'static>>,
    ) -> Result<Self, JsError> {
        let obj = saved.clone().restore(ctx).map_err(|err| JsError::Runtime {
            message: truncate_utf8(&err.to_string(), MAX_ERR_BYTES),
        })?;
        let serialize_bounded: Function<'js> =
            obj.get("serializeBounded")
                .map_err(|err| JsError::Runtime {
                    message: truncate_utf8(&err.to_string(), MAX_ERR_BYTES),
                })?;
        let format_caught: Function<'js> =
            obj.get("formatCaught").map_err(|err| JsError::Runtime {
                message: truncate_utf8(&err.to_string(), MAX_ERR_BYTES),
            })?;
        Ok(Self {
            serialize_bounded,
            format_caught,
        })
    }

    pub(super) fn format_caught_bounded(
        &self,
        val: Value<'js>,
        max_bytes: usize,
        prod: &mut BoundedProduction,
    ) -> String {
        if max_bytes == 0 {
            return String::new();
        }
        let max_f = i64::try_from(max_bytes).unwrap_or(i64::MAX);
        let Ok(raw) = self
            .format_caught
            .call::<_, rquickjs::String<'js>>((val, max_f))
        else {
            return truncate_utf8("thrown exception", max_bytes);
        };
        let Ok(text) = raw.to_string() else {
            return truncate_utf8("thrown exception", max_bytes);
        };
        prod.converted_err = prod.converted_err.saturating_add(text.len());
        clip_owned(text, max_bytes)
    }

    pub(super) fn map_quick_err(
        &self,
        ctx: &Ctx<'js>,
        err: &QuickError,
        max_bytes: usize,
        prod: &mut BoundedProduction,
    ) -> JsError {
        if matches!(err, QuickError::Exception) {
            let caught = ctx.catch();
            let message = self.format_caught_bounded(caught, max_bytes, prod);
            return JsError::Runtime { message };
        }
        let message = truncate_utf8("JavaScript conversion failed", max_bytes);
        prod.error_message = prod.error_message.saturating_add(message.len());
        JsError::Runtime { message }
    }
}

fn clip_owned(mut text: String, max_bytes: usize) -> String {
    text.truncate(text.floor_char_boundary(max_bytes));
    text
}

pub(super) fn truncate_utf8(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end = end.saturating_sub(1);
    }
    text.get(..end).unwrap_or_default().to_owned()
}

pub(super) fn bound_js_error_to(err: JsError, max_bytes: usize) -> JsError {
    match err {
        JsError::Runtime { message } => JsError::Runtime {
            message: clip_owned(message, max_bytes),
        },
        JsError::InvalidReply { message } => JsError::InvalidReply {
            message: clip_owned(message, max_bytes),
        },
        JsError::InvalidDeclare { message } => JsError::InvalidDeclare {
            message: clip_owned(message, max_bytes),
        },
        JsError::InvalidUtf8 { message } => JsError::InvalidUtf8 {
            message: clip_owned(message, max_bytes),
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

fn finish_bounded_error(
    code: i32,
    used: usize,
    payload: Option<rquickjs::String<'_>>,
    max_bytes: usize,
) -> BoundedOutcome {
    let mut prod = BoundedProduction {
        sink: used.min(max_bytes),
        ..BoundedProduction::default()
    };
    let room = max_bytes.saturating_sub(prod.sink);
    let msg = if room > 0
        && let Some(raw) = payload
        && let Ok(text) = raw.to_string()
    {
        prod.converted_err = text.len();
        clip_owned(text, room)
    } else {
        let fallback = truncate_utf8("bounded reply rejected", room);
        prod.error_message = fallback.len();
        fallback
    };
    let err = if code == 2 {
        JsError::Runtime { message: msg }
    } else {
        JsError::InvalidReply { message: msg }
    };
    (prod.total_produced(), prod, Err(err))
}

pub(super) fn encode_js_value_bounded<'js>(
    ctx: &Ctx<'js>,
    helpers: &Helpers<'js>,
    value: &Value<'js>,
    max_bytes: usize,
) -> BoundedOutcome {
    let mut prod = BoundedProduction::default();
    let is_proxy = match Function::new(ctx.clone(), |v: Value<'_>| v.is_proxy()) {
        Ok(f) => f,
        Err(err) => {
            let e = helpers.map_quick_err(ctx, &err, max_bytes, &mut prod);
            return (prod.total_produced(), prod, Err(e));
        }
    };
    let cap_i64 = i64::try_from(max_bytes).unwrap_or(i64::MAX);
    let tuple: Array<'js> = match helpers
        .serialize_bounded
        .call((value.clone(), cap_i64, is_proxy))
    {
        Ok(arr) => arr,
        Err(err) => {
            let e = helpers.map_quick_err(ctx, &err, max_bytes, &mut prod);
            return (prod.total_produced(), prod, Err(e));
        }
    };
    let code = tuple.get::<i32>(0).unwrap_or(1);
    let used = tuple
        .get::<i64>(1)
        .ok()
        .and_then(|v| usize::try_from(v).ok())
        .unwrap_or(0);
    let payload = tuple.get::<rquickjs::String<'js>>(2).ok();
    if code == 0 && used <= max_bytes {
        if let Some(raw) = payload
            && let Ok(line) = raw.to_string()
        {
            prod.converted_str = line.len();
            if line.len() <= max_bytes {
                return (prod.total_produced(), prod, Ok(line));
            }
        }
        return finish_bounded_error(1, used, None, max_bytes);
    }
    finish_bounded_error(code, used, payload, max_bytes)
}

#[cfg(test)]
mod tests {
    use super::{HELPERS_JS, JsError, bound_js_error_to};
    use rquickjs::{Context, Runtime};

    #[test]
    fn bounded_error_transfers_the_original_allocation() {
        let message = "é".repeat(18);
        let address = message.as_ptr();
        let JsError::Runtime { message } = bound_js_error_to(JsError::Runtime { message }, 35)
        else {
            panic!("expected runtime error");
        };
        assert_eq!(message.len(), 34);
        assert_eq!(message.as_ptr(), address);
    }

    fn measured_conversion(probe: &str) -> i32 {
        let rt = Runtime::new().unwrap();
        let ctx = Context::full(&rt).unwrap();
        let probe = format!(
            r#"
            let bytes = 0;
            const native = String;
            const slice = native.prototype.slice;
            native.prototype.slice = function (a, b) {{
                if (this.startsWith("Error: ") && this.length > 35) bytes += this.length;
                return slice.call(this, a, b);
            }};
            globalThis.String = function (x) {{
                const s = native(x);
                if (x === Number.MAX_VALUE) bytes += s.length;
                return s;
            }};
            String.prototype = native.prototype;
            const h = {HELPERS_JS};
            for (const cap of [256, 262144]) {{
                {probe}
            }}
            bytes;
        "#
        );
        ctx.with(|ctx| ctx.eval::<i32, _>(probe)).unwrap()
    }

    #[test]
    fn bounded_numeric_conversion_reserves_before_formatting() {
        let bytes = measured_conversion(
            r#"
            const [status, used, message] = h.serializeBounded(
                ["x".repeat(cap - 5), Number.MAX_VALUE], cap, () => false);
            if (status !== 1 || used + message.length > cap) throw Error("bad rejection");
            "#,
        );
        assert_eq!(bytes, 0, "discarded numeric conversion");
    }

    #[test]
    fn bounded_diagnostics_never_create_an_oversized_prefix() {
        let bytes = measured_conversion(
            r#"
            const value = {a:"x".repeat(cap - 76), get b() {throw Error("e".repeat(4000))}};
            const [status, used, message] = h.serializeBounded(
                {type:"answer",id:"1",value}, cap, () => false);
            if (status !== 2 || used + message.length > cap) throw Error("bad exception");
            "#,
        );
        assert_eq!(bytes, 0, "discarded formatted diagnostic");
    }

    #[test]
    fn rejected_escapes_do_not_spend_the_diagnostic_allowance() {
        let rt = Runtime::new().unwrap();
        let ctx = Context::full(&rt).unwrap();
        let probe = format!(
            r#"
            let emitted = 0;
            const original = Array.prototype.push;
            Array.prototype.push = function (x) {{
                if (typeof x === "string" && x.startsWith("\\u00")) emitted += x.length;
                return original.call(this,x);
            }};
            const h = {HELPERS_JS};
            const [status, used, message] = h.serializeBounded(
                {{type:"answer",id:"1",value:{{s:"\u0001".repeat(200)}}}},256,()=>false);
            if (status !== 1 || used + message.length > 256) throw Error("bad rejection");
            emitted;
        "#
        );
        let bytes = ctx.with(|ctx| ctx.eval::<i32, _>(probe)).unwrap();
        assert_eq!(bytes, 0, "escaped fragments produced before rejection");
    }

    #[test]
    fn reserve_before_produce_near_full_numeric_and_throwing_getter_256_and_262144() {
        let num_bytes = measured_conversion(
            r#"
            const [status, used, message] = h.serializeBounded(
                ["x".repeat(cap - 5), Number.MAX_VALUE], cap, () => false);
            if (status !== 1 || used + message.length > cap) throw Error("bad numeric reject");
            "#,
        );
        assert_eq!(num_bytes, 0);

        let diag_bytes = measured_conversion(
            r#"
            const value = {
                a: "x".repeat(cap - 76),
                get b() {
                    const err = new Error("e".repeat(4000));
                    Object.defineProperty(err, "message", { get() { throw Error("getter"); } });
                    throw err;
                }
            };
            const [status, used, message] = h.serializeBounded(
                {type:"answer",id:"1",value}, cap, () => false);
            if (status !== 2 || used + message.length > cap) throw Error("bad getter reject");
            "#,
        );
        assert_eq!(diag_bytes, 0);
    }

    #[test]
    fn reserve_before_produce_escaped_partial_throw_and_discarded_encode_mutation() {
        let rt = Runtime::new().unwrap();
        let ctx = Context::full(&rt).unwrap();
        let escaped_probe = format!(
            r#"
            let emitted = 0;
            const origPush = Array.prototype.push;
            Array.prototype.push = function (x) {{
                if (typeof x === "string" && x.startsWith("\\u00")) emitted += x.length;
                return origPush.call(this, x);
            }};
            const h = {HELPERS_JS};
            for (const cap of [256, 262144]) {{
                const [st1, u1, m1] = h.serializeBounded(
                    {{type:"answer",id:"1",value:{{s:"\u0001".repeat(cap)}}}}, cap, () => false);
                if (st1 !== 1 || u1 + m1.length > cap) throw Error("escaped overflow");
                const v = {{a:"x".repeat(cap - 60), get z() {{ throw Error("p".repeat(500)); }}}};
                const [st2, u2, m2] = h.serializeBounded({{type:"answer",id:"1",value:v}}, cap, () => false);
                if (st2 !== 2 || u2 + m2.length > cap) throw Error("partial_throw overflow");
            }}
            emitted;
        "#
        );
        let emitted = ctx.with(|ctx| ctx.eval::<i32, _>(escaped_probe)).unwrap();
        assert_eq!(emitted, 0);

        let mutant_probe = r"
            let discarded = 0;
            const native = String;
            const leaky = (val, room) => {
                const s = native(val);
                if (s.length > room) { discarded += s.length; return false; }
                return true;
            };
            leaky(Number.MAX_VALUE, 3);
            discarded;
        ";
        let discarded = ctx.with(|ctx| ctx.eval::<i32, _>(mutant_probe)).unwrap();
        assert!(
            discarded > 0,
            "discarded-encode mutation must fail zero-discard control"
        );
    }
}
