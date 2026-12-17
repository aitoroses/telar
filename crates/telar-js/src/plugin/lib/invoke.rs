use super::{
    Args, Array, BigInt, BoundedProduction, CatchResultExt, Ctx, Error, Function, JsError, Object,
    Persistent, Value, WireStatusReply, bounded_json, map_caught, str, stringify_value,
};

pub(super) fn invoke_call(
    ctx: &Ctx<'_>,
    saved: &Persistent<Object<'static>>,
    line: &str,
) -> Result<String, JsError> {
    let ns = saved.clone().restore(ctx).catch(ctx).map_err(map_caught)?;
    let raw: Value<'_> = ns.get("call").catch(ctx).map_err(map_caught)?;
    let Some(func) = raw.into_function() else {
        return Err(JsError::MissingExport { name: "call" });
    };
    let arg = ctx.json_parse(line).catch(ctx).map_err(map_caught)?;
    let reply: Value<'_> = func.call((arg,)).catch(ctx).map_err(map_caught)?;
    stringify_value(ctx, reply)
}

pub(super) fn invoke_call_bounded(
    ctx: &Ctx<'_>,
    (saved, saved_helpers): (&Persistent<Object<'static>>, &Persistent<Object<'static>>),
    line: &str,
    max_reply_bytes: usize,
) -> bounded_json::BoundedOutcome {
    let mut prod = BoundedProduction::default();
    let helpers = match bounded_json::Helpers::restore(ctx, saved_helpers) {
        Ok(h) => h,
        Err(err) => {
            let err = bounded_json::bound_js_error_to(err, max_reply_bytes);
            prod.error_message = bounded_json::error_message_bytes(&err);
            return (prod.error_message, prod, Err(err));
        }
    };
    let ns = match saved.clone().restore(ctx) {
        Ok(ns) => ns,
        Err(err) => {
            let err = helpers.map_quick_err(ctx, &err, max_reply_bytes, &mut prod);
            return (prod.total_produced(), prod, Err(err));
        }
    };
    let raw: Value<'_> = match ns.get("call") {
        Ok(v) => v,
        Err(err) => {
            let err = helpers.map_quick_err(ctx, &err, max_reply_bytes, &mut prod);
            return (prod.total_produced(), prod, Err(err));
        }
    };
    let Some(func) = raw.into_function() else {
        return (0, prod, Err(JsError::MissingExport { name: "call" }));
    };
    let arg = match ctx.json_parse(line) {
        Ok(v) => v,
        Err(err) => {
            let err = helpers.map_quick_err(ctx, &err, max_reply_bytes, &mut prod);
            return (prod.total_produced(), prod, Err(err));
        }
    };
    let reply: Value<'_> = match func.call((arg,)) {
        Ok(v) => v,
        Err(err) => {
            let err = helpers.map_quick_err(ctx, &err, max_reply_bytes, &mut prod);
            return (prod.total_produced(), prod, Err(err));
        }
    };
    bounded_json::encode_js_value_bounded(ctx, &helpers, &reply, max_reply_bytes)
}

pub(super) fn discard_exception<T>(ctx: &Ctx<'_>, result: Result<T, Error>) -> Option<T> {
    if matches!(result, Err(Error::Exception)) {
        drop(ctx.catch());
    }
    result.ok()
}

fn read_bounded_js_str(
    val: Value<'_>,
    rem: &mut usize,
    reply_bytes: &mut usize,
    observe: &mut impl FnMut(usize),
    mut consume: impl FnMut(&str) -> bool,
) -> rquickjs::Result<bool> {
    if val.is_undefined() || val.is_null() {
        return Ok(true);
    }
    let Some(js_str) = val.into_string() else {
        return Ok(false);
    };
    let cstr = js_str.to_cstring()?;
    let len = cstr.as_bytes().len();
    if len > *rem {
        return Ok(false);
    }
    let utf8 = cstr.validate()?;
    *rem = rem.saturating_sub(len);
    *reply_bytes = reply_bytes.saturating_add(len);
    observe(len);
    Ok(consume(utf8.as_str()))
}

fn parse_status_array(
    arr: &Array<'_>,
    max_reply_bytes: usize,
    on_payload: &mut impl FnMut(&str) -> bool,
    observe: &mut impl FnMut(usize),
) -> rquickjs::Result<Option<WireStatusReply>> {
    if arr.is_empty() || arr.len() > 3 {
        return Ok(None);
    }
    let Some(code) = arr.get::<Value<'_>>(0)?.as_int() else {
        return Ok(None);
    };
    let mut reply_bytes = size_of_val(&code);
    observe(reply_bytes);
    let mut rem = max_reply_bytes;
    if arr.len() >= 2
        && !read_bounded_js_str(
            arr.get::<Value<'_>>(1)?,
            &mut rem,
            &mut reply_bytes,
            observe,
            |s| on_payload(s),
        )?
    {
        return Ok(None);
    }
    let mut meta = None;
    if arr.len() == 3
        && !read_bounded_js_str(
            arr.get::<Value<'_>>(2)?,
            &mut rem,
            &mut reply_bytes,
            observe,
            |s| {
                meta = Some(s.to_owned());
                true
            },
        )?
    {
        return Ok(None);
    }
    Ok(Some(WireStatusReply {
        code,
        meta,
        reply_bytes,
    }))
}

pub(super) fn invoke_status_bounded(
    ctx: &Ctx<'_>,
    saved: &Persistent<Object<'static>>,
    (export, id): (&'static str, u64),
    (fields, max_reply_bytes): (&[&str], usize),
    (on_payload, observe): (&mut impl FnMut(&str) -> bool, &mut impl FnMut(usize)),
) -> rquickjs::Result<Option<WireStatusReply>> {
    let ns = saved.clone().restore(ctx)?;
    let func: Function<'_> = ns.get(export)?;
    let mut args = Args::new(ctx.clone(), fields.len().saturating_add(1));
    args.push_arg(BigInt::from_u64(ctx.clone(), id)?)?;
    observe(size_of_val(&id));
    for field in fields {
        args.push_arg(*field)?;
        observe(field.len());
    }
    let reply: Value<'_> = func.call_arg(args)?;
    if let Some(code) = reply.as_int() {
        let b = size_of_val(&code);
        observe(b);
        return Ok(Some(WireStatusReply {
            code,
            meta: None,
            reply_bytes: b,
        }));
    }
    if let Some(arr) = reply.into_array() {
        return parse_status_array(&arr, max_reply_bytes, on_payload, observe);
    }
    Ok(None)
}
