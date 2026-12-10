//! Mistral Vibe usage: how much of the monthly Vibe Code budget is used, and when it
//! starts over, as Vibe's own footer shows it.
//!
//! The numbers come from Mistral's billing API (`/v1/billing/subscription` and
//! `/v1/billing/budget`), asked with the API key Vibe uses: `MISTRAL_API_KEY` if set,
//! otherwise the one Vibe keeps in the system keyring (read with `secret-tool`). The key
//! is read again before every request and is sent only to the Mistral API.

use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::Value;

const API_BASE: &str = "https://api.mistral.ai/v1";
/// Vibe's keyring entry: (service, username); "vibe" is the older service name.
const KEYRING: [(&str, &str); 2] = [("ai.mistral.vibe", "MISTRAL_API_KEY"), ("vibe", "MISTRAL_API_KEY")];
/// How often the numbers are read without a key press.
const EVERY: Duration = Duration::from_secs(300);
/// Key presses closer together than this do not ask again (VIBE_USAGE_MIN_GAP_SECS
/// changes it, for the tests).
fn min_gap() -> Duration {
	Duration::from_secs(std::env::var("VIBE_USAGE_MIN_GAP_SECS").ok().and_then(|v| v.parse().ok()).unwrap_or(20))
}
/// After "too many requests", wait this long.
const BACKOFF: Duration = Duration::from_secs(600);

/// The monthly Vibe Code budget.
#[derive(Clone, Debug, PartialEq)]
pub struct Budget {
	/// 0..100 (can pass 100 when pay-as-you-go covers the rest)
	pub percent: f64,
	/// Unix seconds, if the server said
	pub resets_at: Option<i64>,
	/// Pay-as-you-go goes on past the budget
	pub payg: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Problem {
	/// No API key in MISTRAL_API_KEY or Vibe's keyring entry
	NoKey,
	/// The server turned the key down (revoked, or the wrong key)
	Rejected,
	/// No answer, or an answer we could not read
	Offline(String),
}

/// What one read found.
#[derive(Clone, Debug, PartialEq)]
pub struct Reading {
	/// The plan's name ("Pro", "FREE"…), if the server said
	pub plan: Option<String>,
	/// None: the account has no Vibe Code budget (a free plan, or no permission to see it)
	pub budget: Option<Budget>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
	/// The last reading, and when (unix seconds)
	pub reading: Option<Reading>,
	pub read_at: Option<i64>,
	/// Why the last read failed (the old reading stays)
	pub problem: Option<Problem>,
	/// false until the first read finished
	pub done: bool,
}

pub fn now_secs() -> i64 {
	SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

// ---- time ----

/// Days since 1970-01-01 for a civil date (Howard Hinnant's algorithm).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
	let y = if m <= 2 { y - 1 } else { y };
	let era = if y >= 0 { y } else { y - 399 } / 400;
	let yoe = y - era * 400;
	let mp = (m + 9) % 12;
	let doy = (153 * mp + 2) / 5 + d - 1;
	let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
	era * 146097 + doe - 719468
}

/// RFC 3339 time -> unix seconds: `2026-12-10T19:50:00.007941+00:00`, `...Z`.
pub fn parse_time(s: &str) -> Option<i64> {
	let b = s.as_bytes();
	if b.len() < 19 || b[4] != b'-' || b[7] != b'-' || !matches!(b[10], b'T' | b't' | b' ') || b[13] != b':' || b[16] != b':' {
		return None;
	}
	let n = |a: usize, z: usize| s.get(a..z)?.parse::<i64>().ok();
	let (y, mo, d, h, mi, se) = (n(0, 4)?, n(5, 7)?, n(8, 10)?, n(11, 13)?, n(14, 16)?, n(17, 19)?);
	let mut rest = &s[19..];
	if let Some(r) = rest.strip_prefix('.') {
		rest = r.trim_start_matches(|c: char| c.is_ascii_digit());
	}
	let offset = match rest {
		"" | "Z" | "z" => 0,
		r if r.len() == 6 && (r.starts_with('+') || r.starts_with('-')) => {
			let sign = if r.starts_with('-') { -1 } else { 1 };
			sign * (r.get(1..3)?.parse::<i64>().ok()? * 3600 + r.get(4..6)?.parse::<i64>().ok()? * 60)
		}
		_ => return None,
	};
	Some(days_from_civil(y, mo, d) * 86400 + h * 3600 + mi * 60 + se - offset)
}

/// Time left as the keys show it: "38m", "4h 21m", "5d 14h".
pub fn short_duration(secs: i64) -> String {
	let m = (secs.max(0) + 59) / 60; // round up: "0m" only when it is over
	if m >= 1440 {
		format!("{}d {}h", m / 1440, m % 1440 / 60)
	} else if m >= 60 {
		format!("{}h {}m", m / 60, m % 60)
	} else {
		format!("{m}m")
	}
}

// ---- the replies ----

/// `/billing/budget`: `{"vibe_budget": {"usage_percentage", "initial_budget", "reset_at", "payg_enabled"}}`.
/// No budget, or one of 0, reads as None (Vibe does the same).
pub fn parse_budget(body: &Value, subscription_payg: Option<bool>) -> Option<Budget> {
	let b = &body["vibe_budget"];
	if b["initial_budget"].as_f64().is_none_or(|v| v <= 0.0) {
		return None;
	}
	Some(Budget {
		percent: b["usage_percentage"].as_f64()?.max(0.0),
		resets_at: b["reset_at"].as_str().and_then(parse_time),
		payg: b["payg_enabled"].as_bool().or(subscription_payg).unwrap_or(false),
	})
}

// ---- the key ----

fn keyring_key() -> Option<String> {
	if std::env::var("VIBE_USAGE_NO_KEYRING").is_ok_and(|v| v == "1") {
		return None;
	}
	KEYRING.iter().find_map(|(service, user)| {
		let out = Command::new("secret-tool")
			.args(["lookup", "service", service, "username", user])
			.stdin(Stdio::null())
			.stderr(Stdio::null())
			.output()
			.ok()?;
		let key = String::from_utf8(out.stdout).ok()?.trim().to_string();
		(out.status.success() && !key.is_empty()).then_some(key)
	})
}

/// The API key, the way Vibe picks it: the environment first, then the keyring.
fn api_key() -> Option<String> {
	std::env::var("MISTRAL_API_KEY").ok().map(|k| k.trim().to_string()).filter(|k| !k.is_empty()).or_else(keyring_key)
}

// ---- reading ----

fn agent() -> ureq::Agent {
	// ring as the TLS crypto backend for the whole process (a second call is a no-op).
	// rustls marks ring deprecated (no post-quantum key exchange); it is kept because it
	// cross-compiles with plain gcc, unlike aws-lc, and a usage reading needs no more.
	#[allow(deprecated)]
	let _ = rustls::crypto::ring::default_provider().install_default();
	ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(15))).http_status_as_error(false).build().into()
}

enum Outcome {
	Read(Reading),
	Failed(Problem),
	/// 429: keep the old reading and wait longer
	Busy,
}

enum Got {
	Body(Value),
	Status(u16),
	Down(String),
}

fn get(agent: &ureq::Agent, key: &str, path: &str) -> Got {
	let base = std::env::var("VIBE_USAGE_API_BASE").unwrap_or_else(|_| API_BASE.into());
	let resp = agent
		.get(&format!("{}/{path}", base.trim_end_matches('/')))
		.header("Authorization", &format!("Bearer {key}"))
		.header("Accept", "application/json")
		.header("User-Agent", "opendeck-mistral-vibe-usage")
		.call();
	let mut resp = match resp {
		Ok(r) => r,
		Err(e) => return Got::Down(e.to_string()),
	};
	match resp.status().as_u16() {
		200 => match resp.body_mut().read_to_string().ok().and_then(|b| serde_json::from_str(&b).ok()) {
			Some(v) => Got::Body(v),
			None => Got::Down("unreadable reply".into()),
		},
		code => Got::Status(code),
	}
}

fn read(agent: &ureq::Agent, key: &str) -> Outcome {
	// The subscription says whether the key works at all, and the plan's name.
	let sub = match get(agent, key, "billing/subscription") {
		Got::Body(v) => Some(v),
		Got::Status(401) => return Outcome::Failed(Problem::Rejected),
		Got::Status(429) => return Outcome::Busy,
		Got::Status(403 | 404) => None, // no billing for this key or platform: carry on
		Got::Status(code) => return Outcome::Failed(Problem::Offline(format!("HTTP {code}"))),
		Got::Down(e) => return Outcome::Failed(Problem::Offline(e)),
	};
	let plan = sub.as_ref().and_then(|s| s["plan_name"].as_str()).map(|p| p.trim().to_string()).filter(|p| !p.is_empty());
	let payg = sub.as_ref().and_then(|s| s["vibe_payg_enabled"].as_bool());
	let budget = match get(agent, key, "billing/budget") {
		Got::Body(v) => parse_budget(&v, payg),
		Got::Status(401) => return Outcome::Failed(Problem::Rejected),
		Got::Status(429) => return Outcome::Busy,
		// 403: a member without the usage permission, or a plan without the budget
		Got::Status(403 | 404) => None,
		Got::Status(code) => return Outcome::Failed(Problem::Offline(format!("HTTP {code}"))),
		Got::Down(e) => return Outcome::Failed(Problem::Offline(e)),
	};
	Outcome::Read(Reading { plan, budget })
}

pub enum Job {
	/// Read now (a key press); answers when done.
	Refresh(tokio::sync::oneshot::Sender<()>),
}

/// Starts the reader thread. `on_change` runs (on that thread) after every read.
pub fn start(on_change: impl Fn(Snapshot) + Send + 'static) -> mpsc::Sender<Job> {
	let (tx, rx) = mpsc::channel::<Job>();
	std::thread::Builder::new()
		.name("usage".into())
		.spawn(move || {
			let agent = agent();
			let mut snap = Snapshot::default();
			let mut last: Option<Instant> = None;
			let mut wait = Duration::ZERO;
			loop {
				let job = match rx.recv_timeout(wait) {
					Ok(Job::Refresh(done)) => Some(done),
					Err(mpsc::RecvTimeoutError::Timeout) => None,
					Err(mpsc::RecvTimeoutError::Disconnected) => return,
				};
				let pressed = job.is_some();
				if !(pressed && last.is_some_and(|t| t.elapsed() < min_gap())) {
					wait = EVERY;
					last = Some(Instant::now());
					match api_key() {
						None => {
							snap.problem = Some(Problem::NoKey);
							wait = Duration::from_secs(60); // the keyring may be unlocked any moment
						}
						Some(key) => match read(&agent, &key) {
							Outcome::Read(r) => {
								snap.reading = Some(r);
								snap.read_at = Some(now_secs());
								snap.problem = None;
							}
							Outcome::Failed(p) => {
								log::warn!("usage: {p:?}");
								snap.problem = Some(p);
							}
							Outcome::Busy => wait = BACKOFF,
						},
					}
					snap.done = true;
					on_change(snap.clone());
				} else {
					// pressed again too soon: wait out the rest of the gap
					wait = last.map_or(EVERY, |t| EVERY.saturating_sub(t.elapsed()));
				}
				if let Some(done) = job {
					let _ = done.send(());
				}
			}
		})
		.expect("usage thread");
	tx
}

/// Reads once, for `--usage`.
pub fn read_once() -> Result<Reading, Problem> {
	let key = api_key().ok_or(Problem::NoKey)?;
	match read(&agent(), &key) {
		Outcome::Read(r) => Ok(r),
		Outcome::Failed(p) => Err(p),
		Outcome::Busy => Err(Problem::Offline("too many requests".into())),
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use serde_json::json;

	#[test]
	fn times() {
		assert_eq!(parse_time("1970-01-01T00:00:00Z"), Some(0));
		assert_eq!(parse_time("2026-12-10T19:50:00.007941+00:00"), Some(1_796_932_200));
		assert_eq!(parse_time("2026-12-10T21:50:00+02:00"), Some(1_796_932_200));
		assert_eq!(parse_time("yesterday"), None);
		assert_eq!(short_duration(38 * 60), "38m");
		assert_eq!(short_duration(4 * 3600 + 21 * 60), "4h 21m");
		assert_eq!(short_duration(5 * 86400 + 14 * 3600 + 5), "5d 14h");
		assert_eq!(short_duration(-5), "0m");
		assert_eq!(short_duration(1), "1m");
	}

	#[test]
	fn reads_the_budget() {
		let b = parse_budget(
			&json!({ "vibe_budget": { "usage_percentage": 31.4, "initial_budget": 20.0, "reset_at": "2026-12-10T19:50:00Z", "payg_enabled": null } }),
			Some(true),
		);
		assert_eq!(b, Some(Budget { percent: 31.4, resets_at: Some(1_796_932_200), payg: true }));
		// no budget, or a budget of 0: the plan has none
		assert_eq!(parse_budget(&json!({ "vibe_budget": null }), None), None);
		assert_eq!(parse_budget(&json!({ "vibe_budget": { "usage_percentage": 0, "initial_budget": 0 } }), None), None);
		assert_eq!(parse_budget(&json!({ "vibe_budget": { "usage_percentage": -2, "initial_budget": 5 } }), None).unwrap().percent, 0.0);
	}
}
