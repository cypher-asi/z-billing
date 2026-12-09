//! Machine (device) keys: enroll a second device, list, log in, revoke.

use anyhow::{bail, Result};
use serde_json::{json, Value};

use crate::api::{field, short};
use crate::ctx::{machine_session, Ctx};
use crate::keys::{now, Machine};
use crate::suites::self_custody::SelfCustodyRun;

pub async fn run(ctx: &mut Ctx, identity: &SelfCustodyRun) {
    ctx.report.section("Machine keys (multi-device)");
    let device = format!("{} second device", ctx.label());
    let machine = match Machine::generate(&identity.keys.identity_id, &device) {
        Ok(machine) => machine,
        Err(error) => {
            ctx.report
                .check("Generate a second machine key", Err(error));
            return;
        }
    };
    let enrolled = enroll(ctx, identity, &machine).await;
    if !ctx.report.check(
        "POST /v1/machines/enroll adds a device signed by the identity key",
        enrolled,
    ) {
        return;
    }
    let listed = list(ctx, identity, &machine, false).await;
    ctx.report
        .check("GET /v1/machines lists both devices", listed);
    let login = machine_session(&ctx.api, &machine)
        .await
        .map(|s| format!("session {}", s.session_id));
    ctx.report.check("The enrolled device logs in", login);
    let revoked = revoke(ctx, identity, &machine).await;
    ctx.report.check(
        "DELETE /v1/machines/:id revokes the device; it can no longer log in",
        revoked,
    );
}

async fn enroll(ctx: &Ctx, identity: &SelfCustodyRun, machine: &Machine) -> Result<String> {
    let body = identity.keys.enrollment_body(machine, now())?;
    let reply = ctx
        .api
        .post("/v1/machines/enroll", identity.session.token(), &body)
        .await?
        .expect(200)?;
    Ok(format!("machine {}", field(&reply, "machine_id")?))
}

async fn machines(ctx: &Ctx, identity: &SelfCustodyRun) -> Result<Vec<Value>> {
    let body = ctx
        .api
        .get("/v1/machines", identity.session.token())
        .await?
        .expect(200)?;
    Ok(body["machines"].as_array().cloned().unwrap_or_default())
}

async fn list(
    ctx: &Ctx,
    identity: &SelfCustodyRun,
    machine: &Machine,
    revoked: bool,
) -> Result<String> {
    let all = machines(ctx, identity).await?;
    let id = machine.machine_id.to_string();
    let Some(entry) = all.iter().find(|m| m["machine_id"] == id.as_str()) else {
        bail!("machine {id} missing from {}", short(&Value::Array(all)));
    };
    if entry["revoked"] != revoked {
        bail!(
            "machine {id} revoked={}, expected {revoked}",
            entry["revoked"]
        );
    }
    Ok(format!("{} machine(s)", all.len()))
}

async fn revoke(ctx: &Ctx, identity: &SelfCustodyRun, machine: &Machine) -> Result<String> {
    let path = format!("/v1/machines/{}", machine.machine_id);
    let body = json!({ "reason": format!("{} cleanup", ctx.label()) });
    let reply = ctx
        .api
        .delete(&path, identity.session.token(), &body)
        .await?;
    if reply.status != 204 {
        bail!(
            "revoking from the identity's first device: HTTP {}: {}",
            reply.status,
            short(&reply.body)
        );
    }
    let listing = revoked_listing(ctx, identity, machine).await?;
    match machine_session(&ctx.api, machine).await {
        Ok(_) => bail!("revoked machine still logs in"),
        Err(error) => Ok(format!("{listing}; login refused ({error:#})")),
    }
}

/// GET /v1/machines lists active devices only, so a revoked one is either
/// gone from the list or, if listed, marked revoked.
async fn revoked_listing(
    ctx: &Ctx,
    identity: &SelfCustodyRun,
    machine: &Machine,
) -> Result<String> {
    let all = machines(ctx, identity).await?;
    let id = machine.machine_id.to_string();
    match all.iter().find(|m| m["machine_id"] == id.as_str()) {
        None => Ok("no longer listed".to_string()),
        Some(entry) if entry["revoked"] == true => Ok("listed as revoked".to_string()),
        Some(_) => bail!("machine {id} still listed as active"),
    }
}
