use super::conversation_wire_frame::{json_byte_escaped_len, push_json_escaped_byte};
use core::mem;
use std::sync::Arc;

pub(super) const MAX_BLOCK_UNITS: usize = 16_384;
const UNIT_BITS: usize = 7;
const UNIT_MASK: u8 = 0x7f;
const MAX_SCALAR_UNITS: usize = 4;
const THREE_BYTE_BASE: u32 = 16;
const FOUR_BYTE_LEAD: u32 = 20;
const CONTROL_LEAD: u32 = 21;

#[derive(Debug, PartialEq, Eq)]
pub(super) struct PackedBlock {
    bits: Box<[u8]>,
    units: usize,
    utf8_len: usize,
    escaped_len: usize,
}

fn ascii_byte(c: char) -> Option<u8> {
    u8::try_from(u32::from(c)).ok().filter(u8::is_ascii)
}

fn escaped_scalar_len(c: char) -> usize {
    ascii_byte(c).map_or_else(|| c.len_utf8(), json_byte_escaped_len)
}

impl PackedBlock {
    pub(super) const fn units(&self) -> usize {
        self.units
    }

    pub(super) const fn utf8_len(&self) -> usize {
        self.utf8_len
    }

    pub(super) const fn escaped_len(&self) -> usize {
        self.escaped_len
    }

    #[cfg(test)]
    pub(super) fn storage(&self) -> &[u8] {
        &self.bits
    }

    fn unit(&self, idx: usize) -> Option<u32> {
        let bit = idx.checked_mul(UNIT_BITS)?;
        let byte = bit / 8;
        let shift = bit % 8;
        let lo = u32::from(*self.bits.get(byte)?) >> shift;
        let hi = if shift > 1 {
            u32::from(self.bits.get(byte.saturating_add(1)).copied().unwrap_or(0))
                << (8_usize.saturating_sub(shift))
        } else {
            0
        };
        Some((lo | hi) & u32::from(UNIT_MASK))
    }

    fn scalar_at(&self, idx: usize) -> Option<(char, usize)> {
        let lead = self.unit(idx)?;
        let next = |k: usize| self.unit(idx.saturating_add(k));
        let (value, used) = match lead {
            32..=127 => (lead, 1),
            1..=15 => ((lead << 7) | next(1)?, 2),
            16..=19 => (
                ((lead.saturating_sub(THREE_BYTE_BASE)) << 14) | (next(1)? << 7) | next(2)?,
                3,
            ),
            FOUR_BYTE_LEAD => ((next(1)? << 14) | (next(2)? << 7) | next(3)?, 4),
            CONTROL_LEAD => (next(1)?, 2),
            _ => return None,
        };
        char::from_u32(value).map(|c| (c, used))
    }

    pub(super) const fn chars(&self) -> PackedChars<'_> {
        PackedChars {
            block: self,
            pos: 0,
        }
    }

    pub(super) fn push_escaped_bounded(&self, out: &mut Vec<u8>, pos: &mut usize, cap: usize) {
        let mut left = cap;
        while *pos < self.units {
            let Some((c, used)) = self.scalar_at(*pos) else {
                break;
            };
            let need = escaped_scalar_len(c);
            if need > left {
                break;
            }
            if let Some(b) = ascii_byte(c) {
                push_json_escaped_byte(out, b);
            } else {
                let mut buf = [0_u8; 4];
                out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
            }
            *pos = pos.saturating_add(used);
            left = left.saturating_sub(need);
        }
    }
}

pub(super) struct PackedChars<'a> {
    block: &'a PackedBlock,
    pos: usize,
}

impl Iterator for PackedChars<'_> {
    type Item = char;

    fn next(&mut self) -> Option<char> {
        let (c, used) = self.block.scalar_at(self.pos)?;
        self.pos = self.pos.saturating_add(used);
        Some(c)
    }
}

pub(super) struct Packer {
    bits: Vec<u8>,
    units: usize,
    utf8_len: usize,
    escaped_len: usize,
    done: Vec<Arc<PackedBlock>>,
}

impl Packer {
    pub(super) const fn new() -> Self {
        Self {
            bits: Vec::new(),
            units: 0,
            utf8_len: 0,
            escaped_len: 0,
            done: Vec::new(),
        }
    }

    fn put(&mut self, value: u32) {
        let bit = self.units.saturating_mul(UNIT_BITS);
        let byte = bit / 8;
        let shift = bit % 8;
        while self.bits.len() <= byte.saturating_add(1) {
            self.bits.push(0);
        }
        let v = u8::try_from(value & u32::from(UNIT_MASK)).unwrap_or(0);
        if let Some(b) = self.bits.get_mut(byte) {
            *b |= v << shift;
        }
        if shift > 1
            && let Some(b) = self.bits.get_mut(byte.saturating_add(1))
        {
            *b |= v >> (8_usize.saturating_sub(shift));
        }
        self.units = self.units.saturating_add(1);
    }

    fn scalar_units(c: char) -> usize {
        match c.len_utf8() {
            1 if u32::from(c) < 32 => 2,
            1 => 1,
            n => n,
        }
    }

    pub(super) fn push_str(&mut self, text: &str) {
        for c in text.chars() {
            let need = Self::scalar_units(c);
            if self.units.saturating_add(need) > MAX_BLOCK_UNITS {
                self.seal();
            }
            if self.bits.capacity() == 0 {
                self.bits.reserve_exact(
                    (MAX_BLOCK_UNITS.saturating_mul(UNIT_BITS) / 8).saturating_add(2),
                );
            }
            let u = u32::from(c);
            match c.len_utf8() {
                1 if u >= 32 => self.put(u),
                1 => {
                    self.put(CONTROL_LEAD);
                    self.put(u);
                }
                2 => {
                    self.put(u >> 7);
                    self.put(u & 0x7f);
                }
                3 => {
                    self.put(THREE_BYTE_BASE.saturating_add(u >> 14));
                    self.put((u >> 7) & 0x7f);
                    self.put(u & 0x7f);
                }
                _ => {
                    self.put(FOUR_BYTE_LEAD);
                    self.put(u >> 14);
                    self.put((u >> 7) & 0x7f);
                    self.put(u & 0x7f);
                }
            }
            self.utf8_len = self.utf8_len.saturating_add(c.len_utf8());
            self.escaped_len = self.escaped_len.saturating_add(escaped_scalar_len(c));
        }
    }

    fn seal(&mut self) {
        if self.units == 0 {
            return;
        }
        let used = (self.units.saturating_mul(UNIT_BITS)).div_ceil(8);
        self.bits.truncate(used);
        let bits = mem::take(&mut self.bits).into_boxed_slice();
        #[cfg(test)]
        super::conversation_allocation_test::identify_payload_slice(&bits);
        let block = PackedBlock {
            bits,
            units: self.units,
            utf8_len: self.utf8_len,
            escaped_len: self.escaped_len,
        };
        self.units = 0;
        self.utf8_len = 0;
        self.escaped_len = 0;
        self.done.push(Arc::new(block));
    }

    pub(super) fn finish(mut self) -> Vec<Arc<PackedBlock>> {
        self.seal();
        self.done
    }
}

const _: () = assert!(MAX_SCALAR_UNITS == 4);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_scalar_class_round_trips_through_blocks_and_bounded_escapes() {
        let mut text = String::new();
        for u in (0..=0x10_ffff_u32).step_by(7) {
            if let Some(c) = char::from_u32(u) {
                text.push(c);
            }
        }
        text.push_str("\u{0}\u{1f}\u{7f}\u{80}\u{7ff}\u{800}\u{ffff}\u{10000}\u{10ffff}\"\\");
        let mut packer = Packer::new();
        packer.push_str(&text);
        let blocks = packer.finish();
        assert!(blocks.len() > 1);
        let decoded: String = blocks.iter().flat_map(|b| b.chars()).collect();
        assert_eq!(decoded, text);
        let mut out = Vec::new();
        for b in &blocks {
            let mut pos = 0;
            while pos < b.units() {
                b.push_escaped_bounded(&mut out, &mut pos, 7);
            }
        }
        let mut want = Vec::new();
        for c in text.chars() {
            let mut one = [0_u8; 4];
            if let Some(b) = ascii_byte(c) {
                push_json_escaped_byte(&mut want, b);
            } else {
                want.extend_from_slice(c.encode_utf8(&mut one).as_bytes());
            }
        }
        assert_eq!(out, want);
        let total: usize = blocks.iter().map(|b| b.utf8_len()).sum();
        assert_eq!(total, text.len());
    }

    #[test]
    fn ascii_costs_seven_bits_per_byte() {
        let mut packer = Packer::new();
        packer.push_str(&"b".repeat(1_020_000));
        let bytes: usize = packer.finish().iter().map(|b| b.storage().len()).sum();
        assert!(bytes <= 892_500 + 64);
    }
}
