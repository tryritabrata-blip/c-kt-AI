//! Tokito Cloud sign-in — the Account settings section, its sign-in dialog,
//! and the plain state machine that drives them.
//!
//! The dialog composes `tokito_ui` primitives only. All network work is
//! dispatched onto the tokio runtime and its outcome is posted back over an
//! `mpsc` channel drained on the egui thread (the same shape the chat runner
//! uses), so the frame loop never blocks on a request.

use std::sync::mpsc::{Receiver, Sender};

use tokito::services::cloud::{self, CloudError, CloudSession, OauthProvider};
use tokito_ui::components as c;
use tokito_ui::{icons, Tokens};

use crate::app::App;

/// Where the sign-in dialog is in its flow. A plain enum so the transitions
/// are unit-testable without egui.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum SignInStage {
    /// Collecting the email; nothing sent yet.
    #[default]
    Idle,
    /// `otp/request` in flight.
    SendingCode,
    /// Code sent — collecting the 6-digit code.
    CodeSent,
    /// `otp/verify` in flight.
    Verifying,
    /// OAuth loopback + browser flow in flight (waiting for the redirect).
    OauthWaiting { provider: OauthProvider },
    /// Loopback timed out — offer manual paste of the pairing code.
    OauthPaste { provider: OauthProvider },
    /// `oauth/exchange` in flight.
    Exchanging,
}

impl SignInStage {
    /// True while a network request is in flight (buttons should show a busy
    /// state and inputs lock).
    pub fn is_busy(&self) -> bool {
        matches!(
            self,
            SignInStage::SendingCode
                | SignInStage::Verifying
                | SignInStage::OauthWaiting { .. }
                | SignInStage::Exchanging
        )
    }
}

/// Result of an async cloud auth job, posted back to the egui thread.
#[derive(Debug)]
pub enum CloudAuthEvent {
    /// `otp/request` succeeded — advance to code entry.
    CodeSent,
    /// A session was obtained (OTP verify or OAuth exchange). Sign in.
    SignedIn(CloudSession),
    /// The OAuth loopback listener timed out — offer manual paste.
    OauthTimedOut { provider: OauthProvider },
    /// A refresh (`/v1/auth/me`) found the token expired — sign out.
    SessionExpired,
    /// A refresh confirmed the session; carries the fresh plan.
    PlanRefreshed { plan: String },
    /// A recoverable error to show inline in the dialog.
    Error(String),
}

/// All sign-in dialog + Account-section state.
#[derive(Default)]
pub struct CloudAuth {
    /// Whether the sign-in dialog modal is open.
    pub dialog_open: bool,
    pub stage: SignInStage,
    /// Email input buffer.
    pub email: String,
    /// 6-digit code input buffer.
    pub code: String,
    /// Manual pairing-code paste buffer (OAuth fallback).
    pub paste_code: String,
    /// Inline error copy shown under the active step. Empty = no error.
    pub error: String,
    /// Receiver for async job outcomes; `Some` while a job is dispatched.
    pub events_rx: Option<Receiver<CloudAuthEvent>>,
    /// Autofocus the email input (armed on open / back-to-email; disarmed
    /// once focus lands). The focus is applied with the selection cleared so
    /// no select-all band appears over retained text.
    pub focus_email: bool,
    /// Autofocus the code input (armed when the code step is reached).
    pub focus_code: bool,
}

impl CloudAuth {
    /// Open the dialog fresh at the email step.
    pub fn open(&mut self) {
        self.dialog_open = true;
        self.stage = SignInStage::Idle;
        self.code.clear();
        self.paste_code.clear();
        self.error.clear();
        self.focus_email = true;
        self.focus_code = false;
    }

    /// Close and reset the dialog (does not clear the email so a reopen is
    /// quick).
    pub fn close(&mut self) {
        self.dialog_open = false;
        self.stage = SignInStage::Idle;
        self.code.clear();
        self.paste_code.clear();
        self.error.clear();
        self.focus_email = false;
        self.focus_code = false;
    }

    /// Apply an async outcome to the dialog state. Returns the session to
    /// persist when the event was a successful sign-in, else `None`. Kept
    /// pure (no egui, no I/O) so the transitions are unit-testable.
    ///
    /// **Stage-aware:** a spawned job can outlive the step that started it
    /// (the user cancels an OAuth wait, closes the dialog, reopens…). An
    /// outcome that no longer matches the current stage is stale and must
    /// not mutate a fresh dialog — only `SignedIn` is always welcome (the
    /// user completed a real sign-in; losing it would be worse).
    pub fn apply_event(&mut self, ev: CloudAuthEvent) -> Option<CloudSession> {
        match ev {
            CloudAuthEvent::CodeSent => {
                if self.stage == SignInStage::SendingCode {
                    self.stage = SignInStage::CodeSent;
                    self.error.clear();
                    self.focus_code = true;
                }
                None
            }
            CloudAuthEvent::SignedIn(session) => {
                self.close();
                Some(session)
            }
            CloudAuthEvent::OauthTimedOut { provider } => {
                if self.stage == (SignInStage::OauthWaiting { provider }) {
                    self.stage = SignInStage::OauthPaste { provider };
                    self.error = "browser sign-in timed out; paste your code".into();
                }
                None
            }
            CloudAuthEvent::Error(msg) => {
                if !self.stage.is_busy() {
                    // Stale — the step that spawned this job is gone.
                    return None;
                }
                // Drop back to a step the user can retry from.
                self.stage = match self.stage {
                    SignInStage::SendingCode => SignInStage::Idle,
                    SignInStage::Verifying => SignInStage::CodeSent,
                    SignInStage::Exchanging => SignInStage::Idle,
                    SignInStage::OauthWaiting { .. } => SignInStage::Idle,
                    ref other => other.clone(),
                };
                self.error = msg;
                None
            }
            // Session-refresh outcomes are handled by the App directly, not the
            // dialog; ignore here.
            CloudAuthEvent::SessionExpired | CloudAuthEvent::PlanRefreshed { .. } => None,
        }
    }
}

/// Human copy for a cloud error, calm + terse per the design language.
fn error_copy(err: &CloudError) -> String {
    err.to_string()
}

impl App {
    /// Fire-and-forget plan refresh at app start when a token exists. A 401
    /// clears the session; success updates the plan chip.
    pub(crate) fn cloud_refresh_session(&mut self, ctx: &egui::Context) {
        if !self.settings_file.cloud.is_signed_in() {
            return;
        }
        if self.cloud_auth.events_rx.is_some() {
            return; // a job is already in flight
        }
        let base = self.settings_file.cloud.base_url.clone();
        let token = self.settings_file.cloud.cloud_token.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        self.cloud_auth.events_rx = Some(rx);
        let repaint = ctx.clone();
        self.rt.spawn(async move {
            let ev = match cloud::me(&base, &token).await {
                Ok(acct) => CloudAuthEvent::PlanRefreshed { plan: acct.plan },
                Err(CloudError::Unauthorized) => CloudAuthEvent::SessionExpired,
                // Transient failures (offline, 5xx) leave the session intact.
                Err(_) => CloudAuthEvent::PlanRefreshed {
                    plan: String::new(),
                },
            };
            let _ = tx.send(ev);
            repaint.request_repaint();
        });
    }

    /// Drain any pending cloud-auth outcome. Called once per frame from
    /// `poll_async_jobs`.
    pub(crate) fn poll_cloud_auth(&mut self, ctx: &egui::Context) {
        use std::sync::mpsc::TryRecvError;
        let Some(rx) = self.cloud_auth.events_rx.as_ref() else {
            return;
        };
        // Non-blocking: each job posts exactly one event then drops its sender.
        let ev = match rx.try_recv() {
            Ok(ev) => ev,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {
                // The job dropped its sender without a value — clear the slot.
                self.cloud_auth.events_rx = None;
                return;
            }
        };
        self.cloud_auth.events_rx = None;

        match ev {
            CloudAuthEvent::SessionExpired => {
                self.cloud_sign_out();
                self.toast_ok("Signed out — session expired");
            }
            CloudAuthEvent::PlanRefreshed { plan } => {
                if !plan.trim().is_empty() && plan != self.settings_file.cloud.cloud_plan {
                    self.settings_file.cloud.cloud_plan = plan;
                    self.commit_settings();
                }
            }
            other => {
                if let Some(session) = self.cloud_auth.apply_event(other) {
                    self.cloud_apply_session(session);
                }
            }
        }
        ctx.request_repaint();
    }

    /// Persist a fresh session, wiring the LLM provider at the cloud gateway.
    fn cloud_apply_session(&mut self, session: CloudSession) {
        self.settings_file.cloud.cloud_token = session.token;
        self.settings_file.cloud.cloud_email = session.email.clone();
        self.settings_file.cloud.cloud_plan = session.plan;
        self.commit_settings();
        self.toast_ok(format!("Signed in as {}", session.email));
    }

    /// Clear the session and re-resolve the provider (falls back to explicit
    /// key / env / none).
    pub(crate) fn cloud_sign_out(&mut self) {
        self.settings_file.cloud.cloud_token.clear();
        self.settings_file.cloud.cloud_email.clear();
        self.settings_file.cloud.cloud_plan.clear();
        self.commit_settings();
    }

    /// Dispatch a blocking cloud-auth job on a dedicated OS thread (the job
    /// bodies `block_on` short HTTP calls and, for OAuth, block on the
    /// loopback listener — neither belongs on a tokio worker). The job posts
    /// its outcome over the returned channel; `poll_cloud_auth` drains it.
    fn cloud_spawn<F>(&mut self, ctx: &egui::Context, job: F)
    where
        F: FnOnce(String, Sender<CloudAuthEvent>, egui::Context) + Send + 'static,
    {
        let (tx, rx) = std::sync::mpsc::channel();
        self.cloud_auth.events_rx = Some(rx);
        let base = self.settings_file.cloud.base_url.clone();
        let repaint = ctx.clone();
        std::thread::spawn(move || {
            job(base, tx, repaint);
        });
    }

    fn cloud_send_code(&mut self, ctx: &egui::Context) {
        let email = self.cloud_auth.email.trim().to_string();
        if email.is_empty() {
            self.cloud_auth.error = "enter your email".into();
            return;
        }
        self.cloud_auth.stage = SignInStage::SendingCode;
        self.cloud_auth.error.clear();
        let rt = self.rt.handle().clone();
        self.cloud_spawn(ctx, move |base, tx, repaint| {
            let ev = match rt.block_on(cloud::otp_request(&base, &email)) {
                Ok(()) => CloudAuthEvent::CodeSent,
                Err(e) => CloudAuthEvent::Error(error_copy(&e)),
            };
            let _ = tx.send(ev);
            repaint.request_repaint();
        });
    }

    fn cloud_verify_code(&mut self, ctx: &egui::Context) {
        let email = self.cloud_auth.email.trim().to_string();
        let code = self.cloud_auth.code.trim().to_string();
        if code.is_empty() {
            self.cloud_auth.error = "enter the code".into();
            return;
        }
        self.cloud_auth.stage = SignInStage::Verifying;
        self.cloud_auth.error.clear();
        let rt = self.rt.handle().clone();
        self.cloud_spawn(ctx, move |base, tx, repaint| {
            let ev = match rt.block_on(cloud::otp_verify(&base, &email, &code)) {
                Ok(session) => CloudAuthEvent::SignedIn(session),
                Err(e) => CloudAuthEvent::Error(error_copy(&e)),
            };
            let _ = tx.send(ev);
            repaint.request_repaint();
        });
    }

    fn cloud_start_oauth(&mut self, ctx: &egui::Context, provider: OauthProvider) {
        self.cloud_auth.stage = SignInStage::OauthWaiting { provider };
        self.cloud_auth.error.clear();
        let rt = self.rt.handle().clone();
        self.cloud_spawn(ctx, move |base, tx, repaint| {
            // Bind the loopback first so we can hand the port to the browser.
            let loopback = match cloud::OauthLoopback::bind() {
                Ok(l) => l,
                Err(e) => {
                    let _ = tx.send(CloudAuthEvent::Error(error_copy(&e)));
                    repaint.request_repaint();
                    return;
                }
            };
            let port = loopback.port();
            let start_url = cloud::oauth_start_url(&base, provider, port);
            let _ = open::that(&start_url);
            // Block this thread on the single redirect (up to the 3-min TTL).
            let ev = match loopback.wait_for_code() {
                Ok(code) => match rt.block_on(cloud::oauth_exchange(&base, &code)) {
                    Ok(session) => CloudAuthEvent::SignedIn(session),
                    Err(e) => CloudAuthEvent::Error(error_copy(&e)),
                },
                Err(_) => CloudAuthEvent::OauthTimedOut { provider },
            };
            let _ = tx.send(ev);
            repaint.request_repaint();
        });
    }

    fn cloud_exchange_pasted(&mut self, ctx: &egui::Context) {
        let code = self.cloud_auth.paste_code.trim().to_string();
        if code.is_empty() {
            self.cloud_auth.error = "paste your code".into();
            return;
        }
        self.cloud_auth.stage = SignInStage::Exchanging;
        self.cloud_auth.error.clear();
        let rt = self.rt.handle().clone();
        self.cloud_spawn(ctx, move |base, tx, repaint| {
            let ev = match rt.block_on(cloud::oauth_exchange(&base, &code)) {
                Ok(session) => CloudAuthEvent::SignedIn(session),
                Err(e) => CloudAuthEvent::Error(error_copy(&e)),
            };
            let _ = tx.send(ev);
            repaint.request_repaint();
        });
    }

    // -----------------------------------------------------------------------
    // Account settings section
    // -----------------------------------------------------------------------

    /// The Account section body inside the settings modal. Signed-out shows a
    /// prompt + primary "Sign in"; signed-in shows email + plan chip + "Sign
    /// out".
    pub(crate) fn settings_account(&mut self, ui: &mut egui::Ui, t: &Tokens) {
        cloud_group_label(ui, t, "Tokito Cloud");
        if self.settings_file.cloud.is_signed_in() {
            let email = self.settings_file.cloud.cloud_email.clone();
            let plan = self.settings_file.cloud.cloud_plan.clone();
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(&email).size(13.5).color(t.text));
                let is_pro = plan.eq_ignore_ascii_case("pro");
                // `chip`'s `selected` state uses the accent treatment — the
                // brand/positive look the design language reserves for pro.
                let label = if plan.trim().is_empty() {
                    "free".to_string()
                } else {
                    plan.to_ascii_lowercase()
                };
                let _ = c::chip(ui, t, &label, is_pro);
            });
            ui.add_space(6.0);
            ui.label(
                egui::RichText::new("Signed in — AI runs through Tokito Cloud, no API key needed")
                    .size(12.0)
                    .color(t.text_3),
            );
            ui.add_space(8.0);
            if c::text_button(ui, t, c::ButtonKind::Secondary, "Sign out", 34.0).clicked() {
                self.cloud_sign_out();
                self.toast_ok("Signed out");
            }
        } else {
            ui.label(
                egui::RichText::new("Sign in to Tokito Cloud to use AI without API keys")
                    .size(13.0)
                    .color(t.text_2),
            );
            ui.add_space(8.0);
            if c::text_button(ui, t, c::ButtonKind::Primary, "Sign in", 34.0).clicked() {
                self.cloud_auth.open();
            }
        }
    }

    /// The sign-in dialog modal. Rendered from the settings modal path when
    /// `cloud_auth.dialog_open` is set.
    pub(crate) fn show_cloud_signin_dialog(&mut self, ctx: &egui::Context) {
        if !self.cloud_auth.dialog_open {
            return;
        }
        let theme = crate::theme::effective_theme(&self.settings_file.general.theme);
        let t = Tokens::from_name(&theme);
        let mut open = true;

        // Decide actions inside the closure, apply after so we don't borrow
        // `self` mutably twice.
        let mut action = SignInAction::None;
        c::modal(ctx, &t, &mut open, "Sign in to Tokito Cloud", 420.0, |ui| {
            action = self.render_signin_body(ui, &t);
        });

        if !open {
            self.cloud_auth.close();
        }
        match action {
            SignInAction::None => {}
            SignInAction::SendCode => self.cloud_send_code(ctx),
            SignInAction::VerifyCode => self.cloud_verify_code(ctx),
            SignInAction::Google => self.cloud_start_oauth(ctx, OauthProvider::Google),
            SignInAction::Github => self.cloud_start_oauth(ctx, OauthProvider::Github),
            SignInAction::ExchangePasted => self.cloud_exchange_pasted(ctx),
            SignInAction::BackToEmail => {
                self.cloud_auth.stage = SignInStage::Idle;
                self.cloud_auth.error.clear();
                self.cloud_auth.focus_email = true;
            }
        }
    }

    /// The dialog body. One aligned column: every input and provider button
    /// spans the full content width `w`; primary actions are compact and
    /// right-aligned to the column's right edge (the app's modal precedent —
    /// settings/export "Done"). Vertical rhythm uses the spacing scale only:
    /// `space_2` inside a group, `space_4` between blocks.
    fn render_signin_body(&mut self, ui: &mut egui::Ui, t: &Tokens) -> SignInAction {
        let w = ui.available_width();
        let mut action = SignInAction::None;
        let busy = self.cloud_auth.stage.is_busy();

        match self.cloud_auth.stage.clone() {
            SignInStage::OauthWaiting { .. } => {
                ui.label(
                    egui::RichText::new("Waiting for browser…")
                        .size(13.0)
                        .color(t.text),
                );
                ui.add_space(t.space_1);
                ui.label(
                    egui::RichText::new("Finish signing in in your browser, then return here")
                        .size(12.0)
                        .color(t.text_3),
                );
                ui.add_space(t.space_4);
                actions_row(ui, t, w, |ui, t| {
                    if c::text_button(ui, t, c::ButtonKind::Secondary, "Cancel", BTN_H).clicked() {
                        action = SignInAction::BackToEmail;
                    }
                });
            }
            SignInStage::OauthPaste { .. } => {
                ui.label(
                    egui::RichText::new("Paste the code from your browser")
                        .size(12.0)
                        .color(t.text_2),
                );
                ui.add_space(t.space_2);
                c::text_input(
                    ui,
                    t,
                    "cloud_paste_code",
                    &mut self.cloud_auth.paste_code,
                    "XXXX-XXXX",
                    w,
                );
                signin_error(ui, t, &self.cloud_auth.error);
                ui.add_space(t.space_2);
                actions_row(ui, t, w, |ui, t| {
                    if c::text_button(ui, t, c::ButtonKind::Primary, "Continue", BTN_H).clicked() {
                        action = SignInAction::ExchangePasted;
                    }
                    ui.add_space(t.space_2);
                    if c::text_button(ui, t, c::ButtonKind::Secondary, "Back", BTN_H).clicked() {
                        action = SignInAction::BackToEmail;
                    }
                });
            }
            SignInStage::CodeSent | SignInStage::Verifying => {
                ui.label(
                    egui::RichText::new(format!(
                        "Enter the 6-digit code sent to {}",
                        self.cloud_auth.email.trim()
                    ))
                    .size(12.0)
                    .color(t.text_2),
                );
                ui.add_space(t.space_2);
                let resp = ui
                    .add_enabled_ui(!busy, |ui| {
                        c::text_input(
                            ui,
                            t,
                            "cloud_otp_code",
                            &mut self.cloud_auth.code,
                            "123456",
                            w,
                        )
                    })
                    .inner;
                if self.cloud_auth.focus_code && !busy {
                    focus_input(
                        ui,
                        &resp,
                        &self.cloud_auth.code,
                        &mut self.cloud_auth.focus_code,
                    );
                }
                signin_error(ui, t, &self.cloud_auth.error);
                ui.add_space(t.space_2);
                actions_row(ui, t, w, |ui, t| {
                    let verify_label = if busy { "Verifying…" } else { "Verify" };
                    if c::text_button(ui, t, c::ButtonKind::Primary, verify_label, BTN_H).clicked()
                        && !busy
                    {
                        action = SignInAction::VerifyCode;
                    }
                    ui.add_space(t.space_2);
                    if c::text_button(
                        ui,
                        t,
                        c::ButtonKind::Secondary,
                        "Use a different email",
                        BTN_H,
                    )
                    .clicked()
                        && !busy
                    {
                        action = SignInAction::BackToEmail;
                    }
                });
            }
            SignInStage::Idle | SignInStage::SendingCode | SignInStage::Exchanging => {
                ui.label(
                    egui::RichText::new("Sign in with a one-time code")
                        .size(12.0)
                        .color(t.text_2),
                );
                ui.add_space(t.space_2);
                let resp = ui
                    .add_enabled_ui(!busy, |ui| {
                        c::text_input(
                            ui,
                            t,
                            "cloud_email",
                            &mut self.cloud_auth.email,
                            "you@example.com",
                            w,
                        )
                    })
                    .inner;
                if self.cloud_auth.focus_email && !busy {
                    focus_input(
                        ui,
                        &resp,
                        &self.cloud_auth.email,
                        &mut self.cloud_auth.focus_email,
                    );
                }
                signin_error(ui, t, &self.cloud_auth.error);
                ui.add_space(t.space_2);
                actions_row(ui, t, w, |ui, t| {
                    let send_label = if busy { "Sending…" } else { "Send code" };
                    if c::text_button(ui, t, c::ButtonKind::Primary, send_label, BTN_H).clicked()
                        && !busy
                    {
                        action = SignInAction::SendCode;
                    }
                });

                ui.add_space(t.space_4);
                cloud_divider(ui, t, w);
                ui.add_space(t.space_4);

                if provider_button(ui, t, ProviderMark::Google, "Continue with Google", w).clicked()
                    && !busy
                {
                    action = SignInAction::Google;
                }
                ui.add_space(t.space_2);
                if provider_button(ui, t, ProviderMark::Github, "Continue with GitHub", w).clicked()
                    && !busy
                {
                    action = SignInAction::Github;
                }
            }
        }
        action
    }
}

/// A user action requested from the sign-in dialog, applied after the modal
/// closure returns (so `self` is not double-borrowed).
enum SignInAction {
    None,
    SendCode,
    VerifyCode,
    Google,
    Github,
    ExchangePasted,
    BackToEmail,
}

/// One shared control height for every button in the dialog (matches the
/// app-wide 34 px `text_button` precedent) and for the provider buttons.
const BTN_H: f32 = 34.0;

fn signin_error(ui: &mut egui::Ui, t: &Tokens, error: &str) {
    if error.trim().is_empty() {
        return;
    }
    ui.add_space(t.space_2);
    ui.label(egui::RichText::new(error).size(12.0).color(t.danger));
}

/// A muted heading above the Account controls (mirrors settings.rs group_label).
fn cloud_group_label(ui: &mut egui::Ui, t: &Tokens, text: &str) {
    ui.add_space(4.0);
    ui.label(egui::RichText::new(text).strong().size(13.5).color(t.text));
    ui.add_space(2.0);
}

/// A right-aligned action row spanning the column width `w` — the app's modal
/// precedent for compact primary/secondary actions (settings/export "Done").
/// The first control added inside is the right-most.
fn actions_row(
    ui: &mut egui::Ui,
    t: &Tokens,
    w: f32,
    add_contents: impl FnOnce(&mut egui::Ui, &Tokens),
) {
    ui.allocate_ui_with_layout(
        egui::vec2(w, BTN_H),
        egui::Layout::right_to_left(egui::Align::Center),
        |ui| add_contents(ui, t),
    );
}

/// Focus `resp`'s text input once, with the caret at the end and any retained
/// selection cleared — an autofocused field must show a dim hint or plain
/// text, never a select-all band (#243 follow-up). Disarms `flag` once focus
/// has landed.
fn focus_input(ui: &egui::Ui, resp: &egui::Response, text: &str, flag: &mut bool) {
    resp.request_focus();
    if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), resp.id) {
        let end = egui::text::CCursor::new(text.chars().count());
        state
            .cursor
            .set_char_range(Some(egui::text::CCursorRange::one(end)));
        state.store(ui.ctx(), resp.id);
    }
    if resp.has_focus() {
        *flag = false;
    }
}

/// A thin rule with "or" centred in a fixed gap — the divider between the OTP
/// and OAuth halves of the dialog, spanning the column width `w`.
fn cloud_divider(ui: &mut egui::Ui, t: &Tokens, w: f32) {
    const GAP: f32 = 34.0;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(w, 15.0), egui::Sense::hover());
    let painter = ui.painter();
    let y = rect.center().y;
    let seg = (w - GAP) / 2.0;
    painter.hline(
        rect.left()..=(rect.left() + seg),
        y,
        egui::Stroke::new(1.0, t.border),
    );
    painter.hline(
        (rect.right() - seg)..=rect.right(),
        y,
        egui::Stroke::new(1.0, t.border),
    );
    painter.text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        "or",
        egui::FontId::proportional(11.0),
        t.text_3,
    );
}

/// Which brand mark a provider button carries.
enum ProviderMark {
    /// The official multicolor Google "G" (`native/assets/google-g.png`,
    /// pre-rendered from the canonical four-path SVG — same asset precedent
    /// as `tokito_ui`'s `assets/tokito-mark.png`).
    Google,
    /// The official GitHub invertocat silhouette — Phosphor's `GITHUB_LOGO`
    /// glyph is the official mark shape, rendered theme-ink.
    Github,
}

/// A full-width branded sign-in button: `c::card` supplies the geometry,
/// fill, border, and hover affordance (the same rest→hover lerps as a
/// secondary `text_button`); the centred mark + label are painted into it.
///
/// NOTE (tokito_ui gap): the shared library has no full-width icon+label
/// button primitive (`text_button` is intrinsic-width and text-only), and its
/// brand assets ship inside the `tokito_ui` crate. Until an upstream
/// `provider_button`/icon-button variant exists, this composition over
/// `c::card` is the closest sanctioned form — geometry and affordance stay
/// primitive-owned.
fn provider_button(
    ui: &mut egui::Ui,
    t: &Tokens,
    mark: ProviderMark,
    label: &str,
    width: f32,
) -> egui::Response {
    let resp = c::card(ui, t, egui::vec2(width, BTN_H), |_| {});
    const ICON: f32 = 15.0;
    const GAP: f32 = 9.0;
    let galley =
        ui.painter()
            .layout_no_wrap(label.to_owned(), egui::FontId::proportional(13.0), t.text);
    let total = ICON + GAP + galley.size().x;
    let left = resp.rect.center().x - total / 2.0;
    let cy = resp.rect.center().y;
    match mark {
        ProviderMark::Google => {
            let tex = google_mark_texture(ui.ctx());
            ui.painter().image(
                tex.id(),
                egui::Rect::from_center_size(
                    egui::pos2(left + ICON / 2.0, cy),
                    egui::vec2(ICON, ICON),
                ),
                egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                egui::Color32::WHITE,
            );
        }
        ProviderMark::Github => {
            ui.painter().text(
                egui::pos2(left + ICON / 2.0, cy),
                egui::Align2::CENTER_CENTER,
                icons::ph::GITHUB_LOGO,
                icons::font(ICON + 1.0),
                t.text,
            );
        }
    }
    ui.painter().galley(
        egui::pos2(left + ICON + GAP, cy - galley.size().y / 2.0),
        galley,
        t.text,
    );
    resp
}

const GOOGLE_MARK_PNG: &[u8] = include_bytes!("../../../assets/google-g.png");

#[derive(Clone)]
struct CachedGoogleMark(egui::TextureHandle);

/// Decode + cache the Google mark once per `egui::Context` — the exact
/// pattern `tokito_ui::brand` uses for `tokito-mark.png`.
fn google_mark_texture(ctx: &egui::Context) -> egui::TextureHandle {
    let id = egui::Id::new("tokito::google_mark");
    if let Some(cached) = ctx.data(|d| d.get_temp::<CachedGoogleMark>(id).map(|c| c.0)) {
        return cached;
    }
    let image = image::load_from_memory(GOOGLE_MARK_PNG)
        .expect("native: google-g.png is invalid PNG")
        .to_rgba8();
    let size = [image.width() as usize, image.height() as usize];
    let color = egui::ColorImage::from_rgba_unmultiplied(size, image.as_raw());
    let handle = ctx.load_texture("google_mark", color, egui::TextureOptions::LINEAR);
    ctx.data_mut(|d| d.insert_temp(id, CachedGoogleMark(handle.clone())));
    handle
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session() -> CloudSession {
        CloudSession {
            token: "jwt".into(),
            email: "a@b.dev".into(),
            plan: "free".into(),
        }
    }

    /// A `CloudAuth` at a given stage (dialog open), via struct-update so
    /// clippy's `field_reassign_with_default` stays quiet.
    fn at(stage: SignInStage) -> CloudAuth {
        CloudAuth {
            dialog_open: true,
            stage,
            ..Default::default()
        }
    }

    #[test]
    fn open_resets_to_idle() {
        let mut a = CloudAuth {
            stage: SignInStage::CodeSent,
            error: "boom".into(),
            ..Default::default()
        };
        a.open();
        assert_eq!(a.stage, SignInStage::Idle);
        assert!(a.error.is_empty());
        assert!(a.dialog_open);
    }

    #[test]
    fn code_sent_event_advances_to_code_entry() {
        let mut a = at(SignInStage::SendingCode);
        let session = a.apply_event(CloudAuthEvent::CodeSent);
        assert!(session.is_none());
        assert_eq!(a.stage, SignInStage::CodeSent);
    }

    #[test]
    fn signed_in_event_returns_session_and_closes() {
        let mut a = at(SignInStage::Verifying);
        let out = a.apply_event(CloudAuthEvent::SignedIn(session()));
        assert_eq!(out, Some(session()));
        assert!(!a.dialog_open);
        assert_eq!(a.stage, SignInStage::Idle);
    }

    #[test]
    fn verify_error_returns_to_code_step() {
        let mut a = at(SignInStage::Verifying);
        a.apply_event(CloudAuthEvent::Error("bad code".into()));
        assert_eq!(a.stage, SignInStage::CodeSent);
        assert_eq!(a.error, "bad code");
    }

    #[test]
    fn send_error_returns_to_email_step() {
        let mut a = at(SignInStage::SendingCode);
        a.apply_event(CloudAuthEvent::Error("cooldown".into()));
        assert_eq!(a.stage, SignInStage::Idle);
    }

    #[test]
    fn oauth_timeout_offers_paste() {
        let mut a = at(SignInStage::OauthWaiting {
            provider: OauthProvider::Google,
        });
        a.apply_event(CloudAuthEvent::OauthTimedOut {
            provider: OauthProvider::Google,
        });
        assert_eq!(
            a.stage,
            SignInStage::OauthPaste {
                provider: OauthProvider::Google
            }
        );
        assert!(!a.error.is_empty());
    }

    /// #243 follow-up regression: open → close → open must land in exactly
    /// the same initial state, no matter what mess the previous session left.
    #[test]
    fn reopen_lands_in_initial_state() {
        let mut a = CloudAuth::default();
        a.open();
        assert!(a.dialog_open);
        assert_eq!(a.stage, SignInStage::Idle);
        assert!(a.error.is_empty() && a.code.is_empty() && a.paste_code.is_empty());
        assert!(a.focus_email, "email autofocus armed on open");

        // Leave the dialog mid-flow with every field dirtied, then close.
        a.stage = SignInStage::OauthPaste {
            provider: OauthProvider::Github,
        };
        a.error = "boom".into();
        a.code = "123".into();
        a.paste_code = "AB-CD".into();
        a.close();
        assert!(!a.dialog_open);

        // Reopen: identical fresh state (email is deliberately retained).
        a.open();
        assert!(a.dialog_open);
        assert_eq!(a.stage, SignInStage::Idle);
        assert!(a.error.is_empty() && a.code.is_empty() && a.paste_code.is_empty());
        assert!(a.focus_email, "email autofocus re-armed on reopen");
    }

    /// A stale `CodeSent` from an abandoned attempt must not advance a fresh
    /// dialog to the code step.
    #[test]
    fn stale_code_sent_is_ignored() {
        let mut a = at(SignInStage::Idle);
        assert!(a.apply_event(CloudAuthEvent::CodeSent).is_none());
        assert_eq!(a.stage, SignInStage::Idle);
        assert!(!a.focus_code);
    }

    /// A parked OAuth thread's timeout (3-minute loopback) must not flip a
    /// dialog that is no longer waiting into the paste step.
    #[test]
    fn stale_oauth_timeout_is_ignored() {
        let mut a = at(SignInStage::Idle);
        a.apply_event(CloudAuthEvent::OauthTimedOut {
            provider: OauthProvider::Google,
        });
        assert_eq!(a.stage, SignInStage::Idle);
        assert!(a.error.is_empty());

        // Wrong provider is stale too.
        let mut b = at(SignInStage::OauthWaiting {
            provider: OauthProvider::Github,
        });
        b.apply_event(CloudAuthEvent::OauthTimedOut {
            provider: OauthProvider::Google,
        });
        assert_eq!(
            b.stage,
            SignInStage::OauthWaiting {
                provider: OauthProvider::Github
            }
        );
    }

    /// A stale error from a dead job must not paint an error on a fresh step.
    #[test]
    fn stale_error_is_ignored_when_not_busy() {
        let mut a = at(SignInStage::Idle);
        a.apply_event(CloudAuthEvent::Error("network error".into()));
        assert!(a.error.is_empty());
        assert_eq!(a.stage, SignInStage::Idle);

        let mut b = at(SignInStage::CodeSent);
        b.apply_event(CloudAuthEvent::Error("late timeout".into()));
        assert!(b.error.is_empty());
        assert_eq!(b.stage, SignInStage::CodeSent);
    }

    /// A late `SignedIn` (e.g. the browser flow completing after the user
    /// closed the dialog) is always honoured — the user really signed in.
    #[test]
    fn late_signed_in_is_always_applied() {
        let mut a = at(SignInStage::Idle);
        a.dialog_open = false;
        let out = a.apply_event(CloudAuthEvent::SignedIn(session()));
        assert_eq!(out, Some(session()));
    }

    #[test]
    fn code_step_arms_code_autofocus() {
        let mut a = at(SignInStage::SendingCode);
        a.apply_event(CloudAuthEvent::CodeSent);
        assert_eq!(a.stage, SignInStage::CodeSent);
        assert!(a.focus_code);
    }

    #[test]
    fn busy_flags_track_in_flight_stages() {
        assert!(SignInStage::SendingCode.is_busy());
        assert!(SignInStage::Verifying.is_busy());
        assert!(SignInStage::Exchanging.is_busy());
        assert!(SignInStage::OauthWaiting {
            provider: OauthProvider::Github
        }
        .is_busy());
        assert!(!SignInStage::Idle.is_busy());
        assert!(!SignInStage::CodeSent.is_busy());
        assert!(!SignInStage::OauthPaste {
            provider: OauthProvider::Github
        }
        .is_busy());
    }

    // -- headless egui reopen regression -----------------------------------

    /// Drives the settings-modal → sign-in-dialog arrangement through real
    /// egui frames: open the dialog from the settings modal, close it with
    /// the title-bar X, open it again (#243 follow-up reopen bug). Mirrors
    /// the app exactly: the settings modal yields while the dialog is open
    /// (one modal at a time), so the dialog must render, sit on top, and
    /// reopen cleanly.
    #[test]
    fn dialog_reopens_over_settings_modal() {
        struct Harness {
            ctx: egui::Context,
            t: Tokens,
            dialog_open: bool,
            email: String,
            signin_btn: egui::Rect,
            dialog_area: egui::Rect,
            body_rendered: bool,
            dialog_on_top: bool,
        }

        impl Harness {
            fn frame(&mut self, events: Vec<egui::Event>) {
                self.body_rendered = false;
                let mut raw = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::pos2(0.0, 0.0),
                        egui::vec2(1400.0, 900.0),
                    )),
                    ..Default::default()
                };
                raw.events = events;
                let t = self.t;
                let dialog_open = &mut self.dialog_open;
                let email = &mut self.email;
                let signin_btn = &mut self.signin_btn;
                let body_rendered = &mut self.body_rendered;
                let _ = self.ctx.run(raw, |ctx| {
                    // Settings modal yields while the dialog is open — same
                    // guard as App::show_settings_modal.
                    if !*dialog_open {
                        let mut settings_open = true;
                        c::modal(ctx, &t, &mut settings_open, "Settings", 780.0, |ui| {
                            ui.label("Tokito Cloud");
                            let r = c::text_button(ui, &t, c::ButtonKind::Primary, "Sign in", 34.0);
                            *signin_btn = r.rect;
                            if r.clicked() {
                                *dialog_open = true;
                            }
                        });
                    }
                    if *dialog_open {
                        let mut open = true;
                        c::modal(ctx, &t, &mut open, "Sign in to Tokito Cloud", 420.0, |ui| {
                            *body_rendered = true;
                            c::text_input(ui, &t, "cloud_email", email, "you@example.com", 380.0);
                        });
                        if !open {
                            *dialog_open = false;
                        }
                    }
                });
                let signin_id = egui::Id::new(("tokito_ui_modal", "Sign in to Tokito Cloud"));
                self.dialog_on_top = self
                    .ctx
                    .memory(|m| m.areas().top_layer_id(egui::Order::Foreground))
                    .map(|l| l.id)
                    == Some(signin_id);
                self.dialog_area = self
                    .ctx
                    .memory(|m| m.area_rect(signin_id))
                    .unwrap_or(egui::Rect::NOTHING);
            }

            /// A click as the OS delivers it: press one frame, release the next.
            fn click(&mut self, pos: egui::Pos2) {
                self.frame(vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: Default::default(),
                    },
                ]);
                self.frame(vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: Default::default(),
                }]);
            }
        }

        let ctx = egui::Context::default();
        crate::theme::apply_with_theme(&ctx, "dark");
        let mut h = Harness {
            ctx,
            t: Tokens::from_name("dark"),
            dialog_open: false,
            email: String::new(),
            signin_btn: egui::Rect::NOTHING,
            dialog_area: egui::Rect::NOTHING,
            body_rendered: false,
            dialog_on_top: false,
        };

        // Settle layout, then open the dialog from the settings modal.
        h.frame(vec![]);
        h.frame(vec![]);
        let btn = h.signin_btn.center();
        h.click(btn);
        h.frame(vec![]);
        assert!(h.dialog_open && h.body_rendered, "dialog opens");
        assert!(h.dialog_on_top, "dialog is the top foreground layer");

        // Close via the title-bar X (modal frame margin 16, icon button 26).
        let area = h.dialog_area;
        let x_btn = egui::pos2(area.right() - 16.0 - 13.0, area.top() + 16.0 + 13.0);
        h.click(x_btn);
        h.frame(vec![]);
        assert!(!h.dialog_open, "dialog closed via X");
        assert!(
            !h.signin_btn.center().x.is_nan(),
            "settings modal is back with its Sign in control"
        );

        // Reopen — the original bug: this second open never appeared.
        h.click(h.signin_btn.center());
        h.frame(vec![]);
        h.frame(vec![]);
        assert!(h.dialog_open && h.body_rendered, "dialog reopens");
        assert!(h.dialog_on_top, "reopened dialog is on top again");
    }
}
