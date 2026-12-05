#[cfg(test)]
mod tests {
    use core::time::Duration;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::thread;
    use telar_core::world::{AllowedOrigin, GrantIssuer, HttpMethod, NetworkScheme, PowerKind};
    use telar_powers::network::{HttpRequest, NetworkError, NetworkPower};

    fn spawn_single_response_server(response: impl Into<String>) -> (String, Arc<AtomicUsize>) {
        let response = response.into();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_bg = Arc::clone(&hits);
        thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                hits_bg.fetch_add(1, Ordering::SeqCst);
                let mut buf = [0_u8; 4096];
                drop(stream.read(&mut buf));
                drop(stream.write_all(response.as_bytes()));
                drop(stream.flush());
            }
        });
        (format!("127.0.0.1:{}", addr.port()), hits)
    }

    fn make_power(authority: &str, methods: Vec<HttpMethod>, prefixes: Vec<&str>) -> NetworkPower {
        let origin = AllowedOrigin::new(
            NetworkScheme::Http,
            authority,
            methods,
            prefixes.into_iter().map(String::from).collect(),
        )
        .unwrap();
        let kind = PowerKind::Network {
            allowed_origins: vec![origin],
        };
        let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
        NetworkPower::from_grant(grant).unwrap()
    }

    #[test]
    fn granted_http_request_succeeds_and_decodes_chunked_body() {
        let (authority, hits) = spawn_single_response_server(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n5\r\n{\"ok\"\r\n6\r\n:true}\r\n0\r\n\r\n",
        );
        let power = make_power(&authority, vec![HttpMethod::Get], vec!["/repos/"]);
        let req = HttpRequest::new(
            NetworkScheme::Http,
            &authority,
            HttpMethod::Get,
            "/repos/a/b",
        )
        .with_header("Accept", "application/json")
        .with_timeout(Duration::from_secs(5));
        let resp = power.request(&req).unwrap();
        assert_eq!(resp.status(), 200);
        assert!(resp.is_success());
        assert_eq!(resp.header("content-type"), Some("application/json"));
        assert_eq!(resp.body().unwrap(), r#"{"ok":true}"#);
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn ungranted_method_path_or_authority_refuses_before_connecting() {
        let (authority, hits) =
            spawn_single_response_server("HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok");
        let power = make_power(&authority, vec![HttpMethod::Get], vec!["/repos/org/"]);

        let bad_method = HttpRequest::new(
            NetworkScheme::Http,
            &authority,
            HttpMethod::Delete,
            "/repos/org/r",
        );
        assert!(matches!(
            power.request(&bad_method),
            Err(NetworkError::OriginNotGranted { .. })
        ));

        let bad_path = HttpRequest::new(
            NetworkScheme::Http,
            &authority,
            HttpMethod::Get,
            "/repos/other/r",
        );
        assert!(matches!(
            power.request(&bad_path),
            Err(NetworkError::OriginNotGranted { .. })
        ));

        let bad_authority = HttpRequest::new(
            NetworkScheme::Http,
            "127.0.0.1:1",
            HttpMethod::Get,
            "/repos/org/r",
        );
        assert!(matches!(
            power.request(&bad_authority),
            Err(NetworkError::OriginNotGranted { .. })
        ));

        assert_eq!(hits.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn rejects_crlf_injection_and_ungranted_https_origin() {
        let power = make_power("127.0.0.1:9999", vec![HttpMethod::Get], vec!["/"]);
        let bad_header =
            HttpRequest::new(NetworkScheme::Http, "127.0.0.1:9999", HttpMethod::Get, "/")
                .with_header("X-Test", "a\r\nInjected: yes");
        assert!(matches!(
            power.request(&bad_header),
            Err(NetworkError::InvalidRequest { .. })
        ));

        let https_origin = AllowedOrigin::new(
            NetworkScheme::Https,
            "api.github.com",
            vec![HttpMethod::Get],
            vec!["/repos/org/".into()],
        )
        .unwrap();
        let kind = PowerKind::Network {
            allowed_origins: vec![https_origin],
        };
        let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
        let https_power = NetworkPower::from_grant(grant).unwrap();
        let denied = https_power.request(&HttpRequest::new(
            NetworkScheme::Https,
            "api.github.com",
            HttpMethod::Get,
            "/repos/other/x",
        ));
        assert!(matches!(denied, Err(NetworkError::OriginNotGranted { .. })));
    }

    #[test]
    fn does_not_follow_redirects_with_bearer_and_returns_3xx_location() {
        let (target_authority, target_hits) =
            spawn_single_response_server("HTTP/1.1 200 OK\r\nContent-Length: 6\r\n\r\nsecret");
        let target_url = format!("http://{target_authority}/secret");
        let (first_authority, first_hits) = spawn_single_response_server(format!(
            "HTTP/1.1 302 Found\r\nLocation: {target_url}\r\nContent-Length: 0\r\n\r\n"
        ));
        let power = make_power(&first_authority, vec![HttpMethod::Get], vec!["/"]);
        let req = HttpRequest::new(
            NetworkScheme::Http,
            &first_authority,
            HttpMethod::Get,
            "/bounce",
        )
        .with_header("Authorization", "Bearer fake-redirect-bearer")
        .with_timeout(Duration::from_secs(5));
        let resp = power.request(&req).unwrap();
        assert_eq!(resp.status(), 302);
        assert_eq!(resp.header("location"), Some(target_url.as_str()));
        assert_eq!(first_hits.load(Ordering::SeqCst), 1);
        assert_eq!(target_hits.load(Ordering::SeqCst), 0);
    }
}
