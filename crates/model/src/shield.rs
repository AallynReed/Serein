//! Device-local privacy shield settings: which requests Serein refuses to make and which
//! details it leaves out.
use serde::{Deserialize, Serialize};

pub const MAX_CUSTOM_RULES: usize = 64;
pub const MIN_PATTERN_LEN: usize = 3;
pub const MAX_PATTERN_LEN: usize = 128;

/// A rule that ships with Serein. The interface names it through `shield-rule-<id>`.
#[derive(Debug, PartialEq, Eq)]
pub struct BuiltIn {
	/// Saved when the rule is turned off, so it must stay stable.
	pub id: &'static str,
	/// Discord routes, matched from the start by whole path segments after `/api/vN` and any
	/// `/users/@me`. A leading `/` matches from the site root; a trailing `*` matches a prefix.
	pub routes: &'static [&'static str],
	/// Hosts, with their subdomains.
	pub hosts: &'static [&'static str],
}

/// Anchored routes, not free text: an invite named "quests" or a SoundCloud `/tracks` request
/// must not match.
pub const BUILT_IN: [BuiltIn; 6] = [
	BuiltIn {
		id: "usage",
		routes: &["science", "track"],
		hosts: &[],
	},
	BuiltIn {
		id: "metrics",
		routes: &["metrics"],
		hosts: &[],
	},
	BuiltIn {
		id: "errors",
		routes: &["/error-reporting-proxy"],
		hosts: &["sentry.io"],
	},
	BuiltIn {
		id: "promotions",
		routes: &["promotions", "outbound-promotions", "billing/user-offer"],
		hosts: &[],
	},
	BuiltIn {
		id: "quests",
		routes: &["quests"],
		hosts: &[],
	},
	BuiltIn {
		id: "store",
		routes: &[
			"premium*",
			"shop*",
			"store*",
			"collectibles-shop*",
			"collectibles-categories*",
			"collectibles-marketing*",
			"virtual-currency*",
			"orbs*",
		],
		hosts: &[],
	},
];

impl BuiltIn {
	fn blocks(&self, host: &str, path: &str) -> bool {
		if self.hosts.iter().any(|domain| within(host, domain)) {
			return true;
		}
		if !["discord.com", "discordapp.com"]
			.iter()
			.any(|domain| within(host, domain))
		{
			return false;
		}
		self.routes
			.iter()
			.any(|route| match route.strip_prefix('/') {
				Some(route) => path
					.strip_prefix('/')
					.is_some_and(|path| starts_with_segments(path, route)),
				None => api_route(path).is_some_and(|path| starts_with_segments(path, route)),
			})
	}
}

fn within(host: &str, domain: &str) -> bool {
	host.strip_suffix(domain)
		.is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
}

/// The route after `/api`, its optional version and `/users/@me`.
fn api_route(path: &str) -> Option<&str> {
	let route = path.strip_prefix("/api/")?;
	let route = match route.split_once('/') {
		Some((version, rest))
			if version.strip_prefix('v').is_some_and(|number| {
				!number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
			}) =>
		{
			rest
		}
		_ => route,
	};
	Some(route.strip_prefix("users/@me/").unwrap_or(route))
}

fn starts_with_segments(path: &str, route: &str) -> bool {
	match route.strip_suffix('*') {
		Some(prefix) => path.starts_with(prefix),
		None => path
			.strip_prefix(route)
			.is_some_and(|rest| rest.is_empty() || rest.starts_with('/')),
	}
}

/// Text the owner added; blocks every address that contains it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomRule {
	pub pattern: String,
	pub on: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PatternError {
	TooShort,
	TooLong,
	Invalid,
	Duplicate,
	Full,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Shield {
	/// Built-in rules turned off, by ID. Rules added in a later version start on.
	pub off: Vec<String>,
	pub custom: Vec<CustomRule>,
	/// Report the window as never in focus and name no "time spent" session.
	pub hide_use: bool,
	/// Neither ask for nor send the installation ID Discord issues this device.
	pub hide_installation: bool,
	/// Send no typing indicators; other people's still show.
	pub hide_typing: bool,
}

impl Shield {
	pub fn is_on(&self, rule: &BuiltIn) -> bool {
		!self.off.iter().any(|id| id == rule.id)
	}

	pub fn set(&mut self, rule: &BuiltIn, on: bool) {
		self.off.retain(|id| id != rule.id);
		if !on {
			self.off.push(rule.id.to_owned());
		}
	}

	/// Adds a rule from typed or pasted text.
	pub fn add(&mut self, text: &str) -> Result<(), PatternError> {
		let text = text.trim().to_lowercase();
		let text = text
			.split_once("://")
			.map_or(text.as_str(), |(_, rest)| rest);
		// Queries never reach a rule, so text after one could not match.
		let text = text.split(['?', '#']).next().unwrap_or_default();
		if text.len() < MIN_PATTERN_LEN {
			return Err(PatternError::TooShort);
		}
		if text.len() > MAX_PATTERN_LEN {
			return Err(PatternError::TooLong);
		}
		if text.chars().any(|c| c.is_whitespace() || c.is_control()) {
			return Err(PatternError::Invalid);
		}
		if self.custom.iter().any(|rule| rule.pattern == text) {
			return Err(PatternError::Duplicate);
		}
		if self.custom.len() >= MAX_CUSTOM_RULES {
			return Err(PatternError::Full);
		}
		self.custom.push(CustomRule {
			pattern: text.to_owned(),
			on: true,
		});
		Ok(())
	}

	/// Whether a request to `host` for `path` (no query) must not be made.
	pub fn blocks(&self, host: &str, path: &str) -> bool {
		let host = host.trim_end_matches('.').to_lowercase();
		let path = path.to_lowercase();
		if BUILT_IN
			.iter()
			.any(|rule| self.is_on(rule) && rule.blocks(&host, &path))
		{
			return true;
		}
		let address = host + &path;
		self.custom
			.iter()
			.any(|rule| rule.on && address.contains(&rule.pattern))
	}

	pub fn is_valid(&self) -> bool {
		self.off.len() <= 32
			&& self.off.iter().all(|id| id.len() <= 32)
			&& self.custom.len() <= MAX_CUSTOM_RULES
			&& self
				.custom
				.iter()
				.all(|rule| (MIN_PATTERN_LEN..=MAX_PATTERN_LEN).contains(&rule.pattern.len()))
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn built_in_rules_block_tracking_and_nothing_serein_needs() {
		let shield = Shield::default();
		for (host, path) in [
			("discord.com", "/api/v9/science"),
			("DISCORD.com.", "/API/v9/Science"),
			("canary.discord.com", "/api/v9/metrics/v2"),
			("discord.com", "/api/science"),
			("discord.com", "/api/v9/track"),
			("discord.com", "/error-reporting-proxy/web"),
			("o1.ingest.sentry.io", "/api/1/envelope/"),
			("discord.com", "/api/v9/users/@me/billing/user-offer"),
			("discord.com", "/api/v9/outbound-promotions/codes"),
			("discord.com", "/api/v9/quests/@me"),
			("discord.com", "/api/v9/premium-marketing"),
			("discord.com", "/api/v9/collectibles-shop"),
		] {
			assert!(shield.blocks(host, path), "{host}{path}");
		}
		for (host, path) in [
			("discord.com", "/api/v9/invites/quests"),
			("discord.com", "/api/v9/guilds/templates/store"),
			("discord.com", "/api/v9/collectibles-products/1"),
			("discord.com", "/api/v9/experiments"),
			("discord.com", "/api/v9/apex/experiments"),
			("discord.com", "/api/v9/sticker-packs"),
			("discord.com", "/api/v9/users/@me/settings-proto/1"),
			("discord.com", "/app"),
			("discord.com", "/login"),
			("cdn.discordapp.com", "/quests/1/image.png"),
			("cdn.discordapp.com", "/attachments/1/2/storefront.png"),
			("cdn.discordapp.com", "/media/v1/collectibles/1/static"),
			("gateway.discord.gg", "/"),
			("api-v2.soundcloud.com", "/tracks/1"),
			("notsentry.io", "/"),
			("evildiscord.com", "/api/v9/science"),
			("github.com", "/ViceVerse-cz/Serein/releases"),
		] {
			assert!(!shield.blocks(host, path), "{host}{path}");
		}
	}

	#[test]
	fn rules_can_be_turned_off_added_and_bounded() {
		let mut shield = Shield::default();
		let usage = &BUILT_IN[0];
		shield.set(usage, false);
		shield.set(usage, false);
		assert!(!shield.blocks("discord.com", "/api/v9/science"));
		assert_eq!(shield.off.len(), 1);
		shield.set(usage, true);
		assert!(shield.blocks("discord.com", "/api/v9/science"));

		assert_eq!(shield.add(" https://Media.Tenor.com?x=1 "), Ok(()));
		assert!(shield.blocks("media.tenor.com", "/a.gif"));
		assert!(!shield.blocks("tenor.com", "/a.gif"));
		assert_eq!(shield.add("media.tenor.com"), Err(PatternError::Duplicate));
		assert_eq!(shield.add("  "), Err(PatternError::TooShort));
		assert_eq!(shield.add("two words"), Err(PatternError::Invalid));
		assert_eq!(
			shield.add(&"a".repeat(MAX_PATTERN_LEN + 1)),
			Err(PatternError::TooLong)
		);
		shield.custom[0].on = false;
		assert!(!shield.blocks("media.tenor.com", "/a.gif"));
		for index in 1..MAX_CUSTOM_RULES {
			shield.add(&format!("host{index}")).unwrap();
		}
		assert_eq!(shield.add("one-more"), Err(PatternError::Full));
		assert!(shield.is_valid());
	}
}
