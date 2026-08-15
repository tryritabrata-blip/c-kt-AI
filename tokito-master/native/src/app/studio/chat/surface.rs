//! Chat tab body: sidebar + transcript + composer.
//!
//! Chat transcript shape: the transcript is now a typed `Vec<ChatEntry>` (see
//! `model.rs`) and the composer fires through `services::runner::run` via
//! `App::spawn_chat_run`. The placeholder suggestion-card rendering uses
//! `tokito_ui::components::content_card` per `memory/ui-design-language.md`
//! Renders via the real `tokito_ui::components::suggestion_card`.

use super::mentions::parse_mentions;
use super::model::{ChatEntry, SuggestionPayload, SuggestionStatus};
use crate::app::App;
use tokito_ui::components as c;
use uuid::Uuid;

/// Starter prompts shown on the empty-state surface. Click populates the
/// composer.
const STARTER_PROMPTS: &[&str] = &[
    "Design a USB-C PD breakout",
    "Add a power LED indicator",
    "Find a cheaper LDO",
];
const TRANSCRIPT_SCROLLBAR_GUTTER: f32 = 18.0;
const PLAN_VISIBLE_LINES: usize = 4;
const THINKING_STATUS_LINES: &[&str] = &[
    "Thinking through the circuit",
    "Recreating electricity from first principles",
    "Checking whether the electrons agree",
    "Looking for parts that actually exist",
    "Untangling the invisible wires",
    "Asking Ohm's law for a second opinion",
    "Drawing the boring-but-correct version",
    "Turning the request into real engineering",
];
const APPLYING_STATUS_LINES: &[&str] = &[
    "Applying plan to the schematic",
    "Validating symbol pin names",
    "Checking nets before drawing",
    "Preparing editable schematic changes",
];

pub fn render(app: &mut App, ui: &mut egui::Ui, design_id: Uuid) {
    app.hydrate_chat_for_design_once(design_id);
    if let Some(new_id) = app.chat.ensure_active_persisted(design_id) {
        app.mark_chat_thread_dirty(new_id);
    }
    let tokens = app.ui_tokens;

    if app.nav.chat_sidebar_open {
        egui::SidePanel::left("chat_sidebar")
            .resizable(true)
            .default_width(240.0)
            .width_range(200.0..=320.0)
            .frame(egui::Frame::none())
            .show_inside(ui, |ui| {
                super::sidebar::render(app, ui, design_id);
            });
    } else {
        egui::SidePanel::left("chat_sidebar_reopen")
            .resizable(false)
            .exact_width(44.0)
            .frame(egui::Frame::none().fill(tokens.bg_chrome))
            .show_inside(ui, |ui| {
                ui.add_space(8.0);
                ui.horizontal_centered(|ui| {
                    if tokito_ui::components::icon_button(
                        ui,
                        &tokens,
                        tokito_ui::icons::ph::CARET_DOUBLE_RIGHT,
                        28.0,
                        tokens.text_2,
                    )
                    .on_hover_text("Show conversations")
                    .clicked()
                    {
                        app.nav.chat_sidebar_open = true;
                    }
                });
            });
    }

    egui::CentralPanel::default()
        .frame(egui::Frame::none().fill(tokens.bg))
        .show_inside(ui, |ui| {
            render_history(app, ui, design_id);
        });

    app.show_chat_thread_rename_modal(ui.ctx(), design_id);
}

fn render_history(app: &mut App, ui: &mut egui::Ui, design_id: Uuid) {
    let tokens = app.ui_tokens;

    let active_id = app.chat.ensure_active(design_id);
    let empty = app
        .chat
        .thread_mut(design_id, active_id)
        .is_none_or(|thread| thread.entries.is_empty());

    egui::TopBottomPanel::bottom("chat_composer")
        .frame(
            egui::Frame::none()
                .fill(tokens.bg)
                .inner_margin(egui::Margin::symmetric(16.0, 12.0)),
        )
        .show_inside(ui, |ui| {
            let action = tokito_ui::components::chat_composer(
                ui,
                &tokens,
                &mut app.chat.composer,
                "Ask Tokito to modify your design…",
            );
            if let Some(action) = action {
                handle_composer(app, design_id, action, ui.ctx());
            }
        });

    egui::CentralPanel::default()
        .frame(
            egui::Frame::none()
                .fill(tokens.bg)
                .inner_margin(egui::Margin::same(16.0)),
        )
        .show_inside(ui, |ui| {
            if empty {
                render_empty(app, ui, design_id);
            } else {
                render_entries(app, ui, design_id);
            }
        });
}

fn render_empty(app: &mut App, ui: &mut egui::Ui, design_id: Uuid) {
    let tokens = app.ui_tokens;
    let avail = ui.available_size();
    ui.allocate_ui_with_layout(
        avail,
        egui::Layout::top_down(egui::Align::Center).with_cross_justify(false),
        |ui| {
            ui.add_space((avail.y * 0.18).max(24.0));
            tokito_ui::components::icon_avatar(ui, &tokens, tokito_ui::icons::ph::SPARKLE, 56.0);
            ui.add_space(12.0);
            ui.label(
                egui::RichText::new("What do you want to build today?")
                    .size(18.0)
                    .strong()
                    .color(tokens.text),
            );
            ui.add_space(6.0);
            ui.label(
                egui::RichText::new("Describe a project, ask a question, or pick a starter below.")
                    .color(tokens.text_3),
            );
            ui.add_space(18.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                ui.add_space((avail.x.max(0.0) * 0.5 - 260.0).max(0.0));
                for prompt in STARTER_PROMPTS {
                    if tokito_ui::components::chip(ui, &tokens, prompt, false) {
                        app.chat.composer.text = (*prompt).to_string();
                    }
                }
            });
            let _ = design_id;
        },
    );
}

fn render_entries(app: &mut App, ui: &mut egui::Ui, design_id: Uuid) {
    let tokens = app.ui_tokens;
    let active_id = app.chat.ensure_active(design_id);

    // Post-render mutations collected during the borrow of thread.entries
    // and applied after the ScrollArea closure releases the borrow.
    let mut suggestion_actions: Vec<(Uuid, SuggestionStatus)> = Vec::new();
    let mut apply_actions: Vec<(Uuid, Uuid, Vec<bool>)> = Vec::new();
    // Apply clicked on the planner's plan card — fire the editor agent
    // once, regardless of which plan card was clicked (the editor reads
    // the LATEST assistant PARTS/NETS from the transcript).
    let mut apply_plan_requested = false;
    let mut recovered_stale_entries: Vec<Uuid> = Vec::new();
    let current_schematic_revision = app.current_schematic_revision(design_id).ok();
    // docs/AI_ROADMAP.md §B — collect ghost-overlay hover updates inside
    // the chat closure, then apply to the canvas state after the borrow
    // ends. `None` clears the overlay (mouse left the card).
    let mut hover_actions: Vec<Option<(SuggestionPayload, usize)>> = Vec::new();

    egui::ScrollArea::vertical()
        .id_salt("chat_history")
        .stick_to_bottom(true)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.set_width((ui.available_width() - TRANSCRIPT_SCROLLBAR_GUTTER).max(0.0));
            let activity = chat_activity_status(app, design_id, active_id);
            let Some(thread) = app.chat.thread_mut(design_id, active_id) else {
                ui.centered_and_justified(|ui| {
                    ui.label(
                        egui::RichText::new(
                            "Chat thread unavailable — switch threads or reload the design.",
                        )
                        .weak()
                        .color(tokens.text_3),
                    );
                });
                return;
            };
            for entry in thread.entries.iter_mut() {
                match entry {
                    ChatEntry::UserMessage { body, .. } => {
                        tokito_ui::components::chat_bubble(
                            ui,
                            &tokens,
                            tokito_ui::components::BubbleKind::User,
                            "JA",
                            |ui| {
                                // `ui.label(text)` does not wrap by default —
                                // long single-line user prompts overflow the
                                // bubble horizontally and cover whatever the
                                // assistant rendered behind it (engineering
                                // plan card, tool-call chips). Explicit
                                // `egui::Label::new(...).wrap()` forces it to
                                // wrap inside the bubble's content rect.
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(body.clone()).color(tokens.text),
                                    )
                                    .wrap(),
                                );
                            },
                        );
                    }
                    ChatEntry::AssistantText {
                        id,
                        body,
                        streaming,
                        agent_name,
                    } => {
                        let display = if *streaming {
                            format!("{body}...")
                        } else {
                            body.clone()
                        };
                        if render_assistant_entry(
                            ui, &tokens, *id, agent_name, &display, *streaming,
                        ) {
                            apply_plan_requested = true;
                        }
                    }
                    ChatEntry::ToolCallNote { brief, .. } => {
                        ui.horizontal(|ui| {
                            ui.add_space(28.0);
                            ui.label(
                                egui::RichText::new(format!("• {brief}"))
                                    .italics()
                                    .small()
                                    .color(tokens.text_3),
                            );
                        });
                    }
                    ChatEntry::SystemNote { body, .. } => {
                        let Some(body) = display_system_note_body(body) else {
                            continue;
                        };
                        ui.label(
                            egui::RichText::new(body)
                                .italics()
                                .small()
                                .color(tokens.text_3),
                        );
                    }
                    ChatEntry::AppliedNote {
                        applied_op_indices,
                        rejected_op_indices,
                        ..
                    } => {
                        ui.label(
                            egui::RichText::new(format!(
                                "Applied {} op(s); rejected {} op(s)",
                                applied_op_indices.len(),
                                rejected_op_indices.len()
                            ))
                            .italics()
                            .small()
                            .color(tokens.text_3),
                        );
                    }
                    ChatEntry::SuggestionCard {
                        id,
                        payload,
                        status,
                        card_state,
                        ..
                    } => {
                        let header = match payload {
                            SuggestionPayload::Schematic(b) => {
                                format!(
                                    "Proposed schematic edit ({} op{})",
                                    b.ops.len(),
                                    if b.ops.len() == 1 { "" } else { "s" }
                                )
                            }
                            SuggestionPayload::Bom(b) => {
                                format!(
                                    "Proposed BOM edit ({} op{})",
                                    b.ops.len(),
                                    if b.ops.len() == 1 { "" } else { "s" }
                                )
                            }
                        };
                        if matches!(status, SuggestionStatus::StaleRejected)
                            && schematic_payload_matches_revision(
                                payload,
                                current_schematic_revision,
                            )
                        {
                            *status = SuggestionStatus::Pending;
                            recovered_stale_entries.push(*id);
                        }
                        let mapped_status = map_status(status);
                        // Keep rows product-facing: show the proposed
                        // operation summary without exposing model/provider
                        // or research provenance.
                        let op_rows = build_op_rows(payload, status);
                        let row_refs: Vec<tokito_ui::components::SuggestionOpRow<'_>> = op_rows
                            .iter()
                            .map(|(s, p)| tokito_ui::components::SuggestionOpRow {
                                summary: s.as_str(),
                                provenance_label: p.as_str(),
                            })
                            .collect();
                        let action = tokito_ui::components::suggestion_card(
                            ui,
                            &tokens,
                            &header,
                            mapped_status,
                            &row_refs,
                            card_state,
                        );
                        match action {
                            Some(tokito_ui::components::SuggestionCardAction::ApplySelected) => {
                                apply_actions.push((
                                    active_id,
                                    *id,
                                    card_state.op_selected.clone(),
                                ));
                            }
                            Some(tokito_ui::components::SuggestionCardAction::DiscardAll) => {
                                suggestion_actions.push((*id, SuggestionStatus::Discarded));
                            }
                            Some(tokito_ui::components::SuggestionCardAction::HoverOp(idx)) => {
                                hover_actions.push(idx.map(|i| (payload.clone(), i)));
                            }
                            None => {}
                        }
                    }
                }
                ui.add_space(10.0);
            }
            if let Some((label, status)) = activity {
                if thread_should_show_thinking_status(thread) {
                    render_thinking_status(ui, &tokens, label, status);
                    ui.add_space(10.0);
                }
            }
        });

    // docs/AI_ROADMAP.md §B — apply hover updates to the canvas ghost
    // overlay. Last hover in the frame wins; an explicit `None` clears.
    if let Some(latest) = hover_actions.into_iter().last() {
        match latest {
            None => app.editor.ghost_overlay = None,
            Some((payload, op_idx)) => {
                app.editor.ghost_overlay = ghost_for_op(app, &payload, op_idx);
            }
        }
    }

    // Apply Suggestion status mutations after the render closure releases
    // the chat borrow.
    for (thread_id, entry_id, op_selected) in apply_actions {
        let ctx = ui.ctx().clone();
        app.apply_chat_suggestion(design_id, thread_id, entry_id, &op_selected, &ctx);
    }
    // User clicked "Apply to schematic" on the planner's plan card — spawn
    // the editor agent against the same transcript. The editor reads the
    // latest assistant PARTS/NETS, calls submit_design_plan, and the
    // resulting SuggestionCard renders for per-op confirmation.
    if apply_plan_requested {
        let ctx = ui.ctx().clone();
        app.spawn_apply_plan_run(design_id, active_id, &ctx);
    }
    for entry_id in recovered_stale_entries {
        app.mark_chat_entry_dirty(active_id, entry_id);
    }
    if !suggestion_actions.is_empty() {
        // Same workshop / per-design branch as App::apply_chat_suggestion —
        // factored to `active_chat_thread_mut` so the lookup is one
        // implementation. `active_id` is unused inside the helper because
        // it re-derives it via `ensure_active`; both paths agree on the
        // same id by construction.
        let _ = active_id;
        let mut dirty: Vec<(Uuid, Uuid)> = Vec::new();
        if let Some(thread) = app.active_chat_thread_mut(design_id) {
            let thread_id = thread.id;
            for (entry_id, new_status) in suggestion_actions {
                for e in thread.entries.iter_mut() {
                    if let ChatEntry::SuggestionCard { id, status, .. } = e {
                        if *id == entry_id {
                            *status = new_status.clone();
                        }
                    }
                }
                dirty.push((thread_id, entry_id));
            }
        }
        for (tid, eid) in dirty {
            app.mark_chat_entry_dirty(tid, eid);
        }
        let active_design_id = match app.route {
            crate::app::Route::Studio { design_id } => Some(design_id),
            _ => None,
        };
        app.flush_chat_persistence(active_design_id);
    }
}

fn chat_activity_status(
    app: &App,
    design_id: Uuid,
    thread_id: Uuid,
) -> Option<(&'static str, &'static str)> {
    let status = app.chat_run_status.as_ref()?;
    if status.design_id != design_id || status.thread_id != thread_id {
        return None;
    }
    let elapsed = status.started_at.elapsed().as_secs();
    match status.activity {
        crate::app::ChatRunActivity::Thinking => Some(("Thinking", thinking_status_text(elapsed))),
        crate::app::ChatRunActivity::Applying => Some(("Applying", applying_status_text(elapsed))),
    }
}

fn thinking_status_text(elapsed_secs: u64) -> &'static str {
    let idx = ((elapsed_secs / 3) as usize) % THINKING_STATUS_LINES.len();
    THINKING_STATUS_LINES[idx]
}

fn applying_status_text(elapsed_secs: u64) -> &'static str {
    let idx = ((elapsed_secs / 3) as usize) % APPLYING_STATUS_LINES.len();
    APPLYING_STATUS_LINES[idx]
}

fn thread_should_show_thinking_status(thread: &super::model::Thread) -> bool {
    for entry in thread.entries.iter().rev() {
        match entry {
            ChatEntry::UserMessage { .. } => return true,
            ChatEntry::ToolCallNote { .. } | ChatEntry::SystemNote { .. } => return true,
            ChatEntry::AssistantText {
                body, streaming, ..
            } => return *streaming && body.trim().is_empty(),
            ChatEntry::SuggestionCard { .. } => return false,
            ChatEntry::AppliedNote { .. } => {}
        }
    }
    false
}

fn render_thinking_status(
    ui: &mut egui::Ui,
    tokens: &tokito_ui::Tokens,
    label: &str,
    status: &str,
) {
    c::chat_activity(ui, tokens, "chat-thinking-status", label, status);
}

/// Returns true if the user clicked Apply on the engineering plan card —
/// the caller fires the editor agent once after the render closure.
fn render_assistant_entry(
    ui: &mut egui::Ui,
    tokens: &tokito_ui::Tokens,
    entry_id: Uuid,
    agent_name: &str,
    body: &str,
    streaming: bool,
) -> bool {
    if should_render_as_engineering_plan(agent_name, body, streaming) {
        return render_engineering_plan_card(ui, tokens, entry_id, body, streaming);
    }

    c::chat_bubble(ui, tokens, c::BubbleKind::Assistant, "", |ui| {
        super::markdown::render(ui, tokens, body);
    });
    false
}

fn should_render_as_engineering_plan(_agent_name: &str, body: &str, streaming: bool) -> bool {
    // The engineering plan card is the "ready to apply" state — not the
    // mid-thought state. While streaming, the assistant message renders
    // as a normal chat bubble (matches the Claude / ChatGPT pattern of
    // showing the live response, not a half-baked card). Once the stream
    // completes AND the body actually contains a parseable PARTS / NETS
    // block, we switch to the card so the user gets the structured
    // Apply gate. Casual responses (questions, clarifications, prose
    // without a topology block) stay as plain bubbles always.
    !streaming && looks_like_engineering_plan(body)
}

fn looks_like_engineering_plan(body: &str) -> bool {
    let upper = body.to_ascii_uppercase();
    upper.contains("\nPARTS:") || upper.starts_with("PARTS:") || upper.contains("\nNETS:")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PlanSection {
    Overview,
    Parts,
    Nets,
}

#[derive(Default)]
struct EngineeringPlanView {
    overview: Vec<String>,
    parts: Vec<String>,
    nets: Vec<String>,
}

impl EngineeringPlanView {
    fn has_details(&self) -> bool {
        !self.overview.is_empty() || !self.parts.is_empty() || !self.nets.is_empty()
    }
}

fn render_engineering_plan_card(
    ui: &mut egui::Ui,
    tokens: &tokito_ui::Tokens,
    entry_id: Uuid,
    body: &str,
    streaming: bool,
) -> bool {
    let plan = parse_engineering_plan(body);
    let part_count = plan.parts.len();
    let net_count = plan.nets.len();
    let summary =
        plan.overview.first().cloned().unwrap_or_else(|| {
            "Tokito is turning the request into checked schematic steps.".into()
        });
    let applyable = !streaming && (part_count > 0 || net_count > 0);
    let mut apply_clicked = false;

    c::chat_bubble(ui, tokens, c::BubbleKind::Assistant, "", |ui| {
        ui.vertical(|ui| {
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new("Engineering plan")
                        .strong()
                        .color(tokens.text),
                );
                ui.add_space(8.0);
                c::badge(ui, tokens, if streaming { "Thinking" } else { "Ready" });
            });
            ui.add_space(6.0);
            super::markdown::render_muted(ui, tokens, &summary);
            ui.add_space(10.0);

            plan_step_row(ui, tokens, "Understand requirements", true);
            plan_step_row(
                ui,
                tokens,
                &format_count_label("Select symbols and parts", part_count),
                part_count > 0,
            );
            plan_step_row(
                ui,
                tokens,
                &format_count_label("Check electrical connections", net_count),
                net_count > 0,
            );
            plan_step_row(
                ui,
                tokens,
                "Prepare editable schematic and BOM changes",
                applyable,
            );

            if plan.has_details() {
                ui.add_space(8.0);
                c::collapsing(
                    ui,
                    tokens,
                    ("engineering_plan_details", entry_id),
                    "Reasoning details",
                    |ui| {
                        render_plan_section(ui, tokens, "Requirements", &plan.overview, |line| {
                            line.to_string()
                        });
                        render_plan_section(ui, tokens, "Parts", &plan.parts, format_part_line);
                        render_plan_section(ui, tokens, "Connections", &plan.nets, |line| {
                            line.to_string()
                        });
                    },
                );
            }

            if applyable {
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    let label = egui::RichText::new("Apply to schematic").color(tokens.bg);
                    let btn = egui::Button::new(label).fill(tokens.accent);
                    if ui.add(btn).clicked() {
                        apply_clicked = true;
                    }
                });
            }
        });
    });
    apply_clicked
}

fn plan_step_row(ui: &mut egui::Ui, tokens: &tokito_ui::Tokens, label: &str, complete: bool) {
    ui.horizontal(|ui| {
        let (glyph, ink) = if complete {
            (tokito_ui::icons::ph::CHECK_CIRCLE, tokens.accent)
        } else {
            (tokito_ui::icons::ph::CIRCLE, tokens.text_3)
        };
        ui.label(tokito_ui::icons::icon(glyph, 13.0, ink));
        ui.label(
            egui::RichText::new(label.to_string())
                .small()
                .color(if complete { tokens.text } else { tokens.text_2 }),
        );
    });
}

fn format_count_label(label: &str, count: usize) -> String {
    if count == 0 {
        label.to_string()
    } else if count == 1 {
        format!("{label} (1 item)")
    } else {
        format!("{label} ({count} items)")
    }
}

fn render_plan_section(
    ui: &mut egui::Ui,
    tokens: &tokito_ui::Tokens,
    title: &str,
    lines: &[String],
    formatter: impl Fn(&str) -> String,
) {
    if lines.is_empty() {
        return;
    }
    ui.label(
        egui::RichText::new(title)
            .small()
            .strong()
            .color(tokens.text),
    );
    for line in lines.iter().take(PLAN_VISIBLE_LINES) {
        let line = formatter(line);
        super::markdown::render_small(ui, tokens, &line);
    }
    if lines.len() > PLAN_VISIBLE_LINES {
        ui.label(
            egui::RichText::new(format!("+{} more", lines.len() - PLAN_VISIBLE_LINES))
                .small()
                .color(tokens.text_3),
        );
    }
    ui.add_space(6.0);
}

fn parse_engineering_plan(body: &str) -> EngineeringPlanView {
    let mut plan = EngineeringPlanView::default();
    let mut section = PlanSection::Overview;

    for raw in body.lines() {
        let Some(line) = clean_plan_line(raw) else {
            continue;
        };
        let upper = line.to_ascii_uppercase();
        match upper.as_str() {
            "PARTS:" | "PARTS" => {
                section = PlanSection::Parts;
                continue;
            }
            "NETS:" | "NETS" | "CONNECTIONS:" | "CONNECTIONS" => {
                section = PlanSection::Nets;
                continue;
            }
            "SUMMARY:" | "SUMMARY" | "REQUIREMENTS:" | "REQUIREMENTS" | "STEPS:" | "STEPS" => {
                section = PlanSection::Overview;
                continue;
            }
            _ => {}
        }

        match section {
            PlanSection::Overview => plan.overview.push(line),
            PlanSection::Parts => plan.parts.push(line),
            PlanSection::Nets => plan.nets.push(line),
        }
    }

    plan
}

fn clean_plan_line(raw: &str) -> Option<String> {
    let mut line = raw.trim().trim_matches('`').trim();
    while let Some(stripped) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) {
        line = stripped.trim();
    }
    if let Some((prefix, rest)) = line.split_once(". ") {
        if prefix.chars().all(|ch| ch.is_ascii_digit()) {
            line = rest.trim();
        }
    }
    if line.is_empty() || is_backend_detail_line(line) {
        None
    } else {
        Some(line.to_string())
    }
}

fn is_backend_detail_line(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    lower.starts_with("sent ~")
        || lower.starts_with("source:")
        || lower.starts_with("tool ")
        || lower.starts_with("handed off")
        || lower.contains("agent=")
        || lower.contains("model=")
        || lower.contains("xai")
        || lower.contains("openai")
        || lower.contains("anthropic")
        || lower.contains("gemini")
        || lower.contains("azure")
}

fn format_part_line(line: &str) -> String {
    let fields: Vec<&str> = line
        .split('|')
        .map(str::trim)
        .filter(|field| !field.is_empty())
        .collect();
    if fields.len() > 1 {
        fields.join(" - ")
    } else {
        line.to_string()
    }
}

/// Map the chat-side `SuggestionStatus` to the `tokito_ui` primitive's
/// `SuggestionCardStatus`. Two parallel enums because the primitive lives
/// in a separate crate and shouldn't depend on chat-side types.
fn map_status(s: &SuggestionStatus) -> tokito_ui::components::SuggestionCardStatus {
    use tokito_ui::components::SuggestionCardStatus as UiStatus;
    match s {
        SuggestionStatus::Pending => UiStatus::Pending,
        SuggestionStatus::AppliedAll => UiStatus::AppliedAll,
        SuggestionStatus::AppliedPartial { applied, total } => UiStatus::AppliedPartial {
            applied: applied.len(),
            total: *total,
        },
        SuggestionStatus::Discarded => UiStatus::Discarded,
        SuggestionStatus::StaleRejected => UiStatus::StaleRejected,
    }
}

fn schematic_payload_matches_revision(
    payload: &SuggestionPayload,
    current: Option<tokito::models::DocRevision>,
) -> bool {
    match payload {
        SuggestionPayload::Schematic(batch) => {
            batch.base_document_revision == [0u8; 16]
                || current.is_some_and(|current| batch.base_document_revision == current)
        }
        SuggestionPayload::Bom(_) => false,
    }
}

/// docs/AI_ROADMAP.md §B — resolve a SuggestionCard hover into a canvas
/// ghost overlay. For Add ops the position comes from the op itself; for
/// ops that target an existing refdes we look the symbol up in the live
/// editor. BOM ops have no canvas position; the helper returns `None`
/// and the overlay stays cleared.
fn ghost_for_op(
    app: &crate::app::App,
    payload: &SuggestionPayload,
    op_idx: usize,
) -> Option<crate::editor::state::GhostOverlay> {
    use crate::editor::state::{GhostKind, GhostOverlay};
    use tokito::models::SchematicEditOp;
    let SuggestionPayload::Schematic(batch) = payload else {
        return None;
    };
    let op = batch.ops.get(op_idx)?;
    let (ref_des, kind, label) = match op {
        SchematicEditOp::AddInstance {
            ref_des: _,
            position,
            summary,
            ..
        } => {
            // Position is in world coords already.
            return Some(GhostOverlay {
                world_pos: egui::pos2(position.x as f32, position.y as f32),
                label: summary.clone(),
                kind: GhostKind::Add,
            });
        }
        SchematicEditOp::RemoveInstance { ref_des, summary } => {
            (ref_des.clone(), GhostKind::Remove, summary.clone())
        }
        SchematicEditOp::MoveInstance {
            ref_des, summary, ..
        }
        | SchematicEditOp::RotateInstance {
            ref_des, summary, ..
        }
        | SchematicEditOp::SetInstanceField {
            ref_des, summary, ..
        }
        | SchematicEditOp::SwapPart {
            ref_des, summary, ..
        } => (ref_des.clone(), GhostKind::Modify, summary.clone()),
        SchematicEditOp::DisconnectPin {
            ref_des, summary, ..
        } => (ref_des.clone(), GhostKind::Net, summary.clone()),
        SchematicEditOp::RenameInstance {
            from_ref_des,
            summary,
            ..
        } => (from_ref_des.clone(), GhostKind::Modify, summary.clone()),
        // Net-scope ops have no single anchor on the canvas — skip.
        SchematicEditOp::ConnectPins { .. } | SchematicEditOp::RenameNet { .. } => return None,
    };
    let sym = app.editor.symbols.iter().find(|s| s.ref_des == ref_des)?;
    Some(GhostOverlay {
        world_pos: sym.pos,
        label,
        kind,
    })
}

fn display_system_note_body(body: &str) -> Option<String> {
    if body.starts_with("Sent ~")
        || body.starts_with("Handed off from ")
        || body.starts_with("Source:")
        || body.starts_with("Run complete")
        || body.starts_with("Runner aborted")
        || body.starts_with("Error in planner:")
        || body.starts_with("Error in schematic_editor:")
        || body.starts_with("Error in bom_editor:")
    {
        return None;
    }
    let lower = body.to_ascii_lowercase();
    if lower.contains("incorrect api key")
        || lower.contains("invalid api key")
        || (lower.contains("api key") && lower.contains("bad request"))
        || (lower.contains("api key") && lower.contains("unauthorized"))
    {
        return Some(
            "Something went wrong: AI key is invalid or no longer accepted. Open Settings and update the AI API key."
                .into(),
        );
    }
    if body == "Run complete. Runner aborted with error" {
        return Some("Run stopped before making changes.".into());
    }
    if lower.contains("xai")
        || lower.contains("openai")
        || lower.contains("anthropic")
        || lower.contains("gemini")
        || lower.contains("kimi")
        || lower.contains("azure")
        || body.contains('{')
    {
        return Some(
            "Something went wrong: AI request failed. Check Settings, then try again.".into(),
        );
    }
    Some(body.to_string())
}

/// Build product-facing `(summary, label)` pairs for each op in the batch.
fn build_op_rows(payload: &SuggestionPayload, status: &SuggestionStatus) -> Vec<(String, String)> {
    match payload {
        SuggestionPayload::Schematic(b) => b
            .ops
            .iter()
            .enumerate()
            .map(|(idx, op)| (op.summary().to_string(), op_status_label(status, idx)))
            .collect(),
        SuggestionPayload::Bom(b) => b
            .ops
            .iter()
            .enumerate()
            .map(|(idx, op)| (op.summary().to_string(), op_status_label(status, idx)))
            .collect(),
    }
}

fn op_status_label(status: &SuggestionStatus, op_idx: usize) -> String {
    match status {
        SuggestionStatus::Pending => "Proposed".into(),
        SuggestionStatus::AppliedAll => "Applied".into(),
        SuggestionStatus::AppliedPartial { applied, .. } => {
            if applied.contains(&op_idx) {
                "Applied".into()
            } else {
                "Skipped".into()
            }
        }
        SuggestionStatus::Discarded => "Discarded".into(),
        SuggestionStatus::StaleRejected => "Stale".into(),
    }
}

fn suggestion_summary(b: &tokito::models::SchematicEditBatch) -> String {
    // The schematic batch has no top-level `summary` field — fall back to
    // joining per-op summaries.
    let mut parts: Vec<String> = b
        .ops
        .iter()
        .filter_map(|op| {
            use tokito::models::SchematicEditOp::*;
            let s = match op {
                MoveInstance { summary, .. }
                | RotateInstance { summary, .. }
                | DisconnectPin { summary, .. }
                | RenameNet { summary, .. }
                | RenameInstance { summary, .. }
                | SwapPart { summary, .. }
                | AddInstance { summary, .. }
                | RemoveInstance { summary, .. }
                | ConnectPins { summary, .. }
                | SetInstanceField { summary, .. } => Some(summary.clone()),
            };
            s.filter(|s| !s.is_empty())
        })
        .collect();
    if parts.is_empty() {
        parts.push(format!("{} op(s)", b.ops.len()));
    }
    parts.join("; ")
}

fn handle_composer(
    app: &mut App,
    design_id: Uuid,
    action: tokito_ui::components::ComposerAction,
    ctx: &egui::Context,
) {
    match action {
        tokito_ui::components::ComposerAction::Submit(body) => {
            // Snapshot references + selection at submit time so a later
            // canvas edit cannot change what the agent sees mid-turn.
            let references = parse_mentions(&body);
            let selection = app.current_selection();
            let selection = if selection.is_empty() {
                None
            } else {
                Some(selection)
            };
            let (msg_id, _did, thread_id) = app.chat.submit(design_id, body, references, selection);
            app.mark_chat_thread_dirty(thread_id);
            app.mark_chat_entry_dirty(thread_id, msg_id);
            // Fresh user turn — reset the per-thread stale-retry counter so
            // each new ask gets a full retry budget per
            // docs/AI_ROADMAP.md §C.
            app.chat_stale_retries.remove(&thread_id);
            let active_design_id = match app.route {
                crate::app::Route::Studio { design_id } => Some(design_id),
                _ => None,
            };
            app.flush_chat_persistence(active_design_id);
            app.chat.composer.streaming = true;
            app.spawn_chat_run(design_id, thread_id, ctx);
        }
        tokito_ui::components::ComposerAction::Stop => {
            app.cancel_chat_run();
            // The chat_events poll loop clears `streaming` when Done fires.
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        applying_status_text, looks_like_engineering_plan, should_render_as_engineering_plan,
        thinking_status_text, thread_should_show_thinking_status,
    };
    use crate::app::studio::chat::model::{ChatEntry, Thread};
    use uuid::Uuid;

    // ───────────────────────────────────────────────────────────────────
    // should_render_as_engineering_plan — the card trigger heuristic.
    //
    // Rule: card renders only post-stream AND when body has a parseable
    // PARTS/NETS block. While streaming, the message is a plain markdown
    // bubble (matches Claude/ChatGPT UX). Casual prose replies — even
    // from the planner — render as plain bubbles, never as half-baked
    // cards.
    // ───────────────────────────────────────────────────────────────────

    #[test]
    fn engineering_card_renders_post_stream_with_parts_block() {
        let body = "Designing a USB-C PD breakout for you.\n\nPARTS:\nJ1 | Connector:USB_C_Receptacle | -\n\nNETS:\nVBUS -> (J1.VBUS, C1.1)\n";
        assert!(
            should_render_as_engineering_plan("planner", body, false),
            "post-stream planner reply with PARTS block must trigger card"
        );
    }

    #[test]
    fn engineering_card_does_not_render_mid_stream() {
        let body = "Designing a USB-C PD breakout for you.\n\n- USB-C receptacle (USB 2.0 pins) for power and data\n\nPARTS:\nJ1 | Connector:USB_C_Receptacle | -\n";
        assert!(
            !should_render_as_engineering_plan("planner", body, true),
            "while streaming, plain bubble — card only takes over when stream completes"
        );
    }

    #[test]
    fn engineering_card_does_not_render_for_question_reply() {
        // QUESTION-classified responses never have a PARTS block — they
        // must render as a plain bubble, not as an awkward empty card.
        let body = "C1 is wired correctly — its positive terminal connects to VBUS at J1.VBUS, and its negative terminal connects to GND at J1.GND. The 10 µF value is fine for bulk decoupling.";
        assert!(
            !should_render_as_engineering_plan("planner", body, false),
            "casual prose without PARTS block must stay a plain bubble"
        );
    }

    #[test]
    fn engineering_card_renders_when_body_starts_with_parts() {
        // Edge case: the planner sometimes emits the block as its first
        // line (no preceding prose). Detection must still fire.
        let body = "PARTS:\nR1 | Device:R | 5.1k\n\nNETS:\nGND -> (R1.2, J1.GND)\n";
        assert!(
            should_render_as_engineering_plan("planner", body, false),
            "PARTS at body start must trigger the card"
        );
    }

    #[test]
    fn engineering_card_detection_is_agent_agnostic_when_parts_present() {
        // Trigger is body-content driven, not agent_name driven. If a
        // future agent ever emits the same block format the card still
        // renders — and conversely the planner emitting prose-only
        // doesn't.
        let body = "PARTS:\nR1 | Device:R | 5.1k\n\nNETS:\nGND -> (R1.2, R2.2)\n";
        assert!(should_render_as_engineering_plan(
            "schematic_editor",
            body,
            false
        ));
        assert!(should_render_as_engineering_plan(
            "future_agent",
            body,
            false
        ));
    }

    #[test]
    fn looks_like_engineering_plan_matches_case_insensitively() {
        // The detector uppercases first — `parts:` / `PARTS:` / `Parts:`
        // must all trigger. Catches model casing variation.
        assert!(looks_like_engineering_plan(
            "\nPARTS:\nR1 | Device:R | 5.1k"
        ));
        assert!(looks_like_engineering_plan(
            "\nparts:\nR1 | Device:R | 5.1k"
        ));
        assert!(looks_like_engineering_plan(
            "\nParts:\nR1 | Device:R | 5.1k"
        ));
    }

    #[test]
    fn looks_like_engineering_plan_ignores_inline_mentions() {
        // The word "parts" appearing mid-sentence in prose mustn't
        // trigger detection — the marker is the block header on its
        // own line (`\nPARTS:` or body-start `PARTS:`).
        assert!(!looks_like_engineering_plan(
            "I'd recommend grouping the bypass parts close to U1."
        ));
        assert!(!looks_like_engineering_plan(
            "There are 5 parts on the canvas right now."
        ));
    }

    #[test]
    fn thinking_status_rotates_every_three_seconds() {
        assert_eq!(thinking_status_text(0), "Thinking through the circuit");
        assert_eq!(thinking_status_text(2), "Thinking through the circuit");
        assert_eq!(
            thinking_status_text(3),
            "Recreating electricity from first principles"
        );
        assert_eq!(thinking_status_text(24), "Thinking through the circuit");
    }

    #[test]
    fn applying_status_uses_apply_specific_copy() {
        assert_eq!(applying_status_text(0), "Applying plan to the schematic");
        assert_eq!(applying_status_text(3), "Validating symbol pin names");
    }

    #[test]
    fn thinking_status_shows_for_prompt_and_slow_tool_work() {
        let mut thread = Thread::new("Main");
        assert!(!thread_should_show_thinking_status(&thread));

        thread.entries.push(ChatEntry::UserMessage {
            id: Uuid::nil(),
            body: "find a low power ESP32 sensor circuit".into(),
            references: Vec::new(),
            selection: Box::new(None),
        });
        assert!(thread_should_show_thinking_status(&thread));

        thread.entries.push(ChatEntry::ToolCallNote {
            id: Uuid::nil(),
            agent_name: "planner".into(),
            tool_name: "web_search".into(),
            brief: "Searching the web".into(),
        });
        assert!(thread_should_show_thinking_status(&thread));

        thread.entries.push(ChatEntry::SystemNote {
            id: Uuid::nil(),
            body: "Source: https://example.com".into(),
        });
        assert!(thread_should_show_thinking_status(&thread));
    }

    #[test]
    fn thinking_status_hides_once_answer_takes_over() {
        let mut streaming = Thread::new("Main");
        streaming.entries.push(ChatEntry::AssistantText {
            id: Uuid::nil(),
            body: String::new(),
            streaming: true,
            agent_name: "planner".into(),
        });
        assert!(thread_should_show_thinking_status(&streaming));

        streaming.entries.push(ChatEntry::AssistantText {
            id: Uuid::nil(),
            body: "I found a workable topology.".into(),
            streaming: true,
            agent_name: "planner".into(),
        });
        assert!(!thread_should_show_thinking_status(&streaming));

        let mut finished = Thread::new("Main");
        finished.entries.push(ChatEntry::AssistantText {
            id: Uuid::nil(),
            body: "I found a workable topology.".into(),
            streaming: false,
            agent_name: "planner".into(),
        });
        assert!(!thread_should_show_thinking_status(&finished));
    }
}
