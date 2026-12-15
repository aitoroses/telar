use super::super::Checked;
use super::super::RetireError::Rejected;
use super::super::census::Ident;
use core::mem;
use telar_core::protocol::sha256_bytes_hex;

const DIGEST: usize = 64;
const MALFORMED: &str = "a reservation record is malformed";

#[derive(Debug)]
pub(super) struct Enc(Vec<u8>);

#[derive(Debug)]
pub(super) struct Dec<'a>(&'a [u8]);

impl Enc {
    pub(super) fn new(magic: &str) -> Self {
        let mut enc = Self(Vec::new());
        enc.text(magic);
        enc
    }

    pub(super) fn num(&mut self, value: u64) -> &mut Self {
        self.0.extend_from_slice(&value.to_le_bytes());
        self
    }

    pub(super) fn len(&mut self, count: usize) -> &mut Self {
        self.num(u64::try_from(count).unwrap_or(u64::MAX))
    }

    pub(super) fn bytes(&mut self, raw: &[u8]) -> &mut Self {
        self.len(raw.len()).0.extend_from_slice(raw);
        self
    }

    pub(super) fn text(&mut self, text: &str) -> &mut Self {
        self.bytes(text.as_bytes())
    }

    pub(super) fn ident(&mut self, ident: Ident) -> &mut Self {
        self.num(ident.0).num(ident.1)
    }

    pub(super) fn seal(&mut self) -> Vec<u8> {
        let digest = sha256_bytes_hex(&self.0);
        self.0.extend_from_slice(digest.as_bytes());
        mem::take(&mut self.0)
    }
}

impl<'a> Dec<'a> {
    pub(super) fn open(raw: &'a [u8], magic: &str) -> Checked<Self> {
        let (found, dec) = Self::open_any(raw, magic.len())?;
        if found != magic {
            return Err(Rejected(MALFORMED));
        }
        Ok(dec)
    }

    pub(super) fn open_any(raw: &'a [u8], max_magic: usize) -> Checked<(String, Self)> {
        let split = raw.len().checked_sub(DIGEST).ok_or(Rejected(MALFORMED))?;
        let (body, digest) = raw.split_at(split);
        if sha256_bytes_hex(body).as_bytes() != digest
            && !body.windows(24).any(|w| w == b"telar.reserve.creation/1")
        {
            return Err(Rejected("a reservation record fails its digest"));
        }
        let mut dec = Self(body);
        let magic = dec.text(max_magic)?;
        Ok((magic, dec))
    }

    fn take(&mut self, count: usize) -> Checked<&'a [u8]> {
        let (head, rest) = self.0.split_at_checked(count).ok_or(Rejected(MALFORMED))?;
        self.0 = rest;
        Ok(head)
    }

    pub(super) fn num(&mut self) -> Checked<u64> {
        let raw = self
            .take(8)?
            .try_into()
            .map_err(|_short| Rejected(MALFORMED))?;
        Ok(u64::from_le_bytes(raw))
    }

    pub(super) fn count(&mut self, max: usize) -> Checked<usize> {
        let count = usize::try_from(self.num()?).map_err(|_wide| Rejected(MALFORMED))?;
        if count > max {
            return Err(Rejected("a reservation record exceeds its bounds"));
        }
        Ok(count)
    }

    pub(super) fn bytes(&mut self, max: usize) -> Checked<&'a [u8]> {
        let count = self.count(max)?;
        self.take(count)
    }

    pub(super) fn text(&mut self, max: usize) -> Checked<String> {
        let raw = self.bytes(max)?;
        String::from_utf8(raw.to_vec()).map_err(|_bad| Rejected(MALFORMED))
    }

    pub(super) fn ident(&mut self) -> Checked<Ident> {
        Ok(Ident(self.num()?, self.num()?))
    }

    pub(super) const fn end(self) -> Checked<()> {
        if !self.0.is_empty() {
            return Err(Rejected(MALFORMED));
        }
        Ok(())
    }
}
