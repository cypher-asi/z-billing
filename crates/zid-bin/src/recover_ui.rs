//! Onboarding: recover an existing identity onto this device.
//!
//! Recovery needs no session. The user types the identity ID (it cannot be
//! derived from the Neural Key) and at least 3 shards; the rebuilt identity
//! key signs the recovery onto a new machine with a fresh device root. The
//! identity keeps its ID, and the server revokes all its other machines.

use egui::Ui;
use uuid::Uuid;

use crate::components::tokens::spacing;
use crate::components::{buttons, domain, feedback, inputs, labels, layout};
use crate::service::onboarding;
use crate::state::*;

pub fn render(ui: &mut Ui, state: &mut AppState, step: RecoverStep, rt: &tokio::runtime::Handle) {
    layout::auth_screen_panel(ui, 600.0, |ui| {
        let step_idx = match &step {
            RecoverStep::EnterShards => 0,
            RecoverStep::Recovering => 1,
            RecoverStep::NewPassphrase => 2,
            RecoverStep::NewShardBackup => 3,
        };
        feedback::progress_stepper(
            ui,
            &["Enter Shards", "Recovering", "New Passphrase", "New Backup"],
            step_idx,
        );
        ui.add_space(spacing::XXL);

        match step {
            RecoverStep::EnterShards => render_enter_shards(ui, state),
            RecoverStep::Recovering => render_recovering(ui),
            RecoverStep::NewPassphrase => render_new_passphrase(ui, state, rt),
            RecoverStep::NewShardBackup => render_new_shard_backup(ui, state),
        }
    });
}

fn render_enter_shards(ui: &mut Ui, state: &mut AppState) {
    layout::danger_frame(
        ui,
        "Recovery restores your identity onto this device and revokes all other machines.",
    );

    ui.add_space(spacing::XL);
    labels::section_heading(ui, "Identity ID");
    inputs::hex_input(ui, &mut state.recovery_identity_id, "Identity ID");
    let identity_ok = Uuid::parse_str(state.recovery_identity_id.trim()).is_ok();
    if !identity_ok && !state.recovery_identity_id.trim().is_empty() {
        labels::error_label(ui, "Not a valid identity ID");
    }

    ui.add_space(spacing::XL);
    labels::section_heading(ui, "Enter Recovery Shards (at least 3)");

    while state.recovery_shard_inputs.len() < 3 {
        state.recovery_shard_inputs.push(String::new());
    }

    for i in 0..state.recovery_shard_inputs.len() {
        let label = format!("Shard {} (hex)", i + 1);
        inputs::hex_input(ui, &mut state.recovery_shard_inputs[i], &label);
        ui.add_space(spacing::SM);
    }

    if state.recovery_shard_inputs.len() < 5 && buttons::std_button(ui, "+ Add another shard") {
        state.recovery_shard_inputs.push(String::new());
    }

    let valid_count = state
        .recovery_shard_inputs
        .iter()
        .filter(|s| !s.trim().is_empty())
        .count();

    ui.add_space(spacing::XL);
    ui.horizontal(|ui| {
        if buttons::std_button(ui, "Back") {
            state.go_back();
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if buttons::action_button(ui, "Begin Recovery", valid_count >= 3 && identity_ok) {
                state.current_page =
                    Page::Onboarding(OnboardingStep::RecoverIdentity(RecoverStep::NewPassphrase));
            }
        });
    });
}

fn render_recovering(ui: &mut Ui) {
    ui.add_space(40.0);
    feedback::loading_state(ui, "Recovering identity...");
}

fn render_new_passphrase(ui: &mut Ui, state: &mut AppState, rt: &tokio::runtime::Handle) {
    labels::section_heading(ui, "Set New Passphrase");
    labels::field_label(
        ui,
        "Choose a new passphrase to protect your recovery shards.",
    );
    ui.add_space(spacing::LG);

    let valid = domain::passphrase_input(
        ui,
        &mut state.recovery_passphrase,
        Some(&mut state.recovery_passphrase_confirm),
        true,
    );

    ui.add_space(spacing::XL);
    ui.horizontal(|ui| {
        if buttons::std_button(ui, "Back") {
            state.current_page =
                Page::Onboarding(OnboardingStep::RecoverIdentity(RecoverStep::EnterShards));
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if buttons::action_button(ui, "Recover", valid) {
                start_recovery(state, rt);
            }
        });
    });
}

fn start_recovery(state: &mut AppState, rt: &tokio::runtime::Handle) {
    let Ok(identity_id) = Uuid::parse_str(state.recovery_identity_id.trim()) else {
        state.add_toast(ToastLevel::Error, "Enter a valid identity ID".into());
        return;
    };
    let shard_hexes: Vec<String> = state
        .recovery_shard_inputs
        .iter()
        .filter(|s| !s.trim().is_empty())
        .cloned()
        .collect();
    let passphrase = state.recovery_passphrase.clone();
    let tx = state.tx.clone();
    let client = state.http_client.clone();

    state.current_page = Page::Onboarding(OnboardingStep::RecoverIdentity(RecoverStep::Recovering));

    rt.spawn(async move {
        match onboarding::recover_identity(&client, identity_id, &shard_hexes, &passphrase).await {
            Ok(outcome) => {
                let _ = tx.send(AppMessage::RecoveryComplete {
                    identity: outcome.identity,
                    session: outcome.session,
                    user_shard_hexes: outcome.user_shard_hexes,
                    stored_credentials: outcome.stored_credentials,
                    stored_session: outcome.stored_session,
                });
            }
            Err(e) => {
                let _ = tx.send(AppMessage::Error(e));
                let _ = tx.send(AppMessage::Navigate(Page::Onboarding(
                    OnboardingStep::RecoverIdentity(RecoverStep::EnterShards),
                )));
            }
        }
    });
}

fn render_new_shard_backup(ui: &mut Ui, state: &mut AppState) {
    labels::section_heading(ui, "New Recovery Shards");

    layout::warning_frame(
        ui,
        "These are new shards for this device. Store them securely; your previous set still reconstructs the same Neural Key, so keep or destroy it deliberately.",
    );

    ui.add_space(spacing::LG);
    for (i, shard_hex) in state.recovery_new_shards.clone().iter().enumerate() {
        domain::shard_card(ui, i, shard_hex);
        ui.add_space(spacing::SM);
    }

    ui.add_space(spacing::MD);
    domain::copy_all_shards_button(ui, &state.recovery_new_shards);

    ui.add_space(spacing::LG);
    domain::acknowledge_checkbox(
        ui,
        &mut state.recovery_shards_acknowledged,
        "I have securely stored all new shards",
    );

    ui.add_space(spacing::XL);
    if buttons::action_button(
        ui,
        "Continue to Dashboard",
        state.recovery_shards_acknowledged,
    ) {
        state.recovery_identity_id.clear();
        state.recovery_shard_inputs = vec![String::new(); 3];
        state.recovery_passphrase.clear();
        state.recovery_passphrase_confirm.clear();
        state.recovery_new_shards.clear();
        state.recovery_shards_acknowledged = false;
        state.current_page = Page::Dashboard;
    }
}
