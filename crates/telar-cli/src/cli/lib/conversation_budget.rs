pub(super) const TURN_READ_CAP: usize = 262_144;
pub(super) const TURN_HASH_CAP: usize = 262_144;
pub(super) const TURN_ENCODE_CAP: usize = 262_144;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TurnBudget {
    read: usize,
    hash: usize,
    encode: usize,
}

impl Default for TurnBudget {
    fn default() -> Self {
        Self::fresh()
    }
}

impl TurnBudget {
    #[must_use]
    pub const fn fresh() -> Self {
        Self {
            read: TURN_READ_CAP,
            hash: TURN_HASH_CAP,
            encode: TURN_ENCODE_CAP,
        }
    }

    pub const fn reset(&mut self) {
        self.read = TURN_READ_CAP;
        self.hash = TURN_HASH_CAP;
        self.encode = TURN_ENCODE_CAP;
    }

    #[must_use]
    pub const fn read_rem(self) -> usize {
        self.read
    }

    #[must_use]
    pub const fn hash_rem(self) -> usize {
        self.hash
    }

    #[must_use]
    pub const fn encode_rem(self) -> usize {
        self.encode
    }

    #[must_use]
    pub const fn can_read_and_hash(self) -> bool {
        self.read > 0 && self.hash > 0
    }

    #[must_use]
    pub const fn max_read_hash(self, want: usize) -> usize {
        let cap = if self.read < self.hash {
            self.read
        } else {
            self.hash
        };
        if want < cap { want } else { cap }
    }

    #[must_use]
    pub const fn max_encode(self, want: usize) -> usize {
        if want < self.encode {
            want
        } else {
            self.encode
        }
    }

    pub const fn charge_read(&mut self, bytes: usize) {
        self.read = self.read.saturating_sub(bytes);
    }

    pub const fn charge_hash(&mut self, bytes: usize) {
        self.hash = self.hash.saturating_sub(bytes);
    }

    pub const fn charge_encode(&mut self, bytes: usize) {
        self.encode = self.encode.saturating_sub(bytes);
    }

    #[cfg(test)]
    #[must_use]
    pub const fn with_caps(read: usize, hash: usize, encode: usize) -> Self {
        Self { read, hash, encode }
    }
}
