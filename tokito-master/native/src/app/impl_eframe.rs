impl eframe::App for App {
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if let Route::Studio { design_id } = self.route {
            self.autosave_schematic(design_id, "shutdown");
        }
        self.log_console("Shutting down database...".to_string());
        self.shutdown_database();
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_async_jobs(ctx);
        if self.design_save_debounce > 0.0 {
            self.design_save_debounce -= ctx.input(|i| i.unstable_dt);
            if self.design_save_debounce <= 0.0 {
                if let Route::Studio { design_id } = self.route {
                    if let Some(design) = &self.design {
                        let dirty = self.design_edit_name.trim() != design.name
                            || self.design_edit_desc.trim()
                                != design.description.as_deref().unwrap_or("")
                            || self.design_edit_notes.trim()
                                != design.notes.as_deref().unwrap_or("");
                        if dirty && !self.design_edit_name.trim().is_empty() {
                            self.autosave_design_info(design_id);
                        }
                    }
                }
            }
        }
        tokito_ui::components::toast_overlay(ctx, &self.ui_tokens, &mut self.toasts);

        let tokens = self.ui_tokens;

        // Studio route renders the new app header + top-tab strip.
        // Projects route keeps its in-page hero — no global topbar.
        if matches!(self.route, Route::Studio { .. }) {
            egui::TopBottomPanel::top("studio_header")
                .frame(egui::Frame::none().fill(tokens.bg_chrome))
                .show(ctx, |ui| {
                    crate::app::studio::header::render(self, ui);
                });
            egui::TopBottomPanel::top("studio_top_tabs")
                .frame(egui::Frame::none().fill(tokens.bg_chrome))
                .show(ctx, |ui| {
                    if let Some(action) =
                        crate::app::studio::nav::render_tab_bar(ui, &tokens, self.nav.top_tab)
                    {
                        match action {
                            crate::app::studio::nav::StudioTopAction::Select(tab) => {
                                self.nav.top_tab = tab;
                            }
                            crate::app::studio::nav::StudioTopAction::Export => {
                                self.open_export_modal();
                            }
                        }
                    }
                });
            // Errors and ERC advisories surface through the tokito_ui toast
            // notification system (painted by `toast_overlay`), not an ad-hoc
            // notice strip.
        }

        match self.route {
            Route::Projects => {
                if self.projects_need_refresh {
                    self.projects_need_refresh = false;
                    self.reload_projects();
                }
                // ⌘K / Ctrl+K opens the project/design quick switcher.
                if ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::K)) {
                    self.projects_palette_open = true;
                    self.projects_palette_query.clear();
                }
                self.ui_projects(ctx);
                self.show_projects_palette(ctx);
                self.show_settings_modal(ctx);
                self.show_cloud_signin_dialog(ctx);
            }
            Route::Studio { design_id } => {
                self.show_command_palette(ctx);

                if ctx.input(|i| {
                    i.modifiers.command && i.modifiers.shift && i.key_pressed(egui::Key::P)
                }) {
                    self.command_palette_open = true;
                }

                self.ui_studio(ctx, design_id);

                self.show_export_modal(ctx, design_id);
                self.show_settings_modal(ctx);
                self.show_cloud_signin_dialog(ctx);
                self.show_management_delete_modals(ctx);
                self.show_sheet_delete_modal(ctx);

                self.handle_studio_shortcuts(ctx);
            }
        }
        self.show_companion_conflict_modal(ctx);
    }
}
