//! The one gate every outgoing request passes: it applies the owner's rules, counts and keeps
//! a short in-memory list of what was contacted. Nothing here is saved or sent.
//!
//! HTTP and WebSocket clients are built by [`builder`], which `clippy.toml` enforces. Voice
//! sockets and the sign-in webviews call [`check`] themselves.
use std::{
	collections::VecDeque,
	fmt,
	sync::{LazyLock, Mutex, MutexGuard, PoisonError},
	time::SystemTime,
};

#[cfg(feature = "transport")]
mod gate;
#[cfg(feature = "transport")]
pub use gate::{builder, was_blocked};

const MAX_ENTRIES: usize = 200;
const MAX_HOST: usize = 100;
const MAX_PATH: usize = 160;
/// Longer path parts can be webhook, interaction or upload tokens, never a Discord ID.
const MAX_SHOWN_SEGMENT: usize = 40;

pub const BLOCKED: &str = "Blocked by your privacy shield";

/// The request was refused before anything was sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Blocked;
impl fmt::Display for Blocked {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.write_str(BLOCKED)
	}
}
impl std::error::Error for Blocked {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
	/// Sent; no answer yet, or a connection that reports none.
	Sent,
	Answered(u16),
	Failed,
	Blocked,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
	pub at: SystemTime,
	pub method: String,
	pub host: String,
	/// Without its query, and with long parts that may be tokens left out.
	pub path: String,
	pub outcome: Outcome,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
	pub allowed: u64,
	pub blocked: u64,
}

#[derive(Default)]
struct Shield {
	settings: model::Shield,
	counts: Counts,
	entries: VecDeque<Entry>,
	/// Requests seen before the oldest kept entry.
	dropped: u64,
}

fn shield() -> MutexGuard<'static, Shield> {
	static SHIELD: LazyLock<Mutex<Shield>> = LazyLock::new(Mutex::default);
	SHIELD.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Applies the owner's settings to every request made from now on.
pub fn configure(settings: &model::Shield) {
	let mut shield = shield();
	if shield.settings != *settings {
		shield.settings = settings.clone();
	}
}

pub fn hides_use() -> bool {
	shield().settings.hide_use
}

pub fn hides_installation() -> bool {
	shield().settings.hide_installation
}

pub fn counts() -> Counts {
	shield().counts
}

/// The latest requests, newest first.
pub fn recent() -> Vec<Entry> {
	shield().entries.iter().rev().cloned().collect()
}

/// An allowed request, so its answer can be added to the list.
#[derive(Debug)]
pub struct Ticket(u64);
impl Ticket {
	/// `None` when the request failed without an answer.
	pub fn finish(self, status: Option<u16>) {
		let mut shield = shield();
		let index = self
			.0
			.checked_sub(shield.dropped)
			.and_then(|index| usize::try_from(index).ok());
		if let Some(entry) = index.and_then(|index| shield.entries.get_mut(index)) {
			entry.outcome = status.map_or(Outcome::Failed, Outcome::Answered);
		}
	}
}

/// Decides one request. `path` may carry a query; rules and the list never see it.
pub fn check(method: &str, host: &str, path: &str) -> Result<Ticket, Blocked> {
	let path = path.split(['?', '#']).next().unwrap_or_default();
	let mut shield = shield();
	let blocked = shield.settings.blocks(host, path);
	if shield.entries.len() == MAX_ENTRIES {
		shield.entries.pop_front();
		shield.dropped += 1;
	}
	let ticket = Ticket(shield.dropped + shield.entries.len() as u64);
	shield.entries.push_back(Entry {
		at: SystemTime::now(),
		method: method.chars().take(8).collect(),
		host: host.chars().take(MAX_HOST).collect(),
		path: shown_path(path),
		outcome: if blocked {
			Outcome::Blocked
		} else {
			Outcome::Sent
		},
	});
	if blocked {
		shield.counts.blocked += 1;
		Err(Blocked)
	} else {
		shield.counts.allowed += 1;
		Ok(ticket)
	}
}

fn shown_path(path: &str) -> String {
	let mut shown = String::new();
	for (index, segment) in path.split('/').enumerate() {
		if index > 0 {
			shown.push('/');
		}
		shown.push_str(if segment.len() > MAX_SHOWN_SEGMENT {
			"…"
		} else {
			segment
		});
		if shown.len() > MAX_PATH {
			return shown.chars().take(MAX_PATH).chain(['…']).collect();
		}
	}
	shown
}

#[cfg(test)]
mod tests {
	use super::*;

	/// Other tests share the process-wide list, so this looks only for its own hosts.
	#[test]
	fn lists_outcomes_without_queries_or_tokens_and_stays_bounded() {
		let token = "t".repeat(68);
		let ticket = check(
			"POST",
			"shield-test.example",
			&format!("/webhooks/123456789012345678/{token}?sig=secret"),
		)
		.unwrap();
		ticket.finish(Some(204));
		let entry = recent()
			.into_iter()
			.find(|entry| entry.host == "shield-test.example")
			.unwrap();
		assert_eq!(entry.path, "/webhooks/123456789012345678/…");
		assert_eq!(entry.outcome, Outcome::Answered(204));

		let before = counts();
		assert_eq!(
			check("POST", "o1.ingest.sentry.io", "/api/1/envelope/").unwrap_err(),
			Blocked
		);
		assert!(counts().blocked > before.blocked);

		let old = check("GET", "shield-old.example", "/").unwrap();
		for _ in 0..MAX_ENTRIES {
			let _ = check("GET", "shield-filler.example", &"/a".repeat(MAX_PATH)).unwrap();
		}
		old.finish(Some(200));
		let entries = recent();
		assert_eq!(entries.len(), MAX_ENTRIES);
		assert!(entries.iter().all(|entry| {
			entry.host != "shield-old.example" && entry.path.chars().count() <= MAX_PATH + 1
		}));
	}

	#[test]
	fn hidden_details_leave_the_identity_at_once() {
		use crate::fingerprint::{
			activity, heartbeat_session, installation_id, properties, set_activity,
			set_installation_id,
		};
		set_activity(true, true);
		assert!(set_installation_id("shield-test-installation"));
		assert_eq!(activity(), (true, true));
		assert!(heartbeat_session().is_some() && installation_id().is_some());

		configure(&model::Shield {
			hide_use: true,
			hide_installation: true,
			..Default::default()
		});
		let hidden = (
			activity(),
			heartbeat_session(),
			installation_id(),
			properties(),
		);
		configure(&model::Shield::default());
		set_activity(false, false);
		assert_eq!((hidden.0, hidden.1, hidden.2), ((false, false), None, None));
		assert!(!hidden.3.contains("client_heartbeat_session_id"));
		assert!(hidden.3.contains(r#""client_app_state":"unfocused""#));
	}
}
