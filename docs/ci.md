# GitLab, Azure Pipelines and other CI systems

Choose the entry point based on where the job waits.

| Entry point | Who polls for work | What runs |
| --- | --- | --- |
| `ic serve` | The GitHub coordinator or standalone agent | GitHub JIT runners on configured pools |
| `ic ci run` | Your existing CI runner | One command inside an isolated Linux guest |
| `ic ci gitlab` | GitLab Runner inside a fresh guest | At most one GitLab shell job |
| `ic ci azure` | The Azure Pipelines agent inside a fresh guest | One Azure job |

The three `ic ci` commands use local Apple container, Docker or Podman capacity. They need no Cloudflare account. They do not consume GitHub webhooks, automatically scale remote VMs or install a persistent service. A native poller occupies a slot and consumes one local start even if no job arrives.

## Prepare a trusted host

Start with the [local image and engine instructions](operations.md#choose-a-local-engine). The generic command works with `ic-runner:local`. For the native clients, build the pinned tools on top of that image. The example uses Docker and optionally imports the result into Apple container.

```sh
docker build -t ic-runner:local - <bridge/Dockerfile
docker build -t ic-multi:local - <bridge/ci.Dockerfile
# Optional on Apple silicon
docker save ic-multi:local | container image load
```

Keep configuration and counters on persistent storage outside your CI checkout. Use separate directories for different trust domains. Run these commands once per host configuration.

```sh
umask 077
mkdir -p "$HOME/.config/instantcompute"
cd "$HOME/.config/instantcompute"
ic init ci.local.json
ic provider add auto --image ic-multi:local --file ci.local.json --daily-limit 20
ic inventory ci.local.json
```

Use `--image ic-runner:local` if you only need command execution. Set `shared.slots` for parallel guests. Configure additional authorized sources as in [capacity](capacity.md). Matching local pools are tried in file order. A busy slot, missing image or depleted budget allows the next eligible pool. A started command is never automatically replayed. Use `ic ci --file PATH --label LABEL run ...` to pin architecture. Keep a separate config from a running GitHub service, which exclusively locks its pools.

## Existing pipelines

Run from your checked-out repository. `--checkout` streams a Git archive of HEAD without host mounts, untracked files, Git credentials from .git or submodule contents. Tracked secrets are included. The guest gets the image environment and no automatic CI variables. Output streams to the pipeline and the command exit code propagates. Files written inside the guest disappear on cleanup. Use a trusted artifact service for persistent output. Avoid putting secrets in arguments.

GitLab CI example for a preconfigured private runner

```yaml
test:
  tags: [ic-host]
  script:
    - ic ci --file "$HOME/.config/instantcompute/ci.local.json" run --checkout -- cargo test --locked
```

Azure Pipelines example for a preconfigured Linux or macOS host

```yaml
pool:
  name: IC-Hosts
steps:
  - checkout: self
  - bash: ic ci --file "$HOME/.config/instantcompute/ci.local.json" run --checkout -- cargo test --locked
```

The same command works in a Jenkins shell step, Buildkite command, CircleCI machine executor or another shell-capable runner with a supported engine. These are command integrations. Each requires an existing CI executor. Never give an untrusted pipeline access to the host CLI, engine or controller config.

## Native agents (experimental)

For GitLab, create a protected project runner with dedicated tags and disable untagged work. Inject its runner authentication token as `IC_GITLAB_TOKEN` on the trusted controller. From the config directory run

```sh
ic ci gitlab --url https://gitlab.com --wait 120
```

This invokes [GitLab Runner run-single](https://docs.gitlab.com/runner/commands/#gitlab-runner-run-single) with the shell executor and a one-build limit. The wait is in seconds. Treat all jobs as trusted because the shell executor shares a guest with the runner process. Revoke compromised tokens. A runner process exit is distinct from the pipeline result.

For Azure DevOps Services, create an isolated pool, authorize only trusted pipelines and inject a short-lived pool-management PAT as `IC_AZURE_PAT` on the controller. Use the organization slug and pool name.

```sh
ic ci azure --organization example --pool IC-Linux
```

The controller registers a random agent name, starts the [agent in one-job mode](https://learn.microsoft.com/en-us/azure/devops/pipelines/agents/docker) and verifies the name and numeric ID before [removing the registration](https://learn.microsoft.com/en-us/rest/api/azure/devops/distributedtask/agents/delete?view=azure-devops-rest-7.1). Inspect the pool after interrupted registration, controller loss or API failures. Stale Azure registrations may require manual removal. Never reuse a pool with untrusted tenants.

Use a trusted, digest-pinned image. The native clients receive credentials through standard input during setup. Guest processes can access their own agent state. Limit outbound access and exclude public forks. Guest lifetime is capped at one hour including queue time and setup. On an abrupt controller exit, a subsequent invocation rechecks the local slot marker and removes only the matching labelled guest. The guest timer remains the fallback. Neither native mode has been verified against a live tenant.
