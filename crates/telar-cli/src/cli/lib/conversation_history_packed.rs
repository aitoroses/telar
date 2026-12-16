use super::conversation_source_view::SourceErr;
use core::array;
use core::cmp::Ordering;
#[cfg(test)]
use core::ptr;

pub(super) const PACKED_PAGE_BYTES: usize = 4_096;
pub(super) const PACKED_DIR_LEN: usize = 128;
pub(super) const ITEM_NONE: u32 = 0x0007_FFFF;
pub(super) const ALIAS_NONE: u32 = 0x000F_FFFF;
pub(super) const MAX_PACKED_ITEMS: usize = 349_525;
pub(super) const MAX_LONG_ALIASES: usize = 932_067;

type DataPage = Box<[u8; PACKED_PAGE_BYTES]>;
type DirChunk = Box<[Option<DataPage>; PACKED_DIR_LEN]>;

const _: () = assert!(size_of::<[u8; PACKED_PAGE_BYTES]>() == 4_096);
const _: () = assert!(size_of::<[Option<DataPage>; PACKED_DIR_LEN]>() == 1_024);

#[derive(Debug, Default)]
pub(super) struct PagedVec<const STRIDE: usize> {
    dirs: Vec<DirChunk>,
    len: usize,
    pages: usize,
}

impl<const STRIDE: usize> Clone for PagedVec<STRIDE> {
    fn clone(&self) -> Self {
        let mut out = Self::default();
        for i in 0..self.len {
            let _ = out.push_raw(self.get_raw(i));
        }
        out
    }
}

impl<const STRIDE: usize> PagedVec<STRIDE> {
    pub(super) const fn len(&self) -> usize {
        self.len
    }

    #[cfg(test)]
    pub(super) const fn allocated_bytes(&self) -> usize {
        self.pages
            .saturating_mul(PACKED_PAGE_BYTES)
            .saturating_add(self.dirs.len().saturating_mul(1_024))
    }

    pub(super) fn clear(&mut self) {
        self.dirs.clear();
        self.dirs.shrink_to_fit();
        self.len = 0;
        self.pages = 0;
    }

    #[cfg(test)]
    pub(super) fn visit_alloc_addrs(&self, visit: &mut impl FnMut(usize)) {
        if self.dirs.capacity() > 0 {
            visit(self.dirs.as_ptr().addr());
        }
        for dir in &self.dirs {
            visit(ptr::from_ref(dir.as_ref()).cast::<u8>().addr());
            for slot in dir.iter().flatten() {
                visit(ptr::from_ref(slot.as_ref()).cast::<u8>().addr());
            }
        }
    }

    fn ensure_page(&mut self, page_idx: usize) -> Option<()> {
        let dir_idx = page_idx.checked_div(PACKED_DIR_LEN)?;
        let slot_idx = page_idx.checked_rem(PACKED_DIR_LEN)?;
        while self.dirs.len() <= dir_idx {
            let chunk: DirChunk = Box::new(array::from_fn(|_| None));
            self.dirs.push(chunk);
        }
        let slot = self.dirs.get_mut(dir_idx)?.get_mut(slot_idx)?;
        if slot.is_none() {
            let page: DataPage = vec![0_u8; PACKED_PAGE_BYTES]
                .into_boxed_slice()
                .try_into()
                .ok()
                .unwrap_or_else(|| Box::new([0_u8; PACKED_PAGE_BYTES]));
            *slot = Some(page);
            self.pages = self.pages.saturating_add(1);
        }
        Some(())
    }

    fn page_ref(&self, page_idx: usize) -> Option<&[u8; PACKED_PAGE_BYTES]> {
        let dir_idx = page_idx.checked_div(PACKED_DIR_LEN)?;
        let slot_idx = page_idx.checked_rem(PACKED_DIR_LEN)?;
        self.dirs.get(dir_idx)?.get(slot_idx)?.as_deref()
    }

    fn page_mut(&mut self, page_idx: usize) -> Option<&mut [u8; PACKED_PAGE_BYTES]> {
        let dir_idx = page_idx.checked_div(PACKED_DIR_LEN)?;
        let slot_idx = page_idx.checked_rem(PACKED_DIR_LEN)?;
        self.dirs
            .get_mut(dir_idx)?
            .get_mut(slot_idx)?
            .as_deref_mut()
    }

    pub(super) fn push_raw(&mut self, entry: [u8; STRIDE]) -> Option<usize> {
        let idx = self.len;
        let start = idx.checked_mul(STRIDE)?;
        let end = start.checked_add(STRIDE)?;
        let p0 = start.checked_div(PACKED_PAGE_BYTES)?;
        let p1 = end.saturating_sub(1).checked_div(PACKED_PAGE_BYTES)?;
        self.ensure_page(p0)?;
        if p1 != p0 {
            self.ensure_page(p1)?;
        }
        self.len = idx.checked_add(1)?;
        self.set_raw(idx, entry);
        Some(idx)
    }

    pub(super) fn get_raw(&self, idx: usize) -> [u8; STRIDE] {
        let mut out = [0_u8; STRIDE];
        let Some(start) = idx.checked_mul(STRIDE) else {
            return out;
        };
        let p0 = start.checked_div(PACKED_PAGE_BYTES).unwrap_or(0);
        let off = start.checked_rem(PACKED_PAGE_BYTES).unwrap_or(0);
        let first = STRIDE.min(PACKED_PAGE_BYTES.saturating_sub(off));
        if let Some(page) = self.page_ref(p0)
            && let (Some(dst), Some(src)) = (
                out.get_mut(..first),
                page.get(off..off.saturating_add(first)),
            )
        {
            dst.copy_from_slice(src);
        }
        if first < STRIDE
            && let Some(page) = self.page_ref(p0.saturating_add(1))
            && let (Some(dst), Some(src)) = (
                out.get_mut(first..),
                page.get(..STRIDE.saturating_sub(first)),
            )
        {
            dst.copy_from_slice(src);
        }
        out
    }

    pub(super) fn set_raw(&mut self, idx: usize, entry: [u8; STRIDE]) {
        let Some(start) = idx.checked_mul(STRIDE) else {
            return;
        };
        let p0 = start.checked_div(PACKED_PAGE_BYTES).unwrap_or(0);
        let off = start.checked_rem(PACKED_PAGE_BYTES).unwrap_or(0);
        let first = STRIDE.min(PACKED_PAGE_BYTES.saturating_sub(off));
        if let Some(page) = self.page_mut(p0)
            && let (Some(dst), Some(src)) = (
                page.get_mut(off..off.saturating_add(first)),
                entry.get(..first),
            )
        {
            dst.copy_from_slice(src);
        }
        if first < STRIDE
            && let Some(page) = self.page_mut(p0.saturating_add(1))
            && let (Some(dst), Some(src)) = (
                page.get_mut(..STRIDE.saturating_sub(first)),
                entry.get(first..),
            )
        {
            dst.copy_from_slice(src);
        }
    }

    pub(super) fn swap_entries(&mut self, a: usize, b: usize) {
        if a == b {
            return;
        }
        let va = self.get_raw(a);
        let vb = self.get_raw(b);
        self.set_raw(a, vb);
        self.set_raw(b, va);
    }

    pub(super) fn reverse_range(&mut self, mut lo: usize, mut hi: usize) {
        while lo.saturating_add(1) < hi {
            hi = hi.saturating_sub(1);
            self.swap_entries(lo, hi);
            lo = lo.saturating_add(1);
        }
    }

    pub(super) fn rotate_range(&mut self, lo: usize, mid: usize, hi: usize) {
        if lo == mid || mid == hi {
            return;
        }
        self.reverse_range(lo, mid);
        self.reverse_range(mid, hi);
        self.reverse_range(lo, hi);
    }
}

pub(super) fn str_hint_31(tag: u8, s: &str) -> u32 {
    let mut h = 0x811C_9DC5_u32 ^ u32::from(tag);
    for &b in s.as_bytes() {
        h ^= u32::from(b);
        h = h.wrapping_mul(0x0100_0193);
    }
    h & 0x7FFF_FFFF
}

pub(super) fn str_hint_22(s: &str) -> u32 {
    str_hint_31(0, s) & 0x003F_FFFF
}

const SHORT_SLOT_MAX: u64 = 0x0000_FFFF_FFFF_FFFF;
const WIDE_SLOT: u32 = 0x0080_0000;
pub(super) fn item_hint(anchor: &str, slot: u64) -> u32 {
    let h = str_hint_31(0, anchor);
    if slot <= SHORT_SLOT_MAX {
        h & 0x007F_FFFF
    } else {
        WIDE_SLOT | (h & 0x007F_0000)
    }
}
fn unpack_slot(bytes: [u8; 8], lo: u128) -> (u64, u32) {
    let word = u64::from_le_bytes(bytes);
    let tag = u32::try_from((lo >> 116) & 0xFF).unwrap_or_default() << 16;
    if tag & WIDE_SLOT == 0 {
        (
            word & SHORT_SLOT_MAX,
            tag | u32::try_from(word >> 48).unwrap_or_default(),
        )
    } else {
        (word, tag)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct PackedItem {
    pub(super) digest: [u8; 16],
    pub(super) slot: u64,
    pub(super) left: u32,
    pub(super) right: u32,
    pub(super) balance: i8,
    pub(super) revision: u32,
    pub(super) role: u8,
    pub(super) anchor_prefix: u8,
    pub(super) raw_start: u32,
    pub(super) raw_len_minus_1: u32,
    pub(super) owner_absent: u8,
    pub(super) sort_hint: u32,
    pub(super) anchor_pos: u32,
    pub(super) owner_pos: u32,
}

impl PackedItem {
    fn slot_word(self) -> Option<u64> {
        if self.slot <= SHORT_SLOT_MAX {
            return (self.sort_hint < WIDE_SLOT)
                .then_some(self.slot | (u64::from(self.sort_hint & 0xFFFF) << 48));
        }
        (self.sort_hint & 0xFF80_FFFF == WIDE_SLOT).then_some(self.slot)
    }
    pub(super) fn encode(self) -> Option<[u8; 46]> {
        if self.left > ITEM_NONE
            || self.right > ITEM_NONE
            || !(-1..=1).contains(&self.balance)
            || self.revision > 0x03FF_FFFF
            || self.role > 1
            || self.anchor_prefix > 3
            || self.raw_start > 0x03FF_FFFF
            || self.raw_len_minus_1 > 0x000F_FFFF
            || self.owner_absent > 1
            || self.anchor_pos > 0x03FF_FFFF
            || self.owner_pos > 0x03FF_FFFF
        {
            return None;
        }
        let bal = u128::from(u8::try_from(self.balance.checked_add(1)?).ok()?);
        let lo = u128::from(self.left)
            | (u128::from(self.right) << 19)
            | (bal << 38)
            | (u128::from(self.revision) << 40)
            | (u128::from(self.role) << 66)
            | (u128::from(self.anchor_prefix) << 67)
            | (u128::from(self.raw_start) << 69)
            | (u128::from(self.raw_len_minus_1) << 95)
            | (u128::from(self.owner_absent) << 115)
            | (u128::from(self.sort_hint >> 16) << 116)
            | (u128::from(self.anchor_pos & 0xF) << 124);
        let hi = u64::from(self.anchor_pos >> 4) | (u64::from(self.owner_pos) << 22);
        let mut out = [0_u8; 46];
        copy_into(&mut out, 0, &self.digest);
        copy_into(&mut out, 16, &self.slot_word()?.to_le_bytes());
        copy_into(&mut out, 24, &lo.to_le_bytes());
        if let Some(hi_bytes) = hi.to_le_bytes().get(..6) {
            copy_into(&mut out, 40, hi_bytes);
        }
        Some(out)
    }

    pub(super) fn decode(raw: [u8; 46]) -> Self {
        let mut digest = [0_u8; 16];
        copy_from(&raw, 0, &mut digest);
        let mut slot_b = [0_u8; 8];
        copy_from(&raw, 16, &mut slot_b);
        let mut lo_b = [0_u8; 16];
        copy_from(&raw, 24, &mut lo_b);
        let mut hi_b = [0_u8; 8];
        if let Some(dst) = hi_b.get_mut(..6) {
            copy_from(&raw, 40, dst);
        }
        let lo = u128::from_le_bytes(lo_b);
        let hi = u64::from_le_bytes(hi_b);
        let (slot, sort_hint) = unpack_slot(slot_b, lo);
        let bal_bits = u32::try_from((lo >> 38) & 0x3).unwrap_or(1);
        let balance = match bal_bits {
            0 => -1,
            2 => 1,
            _ => 0,
        };
        let anchor_lo = u32::try_from((lo >> 124) & 0xF).unwrap_or(0);
        let anchor_hi = u32::try_from(hi & 0x003F_FFFF).unwrap_or(0);
        Self {
            digest,
            slot,
            left: u32::try_from(lo & 0x0007_FFFF).unwrap_or(ITEM_NONE),
            right: u32::try_from((lo >> 19) & 0x0007_FFFF).unwrap_or(ITEM_NONE),
            balance,
            revision: u32::try_from((lo >> 40) & 0x03FF_FFFF).unwrap_or(0),
            role: u8::try_from((lo >> 66) & 0x1).unwrap_or(0),
            anchor_prefix: u8::try_from((lo >> 67) & 0x3).unwrap_or(0),
            raw_start: u32::try_from((lo >> 69) & 0x03FF_FFFF).unwrap_or(0),
            raw_len_minus_1: u32::try_from((lo >> 95) & 0x000F_FFFF).unwrap_or(0),
            owner_absent: u8::try_from((lo >> 115) & 0x1).unwrap_or(1),
            sort_hint,
            anchor_pos: anchor_lo | (anchor_hi << 4),
            owner_pos: u32::try_from((hi >> 22) & 0x03FF_FFFF).unwrap_or(0),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct PackedIntern {
    pub(super) pos: u32,
    pub(super) hint: u32,
}

impl PackedIntern {
    pub(super) fn encode(self) -> Option<[u8; 6]> {
        if self.pos > 0x03FF_FFFF || self.hint > 0x003F_FFFF {
            return None;
        }
        let v = u64::from(self.pos) | (u64::from(self.hint) << 26);
        let mut out = [0_u8; 6];
        if let Some(src) = v.to_le_bytes().get(..6) {
            out.copy_from_slice(src);
        }
        Some(out)
    }

    pub(super) fn decode(raw: [u8; 6]) -> Self {
        let mut b = [0_u8; 8];
        if let Some(dst) = b.get_mut(..6) {
            dst.copy_from_slice(&raw);
        }
        let v = u64::from_le_bytes(b);
        Self {
            pos: u32::try_from(v & 0x03FF_FFFF).unwrap_or(0),
            hint: u32::try_from((v >> 26) & 0x003F_FFFF).unwrap_or(0),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct PackedAliasTiny {
    pub(super) tags: u8,
    pub(super) k_len: u8,
    pub(super) v_len: u8,
    pub(super) bytes: [u8; 4],
}

impl PackedAliasTiny {
    pub(super) fn encode(self) -> Option<[u8; 5]> {
        if self.tags > 7
            || !(1..=3).contains(&self.k_len)
            || !(1..=3).contains(&self.v_len)
            || self.k_len.saturating_add(self.v_len) > 4
        {
            return None;
        }
        let head = self.tags | (self.k_len << 3) | (self.v_len << 5);
        Some([
            head,
            self.bytes[0],
            self.bytes[1],
            self.bytes[2],
            self.bytes[3],
        ])
    }

    pub(super) const fn decode(raw: [u8; 5]) -> Self {
        let head = raw[0];
        Self {
            tags: head & 0x7,
            k_len: (head >> 3) & 0x3,
            v_len: (head >> 5) & 0x3,
            bytes: [raw[1], raw[2], raw[3], raw[4]],
        }
    }

    pub(super) fn key_bytes(&self) -> &[u8] {
        self.bytes.get(..usize::from(self.k_len)).unwrap_or(&[])
    }

    pub(super) fn val_bytes(&self) -> &[u8] {
        let s = usize::from(self.k_len);
        let e = s.saturating_add(usize::from(self.v_len));
        self.bytes.get(s..e).unwrap_or(&[])
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct PackedAliasMed {
    pub(super) key_pos: u32,
    pub(super) val_pos: u32,
    pub(super) tags: u8,
    pub(super) hint: Option<u16>,
}

impl PackedAliasMed {
    pub(super) fn encode(self) -> Option<[u8; 7]> {
        if self.key_pos > 0x03FF_FFFF || self.val_pos > 0x03FF_FFFF || self.tags > 7 {
            return None;
        }
        let diff = self.val_pos.wrapping_sub(self.key_pos).wrapping_add(8192);
        let (near, field) = match self.hint {
            Some(hint) if diff < 16_384 && hint < 4096 => (1_u64, diff | (u32::from(hint) << 14)),
            _ => (0, self.val_pos),
        };
        let v = u64::from(self.key_pos)
            | (u64::from(field) << 26)
            | (u64::from(self.tags) << 52)
            | (near << 55);
        let mut out = [0_u8; 7];
        if let Some(src) = v.to_le_bytes().get(..7) {
            out.copy_from_slice(src);
        }
        Some(out)
    }

    pub(super) fn decode(raw: [u8; 7]) -> Self {
        let mut b = [0_u8; 8];
        if let Some(dst) = b.get_mut(..7) {
            dst.copy_from_slice(&raw);
        }
        let v = u64::from_le_bytes(b);
        let key_pos = u32::try_from(v & 0x03FF_FFFF).unwrap_or(0);
        let field = u32::try_from((v >> 26) & 0x03FF_FFFF).unwrap_or(0);
        let (val_pos, hint) = if (v >> 55) == 1 {
            (
                key_pos.wrapping_add(field & 0x3fff).wrapping_sub(8192),
                u16::try_from(field >> 14).ok(),
            )
        } else {
            (field, None)
        };
        Self {
            key_pos,
            val_pos,
            hint,
            tags: u8::try_from((v >> 52) & 0x7).unwrap_or(0),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct PackedAliasLong {
    pub(super) key_pos: u32,
    pub(super) val_pos: u32,
    pub(super) tags: u8,
    pub(super) left: u32,
    pub(super) right: u32,
    pub(super) balance: i8,
    pub(super) hint: u32,
}

impl PackedAliasLong {
    pub(super) fn encode(self) -> Option<[u8; 16]> {
        if self.key_pos > 0x03FF_FFFF
            || self.val_pos > 0x03FF_FFFF
            || self.tags > 7
            || self.left > ALIAS_NONE
            || self.right > ALIAS_NONE
            || !(-1..=1).contains(&self.balance)
            || self.hint > 0x7FFF_FFFF
        {
            return None;
        }
        let bal = u128::from(u8::try_from(self.balance.checked_add(1)?).ok()?);
        let v = u128::from(self.key_pos)
            | (u128::from(self.val_pos) << 26)
            | (u128::from(self.tags) << 52)
            | (u128::from(self.left) << 55)
            | (u128::from(self.right) << 75)
            | (bal << 95)
            | (u128::from(self.hint) << 97);
        Some(v.to_le_bytes())
    }

    pub(super) fn decode(raw: [u8; 16]) -> Self {
        let v = u128::from_le_bytes(raw);
        let bal_bits = u32::try_from((v >> 95) & 0x3).unwrap_or(1);
        let balance = match bal_bits {
            0 => -1,
            2 => 1,
            _ => 0,
        };
        Self {
            key_pos: u32::try_from(v & 0x03FF_FFFF).unwrap_or(0),
            val_pos: u32::try_from((v >> 26) & 0x03FF_FFFF).unwrap_or(0),
            tags: u8::try_from((v >> 52) & 0x7).unwrap_or(0),
            left: u32::try_from((v >> 55) & 0x000F_FFFF).unwrap_or(ALIAS_NONE),
            right: u32::try_from((v >> 75) & 0x000F_FFFF).unwrap_or(ALIAS_NONE),
            balance,
            hint: u32::try_from((v >> 97) & 0x7FFF_FFFF).unwrap_or(0),
        }
    }
}

type AliasParts<'a> = (u8, &'a str, &'a str);
pub(super) fn alias_split_tags<'a>(key: &'a str, val: &'a str) -> Option<AliasParts<'a>> {
    if let Some(k) = key.strip_prefix("um:") {
        return Some((4, k, val));
    }
    let (kt, kb) = if let Some(k) = key.strip_prefix("u:") {
        (0_u8, k)
    } else {
        let k = key.strip_prefix("m:")?;
        (2_u8, k)
    };
    let (vt, vb) = if let Some(v) = val.strip_prefix("u:") {
        (0_u8, v)
    } else {
        let v = val.strip_prefix("m:")?;
        (1_u8, v)
    };
    Some((kt.saturating_add(vt), kb, vb))
}

pub(super) const fn alias_key_tag(tags: u8) -> u8 {
    match tags {
        0 | 1 => 1,
        2 | 3 => 3,
        4 => 2,
        _ => 0,
    }
}

pub(super) const fn alias_val_prefix(tags: u8) -> &'static str {
    match tags {
        0 | 2 => "u:",
        1 | 3 => "m:",
        _ => "",
    }
}

pub(super) fn key_tag_and_body(key: &str) -> Option<(u8, &str)> {
    key.strip_prefix("u:")
        .map(|k| (1, k))
        .or_else(|| key.strip_prefix("um:").map(|k| (2, k)))
        .or_else(|| key.strip_prefix("m:").map(|k| (3, k)))
}

pub(super) fn run_bounds(len: usize) -> ([usize; 25], usize) {
    let mut bounds = [0_usize; 25];
    let mut count = 0_usize;
    let mut pos = 0_usize;
    let mut bit = 24_u32;
    while bit > 0 {
        bit = bit.saturating_sub(1);
        let size = 1_usize << bit;
        if (len & size) != 0 {
            if let Some(slot) = bounds.get_mut(count) {
                *slot = pos;
            }
            pos = pos.saturating_add(size);
            count = count.saturating_add(1);
        }
    }
    if let Some(slot) = bounds.get_mut(count) {
        *slot = pos;
    }
    (bounds, count)
}

fn copy_into(dst: &mut [u8], off: usize, src: &[u8]) {
    if let Some(slice) = dst.get_mut(off..off.saturating_add(src.len())) {
        slice.copy_from_slice(src);
    }
}

fn copy_from(src: &[u8], off: usize, dst: &mut [u8]) {
    if let Some(slice) = src.get(off..off.saturating_add(dst.len())) {
        dst.copy_from_slice(slice);
    }
}

pub(super) fn binary_search_run<const STRIDE: usize, F>(
    vec: &PagedVec<STRIDE>,
    mut lo: usize,
    mut hi: usize,
    mut cmp_entry: F,
) -> Result<Option<usize>, SourceErr>
where
    F: FnMut([u8; STRIDE]) -> Result<Ordering, SourceErr>,
{
    while lo < hi {
        let mid = lo.saturating_add(hi.saturating_sub(lo).checked_div(2).unwrap_or(0));
        match cmp_entry(vec.get_raw(mid))? {
            Ordering::Equal => return Ok(Some(mid)),
            Ordering::Less => lo = mid.saturating_add(1),
            Ordering::Greater => hi = mid,
        }
    }
    Ok(None)
}

fn lower_bound_run<const STRIDE: usize, F>(
    cursor: &mut Option<(usize, usize)>,
    vec: &PagedVec<STRIDE>,
    mut lo: usize,
    mut hi: usize,
    mut cmp_entry: F,
) -> Result<usize, SourceErr>
where
    F: FnMut([u8; STRIDE]) -> Result<Ordering, SourceErr>,
{
    (lo, hi) = cursor.take().unwrap_or((lo, hi));
    while lo < hi {
        *cursor = Some((lo, hi));
        let mid = lo.saturating_add(hi.saturating_sub(lo).checked_div(2).unwrap_or(0));
        if cmp_entry(vec.get_raw(mid))? == Ordering::Less {
            lo = mid.saturating_add(1);
        } else {
            hi = mid;
        }
    }
    *cursor = None;
    Ok(lo)
}

#[derive(Debug, Default, Clone)]
pub(super) struct InPlaceMergeState {
    stack: [(usize, usize, usize); 32],
    depth: usize,
    run: usize,
    search: Option<(usize, usize)>,
}

impl InPlaceMergeState {
    pub(super) fn start(&mut self, lo: usize, mid: usize, hi: usize) {
        self.depth = 0;
        if lo < mid
            && mid < hi
            && let Some(slot) = self.stack.get_mut(0)
        {
            *slot = (lo, mid, hi);
            self.depth = 1;
        }
    }

    pub(super) const fn is_active(&self) -> bool {
        self.depth > 0
    }

    pub(super) fn step<const STRIDE: usize, F>(
        &mut self,
        vec: &mut PagedVec<STRIDE>,
        mut cmp_pair: F,
    ) -> Result<(), SourceErr>
    where
        F: FnMut([u8; STRIDE], [u8; STRIDE]) -> Result<Ordering, SourceErr>,
    {
        while self.depth > 0 {
            let Some(&(lo, mid, hi)) = self.stack.get(self.depth.saturating_sub(1)) else {
                self.depth = 0;
                break;
            };
            let len1 = mid.saturating_sub(lo);
            let len2 = hi.saturating_sub(mid);
            if len1 == 0 || len2 == 0 {
                self.depth = self.depth.saturating_sub(1);
                continue;
            }
            if len1 == 1
                && len2 == 1
                && cmp_pair(vec.get_raw(mid), vec.get_raw(lo))? == Ordering::Less
            {
                vec.swap_entries(lo, mid);
            }
            if len1 == 1 && len2 == 1 {
                self.depth = self.depth.saturating_sub(1);
                continue;
            }
            let (first_cut, second_cut) =
                partition_cuts(&mut self.search, vec, (lo, mid, hi), &mut cmp_pair)?;
            vec.rotate_range(first_cut, mid, second_cut);
            let new_mid = first_cut.saturating_add(second_cut.saturating_sub(mid));
            self.depth = self.depth.saturating_sub(1);
            let left = (lo, first_cut, new_mid);
            let right = (new_mid, second_cut, hi);
            if left.2.saturating_sub(left.0) >= right.2.saturating_sub(right.0) {
                self.push_frame(left);
                self.push_frame(right);
            } else {
                self.push_frame(right);
                self.push_frame(left);
            }
        }
        Ok(())
    }

    fn push_frame(&mut self, f: (usize, usize, usize)) {
        if f.0 < f.1
            && f.1 < f.2
            && let Some(slot) = self.stack.get_mut(self.depth)
        {
            *slot = f;
            self.depth = self.depth.saturating_add(1);
        }
    }

    pub(super) fn resume<const STRIDE: usize, F>(
        &mut self,
        vec: &mut PagedVec<STRIDE>,
        mut cmp_pair: F,
    ) -> Result<(), SourceErr>
    where
        F: FnMut([u8; STRIDE], [u8; STRIDE]) -> Result<Ordering, SourceErr>,
    {
        let n = vec.len();
        self.run = self.run.max(1);
        while self.run <= n && (n & self.run) == 0 {
            if !self.is_active() {
                let mid = n.saturating_sub(self.run);
                self.start(mid.saturating_sub(self.run), mid, n);
            }
            self.step(vec, &mut cmp_pair)?;
            self.run = self.run.saturating_mul(2);
        }
        self.run = 0;
        Ok(())
    }
}

fn partition_cuts<const STRIDE: usize, F>(
    cursor: &mut Option<(usize, usize)>,
    vec: &PagedVec<STRIDE>,
    (lo, mid, hi): (usize, usize, usize),
    cmp_pair: &mut F,
) -> Result<(usize, usize), SourceErr>
where
    F: FnMut([u8; STRIDE], [u8; STRIDE]) -> Result<Ordering, SourceErr>,
{
    let len1 = mid.saturating_sub(lo);
    let len2 = hi.saturating_sub(mid);
    if len1 >= len2 {
        let fc = lo.saturating_add(len1.checked_div(2).unwrap_or(0));
        let pivot = vec.get_raw(fc);
        let sc = lower_bound_run(cursor, vec, mid, hi, |e| cmp_pair(e, pivot))?;
        Ok((fc, sc))
    } else {
        let sc = mid.saturating_add(len2.checked_div(2).unwrap_or(0));
        let pivot = vec.get_raw(sc);
        let fc = lower_bound_run(cursor, vec, lo, mid, |e| cmp_pair(e, pivot))?;
        Ok((fc, sc))
    }
}

#[cfg(test)]
#[test]
fn medium_alias_hint_never_changes_either_witness() {
    for key in [0_u32, 8191, 8192, 8193, 0x03ff_ffff] {
        for val in [0_u32, 1, 8191, 8192, 16_384, 0x03ff_ffff] {
            let item = PackedAliasMed {
                key_pos: key,
                val_pos: val,
                tags: 4,
                hint: Some(4095),
            };
            let decoded = PackedAliasMed::decode(item.encode().unwrap());
            assert_eq!(
                (decoded.key_pos, decoded.val_pos, decoded.tags),
                (key, val, 4)
            );
            let delta = i64::from(val).saturating_sub(i64::from(key));
            assert_eq!(decoded.hint, (-8192..8192).contains(&delta).then_some(4095));
        }
    }
}

#[cfg(test)]
#[test]
fn interrupted_merge_resumes_the_exact_partition() {
    let mut vec = PagedVec::<1>::default();
    let mut cursor = InPlaceMergeState::default();
    for x in [60, 117, 48, 189] {
        vec.push_raw([x]).unwrap();
        let mut finished = false;
        for _ in 0..16 {
            let mut credit = 1_usize;
            let result = cursor.resume(&mut vec, |a, b| {
                credit = credit.checked_sub(1).ok_or(SourceErr::Budget)?;
                Ok(a.cmp(&b))
            });
            match result {
                Ok(()) => {
                    finished = true;
                    break;
                }
                Err(SourceErr::Budget) => {}
                Err(err) => panic!("unexpected comparison error {err:?}"),
            }
        }
        assert!(finished);
    }
    let got = (0..vec.len()).map(|i| vec.get_raw(i)).collect::<Vec<_>>();
    assert_eq!(got, [[48], [60], [117], [189]]);
}
pub(super) fn merge_trailing_runs<const STRIDE: usize, F>(
    vec: &mut PagedVec<STRIDE>,
    cmp_pair: F,
) -> Result<(), SourceErr>
where
    F: FnMut([u8; STRIDE], [u8; STRIDE]) -> Result<Ordering, SourceErr>,
{
    InPlaceMergeState::default().resume(vec, cmp_pair)
}
