//! Plays OpenDeck: a local WebSocket server starts the real plugin binary with the
//! usual CLI flags and checks what it sends back. A fake billing server (plain HTTP on
//! localhost) stands in for Mistral and the key comes from MISTRAL_API_KEY with the
//! keyring switched off, so the test never touches the real account.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_tungstenite::{WebSocketStream, accept_async, tungstenite::Message};

type Ws = WebSocketStream<tokio::net::TcpStream>;

const PREFIX: &str = "io.github.mspiechowicz.mistral";

/// What the fake server answers for /billing/subscription and /billing/budget:
/// (status, body), and the Authorization headers it saw.
struct Fake {
	subscription: (u16, String),
	budget: (u16, String),
	auth: Vec<String>,
}

fn plan(name: &str, payg: bool) -> (u16, String) {
	(200, json!({ "plan_name": name, "vibe_payg_enabled": payg }).to_string())
}

fn budget(percent: f64) -> (u16, String) {
	(200, json!({ "vibe_budget": { "usage_percentage": percent, "initial_budget": 20.0, "reset_at": "2099-01-01T00:00:00Z", "payg_enabled": null } }).to_string())
}

async fn serve(listener: TcpListener, fake: Arc<Mutex<Fake>>) {
	loop {
		let Ok((mut sock, _)) = listener.accept().await else { return };
		let fake = fake.clone();
		tokio::spawn(async move {
			let mut buf = vec![0u8; 8192];
			let mut got = 0;
			while !buf[..got].windows(4).any(|w| w == b"\r\n\r\n") {
				match sock.read(&mut buf[got..]).await {
					Ok(0) | Err(_) => return,
					Ok(n) => got += n,
				}
			}
			let req = String::from_utf8_lossy(&buf[..got]).to_string();
			let (status, body) = {
				let mut f = fake.lock().unwrap();
				if let Some(a) = req.lines().find_map(|l| l.strip_prefix("authorization: ").or(l.strip_prefix("Authorization: "))) {
					f.auth.push(a.trim().to_string());
				}
				let path = req.split_whitespace().nth(1).unwrap_or("");
				if path.ends_with("/billing/subscription") {
					f.subscription.clone()
				} else if path.ends_with("/billing/budget") {
					f.budget.clone()
				} else {
					(404, "{}".into())
				}
			};
			let resp = format!("HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
			let _ = sock.write_all(resp.as_bytes()).await;
		});
	}
}

async fn recv(ws: &mut Ws) -> Value {
	loop {
		let msg = tokio::time::timeout(Duration::from_secs(5), ws.next()).await.expect("plugin went quiet").unwrap().unwrap();
		if let Message::Text(t) = msg {
			return serde_json::from_str(&t).unwrap();
		}
	}
}

async fn expect(ws: &mut Ws, event: &str, ctx: &str) -> Value {
	loop {
		let m = recv(ws).await;
		if m["event"] == event && m["context"] == ctx {
			return m;
		}
	}
}

async fn send(ws: &mut Ws, v: Value) {
	ws.send(Message::Text(v.to_string().into())).await.unwrap();
}

fn ev(event: &str, kind: &str, ctx: &str, settings: Value) -> Value {
	json!({ "event": event, "action": format!("{PREFIX}.{kind}"), "context": ctx, "device": "dev",
		"payload": { "settings": settings, "controller": "Keypad", "state": 0, "isInMultiAction": false } })
}

fn svg(img: &Value) -> String {
	let b64 = img["payload"]["image"].as_str().unwrap().strip_prefix("data:image/svg+xml;base64,").unwrap();
	let val = |c: u8| match c {
		b'A'..=b'Z' => c - b'A',
		b'a'..=b'z' => c - b'a' + 26,
		b'0'..=b'9' => c - b'0' + 52,
		b'+' => 62,
		_ => 63,
	} as u32;
	let mut out = Vec::new();
	for chunk in b64.as_bytes().chunks(4) {
		let pad = chunk.iter().filter(|&&c| c == b'=').count();
		let n = chunk.iter().filter(|&&c| c != b'=').fold(0u32, |n, &c| n << 6 | val(c)) << (6 * pad);
		out.extend_from_slice(&[(n >> 16) as u8, (n >> 8) as u8, n as u8][..3 - pad]);
	}
	String::from_utf8(out).unwrap()
}

async fn expect_image(ws: &mut Ws, ctx: &str, texts: &[&str]) {
	for _ in 0..60 {
		let s = svg(&expect(ws, "setImage", ctx).await);
		if texts.iter().all(|t| s.contains(t)) {
			return;
		}
	}
	panic!("{ctx} never showed {texts:?}");
}

#[tokio::test]
async fn talks_openaction() {
	let fake = Arc::new(Mutex::new(Fake { subscription: plan("Pro", false), budget: budget(31.4), auth: vec![] }));
	let api = TcpListener::bind("127.0.0.1:0").await.unwrap();
	let api_base = format!("http://{}/v1", api.local_addr().unwrap());
	tokio::spawn(serve(api, fake.clone()));

	let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
	let port = listener.local_addr().unwrap().port().to_string();
	let info = json!({ "application": { "platform": "linux", "version": "test" }, "plugin": { "uuid": "x", "version": "0" }, "devices": [] });
	let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_vibe-usage"))
		.args(["-port", &port, "-pluginUUID", PREFIX, "-registerEvent", "registerPlugin", "-info"])
		.arg(info.to_string())
		.env("MISTRAL_API_KEY", "test-key")
		.env("VIBE_USAGE_NO_KEYRING", "1")
		.env("VIBE_USAGE_API_BASE", &api_base)
		.env("VIBE_USAGE_MIN_GAP_SECS", "0")
		.kill_on_drop(true)
		.spawn()
		.unwrap();
	let (stream, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept()).await.unwrap().unwrap();
	let mut ws = accept_async(stream).await.unwrap();
	assert_eq!(recv(&mut ws).await["event"], "registerPlugin");

	// The key appears with the budget; the requests carried the key.
	send(&mut ws, ev("willAppear", "budget", "b", json!({}))).await;
	assert_eq!(expect(&mut ws, "setTitle", "b").await["payload"]["title"], "");
	expect_image(&mut ws, "b", &[">31%<", ">VIBE BUDGET<"]).await;
	assert!(fake.lock().unwrap().auth.iter().all(|a| a == "Bearer test-key"));
	send(&mut ws, ev("willAppear", "budget", "l", json!({ "show": "left" }))).await;
	expect_image(&mut ws, "l", &[">69%<", ">BUDGET LEFT<"]).await;

	// Past the budget with pay-as-you-go on: no alarm, it says so.
	{
		let mut f = fake.lock().unwrap();
		f.subscription = plan("Pro", true);
		f.budget = budget(104.0);
	}
	send(&mut ws, ev("keyDown", "budget", "b", Value::Null)).await;
	expect_image(&mut ws, "b", &[">pay as you go<"]).await;

	// A plan without the budget (the license gone): the key names the plan.
	{
		let mut f = fake.lock().unwrap();
		f.subscription = plan("FREE", false);
		f.budget = (403, "{}".into());
	}
	send(&mut ws, ev("keyDown", "budget", "b", Value::Null)).await;
	expect_image(&mut ws, "b", &[">FREE<", ">no Vibe plan<"]).await;

	// The key is refused: a red flash, and the panel says why.
	fake.lock().unwrap().subscription = (401, "{}".into());
	send(&mut ws, ev("keyDown", "budget", "b", Value::Null)).await;
	expect_image(&mut ws, "b", &["#ff5252"]).await;
	send(&mut ws, json!({ "event": "sendToPlugin", "action": format!("{PREFIX}.budget"), "context": "b", "payload": { "type": "status" } })).await;
	let status = expect(&mut ws, "sendToPropertyInspector", "b").await["payload"].clone();
	assert_eq!(status["problem"], "Key refused");
	assert_eq!(status["plan"], "FREE");

	// Used / left on every key.
	send(&mut ws, json!({ "event": "sendToPlugin", "action": format!("{PREFIX}.budget"), "context": "b", "payload": { "type": "showAll", "show": "left" } })).await;
	let mut saved = std::collections::BTreeSet::new();
	while saved.len() < 2 {
		let m = recv(&mut ws).await;
		if m["event"] == "setSettings" {
			assert_eq!(m["payload"]["show"], "left");
			saved.insert(m["context"].as_str().unwrap().to_string());
		}
	}

	drop(ws);
	let status = tokio::time::timeout(Duration::from_secs(3), child.wait()).await.expect("plugin did not exit").unwrap();
	assert!(status.success());
}
