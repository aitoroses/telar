use super::conversation_auth::{
    AUTH_FORMAT, Credentials, Hello, Offer, PREFACE_BYTES, Proof, Purpose, SOCKET, Transcript,
    nonce_hex,
};
use super::home::files_for_dir;
use core::time::Duration;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;
use telar_powers::files::UnixPeer;
use telar_powers::process::Monotonic;

#[derive(Debug, Clone, Copy)]
pub struct FocusTarget<'a> {
    pub instance: &'a str,
    pub surface: &'a str,
    pub seat: &'a str,
}

#[derive(Debug, Clone)]
pub struct FocusEnv<'a> {
    pub state_dir: &'a Path,
    pub credentials: Option<&'a Path>,
    pub seat_context: Option<&'a str>,
    pub time: Arc<dyn Monotonic>,
    pub wait: Duration,
}

pub fn request_focus(env: &FocusEnv<'_>, target: &FocusTarget<'_>) -> Result<(), String> {
    if env.seat_context.is_some() {
        return Err(
            "SEAT_VIEW_REFUSED: a seat never requests operator focus; unset TELAR_SEAT".into(),
        );
    }
    let dir = env
        .credentials
        .ok_or_else(|| unauthorized("TELAR_CONVERSATION_CREDENTIALS is not set"))?;
    let key = Credentials::open(dir)
        .and_then(|c| {
            c.key(target.instance, Purpose::Operator, "")
                .map_err(|e| e.message().to_owned())
        })
        .map_err(|e| unauthorized(&e))?;
    let nonce = nonce_hex()?;
    let hello = preface(&json!(Hello {
        auth: AUTH_FORMAT.into(),
        purpose: Purpose::Operator,
        surface: target.surface.into(),
        seat: target.seat.into(),
        nonce: nonce.clone(),
    }))?;
    let files = files_for_dir(env.state_dir).map_err(|e| offline(&e))?;
    let wait = (Arc::clone(&env.time), env.wait);
    let mut io = UnixPeer::connect(&files, SOCKET, wait).map_err(|e| offline(&e))?;
    let reply = exchange(&mut io, Some(&hello))?;
    let offer: Offer = serde_json::from_str(&reply)
        .ok()
        .ok_or_else(|| refusal(&reply))?;
    let b = &offer.binding;
    if (b.instance.as_str(), b.surface.as_str(), b.seat.as_str())
        != (target.instance, target.surface, target.seat)
    {
        return Err(unauthorized("the host answered for another binding"));
    }
    let t = Transcript {
        purpose: Purpose::Operator,
        binding: b,
        epoch: &offer.epoch,
        nonce: &nonce,
        challenge: &offer.challenge,
    };
    let proof = key.prove("peer", &t);
    let Some(proof) = proof.filter(|_| key.verify("host", &t, &offer.proof)) else {
        return Err(unauthorized("the host did not prove the operator key"));
    };
    await_focus(&mut io, &Proof { proof })
}

fn await_focus(io: &mut UnixPeer, proof: &Proof) -> Result<(), String> {
    let accepted = exchange(io, Some(&preface(&json!(proof))?))?;
    if serde_json::from_str::<Value>(&accepted).ok() != Some(json!({ "accepted": true })) {
        return Err(refusal(&accepted));
    }
    let result = exchange(io, None)?;
    let parsed = serde_json::from_str::<Value>(&result).ok();
    match parsed.as_ref().and_then(|v| v.get("result")) {
        Some(Value::String(code)) if code == "FOCUSED" => Ok(()),
        Some(Value::String(code)) => Err(format!("CONVERSATION_{code}: focus did not complete")),
        _ => Err(refusal(&result)),
    }
}

fn preface(value: &Value) -> Result<String, String> {
    let line = value.to_string();
    if line.len() > PREFACE_BYTES {
        let len = line.len();
        return Err(format!(
            "CONVERSATION_INVALID_PREFACE: the line holds {len} bytes, over {PREFACE_BYTES}"
        ));
    }
    Ok(line)
}

fn exchange(io: &mut UnixPeer, line: Option<&str>) -> Result<String, String> {
    if let Some(line) = line {
        io.send_line(line).map_err(|e| offline(&e))?;
    }
    io.recv_line(PREFACE_BYTES).map_err(|e| offline(&e))
}

fn unauthorized(why: &str) -> String {
    format!("CONVERSATION_UNAUTHORIZED: {why}")
}

fn offline(why: &impl ToString) -> String {
    format!("CONVERSATION_HOST_OFFLINE: {}", why.to_string())
}

fn refusal(line: &str) -> String {
    let parsed = serde_json::from_str::<Value>(line).ok();
    match parsed.as_ref().and_then(|v| v.get("refused")) {
        Some(Value::String(code)) => {
            format!("CONVERSATION_{code}: the host refused the connection")
        }
        _ => String::from("CONVERSATION_PROTOCOL: the host answered outside the handshake"),
    }
}
