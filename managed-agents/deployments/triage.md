---
# yaml-language-server: $schema=https://platform.claude.com/schemas/ant/beta/deployment.json
name: Thermite triage
description: Hourly sweep of thermite.rs's triage queue. Thermite's lease model makes overlapping runs safe.
agent: ../agents/triage.md
environment_id: ../environments/cloud.yaml
# `ant apply` does not resolve a path here: apply `vaults` first, then put the id it wrote to
# claude-lock.json for ./vaults/thermite-demo.yaml here. Not deployed since 2026-12-14 (the
# previous deployment and vault were removed when demo.thermite.rs was retired).
vault_ids:
  - vlt_REPLACE_WITH_VAULT_ID
# An empty run costs a few cents; a run that finds work is bounded by the budget below.
schedule:
  type: cron
  expression: "0 * * * *"
  timezone: UTC
# Hard cap per fired session, in cents. A run that finds nothing costs a few cents; this is the
# ceiling for a run that finds a lot.
budget:
  type: limit
  max_list_cost:
    amount: "300"
    currency: USD
---

Drain the triage queue once: claim, diagnose and post an analysis for every pending issue, then stop.
