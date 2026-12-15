fn matched_oversized_registration(capacity: usize) {
    let row = format!("{}\n", user_line("s1", "__CWD__", "u0", "hi"));
    let mut fx = open_single_ep("matched-gap", &row);
    let mut ui = ClientSock::connect(fx.ep.socket());
    handshake(
        &mut fx.ep,
        &fx.clock,
        &mut ui,
        ("surface", SEAT1),
        &fx.creds,
    );
    assert_eq!(fx.ep.peers.len(), 1);
    if capacity > 0 {
        for peer in fx.ep.peers.values() {
            peer.io.set_fixture_send_capacity(capacity).unwrap();
        }
    }
    let request = "q".repeat(600_000);
    let wire = format!(
        "{}\n",
        ui.frame("register", &json!({ "requestId": request }))
    );
    let reply = send_and_wait_frame(&mut fx, &mut ui, &wire, "matched-gap", |f| {
        f["kind"] == json!("error") && f["code"] == json!("CAPABILITY_UNAVAILABLE")
    });
    assert_eq!(reply["requestId"], json!(request));
}

#[test]
fn matched_ordinary_response() {
    matched_oversized_registration(0);
}

#[test]
fn matched_wide_response() {
    matched_oversized_registration(65_536);
}

#[test]
fn matched_constrained_response() {
    matched_oversized_registration(if cfg!(target_os = "macos") {
        4096
    } else {
        2048
    });
}
