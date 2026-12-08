//! Machines > Enroll: authorize a new machine's enrollment request.
//!
//! The new machine made its own key (see `service::join`) and shows a request
//! token plus a fingerprint. Here the user pastes the token, checks the
//! fingerprint, and this device rebuilds the identity key to sign exactly
//! that machine key: from its two stored shards (passphrase) plus one user
//! shard, or, on a device without shards, from three user shards.

use egui::Ui;
use zid_crypto::MachineEnrollmentRequest;

use crate::components::tokens::spacing;
use crate::components::{buttons, data_display, inputs, labels};
use crate::error::AppError;
use crate::infra::http_client::HttpClient;
use crate::service::{key_shard, machine};
use crate::state::{AppMessage, AppState, MachineViewModel, StoredCredentials, ToastLevel};

/// Reset the dialog and forget everything typed into it.
pub fn close(state: &mut AppState) {
    state.show_enroll_dialog = false;
    state.enroll_request_token.clear();
    state.enroll_passphrase.clear();
    state.enroll_shard_inputs.clear();
}

/// How this device rebuilds the identity key.
#[derive(Clone)]
enum Unlock {
    /// Passphrase + device shards + one user shard.
    DeviceShards {
        passphrase: String,
        user_shard: String,
    },
    /// Three user shards (enrolled device: no stored shards).
    UserShards(Vec<String>),
}

pub fn render(ui: &mut Ui, state: &mut AppState, rt: &tokio::runtime::Handle) {
    let creds: Option<StoredCredentials> = state
        .storage
        .read_json(&state.storage.credentials_path())
        .ok();
    let has_shards = creds.as_ref().is_some_and(|c| c.shards.is_some());
    let wanted = if has_shards { 1 } else { 3 };
    state.enroll_shard_inputs.resize(wanted, String::new());

    let mut open = true;
    egui::Window::new("Enroll New Machine")
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .fixed_size([440.0, 0.0])
        .open(&mut open)
        .show(ui.ctx(), |ui| {
            let request = render_request_input(ui, state, creds.as_ref());
            let ready = request.is_some() && render_unlock_inputs(ui, state, has_shards);
            ui.add_space(spacing::XL);
            ui.horizontal(|ui| {
                if buttons::ghost_button(ui, "Cancel") {
                    close(state);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if buttons::action_button(ui, "Enroll", ready) {
                        if let (Some(request), Some(creds)) = (request, creds.clone()) {
                            start_enrollment(state, rt, request, creds, has_shards);
                        }
                    }
                });
            });
        });
    if !open {
        close(state);
    }
}

/// The request input; returns the request once it parses and is for this
/// device's identity.
fn render_request_input(
    ui: &mut Ui,
    state: &mut AppState,
    creds: Option<&StoredCredentials>,
) -> Option<MachineEnrollmentRequest> {
    labels::field_label(ui, "Paste the enrollment request shown on the new machine.");
    ui.add_space(spacing::SM);
    ui.add(
        egui::TextEdit::multiline(&mut state.enroll_request_token)
            .hint_text("Enrollment request (zidenroll1....)")
            .desired_rows(4)
            .desired_width(f32::INFINITY)
            .font(egui::TextStyle::Monospace),
    );
    if state.enroll_request_token.trim().is_empty() {
        return None;
    }
    let request = match MachineEnrollmentRequest::from_token(&state.enroll_request_token) {
        Ok(request) => request,
        Err(e) => {
            labels::error_label(ui, &format!("Not a valid enrollment request: {e}"));
            return None;
        }
    };
    if creds.map(|c| c.identity_id) != Some(request.identity_id) {
        labels::error_label(ui, "This request is for a different identity.");
        return None;
    }
    ui.add_space(spacing::SM);
    data_display::info_grid(ui, "enroll_request", |ui| {
        data_display::kv_row(ui, "Device", &request.device_name);
        data_display::kv_row(ui, "Platform", &request.device_platform);
        data_display::kv_row(ui, "Fingerprint", &request.fingerprint());
    });
    labels::hint_label(ui, "Check that the new machine shows the same fingerprint.");
    Some(request)
}

/// Passphrase/shard inputs; returns whether they are filled in.
fn render_unlock_inputs(ui: &mut Ui, state: &mut AppState, has_shards: bool) -> bool {
    ui.add_space(spacing::MD);
    if has_shards {
        inputs::text_input_password(ui, &mut state.enroll_passphrase, "Passphrase");
        ui.add_space(spacing::MD);
        labels::hint_label(ui, "Enter one of your three recovery shards (hex)");
    } else {
        labels::hint_label(
            ui,
            "This device holds no Neural Shards: enter three recovery shards (hex)",
        );
    }
    for (i, shard) in state.enroll_shard_inputs.iter_mut().enumerate() {
        inputs::hex_input(ui, shard, &format!("Recovery shard {} (hex)", i + 1));
        ui.add_space(spacing::SM);
    }
    let shards_filled = state
        .enroll_shard_inputs
        .iter()
        .all(|s| !s.trim().is_empty());
    shards_filled && (!has_shards || !state.enroll_passphrase.is_empty())
}

fn start_enrollment(
    state: &mut AppState,
    rt: &tokio::runtime::Handle,
    request: MachineEnrollmentRequest,
    creds: StoredCredentials,
    has_shards: bool,
) {
    let unlock = if has_shards {
        Unlock::DeviceShards {
            passphrase: state.enroll_passphrase.clone(),
            user_shard: state
                .enroll_shard_inputs
                .first()
                .cloned()
                .unwrap_or_default(),
        }
    } else {
        Unlock::UserShards(state.enroll_shard_inputs.clone())
    };
    let tx = state.tx.clone();
    let client = state.http_client.clone();
    state.add_toast(ToastLevel::Info, "Enrolling machine...".into());
    rt.spawn(async move {
        let msg = match run_enrollment(&client, &request, &creds, &unlock).await {
            Ok(vm) => AppMessage::MachineEnrolled(vm),
            Err(e) => AppMessage::Error(e),
        };
        let _ = tx.send(msg);
    });
}

async fn run_enrollment(
    client: &HttpClient,
    request: &MachineEnrollmentRequest,
    creds: &StoredCredentials,
    unlock: &Unlock,
) -> Result<MachineViewModel, AppError> {
    let identity_key = match unlock {
        Unlock::DeviceShards {
            passphrase,
            user_shard,
        } => key_shard::identity_key_from_device(creds, passphrase, user_shard)?,
        Unlock::UserShards(shards) => {
            key_shard::identity_key_from_shards(&creds.identity_id, shards)?
        }
    };
    let response = machine::enroll(client, request, &identity_key).await?;
    Ok(MachineViewModel {
        machine_id: response.machine_id,
        device_name: request.device_name.clone(),
        device_platform: request.device_platform.clone(),
        created_at: response.enrolled_at,
        last_used_at: None,
        revoked: false,
    })
}
