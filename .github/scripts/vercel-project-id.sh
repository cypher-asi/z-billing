#!/usr/bin/env sh
# Looks up the Vercel project named VERCEL_PROJECT_NAME in team
# VERCEL_ORG_ID with VERCEL_TOKEN and writes `id=<project id>` to
# $GITHUB_OUTPUT. Deploys use that ID, so a VERCEL_PROJECT_ID secret that
# names another project cannot send zauth over another site; it only gets
# a warning naming the ID it should hold. Project IDs are not secret.
set -eu
id="$(curl -fsS --max-time 30 -H "Authorization: Bearer $VERCEL_TOKEN" \
    "https://api.vercel.com/v9/projects/$VERCEL_PROJECT_NAME?teamId=$VERCEL_ORG_ID" |
    jq -er .id)"
if [ "$id" != "${VERCEL_PROJECT_ID:-}" ]; then
    echo "::warning title=VERCEL_PROJECT_ID is not the $VERCEL_PROJECT_NAME project::Deploying to $VERCEL_PROJECT_NAME ($id); set the VERCEL_PROJECT_ID secret to $id"
fi
echo "Vercel project $VERCEL_PROJECT_NAME: $id"
echo "id=$id" >> "$GITHUB_OUTPUT"
