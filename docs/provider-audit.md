# Provider and API coverage

Compared the installed bridge's `ic-panda providers` IDs against [PandaCode's sandbox registry at 17a9f20](https://github.com/aicodeking/pandacode/blob/17a9f20bfb53d7d4c527414f9c1a7e8f9d78a743/src-tauri/src/cloud/sandbox.rs). All 22 matched. The bridge was built against c268c75. A matching registry does not verify API compatibility or end-to-end CI.

| Providers | Evidence and boundary |
| --- | --- |
| InstaBox | Native usage and start quota checks, REST access through `ic api`, CLI delegation, Worker lifecycle and experimental [runner pools](capacity.md). Worker lifecycle tested with simulated APIs. Paid guests have not been tested live. |
| Docker | Local bridge lifecycle and GitHub App canary exercised. The native standalone agent also completed two live GitHub jobs and removed the containers and registrations. |
| AWS EC2, Google Cloud, DigitalOcean, Vultr, Hetzner, RunPod | Optional bridge. Check machine image, SSH or management-agent readiness and cleanup per account. The bridge's AWS sandbox selects Linux even though PandaCode has separate Windows desktop commands. |
| Daytona, Cloudflare, E2B, Modal, Vercel, CodeSandbox, Runloop, Blaxel, Tensorlake, Freestyle, boat, Google Colab | Boat, E2B and Daytona also have native Linux adapters. Remaining services use the optional bridge. Unverified for persistent background processes, runner dependencies, credentials, connectivity and lifetime. |
| Railway, AWS AgentCore | Project or interpreter lifecycle only. Excluded from runner placement. |

## API boundaries

- The [bridge](../bridge/driver.rs) exposes a subset of list, create, state, delete and command execution. Its check reports a configured adapter's unattended runtime. It does not prove a runner can boot or that a start is free.
- PandaCode's keep-alive, detached spawn, file transfer, power operations beyond delete, connection setup, image and region catalogs, desktop streaming and input, Colab runtime management and deployment tools do not have a common InstantCompute API. AI model and coding-agent APIs are outside the compute integration.
- The [legacy fleet](fleet.md) uses one serial slot, local start limits and Linux bootstrap. The [native agent](capacity.md) supports InstaBox, Docker, Podman and dedicated Daytona, Boat and E2B paths. Podman is outside the PandaCode catalog. The GitHub routing Action chooses a label before queueing. It cannot move an already queued job to a GitHub-hosted runner.

## Next work in priority order

1. Prove provisioning, JIT pickup, cancellation, expiry and deletion with one supervised canary per OS. Collect redacted guest logs and verify the final provider bill and remaining inventory.
2. Extend journal-based recovery to account-wide inventory reporting. Retry a failed placement only after confirming no machine or runner can still pick up work. Keep ambiguous creates blocked.
3. Scope agent credentials by repository and pool. Extend the fleet budget to direct Worker provisioning and reconcile estimates with provider invoices.
4. Define a Rust capability interface for OS, architecture, image, sizing, health, quota, command delivery and cleanup. Add a provider only after passing the same lifecycle suite. Pin and periodically compare the upstream registry and supported operations.
