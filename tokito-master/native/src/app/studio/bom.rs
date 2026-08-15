use uuid::Uuid;

use crate::app::studio::chrome::TabChrome;
use crate::app::App;

fn offer_price_label(offer: Option<&tokito::models::PartOffer>) -> String {
    offer
        .and_then(|o| o.unit_price_cents.map(|cents| (o.currency.as_str(), cents)))
        .map(|(currency, cents)| format!("{currency} {:.2}", cents as f64 / 100.0))
        .unwrap_or_else(|| "—".into())
}

fn offer_stock_label(offer: Option<&tokito::models::PartOffer>) -> String {
    offer
        .and_then(|o| o.stock_qty)
        .map(|qty| qty.to_string())
        .unwrap_or_else(|| "—".into())
}

impl App {
    pub(crate) fn render_studio_bom_tab(&mut self, ui: &mut egui::Ui, design_id: Uuid) {
        let tokens = self.ui_tokens;
        let chrome = TabChrome::begin(ui, &tokens);

        if self.bom_dirty || self.bom_loaded_for != Some(design_id) {
            self.refresh_bom(design_id);
        }

        let sync_badge = self.bom_sync_status(design_id);
        chrome.header(
            ui,
            "Bill of materials",
            Some("Edit lines here or sync quantities from placed parts"),
        );
        ui.label(
            egui::RichText::new(sync_badge)
                .small()
                .color(chrome.tokens.text_3),
        );

        ui.horizontal(|ui| {
            if tokito_ui::components::text_button(
                ui,
                chrome.tokens,
                tokito_ui::components::ButtonKind::Secondary,
                "Refresh",
                34.0,
            )
            .clicked()
            {
                self.bom_dirty = true;
            }
            if tokito_ui::components::text_button(
                ui,
                chrome.tokens,
                tokito_ui::components::ButtonKind::Secondary,
                "Sync from schematic",
                34.0,
            )
            .clicked()
            {
                self.sync_bom_from_schematic(design_id);
            }
            if tokito_ui::components::text_button(
                ui,
                chrome.tokens,
                tokito_ui::components::ButtonKind::Secondary,
                "Refresh pricing",
                34.0,
            )
            .clicked()
            {
                self.refresh_bom_pricing(design_id);
            }
            if tokito_ui::components::text_button(
                ui,
                chrome.tokens,
                tokito_ui::components::ButtonKind::Secondary,
                "Export CSV",
                34.0,
            )
            .clicked()
            {
                self.export_schematic_file("bom_csv");
            }
            if tokito_ui::components::text_button(
                ui,
                chrome.tokens,
                tokito_ui::components::ButtonKind::Secondary,
                "+ Add line",
                34.0,
            )
            .clicked()
            {
                self.add_empty_bom_line(design_id);
            }
            ui.label(
                egui::RichText::new(format!("{} line(s)", self.bom_lines.len()))
                    .small()
                    .weak()
                    .color(chrome.tokens.text_3),
            );
        });
        ui.add_space(8.0);

        if !self.bom_pricing_warnings.is_empty() {
            ui.label(
                egui::RichText::new(format!(
                    "Pricing refresh: {} warning(s)",
                    self.bom_pricing_warnings.len()
                ))
                .small()
                .color(chrome.tokens.warning),
            );
            egui::ScrollArea::vertical()
                .id_salt("studio_bom_pricing_warnings")
                .max_height(72.0)
                .show(ui, |ui| {
                    for warning in &self.bom_pricing_warnings {
                        ui.label(
                            egui::RichText::new(warning)
                                .small()
                                .color(chrome.tokens.text_3),
                        );
                    }
                });
            ui.add_space(8.0);
        }

        if self.bom_lines.is_empty() {
            chrome.empty(
                ui,
                "No BOM lines yet. Ask Tokito in Chat, sync from schematic, or place catalog parts.",
            );
            return;
        }

        egui::ScrollArea::vertical()
            .id_salt("studio_bom_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Grid::new("bom_grid")
                    .num_columns(7)
                    .spacing([12.0, 8.0])
                    .striped(true)
                    .show(ui, |ui| {
                        tokito_ui::components::sortable_header(
                            ui,
                            chrome.tokens,
                            "MPN",
                            0,
                            &mut self.bom_sort,
                        );
                        tokito_ui::components::sortable_header(
                            ui,
                            chrome.tokens,
                            "Qty",
                            1,
                            &mut self.bom_sort,
                        );
                        tokito_ui::components::sortable_header(
                            ui,
                            chrome.tokens,
                            "Price",
                            2,
                            &mut self.bom_sort,
                        );
                        tokito_ui::components::sortable_header(
                            ui,
                            chrome.tokens,
                            "Stock",
                            3,
                            &mut self.bom_sort,
                        );
                        tokito_ui::components::sortable_header(
                            ui,
                            chrome.tokens,
                            "Notes",
                            4,
                            &mut self.bom_sort,
                        );
                        tokito_ui::components::sortable_header(
                            ui,
                            chrome.tokens,
                            "Part ID",
                            5,
                            &mut self.bom_sort,
                        );
                        ui.label(egui::RichText::new("Actions").small().weak());
                        ui.end_row();

                        let mut rows: Vec<(
                            tokito::models::BomLine,
                            String,
                            Option<tokito::models::PartOffer>,
                        )> = self
                            .bom_lines
                            .iter()
                            .map(|line| {
                                let mpn = self
                                    .part_cache
                                    .get(&line.part_id)
                                    .cloned()
                                    .unwrap_or_else(|| "—".to_string());
                                let offer = self.offer_cache.get(&line.part_id).cloned();
                                (line.clone(), mpn, offer)
                            })
                            .collect();
                        rows.sort_by(|a, b| {
                            if self.bom_sort.dir == tokito_ui::components::SortDir::None {
                                return std::cmp::Ordering::Equal;
                            }
                            let ord = match self.bom_sort.column {
                                0 => a.1.cmp(&b.1),
                                1 => {
                                    a.0.quantity
                                        .partial_cmp(&b.0.quantity)
                                        .unwrap_or(std::cmp::Ordering::Equal)
                                }
                                2 => {
                                    a.2.as_ref()
                                        .and_then(|o| o.unit_price_cents)
                                        .unwrap_or(i64::MAX)
                                        .cmp(
                                            &b.2.as_ref()
                                                .and_then(|o| o.unit_price_cents)
                                                .unwrap_or(i64::MAX),
                                        )
                                }
                                3 => {
                                    a.2.as_ref()
                                        .and_then(|o| o.stock_qty)
                                        .unwrap_or(-1)
                                        .cmp(&b.2.as_ref().and_then(|o| o.stock_qty).unwrap_or(-1))
                                }
                                4 => {
                                    a.0.notes
                                        .as_deref()
                                        .unwrap_or("")
                                        .cmp(b.0.notes.as_deref().unwrap_or(""))
                                }
                                5 => a.0.part_id.cmp(&b.0.part_id),
                                _ => std::cmp::Ordering::Equal,
                            };
                            match self.bom_sort.dir {
                                tokito_ui::components::SortDir::Asc => ord,
                                tokito_ui::components::SortDir::Desc => ord.reverse(),
                                tokito_ui::components::SortDir::None => std::cmp::Ordering::Equal,
                            }
                        });

                        for (line, mpn, offer) in rows {
                            ui.label(egui::RichText::new(mpn).small());

                            let mut qty = line.quantity;
                            let qty_resp = ui.add(
                                egui::DragValue::new(&mut qty)
                                    .speed(0.1)
                                    .range(0.01..=1_000_000.0),
                            );

                            let mut notes = line.notes.clone().unwrap_or_default();
                            ui.label(
                                egui::RichText::new(offer_price_label(offer.as_ref())).small(),
                            );
                            ui.label(
                                egui::RichText::new(offer_stock_label(offer.as_ref())).small(),
                            );
                            let notes_resp =
                                ui.add(egui::TextEdit::singleline(&mut notes).desired_width(120.0));

                            ui.monospace(
                                egui::RichText::new(line.part_id.to_string()).small().weak(),
                            );

                            let (save_clicked, delete_clicked) = ui
                                .horizontal(|ui| {
                                    let save_clicked = tokito_ui::components::text_button(
                                        ui,
                                        chrome.tokens,
                                        tokito_ui::components::ButtonKind::Secondary,
                                        "Save",
                                        34.0,
                                    )
                                    .clicked();
                                    let delete_clicked = tokito_ui::components::text_button(
                                        ui,
                                        chrome.tokens,
                                        tokito_ui::components::ButtonKind::Secondary,
                                        "Del",
                                        34.0,
                                    )
                                    .clicked();
                                    (save_clicked, delete_clicked)
                                })
                                .inner;
                            if delete_clicked {
                                let lid = line.id;
                                let res = self.rt.block_on(async {
                                    tokito::store::bom::delete_line(&self.pool, lid).await
                                });
                                match res {
                                    Ok(()) => self.bom_dirty = true,
                                    Err(e) => self.set_err(e.to_string()),
                                }
                            }

                            if save_clicked || qty_resp.lost_focus() || notes_resp.lost_focus() {
                                let qty_changed = (qty - line.quantity).abs() > f64::EPSILON;
                                let notes_changed = notes != line.notes.clone().unwrap_or_default();
                                if save_clicked || qty_changed || notes_changed {
                                    let line_id = line.id;
                                    let notes_ref = if notes.is_empty() {
                                        None
                                    } else {
                                        Some(notes.as_str())
                                    };
                                    let res = self.rt.block_on(async {
                                        tokito::store::bom::patch_line(
                                            &self.pool,
                                            line_id,
                                            Some(qty),
                                            notes_ref,
                                        )
                                        .await
                                    });
                                    match res {
                                        Ok(_) => self.bom_dirty = true,
                                        Err(e) => self.set_err(e.to_string()),
                                    }
                                }
                            }
                            ui.end_row();
                        }
                    });
            });
    }
}
