use super::*;

#[test]
fn only_private_peers_on_selected_subnet() {
    let net = Network {
        ip: Ipv4Addr::new(192, 168, 1, 2),
        mask: Ipv4Addr::new(255, 255, 255, 0),
    };
    assert!(net.accepts(Ipv4Addr::new(192, 168, 1, 42)));
    assert!(!net.accepts(Ipv4Addr::new(192, 168, 2, 42)));
    assert!(!net.accepts(Ipv4Addr::LOCALHOST));
    assert!(!net.accepts(Ipv4Addr::new(8, 8, 8, 8)));
}

#[test]
fn keys_cannot_be_reused_on_another_device_or_session() {
    let mut access = Access::new();
    let mut req = Request {
        command: Command::Pair,
        token: access.invite.clone(),
        peer: Ipv4Addr::new(192, 168, 1, 3),
        reply: oneshot::channel().0,
    };
    let key = access.authorize(&req).unwrap().unwrap();
    assert!(access.authorize(&req).is_err());
    req.command = Command::State;
    assert!(access.authorize(&req).is_err());
    req.token = key["key"].as_str().unwrap().to_owned();
    assert_eq!(access.authorize(&req), Ok(None));
    assert!(Access::new().authorize(&req).is_err());
    req.peer = Ipv4Addr::new(192, 168, 1, 4);
    assert!(access.authorize(&req).is_err());
}

#[tokio::test]
async fn http_pair_command_and_revocation() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let net = Network {
        ip: Ipv4Addr::LOCALHOST,
        mask: Ipv4Addr::BROADCAST,
    };
    let (tx, mut rx) = mpsc::channel(8);
    let server = tokio::spawn(serve(listener, net, "remote".into(), tx));
    let mut access = Access::new();
    let invite = access.invite.clone();
    let handler = tokio::spawn(async move {
        while let Some(r) = rx.recv().await {
            let result = access.authorize(&r).map(|pair| {
                pair.unwrap_or_else(|| json!({"ok":matches!(r.command,Command::Pause)}))
            });
            let _ = r.reply.send(result);
        }
    });
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(4))
        .build()
        .unwrap();
    let page = client.get(&origin).send().await.unwrap();
    assert_eq!(page.headers()["cache-control"], "no-store");
    assert_eq!(page.text().await.unwrap(), "remote");
    let post = |token: &str, action: &str, from: &str| {
        client
            .post(format!("{origin}/api"))
            .header("origin", from)
            .bearer_auth(token)
            .json(&json!({"action":action}))
    };
    for (key, action, from) in [
        ("wrong", "pair", origin.as_str()),
        (&invite, "pause", &origin),
        (&invite, "pair", "http://other.invalid"),
    ] {
        assert_eq!(post(key, action, from).send().await.unwrap().status(), 403);
    }
    let pair = post(&invite, "pair", &origin)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    let key = pair["key"].as_str().unwrap();
    assert_eq!(
        post(&invite, "pair", &origin)
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    assert_eq!(
        post(key, "unknown", &origin).send().await.unwrap().status(),
        422
    );
    assert_eq!(
        post(key, "pause", &origin)
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()["ok"],
        true
    );
    handler.abort();
    let _ = handler.await;
    assert_eq!(
        post(key, "pause", &origin).send().await.unwrap().status(),
        503
    );
    server.abort();
}

// Run explicitly with Node and the ws package available. No user tracks or
// real player commands are sent to the public service.
#[tokio::test]
#[ignore = "uses the public relay and a Node WebSocket client"]
async fn live_online_roundtrip() {
    use std::io::Write;
    use std::process::{Command as Process, Stdio};
    let mut access = Access::new();
    let conn = online::connect(&access.invite, "tr")
        .await
        .expect("relay connection");
    let mut node = Process::new("node")
        .arg("remote-worker/smoke.mjs")
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    node.stdin
        .take()
        .unwrap()
        .write_all(conn.url.as_bytes())
        .unwrap();
    let (tx, mut rx) = mpsc::channel(8);
    let server = tokio::spawn(conn.serve(tx));
    let handle = tokio::spawn(async move {
        while let Some(r) = rx.recv().await {
            if matches!(r.command, Command::Previous) && access.authorize(&r).is_ok() {
                // Dropping the receiver simulates End session.
                return;
            }
            let result = access.authorize(&r).map(|pair| {
                pair.unwrap_or_else(|| match r.command {
                    Command::State => json!({"title":"Synthetic"}),
                    Command::Pause => json!({"playing":false}),
                    _ => panic!("unexpected command"),
                })
            });
            let _ = r.reply.send(result);
        }
    });
    for _ in 0..300 {
        if let Some(status) = node.try_wait().unwrap() {
            server.abort();
            handle.abort();
            assert!(status.success());
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let _ = node.kill();
    let _ = node.wait();
    panic!("relay timed out");
}
