use egui::{RichText, Ui};

use crate::components::tokens::{colors, font_size, spacing};
use crate::components::{buttons, domain, feedback, inputs, labels, layout};
use crate::service::onboarding;
use crate::state::*;

pub fn render(ui: &mut Ui, state: &mut AppState, rt: &tokio::runtime::Handle) {
    if let Page::Onboarding(step) = &state.current_page {
        match step {
            OnboardingStep::Welcome => render_welcome(ui, state),
            OnboardingStep::CreateIdentity(step) => {
                render_create(ui, state, step.clone(), rt);
            }
            OnboardingStep::RecoverIdentity(step) => {
                crate::recover_ui::render(ui, state, step.clone(), rt);
            }
            OnboardingStep::JoinIdentity(step) => {
                crate::join_ui::render(ui, state, step.clone(), rt);
            }
            OnboardingStep::Login(step) => {
                render_login(ui, state, step.clone(), rt);
            }
        }
    }
}

fn render_welcome(ui: &mut Ui, state: &mut AppState) {
    layout::auth_screen_panel(ui, 500.0, |ui| {
        ui.add_space(60.0);
        ui.label(RichText::new("ZERO-ID").size(24.0).color(colors::ACCENT));
        ui.add_space(spacing::MD);
        labels::field_label(ui, "Self-sovereign identity, post-quantum ready");
        ui.add_space(spacing::XXXL);

        render_welcome_profile_selector(ui, state);
        ui.add_space(spacing::XXL);

        if buttons::action_button(ui, "Create New Identity", true) {
            state.navigate(Page::Onboarding(OnboardingStep::CreateIdentity(
                CreateStep::Passphrase,
            )));
        }
        ui.add_space(spacing::LG);
        if buttons::std_button(ui, "Recover Existing Identity") {
            state.navigate(Page::Onboarding(OnboardingStep::RecoverIdentity(
                RecoverStep::EnterShards,
            )));
        }
        ui.add_space(spacing::LG);
        if buttons::std_button(ui, "Add This Device to an Identity") {
            state.navigate(Page::Onboarding(OnboardingStep::JoinIdentity(
                JoinStep::Details,
            )));
        }
    });
}

fn render_welcome_profile_selector(ui: &mut Ui, state: &mut AppState) {
    if state.profiles.len() <= 1 {
        return;
    }

    let profiles: Vec<&ProfileInfo> = state.profiles.iter().collect();
    let selected = state.active_profile.clone();

    ui.horizontal(|ui| {
        labels::hint_label(ui, "Profile");

        let combo = egui::ComboBox::from_id_salt("welcome_profile_selector")
            .selected_text(
                RichText::new(&selected)
                    .color(colors::TEXT_SECONDARY)
                    .size(font_size::BODY),
            )
            .width(140.0);

        let response = combo.show_ui(ui, |ui| {
            let mut switched_to: Option<String> = None;
            for p in &profiles {
                let label = if p.has_credentials {
                    format!("{} ●", p.name)
                } else {
                    p.name.clone()
                };
                if ui.selectable_label(p.name == selected, label).clicked() && p.name != selected {
                    switched_to = Some(p.name.clone());
                }
            }
            switched_to
        });

        if let Some(Some(name)) = response.inner {
            let _ = state.tx.send(AppMessage::ProfileSwitched(name));
        }
    });

    let has_configured = profiles.iter().any(|p| p.has_credentials && !p.is_active);
    if has_configured {
        ui.add_space(spacing::SM);
        labels::hint_label(ui, "● = has identity");
    }
}

// --- Login ---

fn render_login(ui: &mut Ui, state: &mut AppState, step: LoginStep, rt: &tokio::runtime::Handle) {
    layout::auth_screen_panel(ui, 500.0, |ui| {
        ui.add_space(40.0);

        ui.label(
            RichText::new("WELCOME BACK")
                .size(font_size::SUBTITLE)
                .color(colors::TEXT_HEADING),
        );
        ui.add_space(spacing::XXL);

        match step {
            LoginStep::EnterPassphrase => render_passphrase_entry(ui, state, rt),
            LoginStep::Authenticating => render_authenticating(ui),
        }
    });
}

fn render_passphrase_entry(ui: &mut Ui, state: &mut AppState, rt: &tokio::runtime::Handle) {
    render_profile_switcher(ui, state);
    ui.add_space(spacing::LG);

    labels::field_label(ui, "Enter your passphrase to unlock");
    ui.add_space(spacing::XL);

    inputs::text_input_password(ui, &mut state.login_passphrase, "Passphrase");
    ui.add_space(spacing::LG);

    ui.add_space(spacing::XL);
    render_login_help(ui, state);
    ui.add_space(spacing::XL);

    let can_login = !state.login_passphrase.is_empty();

    ui.horizontal(|ui| {
        if buttons::std_button(ui, "Recover Identity") {
            state.navigate(Page::Onboarding(OnboardingStep::RecoverIdentity(
                RecoverStep::EnterShards,
            )));
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if buttons::action_button(ui, "Login", can_login) {
                start_login(state, rt);
            }
        });
    });
}

fn render_profile_switcher(ui: &mut Ui, state: &mut AppState) {
    let profiles: Vec<String> = state.profiles.iter().map(|p| p.name.clone()).collect();
    if profiles.is_empty() {
        return;
    }

    ui.horizontal(|ui| {
        labels::hint_label(ui, "Profile");

        let mut selected = state.active_profile.clone();
        let response = egui::ComboBox::from_id_salt("onboarding_profile_selector")
            .selected_text(
                RichText::new(selected.clone())
                    .color(colors::TEXT_SECONDARY)
                    .size(font_size::BODY),
            )
            .show_ui(ui, |ui| {
                let mut switched_to: Option<String> = None;
                for name in &profiles {
                    if ui.selectable_label(*name == selected, name).clicked() && *name != selected {
                        switched_to = Some(name.clone());
                    }
                }
                switched_to
            });

        if let Some(Some(name)) = response.inner {
            selected = name.clone();
            let _ = state.tx.send(AppMessage::ProfileSwitched(name));
        }

        let _ = selected;
    });
}

fn render_login_help(ui: &mut Ui, state: &AppState) {
    layout::card_frame().show(ui, |ui| {
        labels::hint_label(
            ui,
            "If this device was revoked, passphrase login will fail.",
        );
        labels::hint_label(
            ui,
            "Use Recover Identity to re-enroll this machine, or switch Profile to access another identity.",
        );
        if !state.profiles.is_empty() {
            labels::hint_label(
                ui,
                &format!("Current profile: {}", state.active_profile),
            );
        }
    });
}

fn start_login(state: &mut AppState, rt: &tokio::runtime::Handle) {
    let passphrase = state.login_passphrase.clone();
    let tx = state.tx.clone();
    let client = state.http_client.clone();

    let cred_path = state.storage.credentials_path();
    let creds: StoredCredentials = match state.storage.read_json(&cred_path) {
        Ok(c) => c,
        Err(e) => {
            state.add_toast(ToastLevel::Error, e.to_string());
            return;
        }
    };

    state.current_page = Page::Onboarding(OnboardingStep::Login(LoginStep::Authenticating));

    rt.spawn(async move {
        match onboarding::login(&client, &passphrase, &creds).await {
            Ok((session, identity)) => {
                let stored_session = onboarding::stored_session(&session);
                let _ = tx.send(AppMessage::LoginSuccess {
                    session,
                    identity,
                    stored_session,
                });
            }
            Err(e) => {
                let _ = tx.send(AppMessage::Error(e));
                let _ = tx.send(AppMessage::Navigate(Page::Onboarding(
                    OnboardingStep::Login(LoginStep::EnterPassphrase),
                )));
            }
        }
    });
}

fn render_authenticating(ui: &mut Ui) {
    ui.add_space(40.0);
    feedback::loading_state(ui, "Authenticating...");
}

// --- Create Identity ---

fn render_create(ui: &mut Ui, state: &mut AppState, step: CreateStep, rt: &tokio::runtime::Handle) {
    layout::auth_screen_panel(ui, 600.0, |ui| {
        let step_idx = match &step {
            CreateStep::Generating => 0,
            CreateStep::Passphrase => 1,
            CreateStep::ShardBackup => 2,
        };
        feedback::progress_stepper(ui, &["Generate", "Passphrase", "Backup"], step_idx);
        ui.add_space(spacing::XXL);

        match step {
            CreateStep::Passphrase => render_create_passphrase(ui, state, rt),
            CreateStep::Generating => render_creating(ui),
            CreateStep::ShardBackup => render_shard_backup(ui, state),
        }
    });
}

fn render_create_passphrase(ui: &mut Ui, state: &mut AppState, rt: &tokio::runtime::Handle) {
    labels::section_heading(ui, "Protect Your Identity");
    labels::field_label(
        ui,
        "Choose a strong passphrase to protect your backup shard.",
    );
    ui.add_space(spacing::XL);

    let valid = domain::passphrase_input(
        ui,
        &mut state.create_passphrase,
        Some(&mut state.create_passphrase_confirm),
        true,
    );

    ui.add_space(spacing::XXL);
    ui.horizontal(|ui| {
        if buttons::std_button(ui, "Back") {
            state.go_back();
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if buttons::action_button(ui, "Create Identity", valid) {
                let passphrase = state.create_passphrase.clone();
                let tx = state.tx.clone();
                let client = state.http_client.clone();

                state.current_page =
                    Page::Onboarding(OnboardingStep::CreateIdentity(CreateStep::Generating));

                rt.spawn(async move {
                    match onboarding::create_identity(&client, &passphrase).await {
                        Ok(outcome) => {
                            let _ = tx.send(AppMessage::IdentityCreated {
                                identity: outcome.identity,
                                session: outcome.session,
                                user_shard_hexes: outcome.user_shard_hexes,
                                stored_credentials: outcome.stored_credentials,
                                stored_session: outcome.stored_session,
                            });
                        }
                        Err(e) => {
                            let _ = tx.send(AppMessage::Error(e));
                        }
                    }
                });
            }
        });
    });
}

fn render_creating(ui: &mut Ui) {
    ui.add_space(40.0);
    feedback::loading_state(ui, "Generating Neural Key and creating identity...");
    ui.add_space(spacing::MD);
    labels::hint_label(ui, "This may take a moment (Argon2id key derivation)");
}

fn render_shard_backup(ui: &mut Ui, state: &mut AppState) {
    labels::section_heading(ui, "Recovery Shards");

    layout::warning_frame(
        ui,
        "These recovery shards are the ONLY way to recover your identity. Store each shard in a different secure location. They will NOT be shown again.",
    );
    ui.add_space(spacing::LG);

    for (i, shard_hex) in state.create_user_shards.clone().iter().enumerate() {
        domain::shard_card(ui, i, shard_hex);
        ui.add_space(spacing::SM);
    }

    ui.add_space(spacing::MD);
    domain::copy_all_shards_button(ui, &state.create_user_shards);

    ui.add_space(spacing::LG);
    domain::acknowledge_checkbox(
        ui,
        &mut state.create_shards_acknowledged,
        "I have securely stored all three shards",
    );

    ui.add_space(spacing::XL);
    if buttons::action_button(
        ui,
        "Continue to Dashboard",
        state.create_shards_acknowledged,
    ) {
        state.create_passphrase.clear();
        state.create_passphrase_confirm.clear();
        state.create_user_shards.clear();
        state.create_shards_acknowledged = false;
        state.current_page = Page::Dashboard;
    }
}
