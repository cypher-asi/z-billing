//! Text of the verification and password-reset emails.

use zid_methods::{EmailTokenPurpose, IssuedEmailToken};

use super::EmailMessage;

/// Minutes or hours until `expires_at`, for the email body.
fn validity(issued: &IssuedEmailToken) -> String {
    let secs = issued.purpose.ttl_secs();
    if secs >= 3600 {
        format!("{} hours", secs / 3600)
    } else {
        format!("{} minutes", secs / 60)
    }
}

/// The email carrying `issued`'s link, pointing at `app_base_url`.
pub(super) fn compose(issued: &IssuedEmailToken, app_base_url: &str) -> EmailMessage {
    let (path, subject, action, ignore) = match issued.purpose {
        EmailTokenPurpose::VerifySignUp | EmailTokenPurpose::AttachEmail => (
            "verify-email",
            "Verify your email address",
            "confirm this email address for your zID account",
            "If you did not ask for this, you can ignore this email.",
        ),
        EmailTokenPurpose::ResetPassword => (
            "reset-password",
            "Reset your zID password",
            "choose a new password for your zID account",
            "If you did not ask to reset your password, ignore this email: \
             your password stays the same.",
        ),
    };
    let link = format!("{app_base_url}/{path}?token={}", issued.token);
    let validity = validity(issued);
    let text = format!(
        "Open this link to {action}:\n\n{link}\n\nThe link works once and expires in {validity}.\n\n{ignore}\n"
    );
    let html = format!(
        "<p>Open this link to {action}:</p>\
         <p><a href=\"{link}\">{link}</a></p>\
         <p>The link works once and expires in {validity}.</p>\
         <p>{ignore}</p>"
    );
    EmailMessage {
        to: issued.email.clone(),
        subject: subject.to_string(),
        text,
        html,
    }
}
