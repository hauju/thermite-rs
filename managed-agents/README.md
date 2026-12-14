# Managed Agents

Thermite's reference triage agent as [Claude Managed Agents](https://platform.claude.com/docs/en/managed-agents/overview)
resources, kept in sync with `ant apply`. The agent is a plain MCP client of `/mcp`; nothing here
is required to run Thermite, and Thermite itself never calls a model.

```
agents/triage.md            the agent: model, the thermite MCP server, system prompt
environments/cloud.yaml     a cloud container whose egress is limited to MCP servers
vaults/thermite-demo.yaml   the vault that holds the thermite.rs API key (the key is added by hand)
deployments/triage.md       hourly: one session that drains the queue
claude-lock.json            written by `ant apply`; maps each file to its resource id — commit it
```

**Not running (2026-12-14).** The agent definition and environment exist; the deployment and
vault were removed with demo.thermite.rs. To run it: `ant apply vaults`, put the new vault id
into `deployments/triage.md`, add the key (below), then `ant apply deployments`.

## Apply

From this directory (the lockfile lives here):

```sh
ant apply --dry-run -v agents environments vaults deployments   # the plan
ant apply agents environments vaults deployments                # create / update
```

It triages thermite.rs. Mint its key there: sign in, select the organization whose projects it
should diagnose (**instance** for the hosted projects), then **Settings → API keys**. Add the key
to the vault with the command in `vaults/thermite-demo.yaml` (the file keeps its name from the
retired demo instance, so the lockfile entry stays the same vault). The key reaches only the
organizations it was created in, so that choice is the agent's scope.

The deployment fires on its own. To try it without waiting:

```sh
ant beta:deployments run --deployment-id "$(jq -r '.resources["./deployments/triage.md"].id' claude-lock.json)"
```

Pointing it at another instance means changing the URL in `agents/triage.md` and the credential's
`mcp_server_url` together: credentials are matched to servers by URL.

The schedule is the only trigger. Reacting to an alert instead would mean something holding an
Anthropic key calling `POST /v1/deployments/{id}/run` when Thermite's alert webhook fires; Managed
Agents has no inbound trigger of its own.
