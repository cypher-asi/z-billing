//! Account linking: an email/password credential on a self-custody identity,
//! credential listing, and OAuth provider configuration.

use anyhow::{bail, Result};
use serde_json::{json, Value};

use crate::api::{field, short};
use crate::ctx::{Ctx, Session};
use crate::opaque;
use crate::suites::email::TEST_PASSWORD;
use crate::suites::self_custody::SelfCustodyRun;

/// OAuth providers zid-server knows, with the env var prefix of each.
const PROVIDERS: [(&str, &str); 3] = [
    ("google", "OAUTH_GOOGLE"),
    ("x", "OAUTH_X"),
    ("epic", "OAUTH_EPIC"),
];

pub async fn run(ctx: &mut Ctx, identity: Option<&SelfCustodyRun>) {
    ctx.report.section("Account linking");
    if let Some(identity) = identity {
        link_email(ctx, identity).await;
    } else {
        ctx.report
            .skip("Link an email to a self-custody identity", "no identity");
    }
    let unknown = unknown_provider(ctx).await;
    ctx.report.check(
        "GET /v1/auth/oauth/:provider refuses an unknown provider (400)",
        unknown,
    );
    for (provider, env) in PROVIDERS {
        oauth_provider(ctx, provider, env, identity.map(|i| &i.session)).await;
    }
}

async fn link_email(ctx: &mut Ctx, identity: &SelfCustodyRun) {
    let email = ctx.test_email("linked");
    let linked = opaque::register(
        &ctx.api,
        "/v1/credentials/email/register",
        identity.session.token(),
        &email,
        TEST_PASSWORD,
        json!({}),
    )
    .await
    .map(|body| field(&body, "message").unwrap_or_default());
    if !ctx.report.check(
        "POST /v1/credentials/email/register/init+finish links an email",
        linked,
    ) {
        return;
    }
    let listed = list(ctx, &identity.session, &email).await;
    ctx.report
        .check("GET /v1/credentials lists the linked email", listed);
    let login = email_login(ctx, identity, &email).await;
    ctx.report.check(
        "Email login into the self-custody identity (with machine_id)",
        login,
    );
}

async fn list(ctx: &Ctx, session: &Session, email: &str) -> Result<String> {
    let body = ctx
        .api
        .get("/v1/credentials", session.token())
        .await?
        .expect(200)?;
    let credentials = body["credentials"].as_array().cloned().unwrap_or_default();
    if !credentials.iter().any(|c| c["method_id"] == email) {
        bail!("email missing: {}", short(&body));
    }
    let kinds: Vec<&str> = credentials
        .iter()
        .filter_map(|c| c["method_type"].as_str())
        .collect();
    Ok(format!("credentials: {}", kinds.join(", ")))
}

async fn email_login(ctx: &Ctx, identity: &SelfCustodyRun, email: &str) -> Result<String> {
    let machine_id = Some(identity.keys.machine.machine_id);
    let body = opaque::login(&ctx.api, email, TEST_PASSWORD, machine_id).await?;
    let session = Session::from_response(&body)?;
    let me = crate::ctx::identity_of(&ctx.api, &session.access_token).await?;
    if field(&me, "identity_id")? != identity.keys.identity_id.to_string() {
        bail!("logged into another identity: {}", short(&me));
    }
    Ok(format!("session {}", session.session_id))
}

async fn unknown_provider(ctx: &Ctx) -> Result<String> {
    ctx.api
        .get("/v1/auth/oauth/not-a-provider", None)
        .await?
        .expect_error(400)
}

/// Configured providers must hand out an authorization URL; unconfigured
/// ones are reported as skipped with the variables they need.
async fn oauth_provider(ctx: &mut Ctx, provider: &str, env: &str, session: Option<&Session>) {
    let step = format!("OAuth sign-in with {provider}: GET /v1/auth/oauth/{provider}");
    let reply = match ctx
        .api
        .get(&format!("/v1/auth/oauth/{provider}"), None)
        .await
    {
        Ok(reply) => reply,
        Err(error) => {
            ctx.report.check(&step, Err(error));
            return;
        }
    };
    if reply.status != 200 {
        let why = format!(
            "not configured (HTTP {}); needs {env}_CLIENT_ID, {env}_CLIENT_SECRET, {env}_REDIRECT_URI",
            reply.status
        );
        ctx.report.skip(&step, &why);
        return;
    }
    ctx.report.check(&step, authorization_url(&reply.body));
    if let Some(session) = session {
        let link_step = format!("OAuth link {provider}: POST /v1/credentials/oauth/{provider}");
        let linked = async {
            let path = format!("/v1/credentials/oauth/{provider}");
            let body = ctx.api.post(&path, session.token(), &json!({})).await?;
            authorization_url(&body.expect(200)?)
        }
        .await;
        ctx.report.check(&link_step, linked);
    }
}

fn authorization_url(body: &Value) -> Result<String> {
    let url = field(body, "authorization_url")?;
    field(body, "state")?;
    if !url.starts_with("https://") {
        bail!("authorization URL is not https: {url}");
    }
    let host: String = url
        .trim_start_matches("https://")
        .split('/')
        .next()
        .unwrap_or("")
        .to_string();
    Ok(format!("redirects to {host}"))
}
