//! Onboarding: "Add This Device to an Identity".
//!
//! This device makes its own device root and machine key (see
//! `service::join`), stores them under its passphrase, and shows an
//! enrollment request. A device already signed in to the identity authorizes
//! it under Machines > Enroll; then this device logs in with its passphrase.
//! It never holds Neural Shards.

use egui::Ui;
use uuid::Uuid;

use crate::components::tokens::spacing;
use crate::components::{buttons, data_display, domain, feedback, inputs, labels, layout};
use crate::service::{join, onboarding};
use crate::state::{
    AppMessage, AppState, JoinStep, LoginStep, OnboardingStep, Page, StoredCredentials, ToastLevel,
};

/// What the user typed and what this device prepared.
pub struct JoinForm {
    pub identity_id: String,
    pub device_name: String,
    pub passphrase: String,
    pub passphrase_confirm: String,
    pub request_token: String,
    pub fingerprint: String,
}

impl Default for JoinForm {
    fn default() -> Self {
        Self {
            identity_id: String::new(),
            device_name: onboarding::DEVICE_NAME.into(),
            passphrase: String::new(),
            passphrase_confirm: String::new(),
            request_token: String::new(),
            fingerprint: String::new(),
        }
    }
}

fn join_page(step: JoinStep) -> Page {
    Page::Onboarding(OnboardingStep::JoinIdentity(step))
}

pub fn render(ui: &mut Ui, state: &mut AppState, step: JoinStep, rt: &tokio::runtime::Handle) {
    layout::auth_screen_panel(ui, 600.0, |ui| {
        let step_idx = match &step {
            JoinStep::Details => 0,
            JoinStep::Preparing => 1,
            JoinStep::ShowRequest => 2,
        };
        feedback::progress_stepper(ui, &["Details", "Preparing", "Request"], step_idx);
        ui.add_space(spacing::XXL);

        match step {
            JoinStep::Details => render_details(ui, state, rt),
            JoinStep::Preparing => render_preparing(ui),
            JoinStep::ShowRequest => render_request(ui, state),
        }
    });
}

fn render_details(ui: &mut Ui, state: &mut AppState, rt: &tokio::runtime::Handle) {
    labels::section_heading(ui, "Add This Device");
    labels::field_label(
        ui,
        "This device gets its own key. A device already signed in to the identity must approve it.",
    );
    ui.add_space(spacing::LG);

    let has_credentials = state.storage.has_credentials();
    if has_credentials {
        layout::warning_frame(
            ui,
            "This profile already has an identity. Create or switch to an empty profile first.",
        );
        ui.add_space(spacing::LG);
    }

    inputs::hex_input(ui, &mut state.join.identity_id, "Identity ID");
    let identity_id = Uuid::parse_str(state.join.identity_id.trim()).ok();
    if identity_id.is_none() && !state.join.identity_id.trim().is_empty() {
        labels::error_label(ui, "Not a valid identity ID");
    }
    ui.add_space(spacing::SM);
    inputs::text_input(ui, &mut state.join.device_name, "Device name");
    ui.add_space(spacing::LG);
    let valid = domain::passphrase_input(
        ui,
        &mut state.join.passphrase,
        Some(&mut state.join.passphrase_confirm),
        true,
    );
    let complete = valid
        && state.join.passphrase == state.join.passphrase_confirm
        && !state.join.device_name.trim().is_empty();

    ui.add_space(spacing::XL);
    ui.horizontal(|ui| {
        if buttons::std_button(ui, "Back") {
            state.go_back();
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let can = complete && !has_credentials;
            if buttons::action_button(ui, "Create Request", can) {
                if let Some(identity_id) = identity_id {
                    start_prepare(state, rt, identity_id);
                }
            }
        });
    });
}

fn start_prepare(state: &mut AppState, rt: &tokio::runtime::Handle, identity_id: Uuid) {
    let device_name = state.join.device_name.clone();
    let passphrase = state.join.passphrase.clone();
    let tx = state.tx.clone();
    state.current_page = join_page(JoinStep::Preparing);

    // Argon2 is CPU-heavy: keep it off the async worker threads.
    rt.spawn_blocking(move || {
        let prepared =
            join::prepare_device(identity_id, &device_name, std::env::consts::OS, &passphrase)
                .and_then(|(creds, request)| {
                    let token = request.to_token().map_err(|e| {
                        crate::error::AppError::CryptoError(format!("Request encoding: {e}"))
                    })?;
                    Ok((creds, token, request.fingerprint()))
                });
        match prepared {
            Ok((stored_credentials, request_token, fingerprint)) => {
                let _ = tx.send(AppMessage::JoinPrepared {
                    stored_credentials,
                    request_token,
                    fingerprint,
                });
            }
            Err(e) => {
                let _ = tx.send(AppMessage::Error(e));
                let _ = tx.send(AppMessage::Navigate(join_page(JoinStep::Details)));
            }
        }
    });
}

/// Store the prepared credentials and show the request.
pub fn on_prepared(
    state: &mut AppState,
    credentials: StoredCredentials,
    request_token: String,
    fingerprint: String,
) {
    // Never overwrite an identity already stored in this profile.
    if state.storage.has_credentials() {
        state.add_toast(
            ToastLevel::Error,
            "This profile already has an identity. Create or switch profile.".into(),
        );
        state.current_page = join_page(JoinStep::Details);
        return;
    }
    let path = state.storage.credentials_path();
    if let Err(e) = state.storage.write_json(&path, &credentials) {
        state.add_toast(ToastLevel::Error, e.to_string());
        state.current_page = join_page(JoinStep::Details);
        return;
    }
    state.join.passphrase.clear();
    state.join.passphrase_confirm.clear();
    state.join.request_token = request_token;
    state.join.fingerprint = fingerprint;
    state.current_page = join_page(JoinStep::ShowRequest);
}

fn render_preparing(ui: &mut Ui) {
    ui.add_space(40.0);
    feedback::loading_state(ui, "Creating this device's key...");
    ui.add_space(spacing::MD);
    labels::hint_label(ui, "This may take a moment (Argon2id key derivation)");
}

fn render_request(ui: &mut Ui, state: &mut AppState) {
    labels::section_heading(ui, "Enrollment Request");
    labels::field_label(
        ui,
        "On a device already signed in to this identity, open Machines > Enroll, paste this request, and check the fingerprint matches.",
    );
    ui.add_space(spacing::LG);

    let mut token = state.join.request_token.as_str();
    ui.add(
        egui::TextEdit::multiline(&mut token)
            .desired_rows(5)
            .desired_width(f32::INFINITY)
            .font(egui::TextStyle::Monospace),
    );
    ui.add_space(spacing::SM);
    if buttons::std_button(ui, "Copy Request") {
        if let Err(e) = crate::infra::os_integration::copy_to_clipboard(&state.join.request_token) {
            state.add_toast(ToastLevel::Error, e.to_string());
        }
    }
    ui.add_space(spacing::MD);
    data_display::info_grid(ui, "join_request", |ui| {
        data_display::kv_row(ui, "Fingerprint", &state.join.fingerprint);
    });

    ui.add_space(spacing::XL);
    labels::hint_label(
        ui,
        "After it is enrolled, log in on this device with your passphrase.",
    );
    ui.add_space(spacing::MD);
    if buttons::action_button(ui, "Continue to Login", true) {
        state.join = JoinForm::default();
        state.navigation_stack.clear();
        state.current_page = Page::Onboarding(OnboardingStep::Login(LoginStep::EnterPassphrase));
    }
}
