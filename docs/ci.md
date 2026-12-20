# GitLab, Azure Pipelines and other CI systems

Choose the entry point based on where the job waits.

| Entry point | Who polls for work | What runs |
| --- | --- | --- |
| `ic serve` | The GitHub coordinator or standalone agent | GitHub JIT runners on configured pools |
| `ic ci check` | No polling | Guest isolation checks and client versions |
| `ic ci buildkite` | Buildkite agent | One trusted job |
| `ic ci jenkins` | Inbound agent | Controller-managed session |
| `ic ci run` | Your existing CI runner | One command inside an isolated Linux guest |
| `ic ci gitlab` | GitLab Runner inside a fresh guest | At most one GitLab shell job |
| `ic ci azure` | The Azure Pipelines agent inside a fresh guest | One Azure job |

The `ic ci` commands use local Apple container, Docker, Podman or experimental [Firecracker](firecracker.md), Kata, gVisor or nerdctl capacity. They need no Cloudflare account. They do not consume GitHub webhooks, automatically scale remote VMs or install a persistent service. A native poller occupies a slot and consumes one local start even if no job arrives.

## Test without CI accounts

After building the local image below, choose a local engine and pin its image. These commands use one start for the combined check. They never register an agent or submit a pipeline.

```sh
ic init ci.local.json --local-only
ic provider add auto --image ic-multi:local --daily-limit 5 --file ci.local.json
ic ci --file ci.local.json check github gitlab azure
ic status --runner ci.local.json
ic inventory ci.local.json
```

The check runs version commands as UID 1000 and checks common engine socket paths and CI token variables. Use `check github` for the base image. Buildkite and Jenkins require your own image with their clients. A successful check covers local startup only.

The local-only setting rejects remote providers on enrollment and config load. It applies to this native runner file only. Use a local engine endpoint. A remote Docker context, the separate bridge, standalone API commands and external pipeline actions have their own billing and access controls.

Status includes physical slots, free slots and CI marker files. A marker reserves a slot until cleanup, including after an interruption. Free slots can still be blocked by daily limits, cooldowns or the service lock. Inspect inventory before remediation.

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

## Buildkite and Jenkins

These experimental launchers need a reviewed Linux guest image with the relevant client preinstalled. Use one dedicated queue or node per trust boundary. The guest can read the credential, so run only trusted jobs. Use short-lived credentials or rotate them after each job. Neither integration creates a CI tenant or an inbound listener.

```sh
# Set IC_BUILDKITE_TOKEN through your secret manager
ic ci --file ci.local.json buildkite --queue trusted

# Set IC_JENKINS_SECRET to the secret for this specific inbound node
ic ci --file ci.local.json jenkins --url https://jenkins.example.org --node ephemeral-1
```

Buildkite needs Git and [buildkite-agent](https://buildkite.com/docs/agent/cli/reference/start) on PATH and a writable temporary directory. It disconnects after one job or 120 idle seconds. Jenkins needs Java and a reviewed controller-compatible agent at /opt/jenkins/agent.jar. Configure a dedicated one-executor inbound node with WebSocket access and controller-side single-use retention. The launcher runs until the controller disconnects or the guest expires. It cannot enforce single-use retention itself. Use a separate node name and secret per concurrent agent.

For pipeline steps on existing trusted executors, see [Buildkite](../examples/buildkite.yml) and [Jenkins](../examples/Jenkinsfile). Both use the committed checkout and a separately configured local guest pool.

## Additional experimental clients

Install the native client and Git in your own pinned image. Run only trusted jobs. All three clients execute directly inside the disposable guest. Workflow code can access the agent's own files or environment. Restrict the identity and network accordingly.

| Command after `ic ci --file ci.local.json` | Required input | Session |
| --- | --- | --- |
| `forgejo` | `IC_FORGEJO_RUNNER_JSON` containing a registered HTTPS `.runner` identity | [Forgejo runner](https://forgejo.org/docs/latest/admin/actions/installation/binary/) daemon |
| `gitea` | `IC_GITEA_RUNNER_JSON` containing a registered HTTPS `.runner` identity | [Gitea act_runner](https://docs.gitea.com/runner/0/) daemon |
| `woodpecker --server ci.example.org:9000` | `IC_WOODPECKER_SECRET` | [Woodpecker agent](https://woodpecker-ci.org/docs/administration/configuration/agent) with TLS and one workflow |

Use a separate restricted registration for each simultaneous daemon and host execution labels. The two Actions-compatible daemons can receive multiple jobs before the guest expires. Registration, server-side expiry and revocation remain operator responsibilities. The adapter passes credentials through stdin. Test client availability with `ic ci --file ci.local.json check forgejo gitea woodpecker`. These integrations still need validation against real servers.

## Cluster steps and offline execution

Use [batch mode](platforms.md#kubernetes) for a single command on Kubernetes or Incus. Use [offline CI](platforms.md#offline-tasks-and-private-previews) for Docker and Podman commands that require only loopback.
