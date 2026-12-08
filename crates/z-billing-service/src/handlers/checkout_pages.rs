//! Static checkout result pages served directly by zpay.
//!
//! These are shown after Stripe Checkout redirects back. A redirect is not
//! evidence of anything, so both pages use the same neutral copy and only send
//! the holder to zero sign in to check status and balance.

use axum::response::Html;

const SUCCESS_HTML: &str = r#"<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="UTF-8">
  <meta name="viewport" content="width=device-width, initial-scale=1.0">
  <title>Checkout Returned - AURA</title>
  <style>
    @import url('https://fonts.googleapis.com/css2?family=Inter:wght@400;500;600&display=swap');
    * { margin: 0; padding: 0; box-sizing: border-box; }
    body {
      font-family: 'Inter', sans-serif;
      background: #0d0d0d;
      color: #e0e0e0;
      min-height: 100vh;
      display: flex;
      flex-direction: column;
      align-items: center;
      justify-content: center;
    }
    .container { text-align: center; max-width: 420px; padding: 0 24px; }
    .icon {
      width: 64px; height: 64px; border-radius: 50%;
      background: rgba(1, 244, 203, 0.1); border: 2px solid #01f4cb;
      display: flex; align-items: center; justify-content: center;
      margin: 0 auto 32px;
    }
    .icon svg { width: 32px; height: 32px; stroke: #01f4cb; fill: none; stroke-width: 2.5; stroke-linecap: round; stroke-linejoin: round; }
    h1 { font-size: 24px; font-weight: 600; margin-bottom: 12px; color: #fff; }
    p { font-size: 15px; color: #a0a0a0; line-height: 1.6; }
    .brand { position: fixed; top: 32px; left: 32px; font-size: 14px; font-weight: 600; letter-spacing: 0.1em; color: #e0e0e0; }
  </style>
</head>
<body>
  <div class="brand">AURA</div>
  <div class="container">
    <div class="icon">
      <svg viewBox="0 0 24 24"><circle cx="12" cy="12" r="9"></circle><line x1="12" y1="11" x2="12" y2="16"></line><line x1="12" y1="8" x2="12" y2="8"></line></svg>
    </div>
    <h1>Checkout Returned</h1>
    <p>You have been returned from checkout. This page is not proof of payment, cancellation, settlement or credited funds.</p>
    <p>Use zero sign in with the same account and check your payment status and balance before paying again.</p>
  </div>
</body>
</html>"#;

const CANCELLED_HTML: &str = r#"<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="UTF-8">
  <meta name="viewport" content="width=device-width, initial-scale=1.0">
  <title>Checkout Returned - AURA</title>
  <style>
    @import url('https://fonts.googleapis.com/css2?family=Inter:wght@400;500;600&display=swap');
    * { margin: 0; padding: 0; box-sizing: border-box; }
    body {
      font-family: 'Inter', sans-serif;
      background: #0d0d0d;
      color: #e0e0e0;
      min-height: 100vh;
      display: flex;
      flex-direction: column;
      align-items: center;
      justify-content: center;
    }
    .container { text-align: center; max-width: 420px; padding: 0 24px; }
    .icon {
      width: 64px; height: 64px; border-radius: 50%;
      background: rgba(160, 160, 160, 0.1); border: 2px solid #606060;
      display: flex; align-items: center; justify-content: center;
      margin: 0 auto 32px;
    }
    .icon svg { width: 32px; height: 32px; stroke: #a0a0a0; fill: none; stroke-width: 2.5; stroke-linecap: round; stroke-linejoin: round; }
    h1 { font-size: 24px; font-weight: 600; margin-bottom: 12px; color: #fff; }
    p { font-size: 15px; color: #a0a0a0; line-height: 1.6; }
    .brand { position: fixed; top: 32px; left: 32px; font-size: 14px; font-weight: 600; letter-spacing: 0.1em; color: #e0e0e0; }
  </style>
</head>
<body>
  <div class="brand">AURA</div>
  <div class="container">
    <div class="icon">
      <svg viewBox="0 0 24 24"><circle cx="12" cy="12" r="9"></circle><line x1="12" y1="11" x2="12" y2="16"></line><line x1="12" y1="8" x2="12" y2="8"></line></svg>
    </div>
    <h1>Checkout Returned</h1>
    <p>You have been returned from checkout. This page is not proof of payment, cancellation, settlement or credited funds.</p>
    <p>Use zero sign in with the same account and check your payment status and balance before paying again.</p>
  </div>
</body>
</html>"#;

/// Checkout success page.
pub async fn success() -> Html<&'static str> {
    Html(SUCCESS_HTML)
}

/// Checkout cancelled page.
pub async fn cancelled() -> Html<&'static str> {
    Html(CANCELLED_HTML)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn return_pages_are_neutral() {
        for Html(page) in [success().await, cancelled().await] {
            let text = page.to_lowercase();
            assert!(page.contains("zero sign in"), "exact lowercase sign-in name");
            assert!(page.contains("same account"));
            assert!(page.contains("check your payment status and balance before paying again"));
            assert!(page.contains("not proof of payment, cancellation, settlement or credited funds"));
            for claim in ["successful", "complete", "have been added", "was not completed", "try again", "cancelled -"] {
                assert!(!text.contains(claim), "asserts an outcome: {claim}");
            }
            // No new links: the only external reference is the existing font import.
            assert!(!text.contains("<a ") && !text.contains("href") && !text.contains("<form"));
            assert_eq!(text.matches("https://").count(), 1);
            assert!(!page.contains("<polyline"), "no success checkmark");
        }
    }
}
