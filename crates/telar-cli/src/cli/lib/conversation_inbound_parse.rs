use super::conversation_inbound_frame::{ParsedClientFrame, ReqBuilder, RequestId};
use core::mem;
use serde_json::{Value, json};

const SMALL_FIELD_MAX: usize = 256;
const EPOCH_VALUE_MAX: usize = 4_096;
const MAX_CAPTURE_BUDGET: usize = 850_000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum EscState {
    Normal,
    Backslash,
    Hex { need: u8, val: u16 },
    WaitLowSlash,
    WaitLowU,
}

struct StrDec {
    state: EscState,
    pending_hi: Option<u16>,
}

impl StrDec {
    const fn new() -> Self {
        Self {
            state: EscState::Normal,
            pending_hi: None,
        }
    }

    fn feed_bytes(&mut self, mut input: &[u8], sink: &mut StrSink) -> Result<(usize, bool), ()> {
        let start_len = input.len();
        while !input.is_empty() {
            if let Some(rest) = self.take_plain_prefix(input, sink) {
                input = rest;
                continue;
            }
            let (&b, rest) = input.split_first().ok_or(())?;
            input = rest;
            if self.step_byte(b, sink)? {
                return Ok((start_len.saturating_sub(input.len()), true));
            }
        }
        Ok((start_len, false))
    }

    fn take_plain_prefix<'a>(&self, input: &'a [u8], sink: &mut StrSink) -> Option<&'a [u8]> {
        if self.state != EscState::Normal || self.pending_hi.is_some() {
            return None;
        }
        let run = plain_run_len(input);
        if run == 0 {
            return None;
        }
        let (head, rest) = input.split_at(run);
        sink.push_bytes(head);
        Some(rest)
    }

    fn step_byte(&mut self, b: u8, sink: &mut StrSink) -> Result<bool, ()> {
        match self.state {
            EscState::Normal => self.step_normal(b, sink),
            EscState::Backslash => self.step_backslash(b, sink),
            EscState::Hex { need, val } => self.step_hex(b, need, val, sink),
            EscState::WaitLowSlash => {
                if b != b'\\' {
                    return Err(());
                }
                self.state = EscState::WaitLowU;
                Ok(false)
            }
            EscState::WaitLowU => {
                if b != b'u' {
                    return Err(());
                }
                self.state = EscState::Hex { need: 4, val: 0 };
                Ok(false)
            }
        }
    }

    fn step_normal(&mut self, b: u8, sink: &mut StrSink) -> Result<bool, ()> {
        if self.pending_hi.is_some() {
            return Err(());
        }
        match b {
            b'"' => Ok(true),
            b'\\' => {
                self.state = EscState::Backslash;
                Ok(false)
            }
            0..=0x1F => Err(()),
            _ => {
                sink.push_bytes(&[b]);
                Ok(false)
            }
        }
    }

    fn step_backslash(&mut self, b: u8, sink: &mut StrSink) -> Result<bool, ()> {
        if b == b'u' {
            self.state = EscState::Hex { need: 4, val: 0 };
            return Ok(false);
        }
        if self.pending_hi.is_some() {
            return Err(());
        }
        let decoded = match b {
            b'"' => b'"',
            b'\\' => b'\\',
            b'/' => b'/',
            b'b' => 0x08,
            b'f' => 0x0c,
            b'n' => b'\n',
            b'r' => b'\r',
            b't' => b'\t',
            _ => return Err(()),
        };
        self.state = EscState::Normal;
        sink.push_bytes(&[decoded]);
        Ok(false)
    }

    fn step_hex(&mut self, b: u8, need: u8, val: u16, sink: &mut StrSink) -> Result<bool, ()> {
        let d = match b {
            b'0'..=b'9' => u16::from(b.saturating_sub(b'0')),
            b'a'..=b'f' => u16::from(b.saturating_sub(b'a').saturating_add(10)),
            b'A'..=b'F' => u16::from(b.saturating_sub(b'A').saturating_add(10)),
            _ => return Err(()),
        };
        let next_val = (val << 4) | d;
        let rem = need.saturating_sub(1);
        if rem > 0 {
            self.state = EscState::Hex {
                need: rem,
                val: next_val,
            };
            return Ok(false);
        }
        self.finish_hex(next_val, sink)
    }

    fn finish_hex(&mut self, unit: u16, sink: &mut StrSink) -> Result<bool, ()> {
        if let Some(hi) = self.pending_hi.take() {
            if !(0xDC00..=0xDFFF).contains(&unit) {
                return Err(());
            }
            let cp = 0x10000_u32.saturating_add(
                (u32::from(hi.saturating_sub(0xD800)) << 10)
                    | u32::from(unit.saturating_sub(0xDC00)),
            );
            let ch = char::from_u32(cp).ok_or(())?;
            let mut enc = [0_u8; 4];
            sink.push_bytes(ch.encode_utf8(&mut enc).as_bytes());
            self.state = EscState::Normal;
            return Ok(false);
        }
        if (0xD800..=0xDBFF).contains(&unit) {
            self.pending_hi = Some(unit);
            self.state = EscState::WaitLowSlash;
            return Ok(false);
        }
        if (0xDC00..=0xDFFF).contains(&unit) {
            return Err(());
        }
        let ch = char::from_u32(u32::from(unit)).ok_or(())?;
        let mut enc = [0_u8; 4];
        sink.push_bytes(ch.encode_utf8(&mut enc).as_bytes());
        self.state = EscState::Normal;
        Ok(false)
    }
}

fn plain_run_len(bytes: &[u8]) -> usize {
    let mut n = 0_usize;
    for &b in bytes {
        if b < 0x20 || b == b'"' || b == b'\\' {
            break;
        }
        n = n.saturating_add(1);
    }
    n
}

struct SmallSink {
    buf: Vec<u8>,
    max: usize,
    overflow: bool,
}

impl SmallSink {
    const fn new(max: usize) -> Self {
        Self {
            buf: Vec::new(),
            max,
            overflow: false,
        }
    }

    fn push_bytes(&mut self, bytes: &[u8]) {
        if self.overflow {
            return;
        }
        if self.buf.len().saturating_add(bytes.len()) <= self.max {
            self.buf.extend_from_slice(bytes);
        } else {
            self.buf.clear();
            self.overflow = true;
        }
    }

    fn into_string(self) -> Option<String> {
        if self.overflow {
            return Some(String::new());
        }
        String::from_utf8(self.buf).ok()
    }

    fn into_strict_string(self) -> Option<String> {
        if self.overflow {
            return None;
        }
        String::from_utf8(self.buf).ok()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReqMode {
    Matching,
    Building,
    Overflow,
}

struct ReqSink {
    expected: Option<RequestId>,
    mode: ReqMode,
    exp_chunk: usize,
    exp_off: usize,
    matched_bytes: usize,
    builder: Option<ReqBuilder>,
    max_capture: usize,
}

impl ReqSink {
    const fn new(expected: Option<RequestId>, retained_bytes: usize) -> Self {
        let mode = if expected.is_some() {
            ReqMode::Matching
        } else {
            ReqMode::Building
        };
        Self {
            expected,
            mode,
            exp_chunk: 0,
            exp_off: 0,
            matched_bytes: 0,
            builder: None,
            max_capture: MAX_CAPTURE_BUDGET.saturating_sub(retained_bytes),
        }
    }

    fn push_bytes(&mut self, bytes: &[u8]) {
        if bytes.is_empty() || self.mode == ReqMode::Overflow {
            return;
        }
        if self.mode == ReqMode::Matching {
            let matched = self.match_expected(bytes);
            if matched == bytes.len() {
                return;
            }
            self.diverge(bytes.get(matched..).unwrap_or_default());
            return;
        }
        self.push_to_builder(bytes);
    }

    const fn advance_exp_cursor(&mut self, count: usize, chunk_len: usize) {
        self.exp_off = self.exp_off.saturating_add(count);
        self.matched_bytes = self.matched_bytes.saturating_add(count);
        if self.exp_off >= chunk_len {
            self.exp_chunk = self.exp_chunk.saturating_add(1);
            self.exp_off = 0;
        }
    }

    fn match_expected(&mut self, bytes: &[u8]) -> usize {
        let Some(exp) = self.expected.clone() else {
            return 0;
        };
        let chunks = exp.chunks();
        let mut pos = 0_usize;
        while pos < bytes.len() {
            let Some((chunk, _)) = chunks.get(self.exp_chunk) else {
                break;
            };
            let rem_exp = chunk.as_bytes().get(self.exp_off..).unwrap_or_default();
            if rem_exp.is_empty() {
                self.exp_chunk = self.exp_chunk.saturating_add(1);
                self.exp_off = 0;
                continue;
            }
            let rem_in = bytes.get(pos..).unwrap_or_default();
            let cmp = rem_exp.len().min(rem_in.len());
            if rem_exp.get(..cmp) == rem_in.get(..cmp) {
                pos = pos.saturating_add(cmp);
                self.advance_exp_cursor(cmp, chunk.len());
                continue;
            }
            let common = common_prefix_len(rem_exp, rem_in);
            pos = pos.saturating_add(common);
            self.advance_exp_cursor(common, chunk.len());
            break;
        }
        pos
    }

    fn copy_matched_prefix(&self, b: &mut ReqBuilder) -> bool {
        let Some(exp) = &self.expected else {
            return true;
        };
        let mut left = self.matched_bytes;
        for (chunk, _) in exp.chunks() {
            let take = left.min(chunk.len());
            if take == 0 {
                break;
            }
            let part = chunk.as_bytes().get(..take).unwrap_or_default();
            if b.push_bytes(part).is_none() {
                return false;
            }
            left = left.saturating_sub(take);
        }
        true
    }

    fn diverge(&mut self, tail: &[u8]) {
        self.mode = ReqMode::Building;
        let total = self.matched_bytes.saturating_add(tail.len());
        if total > self.max_capture {
            self.mode = ReqMode::Overflow;
            self.builder = None;
            return;
        }
        let mut b = ReqBuilder::default();
        if !self.copy_matched_prefix(&mut b) || b.push_bytes(tail).is_none() {
            self.mode = ReqMode::Overflow;
            return;
        }
        self.builder = Some(b);
    }

    fn push_to_builder(&mut self, bytes: &[u8]) {
        let b = self.builder.get_or_insert_with(ReqBuilder::default);
        if b.pending_byte_len().saturating_add(bytes.len()) > self.max_capture
            || b.push_bytes(bytes).is_none()
        {
            self.builder = None;
            self.mode = ReqMode::Overflow;
        }
    }

    fn finish(mut self) -> RequestId {
        if self.mode == ReqMode::Matching
            && let Some(exp) = self.expected.take()
        {
            if self.matched_bytes == exp.byte_len() {
                return exp;
            }
            self.expected = Some(exp);
            self.diverge(&[]);
        }
        if self.mode == ReqMode::Overflow {
            return RequestId::empty();
        }
        self.builder
            .and_then(ReqBuilder::finish)
            .unwrap_or_default()
    }
}

fn common_prefix_len(a: &[u8], b: &[u8]) -> usize {
    a.iter().zip(b.iter()).take_while(|(x, y)| x == y).count()
}

enum StrSink {
    Small(SmallSink),
    Req(ReqSink),
    Skip,
}

impl StrSink {
    fn push_bytes(&mut self, bytes: &[u8]) {
        match self {
            Self::Small(s) => s.push_bytes(bytes),
            Self::Req(r) => r.push_bytes(bytes),
            Self::Skip => {}
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TopField {
    Kind,
    Code,
    RequestId,
    Cursor,
    Other,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CursorField {
    Epoch,
    Offset,
    Other,
}

enum CursorStep {
    BeforeObj,
    KeyOrEnd,
    InKey(StrDec, StrSink),
    AfterKey,
    BeforeVal,
    InEpoch(StrDec, StrSink),
    InOffset { started: bool, val: u64 },
    SkipVal(SkipState),
    CommaOrEnd,
}

struct CursorParser {
    step: CursorStep,
    field: CursorField,
    epoch: Option<String>,
    offset: Option<u64>,
}

type CursorFeedOut = Result<(usize, Option<Value>), ()>;

impl CursorParser {
    const fn new() -> Self {
        Self {
            step: CursorStep::BeforeObj,
            field: CursorField::Other,
            epoch: None,
            offset: None,
        }
    }

    fn feed(&mut self, mut input: &[u8]) -> CursorFeedOut {
        let start = input.len();
        while !input.is_empty() {
            if let Some(val) = self.advance(&mut input)? {
                return Ok((start.saturating_sub(input.len()), Some(val)));
            }
        }
        Ok((start, None))
    }

    fn advance(&mut self, input: &mut &[u8]) -> Result<Option<Value>, ()> {
        match self.step {
            CursorStep::BeforeObj => self.step_before_obj(input),
            CursorStep::KeyOrEnd => self.step_key_or_end(input),
            CursorStep::InKey(..) => self.step_in_key(input),
            CursorStep::AfterKey => self.step_after_key(input),
            CursorStep::BeforeVal => self.step_before_val(input),
            CursorStep::InEpoch(..) => self.step_in_epoch(input),
            CursorStep::InOffset { .. } => self.step_in_offset(input),
            CursorStep::SkipVal(_) => self.step_skip_val(input),
            CursorStep::CommaOrEnd => self.step_comma_or_end(input),
        }
    }

    fn finish_obj(&mut self) -> Result<Option<Value>, ()> {
        let epoch = self.epoch.take().ok_or(())?;
        let offset = self.offset.take().ok_or(())?;
        Ok(Some(json!({ "epoch": epoch, "offset": offset })))
    }

    fn step_before_obj(&mut self, input: &mut &[u8]) -> Result<Option<Value>, ()> {
        if expect_ws_byte(input, b'{')? {
            self.step = CursorStep::KeyOrEnd;
        }
        Ok(None)
    }

    fn step_key_or_end(&mut self, input: &mut &[u8]) -> Result<Option<Value>, ()> {
        skip_ws_slice(input);
        let Some((&b, rest)) = input.split_first() else {
            return Ok(None);
        };
        *input = rest;
        match b {
            b'}' => self.finish_obj(),
            b'"' => {
                self.step = CursorStep::InKey(StrDec::new(), StrSink::Small(SmallSink::new(64)));
                Ok(None)
            }
            _ => Err(()),
        }
    }

    fn step_in_key(&mut self, input: &mut &[u8]) -> Result<Option<Value>, ()> {
        let CursorStep::InKey(dec, sink) = &mut self.step else {
            return Err(());
        };
        let (used, done) = dec.feed_bytes(input, sink)?;
        *input = input.get(used..).unwrap_or_default();
        if !done {
            return Ok(None);
        }
        let prev = mem::replace(&mut self.step, CursorStep::AfterKey);
        if let CursorStep::InKey(_, StrSink::Small(s)) = prev {
            let key = s.into_string().ok_or(())?;
            self.field = match key.as_str() {
                "epoch" => CursorField::Epoch,
                "offset" => CursorField::Offset,
                _ => CursorField::Other,
            };
        }
        Ok(None)
    }

    fn step_after_key(&mut self, input: &mut &[u8]) -> Result<Option<Value>, ()> {
        if expect_ws_byte(input, b':')? {
            self.step = CursorStep::BeforeVal;
        }
        Ok(None)
    }

    fn step_before_val(&mut self, input: &mut &[u8]) -> Result<Option<Value>, ()> {
        skip_ws_slice(input);
        let Some(&b) = input.first() else {
            return Ok(None);
        };
        match (self.field, b) {
            (CursorField::Epoch, b'"') => {
                *input = input.get(1..).unwrap_or_default();
                self.step = CursorStep::InEpoch(
                    StrDec::new(),
                    StrSink::Small(SmallSink::new(EPOCH_VALUE_MAX)),
                );
            }
            (CursorField::Offset, b'0'..=b'9') => {
                self.step = CursorStep::InOffset {
                    started: false,
                    val: 0,
                };
            }
            (CursorField::Other, _) => {
                self.step = CursorStep::SkipVal(SkipState::new());
            }
            _ => return Err(()),
        }
        Ok(None)
    }

    fn step_in_epoch(&mut self, input: &mut &[u8]) -> Result<Option<Value>, ()> {
        let CursorStep::InEpoch(dec, sink) = &mut self.step else {
            return Err(());
        };
        let (used, done) = dec.feed_bytes(input, sink)?;
        *input = input.get(used..).unwrap_or_default();
        if !done {
            return Ok(None);
        }
        let prev = mem::replace(&mut self.step, CursorStep::CommaOrEnd);
        if let CursorStep::InEpoch(_, StrSink::Small(s)) = prev {
            self.epoch = Some(s.into_strict_string().ok_or(())?);
        }
        Ok(None)
    }

    fn step_in_offset(&mut self, input: &mut &[u8]) -> Result<Option<Value>, ()> {
        let CursorStep::InOffset { started, val } = &mut self.step else {
            return Err(());
        };
        while let Some(&b) = input.first() {
            if b.is_ascii_digit() {
                let d = u64::from(b.saturating_sub(b'0'));
                *val = val
                    .checked_mul(10)
                    .and_then(|v| v.checked_add(d))
                    .ok_or(())?;
                *started = true;
                *input = input.get(1..).unwrap_or_default();
            } else if *started && matches!(b, b' ' | b'\t' | b'\r' | b'\n' | b',' | b'}') {
                let out = *val;
                self.offset = Some(out);
                self.step = CursorStep::CommaOrEnd;
                return Ok(None);
            } else {
                return Err(());
            }
        }
        Ok(None)
    }

    fn step_skip_val(&mut self, input: &mut &[u8]) -> Result<Option<Value>, ()> {
        let CursorStep::SkipVal(skip) = &mut self.step else {
            return Err(());
        };
        let (used, done) = skip.feed(input)?;
        *input = input.get(used..).unwrap_or_default();
        if done {
            self.step = CursorStep::CommaOrEnd;
        }
        Ok(None)
    }

    fn step_comma_or_end(&mut self, input: &mut &[u8]) -> Result<Option<Value>, ()> {
        skip_ws_slice(input);
        let Some((&b, rest)) = input.split_first() else {
            return Ok(None);
        };
        *input = rest;
        match b {
            b',' => {
                self.step = CursorStep::KeyOrEnd;
                Ok(None)
            }
            b'}' => self.finish_obj(),
            _ => Err(()),
        }
    }
}

struct SkipState {
    started: bool,
    depth: usize,
    str_dec: Option<StrDec>,
}

impl SkipState {
    const fn new() -> Self {
        Self {
            started: false,
            depth: 0,
            str_dec: None,
        }
    }

    fn feed(&mut self, mut input: &[u8]) -> Result<(usize, bool), ()> {
        let start = input.len();
        while !input.is_empty() {
            match self.step(&mut input)? {
                SkipStep::Continue => {}
                SkipStep::NeedMore => break,
                SkipStep::Done => return Ok((start.saturating_sub(input.len()), true)),
            }
        }
        Ok((start.saturating_sub(input.len()), false))
    }

    fn step(&mut self, input: &mut &[u8]) -> Result<SkipStep, ()> {
        if self.str_dec.is_some() {
            return self.step_str(input);
        }
        if !self.started {
            return Ok(self.step_start(input));
        }
        if self.depth == 0 {
            return Ok(Self::step_primitive(input));
        }
        Ok(self.step_nested(input))
    }

    fn step_str(&mut self, input: &mut &[u8]) -> Result<SkipStep, ()> {
        let Some(dec) = &mut self.str_dec else {
            return Ok(SkipStep::Continue);
        };
        let mut sink = StrSink::Skip;
        let (used, done) = dec.feed_bytes(input, &mut sink)?;
        *input = input.get(used..).unwrap_or_default();
        if !done {
            return Ok(SkipStep::Continue);
        }
        self.str_dec = None;
        Ok(if self.depth == 0 {
            SkipStep::Done
        } else {
            SkipStep::Continue
        })
    }

    fn step_start(&mut self, input: &mut &[u8]) -> SkipStep {
        skip_ws_slice(input);
        let Some((&b, rest)) = input.split_first() else {
            return SkipStep::NeedMore;
        };
        *input = rest;
        self.started = true;
        match b {
            b'"' => self.str_dec = Some(StrDec::new()),
            b'{' | b'[' => self.depth = 1,
            _ => {}
        }
        SkipStep::Continue
    }

    const fn step_primitive(input: &mut &[u8]) -> SkipStep {
        let Some((&b, rest)) = input.split_first() else {
            return SkipStep::NeedMore;
        };
        if matches!(b, b',' | b'}' | b']' | b' ' | b'\t' | b'\r' | b'\n') {
            return SkipStep::Done;
        }
        *input = rest;
        SkipStep::Continue
    }

    const fn step_nested(&mut self, input: &mut &[u8]) -> SkipStep {
        let Some((&b, rest)) = input.split_first() else {
            return SkipStep::NeedMore;
        };
        *input = rest;
        match b {
            b'"' => self.str_dec = Some(StrDec::new()),
            b'{' | b'[' => self.depth = self.depth.saturating_add(1),
            b'}' | b']' => {
                self.depth = self.depth.saturating_sub(1);
                if self.depth == 0 {
                    return SkipStep::Done;
                }
            }
            _ => {}
        }
        SkipStep::Continue
    }
}

enum SkipStep {
    Continue,
    NeedMore,
    Done,
}

enum TopStep {
    BeforeObj,
    KeyOrEnd,
    InKey(StrDec, StrSink),
    AfterKey,
    BeforeVal,
    InStrVal(StrDec, StrSink),
    InCursor(CursorParser),
    SkipVal(SkipState),
    CommaOrEnd,
    Done,
}

pub(super) struct StreamClientParser {
    step: TopStep,
    field: TopField,
    expected_req: Option<RequestId>,
    retained_bytes: usize,
    kind: Option<String>,
    request_id: RequestId,
    cursor: Option<Value>,
    code: Option<String>,
    failed: bool,
}

impl StreamClientParser {
    pub(super) fn new(expected_req: Option<RequestId>, retained_bytes: usize) -> Self {
        Self {
            step: TopStep::BeforeObj,
            field: TopField::Other,
            expected_req,
            retained_bytes,
            kind: None,
            request_id: RequestId::empty(),
            cursor: None,
            code: None,
            failed: false,
        }
    }

    pub(super) fn feed(&mut self, mut input: &[u8]) -> bool {
        if self.failed {
            return false;
        }
        while !input.is_empty() {
            if self.advance(&mut input).is_err() {
                self.failed = true;
                return false;
            }
        }
        true
    }

    pub(super) fn finish(self) -> Option<ParsedClientFrame> {
        if self.failed {
            return None;
        }
        if matches!(self.step, TopStep::Done) {
            return Some(ParsedClientFrame {
                kind: self.kind,
                request_id: self.request_id,
                cursor: self.cursor,
                code: self.code,
            });
        }
        None
    }

    fn advance(&mut self, input: &mut &[u8]) -> Result<(), ()> {
        match self.step {
            TopStep::BeforeObj => self.step_before_obj(input),
            TopStep::KeyOrEnd => self.step_key_or_end(input),
            TopStep::InKey(..) => self.step_in_key(input),
            TopStep::AfterKey => self.step_after_key(input),
            TopStep::BeforeVal => {
                self.step_before_val(input);
                Ok(())
            }
            TopStep::InStrVal(..) => self.step_in_str_val(input),
            TopStep::InCursor(_) => self.step_in_cursor(input),
            TopStep::SkipVal(_) => self.step_skip_val(input),
            TopStep::CommaOrEnd => self.step_comma_or_end(input),
            TopStep::Done => {
                skip_ws_slice(input);
                if input.is_empty() { Ok(()) } else { Err(()) }
            }
        }
    }

    fn step_before_obj(&mut self, input: &mut &[u8]) -> Result<(), ()> {
        if expect_ws_byte(input, b'{')? {
            self.step = TopStep::KeyOrEnd;
        }
        Ok(())
    }

    fn step_key_or_end(&mut self, input: &mut &[u8]) -> Result<(), ()> {
        skip_ws_slice(input);
        let Some((&b, rest)) = input.split_first() else {
            return Ok(());
        };
        *input = rest;
        match b {
            b'}' => self.step = TopStep::Done,
            b'"' => {
                self.step = TopStep::InKey(
                    StrDec::new(),
                    StrSink::Small(SmallSink::new(SMALL_FIELD_MAX)),
                );
            }
            _ => return Err(()),
        }
        Ok(())
    }

    fn step_in_key(&mut self, input: &mut &[u8]) -> Result<(), ()> {
        let TopStep::InKey(dec, sink) = &mut self.step else {
            return Err(());
        };
        let (used, done) = dec.feed_bytes(input, sink)?;
        *input = input.get(used..).unwrap_or_default();
        if !done {
            return Ok(());
        }
        let prev = mem::replace(&mut self.step, TopStep::AfterKey);
        if let TopStep::InKey(_, StrSink::Small(s)) = prev {
            let key = s.into_string().ok_or(())?;
            self.field = match key.as_str() {
                "kind" => TopField::Kind,
                "code" => TopField::Code,
                "requestId" => TopField::RequestId,
                "cursor" => TopField::Cursor,
                _ => TopField::Other,
            };
        }
        Ok(())
    }

    fn step_after_key(&mut self, input: &mut &[u8]) -> Result<(), ()> {
        if expect_ws_byte(input, b':')? {
            self.step = TopStep::BeforeVal;
        }
        Ok(())
    }

    fn step_before_val(&mut self, input: &mut &[u8]) {
        skip_ws_slice(input);
        let Some(&b) = input.first() else {
            return;
        };
        match (self.field, b) {
            (TopField::Kind | TopField::Code, b'"') => {
                *input = input.get(1..).unwrap_or_default();
                self.step = TopStep::InStrVal(
                    StrDec::new(),
                    StrSink::Small(SmallSink::new(SMALL_FIELD_MAX)),
                );
            }
            (TopField::RequestId, b'"') => {
                *input = input.get(1..).unwrap_or_default();
                let exp = self.expected_req.clone();
                self.step = TopStep::InStrVal(
                    StrDec::new(),
                    StrSink::Req(ReqSink::new(exp, self.retained_bytes)),
                );
            }
            (TopField::Cursor, b'{') => {
                self.step = TopStep::InCursor(CursorParser::new());
            }
            _ => {
                self.step = TopStep::SkipVal(SkipState::new());
            }
        }
    }

    fn step_in_str_val(&mut self, input: &mut &[u8]) -> Result<(), ()> {
        let TopStep::InStrVal(dec, sink) = &mut self.step else {
            return Err(());
        };
        let (used, done) = dec.feed_bytes(input, sink)?;
        *input = input.get(used..).unwrap_or_default();
        if !done {
            return Ok(());
        }
        let prev = mem::replace(&mut self.step, TopStep::CommaOrEnd);
        match (self.field, prev) {
            (TopField::Kind, TopStep::InStrVal(_, StrSink::Small(s))) => {
                self.kind = Some(s.into_string().ok_or(())?);
            }
            (TopField::Code, TopStep::InStrVal(_, StrSink::Small(s))) => {
                self.code = Some(s.into_string().ok_or(())?);
            }
            (TopField::RequestId, TopStep::InStrVal(_, StrSink::Req(r))) => {
                self.request_id = r.finish();
            }
            _ => {}
        }
        Ok(())
    }

    fn step_in_cursor(&mut self, input: &mut &[u8]) -> Result<(), ()> {
        let TopStep::InCursor(cp) = &mut self.step else {
            return Err(());
        };
        let (used, done) = cp.feed(input)?;
        *input = input.get(used..).unwrap_or_default();
        if let Some(val) = done {
            self.cursor = Some(val);
            self.step = TopStep::CommaOrEnd;
        }
        Ok(())
    }

    fn step_skip_val(&mut self, input: &mut &[u8]) -> Result<(), ()> {
        let TopStep::SkipVal(skip) = &mut self.step else {
            return Err(());
        };
        let (used, done) = skip.feed(input)?;
        *input = input.get(used..).unwrap_or_default();
        if done {
            self.step = TopStep::CommaOrEnd;
        }
        Ok(())
    }

    fn step_comma_or_end(&mut self, input: &mut &[u8]) -> Result<(), ()> {
        skip_ws_slice(input);
        let Some((&b, rest)) = input.split_first() else {
            return Ok(());
        };
        *input = rest;
        match b {
            b',' => self.step = TopStep::KeyOrEnd,
            b'}' => self.step = TopStep::Done,
            _ => return Err(()),
        }
        Ok(())
    }
}

fn expect_ws_byte(input: &mut &[u8], want: u8) -> Result<bool, ()> {
    skip_ws_slice(input);
    let Some((&b, rest)) = input.split_first() else {
        return Ok(false);
    };
    if b != want {
        return Err(());
    }
    *input = rest;
    Ok(true)
}

fn skip_ws_slice(input: &mut &[u8]) {
    let mut n = 0_usize;
    for &b in *input {
        if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
            n = n.saturating_add(1);
        } else {
            break;
        }
    }
    if n > 0 {
        *input = input.get(n..).unwrap_or_default();
    }
}
