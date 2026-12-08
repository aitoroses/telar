use telar_core::world::TimestampMs;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Toggle {
    Off,
    On,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layout {
    pub width: Option<u16>,
    pub color: Toggle,
    pub links: Toggle,
    pub now: TimestampMs,
}
