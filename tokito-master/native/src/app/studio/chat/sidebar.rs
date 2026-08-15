//! Conversation sidebar for the Chat tab.

use crate::app::App;
use tokito_ui::{components as c, icons};
use uuid::Uuid;

use super::model::workshop_thread_id;

pub fn render(app: &mut App, ui: &mut egui::Ui, design_id: Uuid) {
    let tokens = app.ui_tokens;
    app.hydrate_chat_for_design_once(design_id);
    let created_thread = app.chat.ensure_active_persisted(design_id);
    if let Some(new_id) = created_thread {
        app.mark_chat_thread_dirty(new_id);
    }
    let active = app.chat.active[&design_id];

    // Snapshot the row data so the body closure doesn't reborrow `app.chat`.
    // Preview is cleared when it would duplicate the title — auto-title
    // (set in `ChatState::submit`) derives from the first user message, and
    // `last_preview` also walks back to that same message until an assistant
    // turn lands, so the unsuppressed row stacks the title on top of itself.
    let mut threads: Vec<(Uuid, String, String, bool)> = app
        .chat
        .per_design
        .get(&design_id)
        .map(|ts| {
            ts.iter()
                .map(|t| {
                    let preview = t.last_preview().to_string();
                    let preview = if preview_duplicates_title(&t.title, &preview) {
                        String::new()
                    } else {
                        preview
                    };
                    (t.id, t.title.clone(), preview, t.id == active)
                })
                .collect()
        })
        .unwrap_or_default();

    let mut newly_selected: Option<Uuid> = None;
    let mut new_conversation = false;
    let mut collapse = false;
    let mut rename_thread: Option<(Uuid, String)> = None;
    let mut delete_thread: Option<Uuid> = None;

    if let Some(action) = c::conversation_sidebar(ui, &tokens, |ui| {
        for (id, title, preview, selected) in threads.drain(..) {
            let mut row_clicked = false;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let menu_side = 24.0;
                let row_height = 56.0;
                let row_width =
                    (ui.available_width() - menu_side - ui.spacing().item_spacing.x).max(96.0);
                ui.allocate_ui_with_layout(
                    egui::vec2(row_width, row_height),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        let resp =
                            c::thread_row(ui, &tokens, &title, &preview, "", selected, false);
                        if resp.clicked() {
                            row_clicked = true;
                        }
                    },
                );
                ui.allocate_ui_with_layout(
                    egui::vec2(menu_side, row_height),
                    egui::Layout::top_down(egui::Align::Center),
                    |ui| {
                        ui.add_space((row_height - menu_side) * 0.5);
                        c::menu_button(
                            ui,
                            &tokens,
                            ("chat_thread_menu", id),
                            icons::ph::DOTS_THREE_VERTICAL,
                            menu_side,
                            |ui| {
                                if c::menu_item(ui, &tokens, icons::ph::PENCIL_SIMPLE, "Rename") {
                                    rename_thread = Some((id, title.clone()));
                                }
                                if c::menu_item(ui, &tokens, icons::ph::TRASH, "Delete") {
                                    delete_thread = Some(id);
                                }
                            },
                        )
                        .on_hover_text("Conversation options");
                    },
                );
            });
            if row_clicked {
                newly_selected = Some(id);
            }
        }
    }) {
        match action {
            c::SidebarAction::NewConversation => new_conversation = true,
            c::SidebarAction::Collapse => collapse = true,
        }
    }

    if let Some(id) = newly_selected {
        app.chat.active.insert(design_id, id);
    }
    if new_conversation {
        let threads = app.chat.per_design.entry(design_id).or_default();
        let title = format!("Untitled {}", threads.len() + 1);
        let t = super::Thread::new(title);
        let id = t.id;
        threads.push(t);
        app.chat.active.insert(design_id, id);
        app.mark_chat_thread_dirty(id);
    }
    if collapse {
        app.nav.chat_sidebar_open = false;
    }
    if let Some((id, title)) = rename_thread {
        app.begin_chat_thread_rename(id, title);
    }
    if let Some(id) = delete_thread {
        app.delete_chat_thread(design_id, id);
    }
}

/// True when the row preview would just repeat the title — typical for a
/// freshly-submitted thread (title auto-derives from the first user message,
/// `last_preview` returns the first non-blank line of the most-recent text
/// entry, which IS that same user message until the assistant responds).
/// Returning `true` here lets the caller blank the preview slot instead of
/// painting two identical lines on top of each other.
fn preview_duplicates_title(title: &str, preview: &str) -> bool {
    let t = title.trim();
    let p = preview.trim().trim_end_matches('…');
    if p.is_empty() || t.is_empty() {
        return false;
    }
    // Auto-title clips at 48 chars + ellipsis; preview clips at 80; either
    // can be a prefix of the other when the source is the same line.
    let t = t.trim_end_matches('…');
    p == t || p.starts_with(t) || t.starts_with(p)
}

impl App {
    pub(crate) fn begin_chat_thread_rename(&mut self, thread_id: Uuid, title: String) {
        if thread_id == workshop_thread_id() {
            return;
        }
        self.chat_renaming_thread_id = Some(thread_id);
        self.chat_thread_rename_name = title;
    }

    pub(crate) fn show_chat_thread_rename_modal(&mut self, ctx: &egui::Context, design_id: Uuid) {
        let Some(thread_id) = self.chat_renaming_thread_id else {
            return;
        };
        let tokens = self.ui_tokens;
        let mut open = true;
        c::modal(ctx, &tokens, &mut open, "Rename chat", 380.0, |ui| {
            ui.label(
                egui::RichText::new("Name")
                    .small()
                    .strong()
                    .color(tokens.text_2),
            );
            let input_width = ui.available_width();
            c::text_input(
                ui,
                &tokens,
                ("chat_thread_rename", thread_id),
                &mut self.chat_thread_rename_name,
                "Chat title",
                input_width,
            );
            ui.add_space(18.0);
            ui.horizontal(|ui| {
                if c::text_button(ui, &tokens, c::ButtonKind::Primary, "Save", 34.0).clicked() {
                    self.rename_chat_thread(design_id, thread_id);
                }
                ui.add_space(8.0);
                if c::text_button(ui, &tokens, c::ButtonKind::Secondary, "Cancel", 34.0).clicked() {
                    self.chat_renaming_thread_id = None;
                    self.chat_thread_rename_name.clear();
                }
            });
        });
        if !open {
            self.chat_renaming_thread_id = None;
            self.chat_thread_rename_name.clear();
        }
    }

    fn rename_chat_thread(&mut self, design_id: Uuid, thread_id: Uuid) {
        let name = self.chat_thread_rename_name.trim().to_string();
        if name.is_empty() {
            self.set_err("Chat title is required");
            return;
        }
        let Some(thread) = self.chat.thread_mut(design_id, thread_id) else {
            self.chat_renaming_thread_id = None;
            self.chat_thread_rename_name.clear();
            return;
        };
        thread.title = name;
        self.mark_chat_thread_dirty(thread_id);
        self.flush_chat_persistence(Some(design_id));
        self.chat_renaming_thread_id = None;
        self.chat_thread_rename_name.clear();
        self.toast_ok("Chat renamed");
    }

    pub(crate) fn delete_chat_thread(&mut self, design_id: Uuid, thread_id: Uuid) {
        if thread_id == workshop_thread_id() {
            return;
        }

        let created_thread = {
            let Some(threads) = self.chat.per_design.get_mut(&design_id) else {
                return;
            };
            let Some(pos) = threads.iter().position(|t| t.id == thread_id) else {
                return;
            };
            threads.remove(pos);

            if threads.is_empty() {
                let t = super::Thread::new("Main");
                let id = t.id;
                threads.push(t);
                self.chat.active.insert(design_id, id);
                Some(id)
            } else {
                let next_idx = pos.min(threads.len() - 1);
                self.chat.active.insert(design_id, threads[next_idx].id);
                None
            }
        };

        self.chat_dirty.threads.remove(&thread_id);
        self.chat_dirty
            .entries
            .retain(|(dirty_thread_id, _)| *dirty_thread_id != thread_id);
        self.chat_in_flight_text
            .retain(|(dirty_thread_id, _), _| *dirty_thread_id != thread_id);
        self.chat_stale_retries.remove(&thread_id);

        if let Some(id) = created_thread {
            self.mark_chat_thread_dirty(id);
        }

        let pool = self.state.pool.clone();
        match self
            .rt
            .block_on(async { tokito::store::chat_threads::delete_thread(&pool, thread_id).await })
        {
            Ok(()) => {
                self.flush_chat_persistence(Some(design_id));
                self.toast_ok("Chat deleted");
            }
            Err(e) => self.set_err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::preview_duplicates_title;

    /// Identical strings dedup — the classic "row paints title on top of
    /// itself" case from before the fix.
    #[test]
    fn identical_title_and_preview_dedup() {
        assert!(preview_duplicates_title(
            "Design a USB-C PD breakout",
            "Design a USB-C PD breakout"
        ));
    }

    /// Auto-title truncates at 48 chars + "…"; the preview's first line can
    /// be the full untruncated prompt. The dedup must match against the
    /// title's pre-ellipsis prefix.
    #[test]
    fn truncated_title_matches_full_preview() {
        let title = "Design a really really long USB-C PD breakou…";
        let preview = "Design a really really long USB-C PD breakout with three side bands";
        assert!(preview_duplicates_title(title, preview));
    }

    /// Real assistant responses don't dedup — preview survives.
    #[test]
    fn divergent_preview_keeps_preview() {
        assert!(!preview_duplicates_title(
            "Design a USB-C PD breakout",
            "PARTS:"
        ));
    }

    #[test]
    fn empty_preview_never_duplicates() {
        assert!(!preview_duplicates_title("any title", ""));
    }
}
