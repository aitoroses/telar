use super::{
    Digest, FileStamp, HistoryMetrics, InstallationWorld, MAX_BYTES, RangeReduceStep,
    RangeReducerPass, RebuildState, Sha256, SourceErr, SourceView, Stream, StreamFileCursor,
    StreamPhase, TurnBudget, VerifyOutcome, VerifyPass, digest_hex, mem,
};
pub(in super::super) fn start_rebuild_for_tail(s: &mut Stream) {
    if s.committed_end == 0 {
        s.index_ready = true;
        return;
    }
    s.index.clear_metadata();
    s.source_cache.clear();
    s.phase = StreamPhase::Rebuilding(Box::new(RebuildState {
        scan_offset: 0,
        target_prefix: s.committed_end,
        verify_hasher: Sha256::new(),
        deferred: None,
        pending_reduce: None,
    }));
}

fn rebuild_changed(s: &mut Stream, rb: &mut RebuildState, stamp: FileStamp) -> Option<()> {
    rb.deferred = None;
    rb.pending_reduce = None;
    s.source_cache.clear();
    if s.index.dirty {
        s.index.clear_metadata();
        rb.scan_offset = 0;
        rb.verify_hasher = Sha256::new();
    }
    if stamp.id() != s.file_id || stamp.size() < s.committed_end || stamp.size() > MAX_BYTES {
        return None;
    }
    let _ = s.take_dirty();
    s.prefix_verify = Some(VerifyPass::new(stamp, s.committed_end));
    Some(())
}
fn step_rebuild_reduce(
    s: &mut Stream,
    rb: &mut RebuildState,
    world: &mut InstallationWorld,
    mut pass: RangeReducerPass,
    (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
) -> Option<()> {
    let route_meta = (
        &s.route.profile,
        s.route.session.as_str(),
        s.route.cwd.as_str(),
    );
    match pass.step(
        world,
        route_meta,
        (&s.at, &mut s.source_cache, &s.index),
        (budget, metrics),
    ) {
        RangeReduceStep::Pending => {
            rb.pending_reduce = Some(pass);
            Some(())
        }
        RangeReduceStep::StampChanged(stamp) => rebuild_changed(s, rb, stamp),
        RangeReduceStep::Done(red) => {
            let mut view = SourceView::file(
                &s.at,
                s.validated_stamp,
                &mut s.source_cache,
                budget,
                metrics,
            );
            let (meta, _) = match red.resume_index(&mut s.index, &mut view, Some(&mut pass)) {
                Ok(pair) => pair,
                Err(SourceErr::StampChanged(stamp)) => return rebuild_changed(s, rb, stamp),
                Err(SourceErr::Budget) => {
                    rb.pending_reduce = Some(pass);
                    return Some(());
                }
                Err(SourceErr::Invalid) => return None,
            };
            rb.verify_hasher = meta.new_hasher;
            rb.scan_offset = meta.new_end;
            rb.deferred = meta.deferred;
            Some(())
        }
        RangeReduceStep::Incomplete { .. }
        | RangeReduceStep::CapacityExceeded
        | RangeReduceStep::Failed => None,
    }
}

fn apply_rebuild_chunk(
    s: &mut Stream,
    rb: &mut RebuildState,
    world: &mut InstallationWorld,
    budget: &mut TurnBudget,
    metrics: &mut HistoryMetrics,
) -> Option<()> {
    if let Some(pass) = rb.pending_reduce.take() {
        return step_rebuild_reduce(s, rb, world, pass, (budget, metrics));
    }
    let cursor = if let Some(def) = rb.deferred.take()
        && def.matches(s.validated_stamp, rb.scan_offset)
    {
        StreamFileCursor::from_deferred(s.file_id, def)
    } else {
        StreamFileCursor::new(
            s.file_id,
            s.validated_stamp,
            (rb.scan_offset, rb.target_prefix),
            &rb.verify_hasher,
        )
    };
    let owner_id = s.owner.map_or(0, |id| id.0);
    let pass = RangeReducerPass::new(
        cursor,
        &s.index,
        (owner_id, s.seat.clone()),
        s.stages.clone(),
    );
    step_rebuild_reduce(s, rb, world, pass, (budget, metrics))
}

pub(in super::super) fn step_rebuild_for_tail(
    s: &mut Stream,
    world: &mut InstallationWorld,
    budget: &mut TurnBudget,
    metrics: &mut HistoryMetrics,
) -> Option<()> {
    let StreamPhase::Rebuilding(mut rb) = mem::replace(&mut s.phase, StreamPhase::Live) else {
        return Some(());
    };
    let cur = s.at.stamp()?;
    if cur.id() != s.file_id || cur.size() < s.committed_end || cur.size() > MAX_BYTES {
        return None;
    }
    let woke = s.index.dirty && rb.pending_reduce.is_some() && s.take_dirty();
    if (cur != s.validated_stamp || woke) && s.committed_end > 0 {
        rb.deferred = None;
        rb.pending_reduce = None;
        s.source_cache.clear();
        if s.index.dirty {
            s.index.clear_metadata();
            rb.scan_offset = 0;
            rb.verify_hasher = Sha256::new();
        }
        s.phase = StreamPhase::Rebuilding(rb);
        match s.verify_prefix_cut(cur, budget, metrics) {
            VerifyOutcome::Pending | VerifyOutcome::Verified(_) => return Some(()),
            VerifyOutcome::Failed => return None,
        }
    }
    apply_rebuild_chunk(s, &mut rb, world, budget, metrics)?;
    if rb.deferred.is_some() || rb.scan_offset < rb.target_prefix {
        s.phase = StreamPhase::Rebuilding(rb);
        return Some(());
    }
    if digest_hex(&rb.verify_hasher) != s.prefix_digest {
        return None;
    }
    s.index_ready = true;
    s.phase = StreamPhase::Live;
    Some(())
}
