# Experimental ephemeral GitHub runners

Use this mode when your workflow needs a single custom label and the coordinator must provision the machine itself. For simpler fallback to GitHub-hosted capacity, use the [routing Action](../README.md#github-actions).

Start in a dedicated private repository with trusted contributors and no production secrets. Anyone who can queue a matching job there can run code on a new machine. Avoid untrusted pull requests, shared volumes and persistent credentials. The CI template and detached process still require a live canary.

## Register your own GitHub App

Complete [Cloudflare setup](cloudflare.md) first. Block paid extra starts and configure a workspace key with machine read, write and delete permissions. The workspace must support the CI template, requested size and disabled auto-suspend.

Install GitHub CLI and Wrangler, authenticate both, and select the correct Cloudflare account. Run the installed CLI on the same computer as your browser.

```sh
export IC_COORDINATOR=https://YOUR-WORKER
ic github setup --org YOUR-ORG --repo YOUR-ORG/private-canary \
  --wrangler-config /path/to/private/wrangler.toml
```

1. Confirm the form and approve registration on GitHub. The CLI listens on a random loopback port for 15 minutes and validates the callback state. Keep the terminal open.
2. The CLI exchanges the code with GitHub and pipes the App ID, PEM signing key, webhook secret and repository allowlist directly into Wrangler. Check the terminal for errors. If uploading fails after registration, rotate the App key and webhook secret in GitHub settings and provision the Worker secrets manually.
3. Install the App on **only** the trusted repositories in the allowlist. Test with the workflow below. Inspect GitHub webhook deliveries and verify that the machine is removed.

Omit `--org` for personal ownership. The App defaults to private. Add `--public` to support installation on other accounts. This makes the App discoverable. Each account must install it and the Worker operator must separately allow each repository. Public repositories are rejected. Each self-hosted deployment should register a separate App.

The default App requests Actions read, Checks write for failure reporting, and repository Administration write for [repository JIT registration](https://docs.github.com/en/rest/actions/self-hosted-runners). Installation tokens are minted on demand for a single repository. For organization runners, use `--group ID` at setup to request organization self-hosted runner write instead. **Restrict the runner group in GitHub to the same trusted repositories**. GitHub can assign another matching job within the group. Never share this group with unrelated workloads.

To replace the complete allowlist, repeat `--repo` for every trusted private repository. Include the original group ID if using organization scope. Drain jobs first. The allowlist checks both full name and GitHub repository ID. Rerun after renames.

```sh
ic github allow --repo YOUR-ORG/private-canary --repo YOUR-ORG/backend \
  --wrangler-config /path/to/private/wrangler.toml
```

The Worker secrets are `GH_APP_ID`, `GH_APP_KEY` (GitHub RSA PEM), `WEBHOOK_SECRET` and `GH_TARGETS` (JSON like `{"org/name":{"id":123}}` with optional numeric `group`). Rotate the key by uploading a new one before revoking the old one. Setup replaces existing App settings. Use allow for routine changes.

## Run a canary

Use exactly one label. Linux x64 sizes are small (2 CPUs, 4 GiB), medium (4 CPUs, 8 GiB) and large (8 CPUs, 16 GiB). Use `instantcompute-small`, `instantcompute-medium` or `instantcompute-large`. The aliases `instantcompute`, `instantcompute-instabox-medium` and `cf-instantcompute` select medium. Check your provider's allowed sizes before use.

```yaml
name: Runner canary
on: workflow_dispatch
permissions: {}
jobs:
  canary:
    runs-on: instantcompute-medium
    timeout-minutes: 10
    steps:
      - run: uname -a
```

## Lifecycle and recovery

The Worker verifies the raw webhook signature, repository and label. A queued event gets a record keyed by job ID. Duplicate deliveries while that record exists cannot create a second machine. Alarms retry capacity selection for up to 15 minutes. The controller stores the chosen account before submitting an idempotent create. It polls the operation, obtains one JIT configuration, then starts the runner via the machine exec API. The guest receives the short-lived registration over stdin. The GitHub administration token stays in the Worker.

The controller uses repository JIT registration by default or the configured organization group. GitHub can assign any matching job to a ready runner. Cleanup uses the actual runner name in the completed event. Each sandbox also has a one-hour deletion deadline from creation, including startup time. Keep job timeouts comfortably below that. It is possible for an unclaimed or cancelled machine to last until the deadline.

If a job stays queued, inspect webhook deliveries and `wrangler tail`. Confirm the runner executable and `run.sh` exist in the current template. An exhausted wait or failed launch requires cancelling and rerunning the GitHub job. A queued job cannot change runner labels. Inspect `ic --account primary native ls` before removing a leftover machine. Disable the webhook first when decommissioning, then drain jobs and verify deletion before revoking credentials.


## Legacy single-repository mode

Without GH_TARGETS, set GITHUB_REPOSITORY to one trusted private OWNER/REPO and supply RUNNER_TOKEN with repository Administration write permission. Configure a repository webhook at `/github` using JSON, TLS verification, a matching WEBHOOK_SECRET and Workflow jobs events. Rotate the token manually. Avoid mixing legacy credentials and App installations.
