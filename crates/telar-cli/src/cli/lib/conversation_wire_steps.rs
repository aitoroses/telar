use super::{
    Binding, Clock, ConversationEndpoint, FrameEncodeJob, OwnedFrameTag, Page, PageKind, Peer,
    PendingFocusLead, PendingOffer, RequestId, Stage, ValidateStep, Value, WireFrame,
    WireValidateJob, WitnessMode, apply_offered_page, json, mem, peer_wire_seat,
};

pub(in super::super) fn step_pending_control(
    ep: &mut ConversationEndpoint,
    peer: &mut Peer,
) -> usize {
    let mut work = 0_usize;
    while !peer.dead {
        let Some(mut job) = peer.wire.control.pop_front() else {
            break;
        };
        work = work.saturating_add(1);
        match ep
            .decoder
            .step_encode(peer.wire.owner_id, &mut job, &mut peer.budget)
        {
            ValidateStep::Pending => {
                peer.wire.control.push_front(job);
                break;
            }
            ValidateStep::Ok(frame) => {
                let _ = peer.queue_control_frame(frame);
            }
            ValidateStep::Err => {}
        }
    }
    work
}

pub(in super::super) fn queue_activity_frame(
    ep: &mut ConversationEndpoint,
    peer: &mut Peer,
    binding: &Binding,
    activity: &Value,
    tag: OwnedFrameTag,
) {
    let id = ep.decoder.next_id();
    if let Some(job) = FrameEncodeJob::from_body(id, binding, "activity", activity) {
        peer.wire.activities.push_back((job, tag));
    }
}

pub(in super::super) fn step_pending_activities(
    ep: &mut ConversationEndpoint,
    peer: &mut Peer,
) -> usize {
    let mut work = 0_usize;
    while !peer.dead {
        let Some((mut job, tag)) = peer.wire.activities.pop_front() else {
            break;
        };
        work = work.saturating_add(1);
        match ep
            .decoder
            .step_encode(peer.wire.owner_id, &mut job, &mut peer.budget)
        {
            ValidateStep::Pending => {
                peer.wire.activities.push_front((job, tag));
                break;
            }
            ValidateStep::Ok(line) => {
                let _ = peer.queue_owned(line, tag);
            }
            ValidateStep::Err => {}
        }
    }
    work
}

pub(in super::super) fn queue_offer_frame(
    ep: &mut ConversationEndpoint,
    peer: &mut Peer,
    (op_id, request, kind): (u64, &RequestId, PageKind),
    page: Page,
    deadline: i64,
) -> usize {
    let Some((binding, _owner)) = peer
        .stage
        .client()
        .and_then(|c| Some((c.binding.clone(), c.owner()?)))
    else {
        return 0;
    };
    let id = ep.decoder.next_id();
    peer.wire.drain_before_next = page.encoded_line.is_some() && !page.complete;
    let job = if let Some(pre) = page.encoded_line {
        FrameEncodeJob::from_pre_encoded(id, binding, *pre)
    } else {
        let req_str = request.to_string_owned();
        let body = json!({
            "requestId": req_str,
            "cursor": page.cursor,
            "items": page.items,
            "complete": page.complete
        });
        let Some(job) = FrameEncodeJob::from_body(id, &binding, "snapshot", &body) else {
            ep.gap(peer, request);
            return 1;
        };
        job
    };
    peer.wire.offer = Some(Box::new(PendingOffer {
        #[cfg(test)]
        lease: page.lease,
        job,
        op_id,
        request: request.clone(),
        kind,
        cursor: page.cursor,
        complete: page.complete,
        deadline,
    }));
    step_pending_offer(ep, peer, None)
}

pub(in super::super) fn step_pending_offer(
    ep: &mut ConversationEndpoint,
    peer: &mut Peer,
    clock: Option<&dyn Clock>,
) -> usize {
    let Some(mut offer) = peer.wire.offer.take() else {
        return 0;
    };
    if let Some(clk) = clock
        && offer.deadline > 0
        && clk.now_utc_ms().as_i64() > offer.deadline
    {
        let seat = peer_wire_seat(peer);
        ep.decoder
            .retire_encode_job(peer.wire.owner_id, &seat, &mut offer.job);
        ep.gap(peer, &offer.request);
        return 1;
    }
    #[cfg(test)]
    if let (Some(lease), FrameEncodeJob::Validating(job)) = (&offer.lease, &offer.job) {
        lease.validating(&job.frame);
    }
    match ep
        .decoder
        .step_encode(peer.wire.owner_id, &mut offer.job, &mut peer.budget)
    {
        ValidateStep::Pending => {
            peer.wire.offer = Some(offer);
        }
        ValidateStep::Err => {
            ep.gap(peer, &offer.request);
        }
        ValidateStep::Ok(line) => {
            let finish = || finish_validated_offer(ep, peer, &mut offer, line);
            #[cfg(test)]
            super::super::conversation_live_ledger::live_ledger::measure_loop_alloc(finish);
            #[cfg(not(test))]
            finish();
        }
    }
    1
}

fn finish_validated_offer(
    ep: &mut ConversationEndpoint,
    peer: &mut Peer,
    offer: &mut PendingOffer,
    frame: WireFrame,
) {
    if !ep.peer_authorized(peer) {
        peer.clear_out();
        peer.dead = true;
        ep.release_peer(peer);
        return;
    }
    let focus =
        (offer.kind == PageKind::Focus).then(|| (offer.op_id, offer.request.to_string_owned()));
    let Some(tag) = peer.client_frame_tag(Some(offer.request.clone()), focus, WitnessMode::Check)
    else {
        return;
    };
    let end = if offer.complete {
        let Some(end) = peer.queue_boundary_owned(frame, tag) else {
            return;
        };
        Some(end)
    } else {
        if !peer.queue_owned(frame, tag) {
            return;
        }
        None
    };
    #[cfg(test)]
    if let Some(lease) = offer.lease.take() {
        lease.queued(peer);
    }
    apply_offered_page(
        peer,
        (offer.op_id, &offer.request, offer.kind),
        mem::take(&mut offer.cursor),
        end,
        offer.deadline,
    );
}

pub(in super::super) fn queue_focus_lead_frame(
    ep: &mut ConversationEndpoint,
    peer: &mut Peer,
    (op_id, binding, request): (u64, &Binding, &str),
    tag: OwnedFrameTag,
    first: Page,
) {
    let id = ep.decoder.next_id();
    let body = json!({ "requestId": request });
    let Some(job) = FrameEncodeJob::from_body(id, binding, "focus", &body) else {
        return;
    };
    peer.wire.focus_lead = Some(Box::new(PendingFocusLead {
        job,
        tag,
        op_id,
        request: request.to_owned(),
        first,
    }));
    let _ = step_pending_focus_lead(ep, peer);
}

pub(in super::super) enum ReadyUpsert {
    Validating(WireValidateJob),
    Validated(WireFrame),
}

pub(in super::super) enum UpsertQueueOutcome {
    Queued,
    Deferred,
    Failed,
}

pub(in super::super) fn step_ready_upsert_wire(
    ep: &mut ConversationEndpoint,
    peer: &mut Peer,
    request: &RequestId,
    ready: ReadyUpsert,
    (items_rem, bytes_rem, out_limit, turn_items): (usize, usize, usize, usize),
) -> (UpsertQueueOutcome, usize) {
    let line = match ready {
        ReadyUpsert::Validated(line) => line,
        ReadyUpsert::Validating(mut job) => {
            if peer.out_len().saturating_add(job.line_len()) >= out_limit {
                let seat = peer_wire_seat(peer);
                ep.decoder.retire_job(peer.wire.owner_id, &seat, &mut job);
                ep.gap(peer, request);
                return (UpsertQueueOutcome::Failed, 0);
            }
            match ep
                .decoder
                .step_validate(peer.wire.owner_id, &mut job, &mut peer.budget)
            {
                ValidateStep::Pending => {
                    if let Stage::Client(c) = &mut peer.stage {
                        c.ready_upsert = Some(ReadyUpsert::Validating(job));
                    }
                    return (UpsertQueueOutcome::Deferred, 0);
                }
                ValidateStep::Err => {
                    ep.gap(peer, request);
                    return (UpsertQueueOutcome::Failed, 0);
                }
                ValidateStep::Ok(line) => line,
            }
        }
    };
    let len = line.len();
    if len > bytes_rem && items_rem < turn_items {
        if let Stage::Client(c) = &mut peer.stage {
            c.ready_upsert = Some(ReadyUpsert::Validated(line));
        }
        return (UpsertQueueOutcome::Deferred, 0);
    }
    if peer.out_len().saturating_add(len) >= out_limit {
        ep.gap(peer, request);
        return (UpsertQueueOutcome::Failed, 0);
    }
    let Some(tag) = peer.client_frame_tag(None, None, WitnessMode::Check) else {
        return (UpsertQueueOutcome::Deferred, 0);
    };
    let _ = peer.queue_owned(line, tag);
    #[cfg(test)]
    super::observe::record_live_upsert_queued(len);
    (UpsertQueueOutcome::Queued, len)
}

pub(in super::super) fn queue_initial_activity(ep: &mut ConversationEndpoint, peer: &mut Peer) {
    let Some(tag) = peer.client_frame_tag(None, None, WitnessMode::Skip) else {
        return;
    };
    let (binding, shown) = {
        let Stage::Client(c) = &mut peer.stage else {
            return;
        };
        let shown = ep
            .perms
            .activity
            .get(&c.binding.seat)
            .cloned()
            .unwrap_or_else(|| json!({ "state": "idle" }));
        if c.activity.replace(shown.clone()).as_ref() == Some(&shown) {
            return;
        }
        (c.binding.clone(), shown)
    };
    queue_activity_frame(ep, peer, &binding, &shown, tag);
}

pub(in super::super) fn step_closing_peer(ep: &mut ConversationEndpoint, peer: &mut Peer) -> usize {
    let drop_work = ep
        .decoder
        .step_owner_drops(peer.wire.owner_id, &mut peer.budget);
    let mut work = drop_work.saturating_add(step_pending_control(ep, peer));
    let fl = ep.flush_control(peer);
    work = work.saturating_add(fl.sent);
    let more = !peer.dead
        && (peer.wire.has_pending_control()
            || ep.decoder.has_pending_drops_for(peer.wire.owner_id));
    work.saturating_add(usize::from(more))
}

pub(in super::super) enum PreStepWire {
    Stop(usize),
    Continue(usize),
}

pub(in super::super) fn step_wire_before_action(
    ep: &mut ConversationEndpoint,
    peer: &mut Peer,
    clock: &dyn Clock,
) -> PreStepWire {
    let drop_work = ep
        .decoder
        .step_owner_drops(peer.wire.owner_id, &mut peer.budget);
    if ep.decoder.has_pending_drops_for(peer.wire.owner_id) {
        return PreStepWire::Stop(drop_work);
    }
    let work = drop_work.saturating_add(step_pending_activities(ep, peer));
    if !peer.wire.activities.is_empty() || peer.dead {
        return PreStepWire::Stop(work);
    }
    if peer.wire.focus_lead.is_some() {
        return PreStepWire::Stop(work.saturating_add(step_pending_focus_lead(ep, peer)));
    }
    if peer.wire.offer.is_some() {
        return PreStepWire::Stop(work.saturating_add(step_pending_offer(ep, peer, Some(clock))));
    }
    PreStepWire::Continue(work)
}

pub(in super::super) fn step_pending_focus_lead(
    ep: &mut ConversationEndpoint,
    peer: &mut Peer,
) -> usize {
    let Some(mut lead) = peer.wire.focus_lead.take() else {
        return 0;
    };
    match ep
        .decoder
        .step_encode(peer.wire.owner_id, &mut lead.job, &mut peer.budget)
    {
        ValidateStep::Pending => {
            peer.wire.focus_lead = Some(lead);
            1
        }
        ValidateStep::Err => 1,
        ValidateStep::Ok(line) => {
            if peer.queue_owned(line, lead.tag) {
                let req = RequestId::from_str(&lead.request);
                let _ =
                    queue_offer_frame(ep, peer, (lead.op_id, &req, PageKind::Focus), lead.first, 0);
            }
            1
        }
    }
}
