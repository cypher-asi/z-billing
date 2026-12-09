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

/// The server lists only active devices, so a revoked one is either gone
/// from the list or, should the list ever show revoked devices, flagged.
async fn ensure_not_listed_active(
    ctx: &Ctx,
    identity: &SelfCustodyRun,
    machine: &Machine,
) -> Result<()> {
    let all = machines(ctx, identity).await?;
    let id = machine.machine_id.to_string();
    let entry = all.iter().find(|m| m["machine_id"] == id.as_str());
    if entry.is_some_and(|m| m["revoked"] != true) {
        bail!("revoked machine {id} is still listed as active");
    }
    Ok(())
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
    ensure_not_listed_active(ctx, identity, machine).await?;
    match machine_session(&ctx.api, machine).await {
        Ok(_) => bail!("revoked machine still logs in"),
        Err(error) => Ok(format!(
            "no longer listed as active; login refused ({error:#})"
        )),
    }
}
