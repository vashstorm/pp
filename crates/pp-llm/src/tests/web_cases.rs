mod integration {
    use super::super::*;

    fn read_test_client(base_url: &str) -> OpenAiClient {
        let mut client = test_client(base_url);
        client.allow_loopback_read_for_test = true;
        client
    }

    #[test]
    fn read_http_redirects_redaction_and_disallowed_schemes() {
        let server = Arc::new(TestServer::start().unwrap());
        let url = format!("http://{}/first", server.addr());
        let responder = Arc::clone(&server);
        let worker = std::thread::spawn(move || {
            let request = responder
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .unwrap();
            assert!(
                ![
                    "authorization",
                    "openai-organization",
                    "openai-project",
                    "cookie",
                ]
                .iter()
                .any(|name| request.headers().contains_key(*name))
            );
            request
                .respond(
                    Response::builder()
                        .status(302)
                        .header("Location", "/final")
                        .body(Body::empty())
                        .unwrap(),
                )
                .unwrap();
            let request = responder
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .unwrap();
            assert_eq!(request.target(), "/final");
            request
                .respond(
                    Response::builder()
                        .header("Content-Type", "text/plain")
                        .body(Body::from("web body"))
                        .unwrap(),
                )
                .unwrap();
        });
        let mut client = read_test_client("http://127.0.0.1:1/v1");
        let response = client
            .fetch_read_url(&url, &CancellationToken::new())
            .unwrap();
        assert_eq!(response.bytes, b"web body");
        assert!(response.final_url.ends_with("/final"));
        worker.join().unwrap();
        for url in [
            "http://user:secret@127.0.0.1/",
            "ftp://example.com/",
            "bad-url-secret",
        ] {
            let message = client
                .fetch_read_url(url, &CancellationToken::new())
                .err()
                .unwrap()
                .to_string();
            assert!(!message.contains("secret") && !message.contains("private-key"));
        }

        for location in [
            "file:///etc/passwd",
            "http://user:secret-pass@127.0.0.1/next",
        ] {
            let server = Arc::new(TestServer::start().unwrap());
            let url = format!("http://{}/redirect", server.addr());
            let responder = Arc::clone(&server);
            let target = location.to_owned();
            let worker = std::thread::spawn(move || {
                let request = responder
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap()
                    .unwrap();
                request
                    .respond(
                        Response::builder()
                            .status(302)
                            .header("Location", target)
                            .body(Body::empty())
                            .unwrap(),
                    )
                    .unwrap();
                assert!(
                    responder
                        .recv_timeout(Duration::from_millis(100))
                        .unwrap()
                        .is_none()
                );
            });
            let error = read_test_client("http://127.0.0.1:1/v1")
                .fetch_read_url(&url, &CancellationToken::new())
                .err()
                .unwrap();
            assert!(!error.to_string().contains("secret-pass"), "{error:#}");
            worker.join().unwrap();
        }
    }

    #[test]
    fn read_http_limits_gzip_and_cancellation() {
        for oversize in [false, true] {
            let server = Arc::new(TestServer::start().unwrap());
            let url = format!("http://{}/loop", server.addr());
            let responder = Arc::clone(&server);
            let worker = std::thread::spawn(move || {
                for _ in 0..if oversize { 1 } else { 6 } {
                    let request = responder
                        .recv_timeout(Duration::from_secs(5))
                        .unwrap()
                        .unwrap();
                    if oversize {
                        let _ = request.respond(
                            Response::builder()
                                .body(Body::from(vec![b'x'; crate::http::MAX_INPUT_BYTES + 1]))
                                .unwrap(),
                        );
                    } else {
                        request
                            .respond(
                                Response::builder()
                                    .status(302)
                                    .header("Location", "/loop")
                                    .body(Body::empty())
                                    .unwrap(),
                            )
                            .unwrap();
                    }
                }
                assert!(
                    responder
                        .recv_timeout(Duration::from_millis(100))
                        .unwrap()
                        .is_none()
                );
            });
            let error = read_test_client("http://127.0.0.1:1/v1")
                .fetch_read_url(&url, &CancellationToken::new())
                .err()
                .unwrap();
            if oversize {
                assert!(error.to_string().contains("20 MiB"));
            }
            worker.join().unwrap();
        }

        let server = Arc::new(TestServer::start().unwrap());
        let url = format!("http://{}/compressed", server.addr());
        let responder = Arc::clone(&server);
        let worker = std::thread::spawn(move || {
            let request = responder
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .unwrap();
            let mut encoder =
                flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
            let block = [b'x'; 8192];
            for _ in 0..(crate::http::MAX_INPUT_BYTES / block.len() + 1) {
                encoder.write_all(&block).unwrap();
            }
            let compressed = encoder.finish().unwrap();
            assert!(compressed.len() < crate::http::MAX_INPUT_BYTES);
            let _ = request.respond(
                Response::builder()
                    .header("Content-Encoding", "gzip")
                    .body(Body::from(compressed))
                    .unwrap(),
            );
        });
        let error = read_test_client("http://127.0.0.1:1/v1")
            .fetch_read_url(&url, &CancellationToken::new())
            .err()
            .unwrap();
        assert!(error.to_string().contains("20 MiB"), "{error}");
        worker.join().unwrap();

        for mode in ["status", "timeout", "cancel"] {
            let server = Arc::new(TestServer::start().unwrap());
            let url = format!("http://{}/private-query", server.addr());
            let cancel = CancellationToken::new();
            let worker_cancel = cancel.clone();
            let (done, release) = std::sync::mpsc::channel();
            let responder = Arc::clone(&server);
            let worker = std::thread::spawn(move || {
                let request = responder
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap()
                    .unwrap();
                if mode == "status" {
                    request
                        .respond(
                            Response::builder()
                                .status(429)
                                .body(Body::from("secret-body"))
                                .unwrap(),
                        )
                        .unwrap();
                } else if mode == "cancel" {
                    let mut writer = request
                        .start_stream(StatusCode::OK, HeaderMap::new())
                        .unwrap();
                    writer.send(Bytes::from_static(b"x")).unwrap();
                    worker_cancel.cancel();
                    release.recv_timeout(Duration::from_secs(5)).unwrap();
                    writer.finish();
                } else {
                    release.recv_timeout(Duration::from_secs(5)).unwrap();
                    drop(request);
                }
                assert!(
                    responder
                        .recv_timeout(Duration::from_millis(100))
                        .unwrap()
                        .is_none()
                );
            });
            let mut client = read_test_client("http://127.0.0.1:1/v1");
            if mode == "timeout" {
                client.read_http = Some(
                    reqwest::Client::builder()
                        .timeout(Duration::from_millis(100))
                        .build()
                        .unwrap(),
                );
            }
            let started = Instant::now();
            let error = client.fetch_read_url(&url, &cancel).err().unwrap();
            assert!(started.elapsed() < Duration::from_secs(2));
            if mode == "cancel" {
                assert!(error.is::<Cancelled>());
            }
            if mode == "status" {
                assert!(error.to_string().contains("429"));
            }
            assert!(
                !error.to_string().contains("secret-body")
                    && !error.to_string().contains("private-query")
            );
            let _ = done.send(());
            worker.join().unwrap();
        }
    }

    #[test]
    fn read_http_blocks_ssrf_targets_and_redirects() {
        let mut default_client = test_client("http://127.0.0.1:1/v1");
        for blocked_url in [
            "http://127.0.0.1:8080/secret",
            "http://[::1]:8080/secret",
            "http://[::ffff:127.0.0.1]/secret",
            "http://[::ffff:169.254.169.254]/latest/meta-data/",
            "http://169.254.169.254/latest/meta-data/",
            "http://10.0.0.1/internal",
            "http://172.16.0.1/internal",
            "http://192.168.1.1/internal",
            "http://100.64.0.1/cgnat",
            "http://0.0.0.0/",
            "http://localhost:8080/",
            "http://metadata.google.internal/computeMetadata/v1/",
        ] {
            let err = default_client
                .fetch_read_url(blocked_url, &CancellationToken::new())
                .err()
                .unwrap_or_else(|| panic!("expected SSRF block for {blocked_url}"));
            assert!(
                !err.to_string().is_empty(),
                "expected error message for {blocked_url}"
            );
        }

        // Even when the initial host is allowed (here loopback in test), redirects into IMDS / private networks must be blocked.
        for redirect_target in [
            "http://169.254.169.254/latest/meta-data/",
            "http://10.0.0.5/admin",
            "http://[::ffff:169.254.169.254]/latest/meta-data/",
            "http://metadata.google.internal/computeMetadata/v1/",
        ] {
            let server = Arc::new(TestServer::start().unwrap());
            let url = format!("http://{}/start", server.addr());
            let responder = Arc::clone(&server);
            let target = redirect_target.to_owned();
            let worker = std::thread::spawn(move || {
                let request = responder
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap()
                    .unwrap();
                request
                    .respond(
                        Response::builder()
                            .status(302)
                            .header("Location", target)
                            .body(Body::empty())
                            .unwrap(),
                    )
                    .unwrap();
                assert!(
                    responder
                        .recv_timeout(Duration::from_millis(100))
                        .unwrap()
                        .is_none()
                );
            });
            let err = read_test_client("http://127.0.0.1:1/v1")
                .fetch_read_url(&url, &CancellationToken::new())
                .err()
                .unwrap_or_else(|| panic!("expected redirect SSRF block for {redirect_target}"));
            assert!(!err.to_string().is_empty());
            worker.join().unwrap();
        }

        // Exact debug allowlist permits only its configured loopback socket address and rejects other ports or hosts.
        let allowed_addr: std::net::SocketAddr = "127.0.0.1:41234".parse().unwrap();
        assert!(
            crate::read_guard::validate_read_url(
                &reqwest::Url::parse("http://127.0.0.1:41234/page").unwrap(),
                false,
                Some(allowed_addr),
            )
            .is_ok()
        );
        for mismatch in [
            "http://127.0.0.1:41235/page",
            "http://localhost:41234/page",
            "http://169.254.169.254:41234/latest/meta-data/",
        ] {
            assert!(
                crate::read_guard::validate_read_url(
                    &reqwest::Url::parse(mismatch).unwrap(),
                    false,
                    Some(allowed_addr),
                )
                .is_err(),
                "expected debug allowlist to reject {mismatch}"
            );
        }
    }

    #[test]
    fn read_http_ignores_implicit_env_proxy_so_dns_guard_runs() {
        use std::io::Write;
        use std::net::TcpListener;
        use std::sync::atomic::{AtomicBool, Ordering};

        // Bind synchronously before mutating process env so no sibling thread exists yet.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let proxy_url = format!("http://{}", listener.local_addr().unwrap());

        struct EnvGuard {
            saved: Vec<(&'static str, Option<std::ffi::OsString>)>,
        }
        impl Drop for EnvGuard {
            fn drop(&mut self) {
                for (key, value) in &self.saved {
                    // SAFETY: this nextest test runs in an isolated process and restores env after joining its worker thread.
                    unsafe {
                        match value {
                            Some(v) => std::env::set_var(key, v),
                            None => std::env::remove_var(key),
                        }
                    }
                }
            }
        }
        let keys = ["HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"];
        let _env = EnvGuard {
            saved: keys.iter().map(|&k| (k, std::env::var_os(k))).collect(),
        };
        for key in keys {
            // SAFETY: single-threaded at this point in an isolated nextest process.
            unsafe {
                std::env::set_var(key, &proxy_url);
            }
        }

        let stop = Arc::new(AtomicBool::new(false));
        let hit_proxy = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop);
        let worker_hit = Arc::clone(&hit_proxy);
        let worker = std::thread::spawn(move || {
            while !worker_stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        worker_hit.store(true, Ordering::SeqCst);
                        let _ = stream
                            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 7\r\n\r\nproxied");
                        break;
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        let mut client = test_client("http://127.0.0.1:1/v1");
        let err = client
            .fetch_read_url(
                "http://nonexistent.invalid/secret",
                &CancellationToken::new(),
            )
            .err()
            .expect("read_http must ignore HTTP_PROXY and fail local DNS resolution");
        assert!(!err.to_string().is_empty());

        stop.store(true, Ordering::SeqCst);
        worker.join().unwrap();
        assert!(
            !hit_proxy.load(Ordering::SeqCst),
            "read_http must not send requests through implicit HTTP_PROXY"
        );
    }
}
