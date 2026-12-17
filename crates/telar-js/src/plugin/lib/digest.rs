use super::{JsError, map_caught};
use rquickjs::convert::List;
use rquickjs::{CatchResultExt, Ctx, Function};

pub(super) fn install(ctx: &Ctx<'_>) -> Result<(), JsError> {
    let func = Function::new(ctx.clone(), fold_ascii)
        .catch(ctx)
        .map_err(map_caught)?;
    ctx.globals()
        .set("__telar_digest_ascii", func)
        .catch(ctx)
        .map_err(map_caught)
}

type Words = List<(u32, u32, u32, u32)>;

fn fold_ascii(
    text: rquickjs::String<'_>,
    mut len: u32,
    mut words: Words,
) -> rquickjs::Result<Option<Words>> {
    let (mut a, mut b, mut c, mut d) = words.0;
    let value = text.to_cstring()?;
    let bytes = value.as_bytes();
    if bytes.len() > 16_384 || !bytes.is_ascii() {
        return Ok(None);
    }
    for &byte in bytes {
        let ch = u32::from(byte);
        a = (a ^ ch).wrapping_mul(0x0100_0193);
        b = (b ^ ch.wrapping_add(len)).wrapping_mul(0x85eb_ca6b);
        c = (c ^ (ch ^ len.wrapping_shl(5))).wrapping_mul(0xc2b2_ae35);
        d = (d.wrapping_add(ch) ^ (a >> 13)).wrapping_mul(0x27d4_eb2d);
        len = len.wrapping_add(1);
    }
    words.0 = (a, b, c, d);
    Ok(Some(words))
}
