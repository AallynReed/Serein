//! Settings > Privacy shield: what Serein refuses to contact, what it leaves out, and what it
//! contacted since it started. The gate itself is `client_core::shield`.
use crate::{
	MessagingUi, design,
	i18n::{translate as tr, translate_args, translate_count},
};
use client_core::shield::{self, Outcome};
use egui::RichText;
use model::shield::{BUILT_IN, BuiltIn, MAX_PATTERN_LEN, PatternError};

const PATTERN_FIELD: &str = "shield-pattern";
const LOG_ROW: f32 = 20.0;
const LOG_HEIGHT: f32 = 320.0;

#[derive(Default)]
pub(super) struct Page {
	pattern: String,
	error: Option<PatternError>,
}

fn matches_text(rule: &BuiltIn) -> String {
	rule.routes
		.iter()
		.map(|route| format!("/{}", route.trim_start_matches('/')))
		.chain(rule.hosts.iter().map(|host| (*host).to_owned()))
		.collect::<Vec<_>>()
		.join(", ")
}

fn error_key(error: PatternError) -> &'static str {
	match error {
		PatternError::TooShort => "shield-error-short",
		PatternError::TooLong => "shield-error-long",
		PatternError::Invalid => "shield-error-invalid",
		PatternError::Duplicate => "shield-error-duplicate",
		PatternError::Full => "shield-error-full",
	}
}

impl MessagingUi {
	/// The title bar's summary, which opens the page; left out when it would reach
	/// past `left`, which keeps the title centred.
	pub(super) fn shield_status(&mut self, ui: &mut egui::Ui, left: f32) {
		let on = BUILT_IN.iter().any(|rule| self.shield.is_on(rule))
			|| self.shield.custom.iter().any(|rule| rule.on);
		let text = if on {
			let blocked = usize::try_from(shield::counts().blocked).unwrap_or(usize::MAX);
			translate_count("shield-status-on", blocked, &[])
		} else {
			tr("shield-status-off")
		};
		let galley = ui.painter().layout_no_wrap(
			text,
			egui::FontId::new(12.0, design::medium_family(ui.ctx())),
			design::palette(ui).muted,
		);
		if ui.available_rect_before_wrap().right() - galley.size().x < left {
			return;
		}
		if ui
			.add(egui::Label::new(galley).sense(egui::Sense::click()))
			.on_hover_cursor(egui::CursorIcon::PointingHand)
			.on_hover_text(tr("description-shield"))
			.clicked()
		{
			self.open_shield_settings();
		}
	}

	pub(super) fn shield_settings(&mut self, ui: &mut egui::Ui) {
		let before = self.shield.clone();
		let colors = design::palette(ui);

		design::group(ui, "shield-rules-group", |ui| {
			for (index, rule) in BUILT_IN.iter().enumerate() {
				if index > 0 {
					design::card_divider(ui);
				}
				let mut on = self.shield.is_on(rule);
				let label = format!("shield-rule-{}", rule.id);
				if design::switch(ui, &label, Some(&matches_text(rule)), &mut on).changed() {
					self.shield.set(rule, on);
				}
			}
		});

		design::group(ui, "shield-custom-group", |ui| {
			let mut remove = None;
			for (index, rule) in self.shield.custom.iter_mut().enumerate() {
				ui.push_id(("shield-custom", &rule.pattern), |ui| {
					ui.horizontal(|ui| {
						ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
							if design::button(ui, "shield-remove", design::ButtonKind::Outline)
								.clicked()
							{
								remove = Some(index);
							}
							design::switch(ui, &rule.pattern, None, &mut rule.on);
						});
					});
				});
				design::card_divider(ui);
			}
			if let Some(index) = remove {
				self.shield.custom.remove(index);
			}
			design::row(ui, "shield-add-label", Some("shield-add-detail"), |ui| {
				let add = design::button(ui, "shield-add", design::ButtonKind::Primary).clicked();
				let field = design::input(
					ui,
					egui::TextEdit::singleline(&mut self.shield_page.pattern)
						.id(egui::Id::unique(PATTERN_FIELD))
						.char_limit(MAX_PATTERN_LEN),
				);
				if field.changed() {
					self.shield_page.error = None;
				}
				let entered =
					field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
				if add || entered {
					self.shield_page.error = self.shield.add(&self.shield_page.pattern).err();
					if self.shield_page.error.is_none() {
						self.shield_page.pattern.clear();
					}
				}
			});
			if let Some(error) = self.shield_page.error {
				ui.label(RichText::new(tr(error_key(error))).color(colors.danger));
			}
		});

		design::group(ui, "shield-hidden-group", |ui| {
			design::switch(
				ui,
				"shield-hide-use",
				Some("shield-hide-use-description"),
				&mut self.shield.hide_use,
			);
			design::card_divider(ui);
			design::switch(
				ui,
				"shield-hide-installation",
				Some("shield-hide-installation-description"),
				&mut self.shield.hide_installation,
			);
			design::card_divider(ui);
			design::switch(
				ui,
				"shield-hide-typing",
				Some("shield-hide-typing-description"),
				&mut self.shield.hide_typing,
			);
		});

		if self.shield != before {
			shield::configure(&self.shield);
		}

		design::group(ui, "shield-recent-group", |ui| recent(ui, &colors));
		if !cfg!(target_os = "windows") {
			design::hint(ui, &tr("shield-sign-in-note"));
		}
		// Requests finish while nothing else repaints this page.
		ui.ctx()
			.request_repaint_after(std::time::Duration::from_secs(1));
	}
}

fn recent(ui: &mut egui::Ui, colors: &design::Palette) {
	let counts = shield::counts();
	ui.label(
		RichText::new(translate_args(
			"shield-counts",
			&[
				("blocked", &counts.blocked.to_string()),
				("allowed", &counts.allowed.to_string()),
			],
		))
		.size(13.0)
		.color(colors.muted),
	);
	let entries = shield::recent();
	if entries.is_empty() {
		ui.label(RichText::new(tr("shield-recent-empty")).color(colors.muted));
		return;
	}
	ui.spacing_mut().item_spacing.y = 4.0;
	egui::ScrollArea::vertical()
		.id_salt("shield-recent")
		.max_height(LOG_HEIGHT)
		.auto_shrink([false, true])
		.show_rows(ui, LOG_ROW, entries.len(), |ui, rows| {
			for entry in &entries[rows] {
				let (outcome, color) = match entry.outcome {
					Outcome::Sent => (tr("shield-outcome-sent"), colors.muted),
					Outcome::Answered(status) => (status.to_string(), colors.muted),
					Outcome::Failed => (tr("shield-outcome-failed"), colors.warning),
					Outcome::Blocked => (tr("shield-outcome-blocked"), colors.danger),
				};
				let at =
					crate::local_time::clock_seconds(crate::local_time::local(entry.at.into()));
				let line = format!(
					"{at}  {}  {outcome}  {}{}",
					entry.method, entry.host, entry.path
				);
				ui.allocate_ui_with_layout(
					egui::vec2(ui.available_width(), LOG_ROW),
					egui::Layout::left_to_right(egui::Align::Center),
					|ui| {
						ui.set_min_height(LOG_ROW);
						let text = RichText::new(line).monospace().size(12.0).color(color);
						ui.add(egui::Label::new(text).truncate());
					},
				);
			}
		});
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::i18n::Language;

	#[test]
	fn enter_adds_a_typed_rule_and_reports_a_rejected_one() {
		let ctx = egui::Context::default();
		let mut view = MessagingUi::default();
		let mut submit = |text: &str| {
			view.shield_page.pattern = text.into();
			for events in [
				vec![],
				vec![egui::Event::Key {
					key: egui::Key::Enter,
					physical_key: None,
					pressed: true,
					repeat: false,
					modifiers: Default::default(),
				}],
			] {
				ctx.memory_mut(|memory| memory.request_focus(egui::Id::unique(PATTERN_FIELD)));
				let input = egui::RawInput {
					events,
					..Default::default()
				};
				ctx.run_ui(input, |ui| view.shield_settings(ui))
					.drop_without_applying_deltas();
			}
			(view.shield.custom.len(), view.shield_page.error)
		};
		assert!(shield::check("GET", "tracker.example", "/").is_ok());
		assert_eq!(submit("Tracker.Example"), (1, None));
		assert!(
			shield::check("GET", "tracker.example", "/").is_err(),
			"a new rule applies without a restart"
		);
		assert_eq!(
			submit("tracker.example"),
			(1, Some(PatternError::Duplicate))
		);
		assert_eq!(view.shield_page.pattern, "tracker.example");
		assert_eq!(view.shield.custom[0].pattern, "tracker.example");
	}

	#[test]
	fn every_rule_and_error_has_a_name_in_every_catalog() {
		let errors = [
			PatternError::TooShort,
			PatternError::TooLong,
			PatternError::Invalid,
			PatternError::Duplicate,
			PatternError::Full,
		];
		for language in Language::ALL {
			for key in BUILT_IN
				.iter()
				.map(|rule| format!("shield-rule-{}", rule.id))
				.chain(errors.map(|error| error_key(error).to_owned()))
			{
				let text = language.text(&key);
				assert!(!text.starts_with("Unknown"), "{language:?}: {key}");
			}
		}
	}
}
