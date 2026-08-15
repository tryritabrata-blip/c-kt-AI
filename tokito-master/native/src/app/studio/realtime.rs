//! Desktop ownership of the always-on Companion session.
//!
//! Workers only touch the transport/store and send immutable events. All
//! database/editor/chat mutation stays on the egui thread through `App`.

use eframe::egui;
use std::sync::{mpsc, Arc};
use tokio::sync::{mpsc as tokio_mpsc, watch};
use uuid::Uuid;

use tokito::services::realtime_sync::{
    self, SyncCommand, SyncError, SyncEvent, SyncResource, SyncStateStore, SyncStatus,
};

#[derive(Debug, Clone)]
pub(crate) struct DesktopConflict {
    pub command: SyncCommand,
    pub current_version: u64,
    pub current_payload: serde_json::Value,
}

use crate::app::{App, Route};

#[derive(Debug)]
pub(crate) enum DesktopSyncEvent {
    Status(SyncStatus),
    Bootstrap(Vec<SyncResource>),
    Remote(SyncEvent),
    Conflict(DesktopConflict),
    Error(String),
}

pub(crate) struct RealtimeHandle {
    stop: watch::Sender<bool>,
    wake: tokio_mpsc::UnboundedSender<()>,
    store: Arc<SyncStateStore>,
    pub(crate) device_id: String,
}

impl RealtimeHandle {
    fn start(
        runtime: &tokio::runtime::Runtime,
        base: String,
        token: String,
        device_id: String,
        state_path: std::path::PathBuf,
        ctx: egui::Context,
    ) -> Result<(Self, mpsc::Receiver<DesktopSyncEvent>), SyncError> {
        let store = Arc::new(SyncStateStore::open(&state_path)?);
        let (ui_tx, ui_rx) = mpsc::channel();
        let (stop_tx, stop_rx) = watch::channel(false);
        let (wake_tx, wake_rx) = tokio_mpsc::unbounded_channel();
        runtime.spawn(run_session(
            base,
            token,
            device_id.clone(),
            Arc::clone(&store),
            ui_tx,
            stop_tx.clone(),
            stop_rx,
            wake_rx,
            ctx,
        ));
        Ok((
            Self {
                stop: stop_tx,
                wake: wake_tx,
                store,
                device_id,
            },
            ui_rx,
        ))
    }

    pub(crate) fn queue(
        &self,
        project_id: Uuid,
        design_id: Option<Uuid>,
        resource: &str,
        payload: serde_json::Value,
    ) -> Result<(), SyncError> {
        let queued = self.store.enqueue(
            &self.device_id,
            &project_id.to_string(),
            design_id.as_ref().map(|id| id.to_string()).as_deref(),
            resource,
            payload,
        )?;
        if queued.is_some() {
            let _ = self.wake.send(());
        }
        Ok(())
    }

    pub(crate) fn stop(&self) {
        let _ = self.stop.send(true);
    }

    pub(crate) fn resolve_conflict(
        &self,
        command_id: &str,
        keep_local: bool,
    ) -> Result<(), SyncError> {
        self.store.resolve_conflict(command_id, keep_local)?;
        if keep_local {
            let _ = self.wake.send(());
        }
        Ok(())
    }

    fn resources(&self, project_id: Uuid) -> Result<Vec<SyncResource>, SyncError> {
        self.store.resources(Some(&project_id.to_string()))
    }
}

impl Drop for RealtimeHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_session(
    base: String,
    token: String,
    device_id: String,
    store: Arc<SyncStateStore>,
    ui_tx: mpsc::Sender<DesktopSyncEvent>,
    stop_tx: watch::Sender<bool>,
    stop_rx: watch::Receiver<bool>,
    wake_rx: tokio_mpsc::UnboundedReceiver<()>,
    ctx: egui::Context,
) {
    let result = async {
        realtime_sync::register_device(&base, &token, &device_id, "Tokito desktop").await?;
        let cursor = store.cursor()?;
        let cursor = if cursor == 0 {
            let bootstrap = realtime_sync::bootstrap(&base, &token).await?;
            store.apply_bootstrap(&bootstrap)?;
            send_ui(
                &ui_tx,
                DesktopSyncEvent::Bootstrap(bootstrap.resources),
                &ctx,
            );
            bootstrap.cursor
        } else {
            cursor
        };

        let stream_store = Arc::clone(&store);
        let stream_tx = ui_tx.clone();
        let stream_ctx = ctx.clone();
        let status_tx = ui_tx.clone();
        let status_ctx = ctx.clone();
        let stream = realtime_sync::run_event_stream(
            &base,
            &token,
            cursor,
            stop_rx.clone(),
            move |event| {
                stream_store.apply_event(&event)?;
                send_ui(&stream_tx, DesktopSyncEvent::Remote(event), &stream_ctx);
                Ok(())
            },
            move |status| send_ui(&status_tx, DesktopSyncEvent::Status(status), &status_ctx),
        );
        let outbox = run_outbox(
            &base,
            &token,
            store,
            ui_tx.clone(),
            stop_rx,
            wake_rx,
            ctx.clone(),
        );
        tokio::pin!(stream);
        tokio::pin!(outbox);
        tokio::select! {
            result = &mut stream => result,
            result = &mut outbox => result,
        }
    }
    .await;
    let _ = stop_tx.send(true);
    if let Err(error) = result {
        send_ui(&ui_tx, DesktopSyncEvent::Error(error.to_string()), &ctx);
    }
    send_ui(&ui_tx, DesktopSyncEvent::Status(SyncStatus::Stopped), &ctx);
}

async fn run_outbox(
    base: &str,
    token: &str,
    store: Arc<SyncStateStore>,
    ui_tx: mpsc::Sender<DesktopSyncEvent>,
    mut stop: watch::Receiver<bool>,
    mut wake: tokio_mpsc::UnboundedReceiver<()>,
    ctx: egui::Context,
) -> Result<(), SyncError> {
    let mut interval = tokio::time::interval(std::time::Duration::from_secs(2));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        for command in store.pending()? {
            match realtime_sync::submit(base, token, &command).await {
                Ok(event) => store.apply_ack(&event)?,
                Err(SyncError::Conflict {
                    current_version,
                    current_payload,
                }) => {
                    store.mark_conflict(&command.command_id, current_version, &current_payload)?;
                    send_ui(
                        &ui_tx,
                        DesktopSyncEvent::Conflict(DesktopConflict {
                            command,
                            current_version,
                            current_payload: serde_json::from_str(&current_payload)
                                .unwrap_or(serde_json::Value::Null),
                        }),
                        &ctx,
                    );
                }
                Err(SyncError::Unauthorized) => return Err(SyncError::Unauthorized),
                Err(SyncError::Network(_) | SyncError::Unexpected) => break,
                Err(error) => return Err(error),
            }
        }
        tokio::select! {
            _ = interval.tick() => {},
            value = wake.recv() => if value.is_none() { return Ok(()); },
            changed = stop.changed() => if changed.is_err() || *stop.borrow() { return Ok(()); },
        }
    }
}

fn send_ui(tx: &mpsc::Sender<DesktopSyncEvent>, event: DesktopSyncEvent, ctx: &egui::Context) {
    if tx.send(event).is_ok() {
        ctx.request_repaint();
    }
}

impl App {
    pub(crate) fn ensure_companion_realtime(&mut self, ctx: &egui::Context) {
        if !self.settings_file.cloud.is_signed_in() {
            if let Some(handle) = self.companion_realtime.take() {
                handle.stop();
            }
            self.companion_realtime_rx = None;
            self.companion_realtime_status = SyncStatus::Stopped;
            return;
        }
        if self.companion_realtime.is_some() {
            return;
        }
        let email = self
            .settings_file
            .cloud
            .cloud_email
            .trim()
            .to_ascii_lowercase();
        let installation = format!(
            "tokito-desktop:{}:{}",
            email,
            tokito::paths::app_data_root().display()
        );
        let device_id = Uuid::new_v5(&Uuid::NAMESPACE_URL, installation.as_bytes()).to_string();
        match RealtimeHandle::start(
            &self.rt,
            self.settings_file.cloud.base_url.clone(),
            self.settings_file.cloud.cloud_token.clone(),
            device_id,
            tokito::paths::app_data_root().join("companion-sync.sqlite3"),
            ctx.clone(),
        ) {
            Ok((handle, rx)) => {
                self.companion_realtime = Some(handle);
                self.companion_realtime_rx = Some(rx);
                self.companion_realtime_status = SyncStatus::Connecting;
            }
            Err(error) => self.set_err(format!("Companion sync could not start: {error}")),
        }
    }

    pub(crate) fn poll_companion_realtime(&mut self, ctx: &egui::Context) {
        let mut events = Vec::new();
        if let Some(rx) = &self.companion_realtime_rx {
            while let Ok(event) = rx.try_recv() {
                events.push(event);
            }
        }
        for event in events {
            match event {
                DesktopSyncEvent::Status(status) => {
                    let was = self.companion_realtime_status;
                    self.companion_realtime_status = status;
                    if status == SyncStatus::Live && was != SyncStatus::Live {
                        self.publish_project_catalog();
                        if let Route::Studio { design_id } = self.route {
                            self.publish_design_resources(design_id);
                        }
                        self.reconcile_dsvire_jobs(ctx);
                    }
                }
                DesktopSyncEvent::Bootstrap(mut resources) => {
                    self.companion_live_replayed_for = None;
                    resources.sort_by_key(|resource| resource_priority(&resource.resource));
                    for resource in resources {
                        self.apply_remote_resource(resource, false, ctx);
                    }
                }
                DesktopSyncEvent::Remote(event) => {
                    let own = self
                        .companion_realtime
                        .as_ref()
                        .is_some_and(|handle| handle.device_id == event.actor_device_id);
                    if !own {
                        self.apply_remote_resource(
                            SyncResource {
                                project_id: event.project_id,
                                design_id: event.design_id,
                                resource: event.resource,
                                version: event.version,
                                payload: event.payload,
                            },
                            true,
                            ctx,
                        );
                    }
                }
                DesktopSyncEvent::Conflict(conflict) => {
                    self.set_err(format!(
                        "Companion {} changed on another device; choose which version to keep",
                        conflict.command.resource
                    ));
                    self.companion_conflicts.push(conflict);
                }
                DesktopSyncEvent::Error(message) => {
                    self.set_err(format!("Companion sync: {message}"));
                }
            }
        }
        if let Some(project_id) = self.active_project_id {
            if self.companion_live_replayed_for != Some(project_id) {
                self.apply_cached_companion_live_resources(project_id, ctx);
                self.companion_live_replayed_for = Some(project_id);
            }
        } else {
            self.companion_live_replayed_for = None;
        }
    }

    pub(crate) fn show_companion_conflict_modal(&mut self, ctx: &egui::Context) {
        let Some(conflict) = self.companion_conflicts.first().cloned() else {
            return;
        };
        #[derive(Clone, Copy)]
        enum Choice {
            Server,
            Local,
        }
        let tokens = self.ui_tokens;
        let mut open = true;
        let mut choice = None;
        tokito_ui::components::modal(
            ctx,
            &tokens,
            &mut open,
            "Resolve Companion conflict",
            460.0,
            |ui| {
                ui.label(format!(
                    "{} changed on another device while this desktop had a queued edit.",
                    conflict.command.resource
                ));
                ui.label(
                    egui::RichText::new(format!(
                        "Project {} · server version {}",
                        conflict.command.project_id, conflict.current_version
                    ))
                    .small()
                    .color(tokens.text_3),
                );
                ui.add_space(tokens.space_4);
                ui.horizontal(|ui| {
                    if tokito_ui::components::text_button(
                        ui,
                        &tokens,
                        tokito_ui::components::ButtonKind::Secondary,
                        "Use server version",
                        34.0,
                    )
                    .clicked()
                    {
                        choice = Some(Choice::Server);
                    }
                    if tokito_ui::components::text_button(
                        ui,
                        &tokens,
                        tokito_ui::components::ButtonKind::Primary,
                        "Keep local version",
                        34.0,
                    )
                    .clicked()
                    {
                        choice = Some(Choice::Local);
                    }
                });
            },
        );
        let Some(choice) = choice else {
            return;
        };
        let keep_local = matches!(choice, Choice::Local);
        let resolved = self
            .companion_realtime
            .as_ref()
            .map(|handle| handle.resolve_conflict(&conflict.command.command_id, keep_local));
        match resolved {
            Some(Ok(())) => {
                self.companion_conflicts.remove(0);
                if !keep_local {
                    self.apply_remote_resource(
                        SyncResource {
                            project_id: conflict.command.project_id,
                            design_id: conflict.command.design_id,
                            resource: conflict.command.resource,
                            version: conflict.current_version,
                            payload: conflict.current_payload,
                        },
                        true,
                        ctx,
                    );
                }
            }
            Some(Err(error)) => self.set_err(format!("Could not resolve sync conflict: {error}")),
            None => self.set_err("Companion sync stopped before conflict resolution"),
        }
    }

    pub(crate) fn queue_sync_resource(
        &mut self,
        project_id: Uuid,
        design_id: Option<Uuid>,
        resource: &str,
        payload: serde_json::Value,
    ) {
        if let Some(handle) = &self.companion_realtime {
            if let Err(error) = handle.queue(project_id, design_id, resource, payload) {
                self.set_err(format!("Could not queue Companion {resource}: {error}"));
            }
        }
    }

    pub(crate) fn publish_project_catalog(&mut self) {
        let projects = self.projects.clone();
        for project in projects {
            self.queue_sync_resource(
                project.id,
                None,
                "project",
                serde_json::json!({
                    "id": project.id,
                    "name": project.name,
                    "slug": project.slug,
                    "updated_at": project.updated_at.to_rfc3339(),
                }),
            );
        }
    }

    pub(crate) fn publish_design_resources(&mut self, design_id: Uuid) {
        let Some(project_id) = self
            .active_project_id
            .or_else(|| self.design.as_ref().and_then(|d| d.project_id))
        else {
            return;
        };
        let Some(design) = self.design.clone().filter(|design| design.id == design_id) else {
            return;
        };
        let document = self
            .studio_document
            .clone()
            .unwrap_or_else(|| self.graph_to_document());
        let sheet_count = document.sheets.len().max(1);
        self.queue_sync_resource(
            project_id,
            Some(design_id),
            "design",
            serde_json::json!({
                "id": design.id, "name": design.name, "description": design.description,
                "notes": design.notes, "sheet_count": sheet_count,
                "updated_at": design.updated_at.to_rfc3339(),
            }),
        );
        if let Ok(payload) = serde_json::to_value(&document) {
            self.queue_sync_resource(project_id, Some(design_id), "schematic", payload);
        }
        self.publish_bom_resource(project_id, design_id);
        self.publish_chat_resources(project_id, design_id);
    }

    pub(crate) fn publish_bom_resource(&mut self, project_id: Uuid, design_id: Uuid) {
        let rows = self
            .rt
            .block_on(tokito::store::bom::list_for_design(&self.pool, design_id));
        let Ok(rows) = rows else {
            return;
        };
        let part_ids = rows.iter().map(|line| line.part_id).collect::<Vec<_>>();
        let parts = self
            .rt
            .block_on(tokito::store::parts::get_by_ids(&self.pool, &part_ids))
            .unwrap_or_default();
        for part in parts.values() {
            self.part_cache.insert(part.id, part.mpn.clone());
        }
        let lines = rows.into_iter().enumerate().map(|(index, line)| serde_json::json!({
            "id": line.id, "design_id": line.design_id, "part_id": line.part_id,
            "quantity": line.quantity, "sort_order": line.sort_order, "notes": line.notes,
            "updated_at": line.updated_at.to_rfc3339(),
            "ref": format!("L{}", index + 1),
            "value": self.part_cache.get(&line.part_id).cloned().unwrap_or_else(|| line.part_id.to_string()),
            "footprint": "", "qty": line.quantity.round().max(0.0) as i64,
        })).collect::<Vec<_>>();
        self.queue_sync_resource(
            project_id,
            Some(design_id),
            "bom",
            serde_json::json!({"lines": lines}),
        );
    }

    pub(crate) fn publish_chat_resources(&mut self, project_id: Uuid, design_id: Uuid) {
        self.hydrate_chat_for_design_once(design_id);
        let threads = self
            .chat
            .per_design
            .get(&design_id)
            .cloned()
            .unwrap_or_default();
        let mut messages = Vec::new();
        let mut suggestions = Vec::new();
        for thread in &threads {
            for entry in &thread.entries {
                match entry {
                    super::chat::ChatEntry::UserMessage { id, body, .. } => messages.push(serde_json::json!({"id":id,"thread_id":thread.id,"role":"user","content":body})),
                    super::chat::ChatEntry::AssistantText { id, body, streaming, agent_name } => messages.push(serde_json::json!({"id":id,"thread_id":thread.id,"role":"assistant","content":body,"streaming":streaming,"agent_name":agent_name})),
                    super::chat::ChatEntry::SuggestionCard { id, turn_id, payload, status, .. } => suggestions.push(serde_json::json!({
                        "id": id, "thread_id": thread.id, "turn_id": turn_id,
                        "kind": match payload { tokito::services::runner::SuggestionPayload::Schematic(_) => "schematic_edits", tokito::services::runner::SuggestionPayload::Bom(_) => "bom_edits" },
                        "title": "Tokito suggestion", "summary": "Review proposed design changes",
                        "payload": payload, "status": suggestion_status(status),
                    })),
                    _ => {}
                }
            }
        }
        self.queue_sync_resource(
            project_id,
            Some(design_id),
            "chat",
            serde_json::json!({"messages":messages}),
        );
        self.queue_sync_resource(
            project_id,
            Some(design_id),
            "suggestions",
            serde_json::json!({"items":suggestions}),
        );
    }

    fn apply_remote_resource(&mut self, resource: SyncResource, live: bool, ctx: &egui::Context) {
        let Ok(project_id) = Uuid::parse_str(&resource.project_id) else {
            return;
        };
        let design_id = resource
            .design_id
            .as_deref()
            .and_then(|value| Uuid::parse_str(value).ok());
        // A project may own an isolated embedded Postgres cluster. Never
        // apply its design-scoped data through whichever project pool happens
        // to be active; the durable cache is replayed after that project is
        // opened and its correct pool is connected.
        if design_id.is_some() && self.active_project_id != Some(project_id) {
            return;
        }
        match (resource.resource.as_str(), design_id) {
            ("project", None) => {
                if resource
                    .payload
                    .get("deleted")
                    .and_then(|value| value.as_bool())
                    == Some(true)
                {
                    self.delete_project_confirmed(project_id);
                    return;
                }
                if let Some(name) = resource
                    .payload
                    .get("name")
                    .and_then(|value| value.as_str())
                {
                    let result = if self
                        .rt
                        .block_on(tokito::store::projects::get(&self.global_pool, project_id))
                        .is_ok()
                    {
                        self.rt.block_on(tokito::store::projects::patch(
                            &self.global_pool,
                            project_id,
                            tokito::models::PatchProject {
                                name: Some(name.into()),
                            },
                        ))
                    } else {
                        self.rt.block_on(tokito::store::projects::create_with_id(
                            &self.global_pool,
                            project_id,
                            tokito::models::CreateProject { name: name.into() },
                        ))
                    };
                    if result.is_ok() {
                        self.projects_need_refresh = true;
                    }
                }
            }
            ("design", Some(design_id)) => {
                if resource
                    .payload
                    .get("deleted")
                    .and_then(|value| value.as_bool())
                    == Some(true)
                {
                    self.delete_design_confirmed(design_id);
                } else {
                    self.apply_remote_design(project_id, design_id, &resource.payload)
                }
            }
            ("schematic", Some(design_id)) => {
                self.apply_remote_schematic(design_id, &resource.payload)
            }
            ("bom", Some(design_id)) => self.apply_remote_bom(design_id, &resource.payload),
            ("chat", Some(design_id)) if live => {
                self.apply_remote_chat(design_id, &resource.payload, ctx)
            }
            ("suggestions", Some(design_id)) if live => {
                self.apply_remote_suggestions(design_id, &resource.payload, ctx)
            }
            ("dsvire_jobs", Some(_)) => self.apply_dsvire_jobs(&resource.payload),
            _ => {}
        }
    }

    pub(crate) fn apply_cached_companion_project(&mut self, project_id: Uuid) {
        let mut resources = self
            .companion_realtime
            .as_ref()
            .and_then(|handle| handle.resources(project_id).ok())
            .unwrap_or_default();
        resources.sort_by_key(|resource| resource_priority(&resource.resource));
        for resource in resources {
            let design_id = resource
                .design_id
                .as_deref()
                .and_then(|value| Uuid::parse_str(value).ok());
            match (resource.resource.as_str(), design_id) {
                ("design", Some(design_id)) => {
                    if resource
                        .payload
                        .get("deleted")
                        .and_then(|value| value.as_bool())
                        == Some(true)
                    {
                        self.delete_design_confirmed(design_id);
                    } else {
                        self.apply_remote_design(project_id, design_id, &resource.payload)
                    }
                }
                ("schematic", Some(design_id)) => {
                    self.apply_remote_schematic(design_id, &resource.payload)
                }
                ("bom", Some(design_id)) => self.apply_remote_bom(design_id, &resource.payload),
                ("dsvire_jobs", Some(_)) => self.apply_dsvire_jobs(&resource.payload),
                _ => {}
            }
        }
    }

    fn apply_cached_companion_live_resources(&mut self, project_id: Uuid, ctx: &egui::Context) {
        let resources = self
            .companion_realtime
            .as_ref()
            .and_then(|handle| handle.resources(project_id).ok())
            .unwrap_or_default();
        for resource in resources {
            let design_id = resource
                .design_id
                .as_deref()
                .and_then(|value| Uuid::parse_str(value).ok());
            match (resource.resource.as_str(), design_id) {
                ("chat", Some(design_id)) => {
                    self.apply_remote_chat(design_id, &resource.payload, ctx)
                }
                ("suggestions", Some(design_id)) => {
                    self.apply_remote_suggestions(design_id, &resource.payload, ctx)
                }
                ("dsvire_jobs", Some(_)) => self.apply_dsvire_jobs(&resource.payload),
                _ => {}
            }
        }
    }

    fn apply_dsvire_jobs(&mut self, payload: &serde_json::Value) {
        let Some(jobs) = payload.get("jobs").and_then(serde_json::Value::as_object) else {
            tracing::warn!("ignored malformed dsvire_jobs realtime resource");
            return;
        };
        for value in jobs.values() {
            match serde_json::from_value::<tokito::services::dsvire::Job>(value.clone()) {
                Ok(job) => {
                    let replace = self
                        .dsvire_jobs
                        .get(&job.id)
                        .is_none_or(|current| job.updated_at >= current.updated_at);
                    if !replace {
                        continue;
                    }
                    if job.status == "succeeded" {
                        self.add_mpn_status =
                            format!("{} indexed successfully. Resolve & place it now.", job.mpn);
                    } else if job.is_terminal() {
                        self.add_mpn_status = job.error_detail.clone().unwrap_or_else(|| {
                            format!("{} indexing ended as {}.", job.mpn, job.status)
                        });
                    } else {
                        self.add_mpn_status = format!("Indexing {}: {}.", job.mpn, job.stage);
                    }
                    self.dsvire_jobs.insert(job.id.clone(), job);
                }
                Err(error) => tracing::warn!(%error, "ignored malformed DS-ViRe job snapshot"),
            }
        }
    }

    pub(crate) fn companion_has_design_resource(&self, design_id: Uuid) -> bool {
        let Some(project_id) = self.active_project_id else {
            return false;
        };
        self.companion_realtime
            .as_ref()
            .and_then(|handle| handle.resources(project_id).ok())
            .is_some_and(|resources| {
                resources.iter().any(|resource| {
                    resource.resource == "design"
                        && resource.design_id.as_deref() == Some(&design_id.to_string())
                })
            })
    }

    fn apply_remote_design(
        &mut self,
        project_id: Uuid,
        design_id: Uuid,
        payload: &serde_json::Value,
    ) {
        if self
            .rt
            .block_on(tokito::store::designs::get(&self.pool, design_id))
            .is_err()
        {
            let name = payload
                .get("name")
                .and_then(|value| value.as_str())
                .unwrap_or("New design")
                .to_owned();
            let description = payload
                .get("description")
                .and_then(|value| value.as_str())
                .map(str::to_owned);
            if self
                .rt
                .block_on(tokito::store::designs::create_with_id(
                    &self.pool,
                    design_id,
                    tokito::models::CreateDesign {
                        name,
                        description,
                        project_id: Some(project_id),
                    },
                    self.user_id,
                ))
                .is_err()
            {
                return;
            }
            self.projects_need_refresh = true;
        }
        let patch = tokito::models::PatchDesign {
            name: payload
                .get("name")
                .and_then(|value| value.as_str())
                .map(str::to_owned),
            description: payload
                .get("description")
                .and_then(|value| value.as_str())
                .map(str::to_owned),
            notes: payload
                .get("notes")
                .and_then(|value| value.as_str())
                .map(str::to_owned),
        };
        if let Ok(design) = self
            .rt
            .block_on(tokito::store::designs::patch(&self.pool, design_id, patch))
        {
            if self
                .design
                .as_ref()
                .is_some_and(|current| current.id == design_id)
            {
                self.design_edit_name = design.name.clone();
                self.design_edit_desc = design.description.clone().unwrap_or_default();
                self.design_edit_notes = design.notes.clone().unwrap_or_default();
                self.design = Some(design);
            }
        }
    }

    fn apply_remote_schematic(&mut self, design_id: Uuid, payload: &serde_json::Value) {
        let Ok(document) =
            serde_json::from_value::<tokito::models::SchematicDocument>(payload.clone())
        else {
            return;
        };
        let is_current =
            matches!(self.route, Route::Studio { design_id: current } if current == design_id);
        if is_current && self.studio_dirty {
            self.set_err("A Companion schematic edit arrived while local canvas edits were unsaved; local work was kept".to_string());
            self.publish_design_resources(design_id);
            return;
        }
        let (body, _) = document.to_replace_schematic();
        if self
            .rt
            .block_on(tokito::store::schematic::replace_with_document(
                &self.pool, design_id, body, &document,
            ))
            .is_ok()
            && is_current
        {
            // A remote document that fails to become canonical already
            // toasted the error and left the canvas empty; don't follow it
            // with a success message (tokito#327).
            if self.apply_document_to_canvas(document) {
                self.studio_dirty = false;
                self.toast_ok("Schematic updated from Companion");
            }
        }
    }

    fn apply_remote_bom(&mut self, design_id: Uuid, payload: &serde_json::Value) {
        let Some(lines) = payload.get("lines").and_then(|value| value.as_array()) else {
            return;
        };
        let pool = self.pool.clone();
        let lines = lines.clone();
        let inputs = self.rt.block_on(async move {
            let mut inputs = Vec::new();
            for line in lines {
                let Some(raw_part_id) = line.get("part_id").and_then(|value| value.as_str()) else {
                    continue;
                };
                let Ok(mut part_id) = Uuid::parse_str(raw_part_id) else {
                    continue;
                };
                let quantity = line
                    .get("qty")
                    .and_then(|value| value.as_f64())
                    .or_else(|| line.get("quantity").and_then(|value| value.as_f64()))
                    .unwrap_or(1.0);
                // Quantity zero is the mobile delete gesture; don't send an
                // invalid zero-quantity row through BOM validation.
                if quantity <= 0.0 {
                    continue;
                }
                if let Some(requested_mpn) = line
                    .get("value")
                    .and_then(|value| value.as_str())
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                {
                    if let Ok(current) = tokito::store::parts::get_by_id(&pool, part_id).await {
                        if !current.mpn.eq_ignore_ascii_case(requested_mpn) {
                            if let Ok(swapped) = tokito::store::parts::find_or_create(
                                &pool,
                                current.manufacturer_id,
                                requested_mpn,
                                current.description.clone(),
                                current.package_name.clone(),
                            )
                            .await
                            {
                                part_id = swapped.id;
                            }
                        }
                    }
                }
                let sort_order = line
                    .get("sort_order")
                    .and_then(|value| value.as_i64())
                    .unwrap_or(inputs.len() as i64) as i32;
                inputs.push(tokito::models::BomLineInput {
                    part_id,
                    quantity,
                    sort_order,
                    notes: line
                        .get("notes")
                        .and_then(|value| value.as_str())
                        .map(str::to_owned),
                });
            }
            inputs
        });
        let body = tokito::models::ReplaceBom { lines: inputs };
        if self
            .rt
            .block_on(tokito::store::bom::replace_validated(
                &self.pool, design_id, body,
            ))
            .is_ok()
        {
            self.bom_dirty = true;
            self.toast_ok("BOM updated from Companion");
        }
    }

    fn apply_remote_chat(
        &mut self,
        design_id: Uuid,
        payload: &serde_json::Value,
        ctx: &egui::Context,
    ) {
        let Some(messages) = payload.get("messages").and_then(|value| value.as_array()) else {
            return;
        };
        self.hydrate_chat_for_design_once(design_id);
        let existing = self
            .chat
            .per_design
            .get(&design_id)
            .into_iter()
            .flat_map(|threads| threads.iter())
            .flat_map(|thread| thread.entries.iter())
            .map(|entry| entry.id())
            .collect::<std::collections::HashSet<_>>();
        for message in messages {
            if message.get("role").and_then(|value| value.as_str()) != Some("user") {
                continue;
            }
            let external = message
                .get("id")
                .and_then(|value| value.as_str())
                .unwrap_or("");
            let stable_id = Uuid::parse_str(external).unwrap_or_else(|_| {
                Uuid::new_v5(
                    &Uuid::NAMESPACE_URL,
                    format!("companion-chat:{design_id}:{external}").as_bytes(),
                )
            });
            if existing.contains(&stable_id) {
                continue;
            }
            let Some(body) = message
                .get("content")
                .and_then(|value| value.as_str())
                .map(str::to_owned)
            else {
                continue;
            };
            let thread_id = self.chat.ensure_active(design_id);
            self.chat.active_thread_mut(design_id).entries.push(
                super::chat::ChatEntry::UserMessage {
                    id: stable_id,
                    body,
                    references: vec![],
                    selection: Box::new(None),
                },
            );
            self.mark_chat_thread_dirty(thread_id);
            self.mark_chat_entry_dirty(thread_id, stable_id);
            self.flush_chat_persistence(Some(design_id));
            self.spawn_chat_run(design_id, thread_id, ctx);
        }
    }

    fn apply_remote_suggestions(
        &mut self,
        design_id: Uuid,
        payload: &serde_json::Value,
        ctx: &egui::Context,
    ) {
        let Some(items) = payload.get("items").and_then(|value| value.as_array()) else {
            return;
        };
        self.hydrate_chat_for_design_once(design_id);
        for item in items {
            let Some(status) = item.get("status").and_then(|value| value.as_str()) else {
                continue;
            };
            if !matches!(status, "approved" | "rejected") {
                continue;
            }
            let Some(entry_id) = item
                .get("id")
                .and_then(|value| value.as_str())
                .and_then(|value| Uuid::parse_str(value).ok())
            else {
                continue;
            };
            let Some(thread_id) = item
                .get("thread_id")
                .and_then(|value| value.as_str())
                .and_then(|value| Uuid::parse_str(value).ok())
            else {
                continue;
            };
            let current = self
                .chat
                .thread_mut(design_id, thread_id)
                .and_then(|thread| thread.entries.iter().find(|entry| entry.id() == entry_id))
                .and_then(|entry| match entry {
                    super::chat::ChatEntry::SuggestionCard {
                        payload, status, ..
                    } => Some((payload.clone(), status.clone())),
                    _ => None,
                });
            let Some((suggestion, current_status)) = current else {
                continue;
            };
            if current_status != super::chat::SuggestionStatus::Pending {
                continue;
            }
            if status == "rejected" {
                if let Some(super::chat::ChatEntry::SuggestionCard { status, .. }) = self
                    .chat
                    .thread_mut(design_id, thread_id)
                    .and_then(|thread| {
                        thread
                            .entries
                            .iter_mut()
                            .find(|entry| entry.id() == entry_id)
                    })
                {
                    *status = super::chat::SuggestionStatus::Discarded;
                }
                self.mark_chat_entry_dirty(thread_id, entry_id);
                self.flush_chat_persistence(Some(design_id));
                continue;
            }

            let op_count = match &suggestion {
                tokito::services::runner::SuggestionPayload::Schematic(batch) => batch.ops.len(),
                tokito::services::runner::SuggestionPayload::Bom(batch) => batch.ops.len(),
            };
            let previous_route = self.route;
            let switched = !matches!(previous_route, Route::Studio { design_id: current } if current == design_id);
            if switched {
                self.open_design(design_id);
            }
            if matches!(self.route, Route::Studio { design_id: current } if current == design_id) {
                self.apply_chat_suggestion(
                    design_id,
                    thread_id,
                    entry_id,
                    &vec![true; op_count],
                    ctx,
                );
            }
            if switched {
                match previous_route {
                    Route::Studio {
                        design_id: previous,
                    } => self.open_design(previous),
                    Route::Projects => self.return_to_projects(),
                }
            }
        }
        self.publish_chat_resources(
            self.active_project_id
                .or_else(|| self.design.as_ref().and_then(|design| design.project_id))
                .unwrap_or_else(tokito::store::projects::default_project_id),
            design_id,
        );
    }
}

fn resource_priority(resource: &str) -> u8 {
    match resource {
        "project" => 0,
        "design" => 1,
        "schematic" => 2,
        "bom" => 3,
        "chat" => 4,
        "suggestions" => 5,
        "dsvire_jobs" => 6,
        _ => u8::MAX,
    }
}

fn suggestion_status(status: &super::chat::SuggestionStatus) -> &'static str {
    match status {
        super::chat::SuggestionStatus::Pending => "pending",
        super::chat::SuggestionStatus::AppliedAll
        | super::chat::SuggestionStatus::AppliedPartial { .. } => "approved",
        super::chat::SuggestionStatus::Discarded | super::chat::SuggestionStatus::StaleRejected => {
            "rejected"
        }
    }
}
