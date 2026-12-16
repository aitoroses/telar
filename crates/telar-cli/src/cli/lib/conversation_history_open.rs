use super::super::conversation_history_index::CHUNK_BYTES;
#[cfg(test)]
use super::super::conversation_history_index::MAX_RECORD_BYTES;
#[cfg(test)]
use super::super::conversation_range_delta::ChangeRef;
#[cfg(test)]
use super::super::conversation_source_view::decode_token_bounded;
use super::{
    Digest, FileStamp, HistoryMetrics, IncompleteWitness, InstallationWorld, OpenState,
    RangeReduceStep, RangeReducerPass, ReducedRangeChunk, Sha256, SourceErr, SourceView,
    StampCheck, Stream, StreamFileCursor, TurnBudget, VerifyPass, digest_hex,
};
#[cfg(test)]
use super::{live_ledger, observe};

#[cfg(test)]
pub(super) fn materialize_duplicate_items(s: &mut Stream, changes: &[ChangeRef]) -> usize {
    let mut b = TurnBudget::with_caps(usize::MAX, usize::MAX, usize::MAX);
    let mut m = HistoryMetrics::default();
    let mut view = SourceView::file(
        &s.at,
        s.validated_stamp,
        &mut s.source_cache,
        &mut b,
        &mut m,
    );
    let mut copies = Vec::with_capacity(changes.len());
    let mut bytes = 0_usize;
    for ch in changes {
        if let Ok(text) = decode_token_bounded(&mut view, ch.raw_start, MAX_RECORD_BYTES) {
            bytes = bytes.saturating_add(text.len());
            copies.push(text);
        }
    }
    s.dup_text_copy = copies;
    live_ledger::record_dup_copy_bytes(bytes);
    bytes
}

#[cfg(test)]
pub(super) fn observe_tail(s: &mut Stream, changes: &[ChangeRef]) {
    if changes.len() == 500 && live_ledger::unannounced_pull_clone_enabled() {
        live_ledger::measure_loop_alloc(|| {
            let _ = materialize_duplicate_items(s, changes);
            let second = s.dup_text_copy.clone();
            super::black_box(&second);
        });
    }
    live_ledger::set_stream_pending_revisions(&s.pending);
    live_ledger::mark_commit_peak();
    s.batch_commits = s.batch_commits.saturating_add(1);
    if observe::tracking_rust_peaks() {
        observe::record_rust_queue_peak(s.pending_retained_bytes());
        observe::record_rust_stream_peak(s.retained_bytes());
    }
}

fn reset_dirty_open(s: &mut Stream, o: &mut OpenState) {
    s.index.clear_metadata();
    s.source_cache.clear();
    o.read_offset = 0;
    o.deferred = None;
    o.page_builder = None;
    s.committed_end = 0;
    s.prefix_hasher = Sha256::new();
    s.prefix_digest = digest_hex(&s.prefix_hasher);
    s.incomplete = None;
}

fn open_stamp_changed(s: &mut Stream, o: &mut OpenState, stamp: FileStamp) -> Option<bool> {
    let res = o.handle_stamp_change(s.file_id, &mut s.validated_stamp, stamp);
    s.source_cache.reset_for_stamp(stamp);
    if res.is_some() && s.index.dirty && o.verify.is_none() {
        reset_dirty_open(s, o);
    }
    res
}

pub(super) fn reconcile_open_stamp(
    s: &mut Stream,
    o: &mut OpenState,
    budget: &mut TurnBudget,
    metrics: &mut HistoryMetrics,
) -> StampCheck {
    let prev = s.validated_stamp;
    let woke = s.index.dirty && o.pending_reduce.is_some() && s.take_dirty();
    let st = if woke && o.verify.is_none() && s.at.stamp().is_some_and(|c| c == s.validated_stamp) {
        o.deferred = None;
        o.pending_reduce = None;
        s.source_cache.clear();
        if o.read_offset > 0 {
            o.verify = Some(VerifyPass::new(s.validated_stamp, o.read_offset));
            o.step_verify(
                &s.at,
                (s.file_id, &s.prefix_digest),
                &mut s.validated_stamp,
                (budget, metrics),
            )
        } else {
            StampCheck::Clean
        }
    } else {
        o.reconcile_stamp(
            &s.at,
            (s.file_id, &s.prefix_digest),
            &mut s.validated_stamp,
            (budget, metrics),
        )
    };
    if s.validated_stamp != prev {
        s.source_cache.reset_for_stamp(s.validated_stamp);
    }
    if !matches!(st, StampCheck::Failed)
        && s.index.dirty
        && o.pending_reduce.is_none()
        && o.verify.is_none()
    {
        reset_dirty_open(s, o);
    }
    st
}

fn commit_open_reduced(
    s: &mut Stream,
    o: &mut OpenState,
    red: ReducedRangeChunk,
    mut pass: RangeReducerPass,
    (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
) -> Option<bool> {
    let mut view = SourceView::file(
        &s.at,
        s.validated_stamp,
        &mut s.source_cache,
        budget,
        metrics,
    );
    let (meta, changes) = match red.resume_index(&mut s.index, &mut view, Some(&mut pass)) {
        Ok(pair) => pair,
        Err(SourceErr::StampChanged(stamp)) => {
            return open_stamp_changed(s, o, stamp);
        }
        Err(SourceErr::Budget) => {
            o.pending_reduce = Some(pass);
            return Some(true);
        }
        Err(SourceErr::Invalid) => return None,
    };
    #[cfg(test)]
    if changes.len() == 500 && live_ledger::unannounced_pull_clone_enabled() {
        let _ = materialize_duplicate_items(s, &changes);
    }
    #[cfg(not(test))]
    drop(changes);
    s.prefix_hasher = meta.new_hasher;
    o.read_offset = meta.new_end;
    o.deferred = meta.deferred;
    s.committed_end = meta.new_end;
    s.prefix_digest = digest_hex(&s.prefix_hasher);
    s.incomplete = meta.trailing_incomplete.map(|end| IncompleteWitness {
        end,
        stamp: meta.stamp,
    });
    #[cfg(test)]
    {
        s.batch_commits = s.batch_commits.saturating_add(1);
        if observe::tracking_rust_peaks() {
            observe::record_rust_stream_peak(s.retained_bytes());
        }
    }
    Some(meta.has_more_before_limit || o.deferred.is_some())
}

fn step_open_reduce(
    s: &mut Stream,
    world: &mut InstallationWorld,
    o: &mut OpenState,
    mut pass: RangeReducerPass,
    (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
) -> Option<bool> {
    let route = (
        &s.route.profile,
        s.route.session.as_str(),
        s.route.cwd.as_str(),
    );
    match pass.step(
        world,
        route,
        (&s.at, &mut s.source_cache, &s.index),
        (budget, metrics),
    ) {
        RangeReduceStep::Pending => {
            o.pending_reduce = Some(pass);
            Some(true)
        }
        RangeReduceStep::Done(red) => commit_open_reduced(s, o, *red, pass, (budget, metrics)),
        RangeReduceStep::StampChanged(stamp) => open_stamp_changed(s, o, stamp),
        RangeReduceStep::Incomplete { end, stamp } => {
            s.incomplete = Some(IncompleteWitness { end, stamp });
            Some(false)
        }
        RangeReduceStep::CapacityExceeded | RangeReduceStep::Failed => None,
    }
}

fn open_chunk_cap(retained_req_bytes: usize) -> usize {
    if retained_req_bytes <= 131_072 {
        return CHUNK_BYTES;
    }
    768_000_usize
        .saturating_sub(retained_req_bytes)
        .checked_div(4)
        .unwrap_or(0)
        .clamp(32_768, CHUNK_BYTES)
}

pub(super) fn advance_open_chunk(
    s: &mut Stream,
    world: &mut InstallationWorld,
    o: &mut OpenState,
    budget: &mut TurnBudget,
    metrics: &mut HistoryMetrics,
) -> Option<bool> {
    if let Some(pass) = o.pending_reduce.take() {
        return step_open_reduce(s, world, o, pass, (budget, metrics));
    }
    let chunk_cap = open_chunk_cap(o.request.byte_len());
    let cursor = if let Some(def) = o.deferred.take()
        && def.matches(s.validated_stamp, o.read_offset)
    {
        StreamFileCursor::from_deferred(s.file_id, def)
    } else {
        StreamFileCursor::new_with_cap(
            s.file_id,
            s.validated_stamp,
            (o.read_offset, o.high_water),
            &s.prefix_hasher,
            chunk_cap,
        )
    };
    let owner_id = s.owner.map_or(0, |id| id.0);
    let pass = RangeReducerPass::new(
        cursor,
        &s.index,
        (owner_id, s.seat.clone()),
        s.stages.clone(),
    );
    step_open_reduce(s, world, o, pass, (budget, metrics))
}
