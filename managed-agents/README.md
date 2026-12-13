# Managed Agents

Thermite's reference triage agent as [Claude Managed Agents](https://platform.claude.com/docs/en/managed-agents/overview)
resources, kept in sync with `ant apply`. The agent is a plain MCP client of `/mcp`; nothing here
is required to run Thermite, and Thermite itself never calls a model.

```
agents/triage.md            the agent: model, the thermite MCP server, system prompt
environments/cloud.yaml     a cloud container whose egress is limited to MCP servers
vaults/thermite-demo.yaml   the vault that holds the Thermite API key (the key is added by hand)
deployments/triage.md       hourly: one session that drains the queue
claude-lock.json            written by `ant apply`; maps each file to its resource id — commit it
```

## Apply

From this directory (the lockfile lives here):

```sh
ant apply --dry-run -v agents environments vaults deployments   # the plan
ant apply agents environments vaults deployments                # create / update
```

For the demo feed, first sign in on the target Thermite instance with
`THERMITE_ADMIN_EMAIL` and `THERMITE_ADMIN_PASSWORD`. This claims `instance` (org 1)
if it has no owner. Select **instance**, then mint an `oat_` key in **Settings → API keys**.
Add it to the vault using the command in `vaults/thermite-demo.yaml`.

**Upgrading through migration 0032?** Replace the existing vault credential with a newly
minted key. The agent may have used the shared demo account, which this migration deletes
along with all its keys.

The deployment fires on its own. To try it without waiting:

```sh
ant beta:deployments run --deployment-id "$(jq -r '.resources["./deployments/triage.md"].id' claude-lock.json)"
```

Pointing it at another instance means changing the URL in `agents/triage.md` and the credential's
`mcp_server_url` together: credentials are matched to servers by URL.

The schedule is the only trigger. Reacting to an alert instead would mean something holding an
Anthropic key calling `POST /v1/deployments/{id}/run` when Thermite's alert webhook fires; Managed
Agents has no inbound trigger of its own.
