//! Text of the verification, sign-up, account-exists and password-reset
//! emails.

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

/// The email for `issued`, linking to pages under `app_base_url`.
pub(super) fn compose(issued: &IssuedEmailToken, app_base_url: &str) -> EmailMessage {
    let (path, subject, action, ignore) = match issued.purpose {
        EmailTokenPurpose::AccountExists => return account_exists(issued, app_base_url),
        EmailTokenPurpose::VerifySignUp | EmailTokenPurpose::AttachEmail => (
            "verify-email",
            "Verify your email address",
            "confirm this email address for your zID account",
            "If you did not ask for this, you can ignore this email.",
        ),
        EmailTokenPurpose::CompleteSignUp => (
            "verify-email",
            "Confirm your email to create your zID account",
            "confirm this email address and create your zID account",
            "If you did not sign up, ignore this email: no account is created.",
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

/// Sent instead of a sign-up link when the address already has an account.
/// It carries no token: it points to sign-in and password reset.
fn account_exists(issued: &IssuedEmailToken, app_base_url: &str) -> EmailMessage {
    let sign_in = format!("{app_base_url}/signin");
    let reset = format!("{app_base_url}/forgot-password");
    let intro = "Someone tried to create a zID account with this email address, \
                 but it already has one.";
    let ignore = "If this was not you, you can ignore this email: nothing changed.";
    let text = format!(
        "{intro}\n\nSign in: {sign_in}\n\nForgot your password? Reset it: {reset}\n\n{ignore}\n"
    );
    let html = format!(
        "<p>{intro}</p>\
         <p>Sign in: <a href=\"{sign_in}\">{sign_in}</a></p>\
         <p>Forgot your password? Reset it: <a href=\"{reset}\">{reset}</a></p>\
         <p>{ignore}</p>"
    );
    EmailMessage {
        to: issued.email.clone(),
        subject: "You already have a zID account".to_string(),
        text,
        html,
    }
}
