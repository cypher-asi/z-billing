//! Namespaces (groups/orgs) and their membership.

use anyhow::{bail, Result};
use serde_json::{json, Value};

use crate::api::{field, short};
use crate::ctx::{Ctx, Session};

pub async fn run(ctx: &mut Ctx, owner: &Session, member_identity: Option<&str>) {
    ctx.report.section("Namespaces");
    let namespace = ctx.report.keep(
        "POST /v1/namespaces creates a namespace",
        create(ctx, owner).await,
    );
    let Some(namespace) = namespace else {
        return;
    };
    let path = format!("/v1/namespaces/{namespace}");
    let got = read(ctx, owner, &namespace).await;
    ctx.report
        .check("GET /v1/namespaces and /v1/namespaces/:id", got);
    let renamed = rename(ctx, owner, &path).await;
    ctx.report
        .check("PATCH /v1/namespaces/:id renames it", renamed);
    match member_identity {
        Some(member) => {
            let members = membership(ctx, owner, &path, member).await;
            ctx.report.check(
                "Members: add, list, change role, remove (/v1/namespaces/:id/members)",
                members,
            );
        }
        None => ctx
            .report
            .skip("Namespace membership", "no second identity was created"),
    }
    let lifecycle = lifecycle(ctx, owner, &path).await;
    ctx.report
        .check("Deactivate, reactivate and delete the namespace", lifecycle);
}

async fn create(ctx: &Ctx, owner: &Session) -> Result<(String, String)> {
    let body = json!({ "name": ctx.label() });
    let reply = ctx
        .api
        .post("/v1/namespaces", owner.token(), &body)
        .await?
        .expect(201)?;
    let id = field(&reply, "namespace_id")?;
    let detail = format!("namespace {id}");
    Ok((id, detail))
}

async fn read(ctx: &Ctx, owner: &Session, namespace: &str) -> Result<String> {
    let one = ctx
        .api
        .get(&format!("/v1/namespaces/{namespace}"), owner.token())
        .await?
        .expect(200)?;
    if one["active"] != true {
        bail!("new namespace is not active: {}", short(&one));
    }
    let all = ctx
        .api
        .get("/v1/namespaces", owner.token())
        .await?
        .expect(200)?;
    let list = all["namespaces"].as_array().cloned().unwrap_or_default();
    if !list.iter().any(|n| n["namespace_id"] == namespace) {
        bail!("namespace missing from list: {}", short(&all));
    }
    Ok(format!("{} namespace(s) listed", list.len()))
}

async fn rename(ctx: &Ctx, owner: &Session, path: &str) -> Result<String> {
    let name = format!("{} renamed", ctx.label());
    let reply = ctx
        .api
        .patch(path, owner.token(), &json!({ "name": name }))
        .await?
        .expect(200)?;
    if reply["name"] != name.as_str() {
        bail!("name not updated: {}", short(&reply));
    }
    Ok(name)
}

async fn membership(ctx: &Ctx, owner: &Session, path: &str, member: &str) -> Result<String> {
    let members = format!("{path}/members");
    let add = json!({ "identity_id": member, "role": "member" });
    ctx.api
        .post(&members, owner.token(), &add)
        .await?
        .expect(201)?;
    let listed = ctx.api.get(&members, owner.token()).await?.expect(200)?;
    let count = role_of(&listed, member)?.1;
    let one = format!("{members}/{member}");
    let updated = ctx
        .api
        .patch(&one, owner.token(), &json!({ "role": "admin" }))
        .await?
        .expect(200)?;
    if updated["role"] != "admin" {
        bail!("role not updated: {}", short(&updated));
    }
    let removed = ctx.api.delete(&one, owner.token(), &json!({})).await?;
    if removed.status != 204 {
        bail!("remove HTTP {}: {}", removed.status, short(&removed.body));
    }
    Ok(format!(
        "{count} member(s) after add; role changed; removed"
    ))
}

fn role_of(listed: &Value, member: &str) -> Result<(String, usize)> {
    let all = listed["members"].as_array().cloned().unwrap_or_default();
    let Some(entry) = all.iter().find(|m| m["identity_id"] == member) else {
        bail!("member missing: {}", short(listed));
    };
    Ok((field(entry, "role")?, all.len()))
}

async fn lifecycle(ctx: &Ctx, owner: &Session, path: &str) -> Result<String> {
    for action in ["deactivate", "reactivate"] {
        let reply = ctx
            .api
            .post(&format!("{path}/{action}"), owner.token(), &json!({}))
            .await?;
        if reply.status != 204 {
            bail!("{action} HTTP {}: {}", reply.status, short(&reply.body));
        }
    }
    let deleted = ctx.api.delete(path, owner.token(), &json!({})).await?;
    if deleted.status != 204 {
        bail!("delete HTTP {}: {}", deleted.status, short(&deleted.body));
    }
    let gone = ctx.api.get(path, owner.token()).await?;
    if gone.status == 200 {
        bail!("deleted namespace still readable");
    }
    Ok(format!("then GET returns HTTP {}", gone.status))
}
