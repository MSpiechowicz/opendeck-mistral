//! Per-key state: what the key shows and how. A press reads the numbers again.

use serde_json::{Map, Value, json};

use crate::render::{self, Anim, Model, PRESS_MS, js_round};
use crate::usage::{Budget, Problem, Snapshot, short_duration};

/// Numbers older than this are shown as offline.
const STALE_SECS: i64 = 20 * 60;

pub fn with_defaults(settings: &Value) -> Map<String, Value> {
	let Value::Object(mut m) = json!({ "show": "used" }) else { unreachable!() };
	if let Some(s) = settings.as_object() {
		m.extend(s.iter().map(|(k, v)| (k.clone(), v.clone())));
	}
	m
}

pub fn problem_text(p: &Problem) -> &'static str {
	match p {
		Problem::NoKey => "No API key",
		Problem::Rejected => "Key refused",
		Problem::Offline(_) => "Offline",
	}
}

pub struct Key {
	pub settings: Map<String, Value>,
	pub press_at: f64, // ms; 0 = no press animation running
	pub failed: bool,
	last_svg: String,
	level: Option<f64>, // the ring as shown (eased towards the real value)
}

impl Key {
	pub fn new(settings: &Value) -> Self {
		Self { settings: with_defaults(settings), press_at: 0.0, failed: false, last_svg: String::new(), level: None }
	}

	pub fn set_settings(&mut self, settings: &Value) {
		self.settings = with_defaults(settings);
	}

	fn shows_left(&self) -> bool {
		self.settings.get("show").and_then(Value::as_str) == Some("left")
	}

	fn budget(snap: &Snapshot) -> Option<&Budget> {
		snap.reading.as_ref()?.budget.as_ref()
	}

	/// (used %, reset time) as of `now`: a budget past its reset time has started over.
	fn used(snap: &Snapshot, now: i64) -> Option<(f64, Option<i64>)> {
		let b = Self::budget(snap)?;
		match b.resets_at {
			Some(t) if t <= now => Some((0.0, None)),
			t => Some((b.percent, t)),
		}
	}

	fn real_level(&self, snap: &Snapshot, now: i64) -> f64 {
		let used = Self::used(snap, now).map_or(0.0, |(u, _)| u);
		(if self.shows_left() { 100.0 - used } else { used } / 100.0).clamp(0.0, 1.0)
	}

	pub fn model(&self, snap: &Snapshot, now: i64) -> Model {
		let mut m = Model { left: self.shows_left(), ..Default::default() };
		let msg = |big: &str, small: &str| Some((big.to_string(), small.to_string()));
		if !snap.done {
			m.message = msg("…", "Reading…");
			return m;
		}
		let Some(reading) = &snap.reading else {
			m.message = msg("—", snap.problem.as_ref().map_or("No data", problem_text));
			return m;
		};
		let Some((used, resets_at)) = Self::used(snap, now) else {
			// no Vibe Code budget on this account: say which plan it is on
			let plan = reading.plan.as_deref().map(str::to_uppercase).filter(|p| p.chars().count() <= 7);
			m.message = msg(plan.as_deref().unwrap_or("—"), "no Vibe plan");
			return m;
		};
		m.used = used;
		m.percent = js_round(if m.left { (100.0 - used).max(0.0) } else { used }) as i64;
		m.level = self.level.unwrap_or_else(|| self.real_level(snap, now));
		m.resets_in = resets_at.map(|t| short_duration(t - now));
		m.payg = Self::budget(snap).is_some_and(|b| b.payg);
		m.stale = snap.problem.is_some() && snap.read_at.is_none_or(|t| now - t > STALE_SECS);
		m
	}
	/// Whether the key still needs frames: a press, or the ring easing in.
	pub fn animating(&self, snap: &Snapshot, now: i64) -> bool {
		self.press_at > 0.0 || self.level.is_some_and(|l| (l - self.real_level(snap, now)).abs() > 0.002)
	}

	pub fn step(&mut self, snap: &Snapshot, now: i64, dt: f64) {
		let t = self.real_level(snap, now);
		let mut l = self.level.map_or(t, |l| l + (t - l) * (dt * 10.0).min(1.0));
		if (l - t).abs() < 0.002 {
			l = t;
		}
		self.level = Some(l);
	}

	fn anim(&mut self, now_ms: f64) -> Anim {
		if self.press_at == 0.0 {
			return Anim::IDLE;
		}
		let k = (now_ms - self.press_at) / PRESS_MS;
		if k >= 1.0 {
			self.press_at = 0.0;
			self.failed = false;
			return Anim::IDLE;
		}
		Anim { k, failed: self.failed }
	}

	/// The key's image as a data URL, if it changed (or `force`).
	pub fn render(&mut self, snap: &Snapshot, force: bool, now_ms: f64) -> Option<String> {
		let m = self.model(snap, (now_ms / 1000.0) as i64);
		let a = self.anim(now_ms);
		let svg = render::render_key(&m, a);
		if !force && svg == self.last_svg {
			return None;
		}
		let url = format!("data:image/svg+xml;base64,{}", base64(svg.as_bytes()));
		self.last_svg = svg;
		Some(url)
	}

	pub fn start_press(&mut self, now_ms: f64) {
		self.press_at = now_ms;
		self.failed = false;
	}

	pub fn fail(&mut self, now_ms: f64) {
		self.failed = true;
		self.press_at = now_ms;
	}

	/// The settings panel's view.
	pub fn status(&self, snap: &Snapshot) -> Value {
		let r = snap.reading.as_ref();
		let b = r.and_then(|r| r.budget.as_ref());
		json!({
			"type": "status", "settings": self.settings, "readAt": snap.read_at,
			"plan": r.and_then(|r| r.plan.clone()),
			"budget": b.map(|b| json!({ "percent": b.percent, "resetsAt": b.resets_at, "payg": b.payg })),
			"problem": snap.problem.as_ref().map(|p| match p { Problem::Offline(e) => format!("Offline: {e}"), p => problem_text(p).to_string() }),
		})
	}
}
pub fn base64(data: &[u8]) -> String {
	const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
	let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
	for c in data.chunks(3) {
		let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
		out.push(T[(n >> 18) as usize & 63] as char);
		out.push(T[(n >> 12) as usize & 63] as char);
		out.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
		out.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
	}
	out
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::usage::Reading;

	const NOW: i64 = 1_000_000;

	fn snap(budget: Option<Budget>) -> Snapshot {
		Snapshot { reading: Some(Reading { plan: Some("Pro".into()), budget }), read_at: Some(NOW), problem: None, done: true }
	}

	fn budget(percent: f64) -> Option<Budget> {
		Some(Budget { percent, resets_at: Some(NOW + 19 * 86400 + 4 * 3600), payg: false })
	}

	#[test]
	fn shows_used_or_left() {
		let m = Key::new(&json!({})).model(&snap(budget(31.4)), NOW);
		assert_eq!((m.percent, m.resets_in.as_deref()), (31, Some("19d 4h")));
		let m = Key::new(&json!({ "show": "left" })).model(&snap(budget(31.4)), NOW);
		assert_eq!(m.percent, 69);
		assert!((m.level - 0.686).abs() < 0.001);
	}

	#[test]
	fn a_budget_past_its_reset_starts_over() {
		let s = snap(budget(80.0));
		let m = Key::new(&json!({})).model(&s, NOW + 20 * 86400);
		assert_eq!((m.percent, m.resets_in), (0, None));
	}

	#[test]
	fn messages() {
		let free = Snapshot { reading: Some(Reading { plan: Some("FREE".into()), budget: None }), ..snap(None) };
		assert_eq!(Key::new(&json!({})).model(&free, NOW).message, Some(("FREE".into(), "no Vibe plan".into())));
		let none = Snapshot { done: true, problem: Some(Problem::NoKey), ..Default::default() };
		assert_eq!(Key::new(&json!({})).model(&none, NOW).message.unwrap().1, "No API key");
		let mut old = snap(budget(10.0));
		old.problem = Some(Problem::Offline("x".into()));
		assert!(!Key::new(&json!({})).model(&old, NOW + 60).stale);
		assert!(Key::new(&json!({})).model(&old, NOW + STALE_SECS + 1).stale);
	}
}
