# Experimental ephemeral GitHub runners

Use this mode when your workflow needs a single custom label and the coordinator must provision the machine itself. For simpler fallback to GitHub-hosted capacity, use the [routing Action](../README.md#github-actions).

**Test in a dedicated private repository with trusted contributors and a disposable workspace.** This controller accepts one private repository per deployment. Anyone able to schedule matching jobs there can run code in the workspace. Avoid untrusted pull requests, sensitive workspace volumes and shared credentials. The provider's CI template and detached process behavior still need a live canary.

## Connect the controller

1. Complete [Cloudflare setup](cloudflare.md). Give the provisioning key machine read, write and delete scopes. Check the workspace can create a `ci` template and disable auto-suspend. Disable paid extra starts.
2. Add `GITHUB_REPOSITORY = "OWNER/REPO"` to the Worker's `[vars]` and redeploy. Keep this name stable while runners exist.
3. Set `wrangler secret put RUNNER_TOKEN` to a repository-scoped credential authorized for [just-in-time runner registration](https://docs.github.com/en/rest/actions/self-hosted-runners#create-configuration-for-a-just-in-time-runner-for-a-repository). A fine-grained token requires repository Administration write permission. Rotate it before expiry. No installation-token renewal is built in.
4. Set `wrangler secret put WEBHOOK_SECRET` to a new random secret. Configure a GitHub repository or GitHub App webhook at `https://YOUR-WORKER/github`, content type `application/json`, with that same secret. Subscribe to **Workflow jobs**. Keep TLS verification on.
5. Run a manual canary and check that the sandbox disappears after the job.

```yaml
name: Runner canary
on: workflow_dispatch
permissions: {}
jobs:
  canary:
    runs-on: cf-instantcompute
    timeout-minutes: 10
    steps:
      - run: uname -a
```

## Lifecycle and recovery

The Worker verifies the raw webhook signature, repository and label. A queued event gets a record keyed by job ID. Duplicate deliveries while that record exists cannot create a second machine. Alarms retry capacity selection for up to 15 minutes. The controller stores the chosen account before submitting an idempotent create. It polls the operation, obtains one JIT configuration, then starts the runner via the machine exec API. The guest receives the short-lived registration over stdin. The GitHub administration token stays in the Worker.

The controller uses runner group 1 and a shared label. GitHub can assign any matching job to a ready runner. Cleanup uses the actual runner name in the completed event. Each sandbox also has a one-hour deletion deadline from creation, including startup time. Keep job timeouts comfortably below that. It is possible for an unclaimed or cancelled machine to last until the deadline.

If a job stays queued, inspect webhook deliveries and `wrangler tail`. Confirm the runner executable and `run.sh` exist in the current template. An exhausted wait or failed launch requires cancelling and rerunning the GitHub job. A queued job cannot change runner labels. Inspect `ic --account primary native ls` before removing a leftover machine. Disable the webhook first when decommissioning, then drain jobs and verify deletion before revoking credentials.
