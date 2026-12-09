#!/usr/bin/env sh
# Prints the name of the Vercel project that VERCEL_PROJECT_ID (in team
# VERCEL_ORG_ID) names, read with VERCEL_TOKEN. CI deploys only when it is
# the expected project, so a wrong ID cannot deploy over another site.
set -eu
curl -fsS --max-time 30 -H "Authorization: Bearer $VERCEL_TOKEN" \
    "https://api.vercel.com/v9/projects/$VERCEL_PROJECT_ID?teamId=$VERCEL_ORG_ID" |
    jq -er .name
