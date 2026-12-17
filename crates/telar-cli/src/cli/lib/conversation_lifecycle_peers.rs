use super::super::conversation_auth::Binding;
use super::super::conversation_delivery::Peer;
use super::super::conversation_endpoint::ConversationEndpoint;
use super::{Client, Stage};
use std::collections::BTreeSet;

pub(in super::super) fn apply_overflow_seats(
    ep: &mut ConversationEndpoint,
    overflow: &BTreeSet<(String, u64)>,
) {
    if overflow.is_empty() {
        return;
    }
    let ids: Vec<u64> = ep
        .peers
        .iter()
        .filter(|(_, p)| {
            !p.dead
                && p.stage.client().is_some_and(|c| {
                    c.is_registered() && overflow.contains(&(c.binding.seat.clone(), c.stamp.seat))
                })
        })
        .map(|(id, _)| *id)
        .collect();
    for id in ids {
        if let Some(mut peer) = ep.peers.remove(&id) {
            let req = peer
                .stage
                .client()
                .and_then(Client::register_request)
                .cloned()
                .unwrap_or_default();
            ep.retire_client_on_loss(id, &mut peer);
            ep.gap(&mut peer, &req);
            let _ = ep.flush_control(&mut peer);
            ep.peers.insert(id, peer);
        }
    }
}

const CLIENT_RAW_WINDOW: usize = 65_536;

pub(in super::super) fn read_peer(peer: &mut Peer, now: i64) -> usize {
    match peer.stage {
        Stage::Closing => 0,
        Stage::Client(_) => {
            if peer.budget.encode_rem() == 0 {
                return 0;
            }
            let room = CLIENT_RAW_WINDOW.saturating_sub(peer.lines.buffered());
            if room == 0 {
                0
            } else {
                peer.read_up_to(now, room)
            }
        }
        Stage::Hello | Stage::Proving(_) | Stage::Operator(_) => {
            if peer.lines.buffered() <= peer.max_line() {
                peer.read_up_to(now, usize::MAX)
            } else {
                0
            }
        }
    }
}

pub(in super::super) fn detach_dead_same_gen(ep: &mut ConversationEndpoint, binding: &Binding) {
    let ids: Vec<u64> = ep
        .peers
        .iter()
        .filter(|(_, p)| {
            p.dead
                && p.stage
                    .client()
                    .is_some_and(|c| c.binding == *binding && c.is_registered())
        })
        .map(|(id, _)| *id)
        .collect();
    for id in ids {
        if let Some(mut peer) = ep.peers.remove(&id) {
            ep.release_peer(&mut peer);
            ep.peers.insert(id, peer);
        }
    }
}
