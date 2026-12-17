use super::{JsError, map_caught, sha256_bytes_hex};
use rquickjs::convert::List;
use rquickjs::{CatchResultExt, Ctx, Function};

pub(super) fn install(ctx: &Ctx<'_>) -> Result<(), JsError> {
    let func = Function::new(ctx.clone(), fold_utf16)
        .catch(ctx)
        .map_err(map_caught)?;
    ctx.globals()
        .set("__telar_digest_utf16", func)
        .catch(ctx)
        .map_err(map_caught)?;
    let hash = Function::new(ctx.clone(), sha256_utf8)
        .catch(ctx)
        .map_err(map_caught)?;
    ctx.globals()
        .set("__telar_sha256_utf8", hash)
        .catch(ctx)
        .map_err(map_caught)
}

fn sha256_utf8(text: rquickjs::String<'_>) -> rquickjs::Result<Option<String>> {
    const MAX_BYTES: usize = 1024 * 1024;
    let value = text.to_cstring()?;
    let bytes = value.as_bytes();
    if bytes.len() > MAX_BYTES || str::from_utf8(bytes).is_err() {
        return Ok(None);
    }
    Ok(Some(sha256_bytes_hex(bytes)))
}

type Words = List<(u32, u32, u32, u32)>;

fn fold_utf16(
    text: rquickjs::String<'_>,
    len: u32,
    words: Words,
) -> rquickjs::Result<Option<Words>> {
    const MAX_UNITS: usize = 16_384;
    let value = text.to_cstring()?;
    let bytes = value.as_bytes();
    if bytes.len() > MAX_UNITS * 3 {
        return Ok(None);
    }
    if bytes.is_ascii() {
        return Ok((bytes.len() <= MAX_UNITS)
            .then(|| fold(bytes.iter().copied().map(u32::from), len, words)));
    }
    let Ok(s) = str::from_utf8(bytes) else {
        return Ok(None);
    };
    if bytes.len() > MAX_UNITS && s.encode_utf16().count() > MAX_UNITS {
        return Ok(None);
    }
    Ok(Some(fold(s.encode_utf16().map(u32::from), len, words)))
}

fn fold(units: impl Iterator<Item = u32>, mut len: u32, mut words: Words) -> Words {
    let (mut a, mut b, mut c, mut d) = words.0;
    for ch in units {
        a = (a ^ ch).wrapping_mul(0x0100_0193);
        b = (b ^ ch.wrapping_add(len)).wrapping_mul(0x85eb_ca6b);
        c = (c ^ (ch ^ len.wrapping_shl(5))).wrapping_mul(0xc2b2_ae35);
        d = (d.wrapping_add(ch) ^ (a >> 13)).wrapping_mul(0x27d4_eb2d);
        len = len.wrapping_add(1);
    }
    words.0 = (a, b, c, d);
    words
}
