#!/usr/bin/env sh
# Finds the Vercel project that serves PRODUCTION_DOMAIN in team
# VERCEL_ORG_ID, read with VERCEL_TOKEN, and writes `id=<project id>` to
# $GITHUB_OUTPUT. Deploys use that ID, so a VERCEL_PROJECT_ID secret that
# names another project cannot send zauth over another site; it only gets
# a warning naming the ID it should hold. Project IDs and names are not
# secret, so the error lists the projects the token can see.
set -eu
api="https://api.vercel.com/v10/projects?teamId=$VERCEL_ORG_ID&limit=100"
# Up to 10 pages of 100 projects, merged into one {"projects": [...]}.
projects='{"projects":[]}'
url="$api"
for _ in 1 2 3 4 5 6 7 8 9 10; do
    page="$(curl -fsS --max-time 30 -H "Authorization: Bearer $VERCEL_TOKEN" "$url")"
    projects="$(printf '%s\n%s' "$projects" "$page" | jq -s '{projects: (.[0].projects + .[1].projects)}')"
    next="$(printf '%s' "$page" | jq -r '.pagination.next // empty')"
    [ -n "$next" ] || break
    url="$api&until=$next"
done
# A project's domains: its aliases and its production target's aliases.
id="$(printf '%s' "$projects" | jq -r --arg d "$PRODUCTION_DOMAIN" '
    [.projects[]
     | select(([.alias[]? | if type == "object" then .domain else . end]
               + [.targets.production.alias[]?]) | index($d))
     | .id][0] // empty')"
if [ -z "$id" ]; then
    names="$(printf '%s' "$projects" | jq -r '[.projects[].name] | join(", ")')"
    echo "::error title=No Vercel project for $PRODUCTION_DOMAIN::None of the projects VERCEL_TOKEN sees in team VERCEL_ORG_ID serves $PRODUCTION_DOMAIN. Projects: $names"
    # Says which secret is wrong: the team VERCEL_ORG_ID names, the account
    # VERCEL_TOKEN belongs to and the teams it can reach. Team slugs and
    # usernames are not secret; values equal to a secret are masked anyway.
    get() { curl -sS --max-time 30 -H "Authorization: Bearer $VERCEL_TOKEN" "https://api.vercel.com$1" || true; }
    org="$(get "/v2/teams/$VERCEL_ORG_ID" | jq -r '.slug // .error.message // "?"' 2>/dev/null || echo "?")"
    user="$(get /v2/user | jq -r '.user.username // .error.message // "?"' 2>/dev/null || echo "?")"
    teams="$(get "/v2/teams?limit=100" | jq -r '[.teams[]? | "\(.slug) (\(.id))"] | join(", ")' 2>/dev/null || echo "?")"
    echo "::error title=Vercel secrets::VERCEL_ORG_ID is team '$org'; VERCEL_TOKEN belongs to '$user' and reaches teams: ${teams:-none}"
    exit 1
fi
if [ "$id" != "${VERCEL_PROJECT_ID:-}" ]; then
    echo "::warning title=VERCEL_PROJECT_ID is not the $PRODUCTION_DOMAIN project::Deploying to $id; set the VERCEL_PROJECT_ID secret to $id"
else
    echo "VERCEL_PROJECT_ID matches the project of $PRODUCTION_DOMAIN"
fi
echo "Vercel project of $PRODUCTION_DOMAIN: $id"
echo "id=$id" >> "$GITHUB_OUTPUT"
