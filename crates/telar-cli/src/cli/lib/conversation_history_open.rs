use super::{
    HistoryMetrics, IncompleteWitness, InstallationWorld, OpenState, RangeReduceStep,
    RangeReducerPass, ReducedRangeChunk, SourceErr, SourceView, StampCheck, Stream,
    StreamFileCursor, TurnBudget, digest_hex,
};
#[cfg(test)]
use super::{black_box, live_ledger, observe};
pub(super) fn reconcile_open_stamp(
    s: &mut Stream,
    o: &mut OpenState,
    budget: &mut TurnBudget,
    metrics: &mut HistoryMetrics,
) -> StampCheck {
    let prev = s.validated_stamp;
    let st = o.reconcile_stamp(
        &s.at,
        (s.file_id, &s.prefix_digest),
        &mut s.validated_stamp,
        (budget, metrics),
    );
    if s.validated_stamp != prev {
        s.source_cache.reset_for_stamp(s.validated_stamp);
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
            return o.handle_stamp_change(s.file_id, &mut s.validated_stamp, stamp);
        }
        Err(SourceErr::Budget) => {
            o.pending_reduce = Some(pass);
            return Some(true);
        }
        Err(SourceErr::Invalid) => return None,
    };
    #[cfg(test)]
    if changes.len() == 500 && live_ledger::unannounced_pull_clone_enabled() {
        let dup = vec![0_u8; 1_450_000];
        black_box(&dup);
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
        RangeReduceStep::StampChanged(stamp) => {
            o.handle_stamp_change(s.file_id, &mut s.validated_stamp, stamp)
        }
        RangeReduceStep::Incomplete { end, stamp } => {
            s.incomplete = Some(IncompleteWitness { end, stamp });
            Some(false)
        }
        RangeReduceStep::CapacityExceeded | RangeReduceStep::Failed => None,
    }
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
    let cursor = if let Some(def) = o.deferred.take()
        && def.matches(s.validated_stamp, o.read_offset)
    {
        StreamFileCursor::from_deferred(s.file_id, def)
    } else {
        StreamFileCursor::new(
            s.file_id,
            s.validated_stamp,
            (o.read_offset, o.high_water),
            &s.prefix_hasher,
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
