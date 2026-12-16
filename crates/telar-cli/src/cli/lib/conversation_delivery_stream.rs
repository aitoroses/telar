use super::{
    Binding, ConversationEndpoint, FileStamp, HistoryMetrics, LIVE_QUEUE_LOW_WATER, OUT_BYTES,
    PAGE_BYTES, Peer, ReadyUpsert, RequestId, Stage, StreamOwner, UPSERT_TURN_ITEMS,
    UpsertEncodeStep, UpsertEncoder, UpsertQueueOutcome, WireDirection, WireValidateJob,
    WitnessStatus, step_ready_upsert_wire,
};
struct StreamDrainCap {
    items_rem: usize,
    bytes_rem: usize,
}

fn client_has_buffered(peer: &Peer) -> bool {
    peer.stage.client().is_some_and(|c| {
        c.ready_upsert.is_some() || c.upsert_encoder.is_some() || !c.pending_upserts.is_empty()
    })
}

fn take_upsert_encoder(peer: &mut Peer, binding: &Binding) -> Option<UpsertEncoder> {
    let Stage::Client(c) = &mut peer.stage else {
        return None;
    };
    if let Some(enc) = c.upsert_encoder.take() {
        return Some(enc);
    }
    let (cur, item) = c.pending_upserts.pop_front()?;
    Some(UpsertEncoder::new_item(binding, cur, item, PAGE_BYTES))
}

fn queue_ready_upsert(
    ep: &mut ConversationEndpoint,
    peer: &mut Peer,
    request: &RequestId,
    ready: ReadyUpsert,
    cap: &mut StreamDrainCap,
) -> UpsertQueueOutcome {
    let (res, len) = step_ready_upsert_wire(
        ep,
        peer,
        request,
        ready,
        (cap.items_rem, cap.bytes_rem, OUT_BYTES, UPSERT_TURN_ITEMS),
    );
    if matches!(res, UpsertQueueOutcome::Queued) {
        cap.items_rem = cap.items_rem.saturating_sub(1);
        cap.bytes_rem = cap.bytes_rem.saturating_sub(len);
    }
    res
}

fn drain_ready(
    ep: &mut ConversationEndpoint,
    peer: &mut Peer,
    request: &RequestId,
    cap: &mut StreamDrainCap,
) -> Result<usize, usize> {
    let mut count = 0_usize;

    if cap.items_rem > 0
        && cap.bytes_rem > 0
        && !peer.dead
        && let Stage::Client(c) = &mut peer.stage
        && let Some(job) = c.ready_upsert.take()
    {
        match queue_ready_upsert(ep, peer, request, job, cap) {
            UpsertQueueOutcome::Queued => count = count.saturating_add(1),
            UpsertQueueOutcome::Deferred => return Err(count),
            UpsertQueueOutcome::Failed => return Err(count.max(1)),
        }
    }
    Ok(count)
}
fn hold_encoder(peer: &mut Peer, enc: UpsertEncoder) {
    if let Stage::Client(c) = &mut peer.stage {
        c.upsert_encoder = Some(enc);
    }
}
fn revalidate_encoder(
    ep: &mut ConversationEndpoint,
    peer: &mut Peer,
    (binding, owner): (&Binding, StreamOwner),
    mut enc: UpsertEncoder,
    next_stamp: FileStamp,
) -> WitnessStatus {
    let status = ep
        .source
        .revalidate_before_send(binding, owner, None, &mut peer.budget);
    match status {
        WitnessStatus::Invalid => return status,
        WitnessStatus::Valid => enc.update_stamp(next_stamp),
        WitnessStatus::Pending => {}
    }
    hold_encoder(peer, enc);
    status
}
const fn can_encode(peer: &Peer, cap: &StreamDrainCap) -> bool {
    cap.items_rem > 0 && cap.bytes_rem > 0 && peer.budget.encode_rem() > 0 && !peer.dead
}
fn drain_pending_upserts(
    ep: &mut ConversationEndpoint,
    peer: &mut Peer,
    (binding, owner, request): (&Binding, StreamOwner, &RequestId),
    cap: &mut StreamDrainCap,
) -> usize {
    let draining = peer.out_len() >= LIVE_QUEUE_LOW_WATER;
    if draining
        && !matches!(&peer.stage,Stage::Client(c) if matches!(c.ready_upsert, Some(ReadyUpsert::Validated(_))))
    {
        return 0;
    }
    let mut count = match drain_ready(ep, peer, request, cap) {
        Ok(n) => n,
        Err(n) => return n,
    };
    let mut scratch_metrics = HistoryMetrics::default();
    while !draining && can_encode(peer, cap) {
        let Some(mut enc) = take_upsert_encoder(peer, binding) else {
            break;
        };
        match enc.step(&mut peer.budget, &mut scratch_metrics) {
            UpsertEncodeStep::Pending => {
                hold_encoder(peer, enc);
                break;
            }
            UpsertEncodeStep::StampChanged(stamp) => {
                match revalidate_encoder(ep, peer, (binding, owner), enc, stamp) {
                    WitnessStatus::Valid => {}
                    WitnessStatus::Pending => break,
                    WitnessStatus::Invalid => {
                        ep.gap(peer, request);
                        return count.max(1);
                    }
                }
            }
            UpsertEncodeStep::Overflow => {
                ep.gap(peer, request);
                return count.max(1);
            }
            UpsertEncodeStep::Ready(line) => {
                let id = ep.decoder.next_id();
                let dir = WireDirection::HostToClient;
                let job = WireValidateJob::from_frame(id, line, binding.clone(), dir);
                match queue_ready_upsert(ep, peer, request, ReadyUpsert::Validating(job), cap) {
                    UpsertQueueOutcome::Queued => count = count.saturating_add(1),
                    UpsertQueueOutcome::Deferred => break,
                    UpsertQueueOutcome::Failed => return count.max(1),
                }
            }
        }
    }
    count
}

pub(in super::super) fn stream_peer(
    ep: &mut ConversationEndpoint,
    peer: &mut Peer,
    binding: &Binding,
    owner: StreamOwner,
    request: &RequestId,
) -> usize {
    if peer.out_len() >= OUT_BYTES / 2 {
        return 0;
    }
    let mut cap = StreamDrainCap {
        items_rem: UPSERT_TURN_ITEMS,
        bytes_rem: PAGE_BYTES,
    };
    let target = (binding, owner, request);
    let mut work = drain_pending_upserts(ep, peer, target, &mut cap);
    if peer.dead || matches!(peer.stage, Stage::Closing) {
        return work.max(1);
    }
    let sent = peer.out.front().map_or(0, |f| f.sent);
    let full = peer.out_len().saturating_add(sent) >= LIVE_QUEUE_LOW_WATER;
    if cap.items_rem == 0 || cap.bytes_rem == 0 || client_has_buffered(peer) || full {
        return work.max(usize::from(
            client_has_buffered(peer) && peer.out_len() < LIVE_QUEUE_LOW_WATER,
        ));
    }
    let Some(upserts) = ep.source.changes(binding, owner, &mut peer.budget) else {
        ep.gap(peer, request);
        return 1;
    };
    if !ep.peer_authorized(peer) {
        peer.clear_out();
        peer.dead = true;
        ep.release_peer(peer);
        return 1;
    }
    if let Stage::Client(c) = &mut peer.stage {
        c.pending_upserts.extend(upserts);
    }
    work = work.saturating_add(drain_pending_upserts(ep, peer, target, &mut cap));
    let still_buffered = client_has_buffered(peer);
    work.max(usize::from(
        (still_buffered && peer.out_len() < LIVE_QUEUE_LOW_WATER)
            || ep.source.has_pending_work(binding, owner),
    ))
}
