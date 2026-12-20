# Provider and API coverage

Compared the installed bridge's `ic-panda providers` IDs against [PandaCode's sandbox registry at 17a9f20](https://github.com/aicodeking/pandacode/blob/17a9f20bfb53d7d4c527414f9c1a7e8f9d78a743/src-tauri/src/cloud/sandbox.rs). All 22 matched. The bridge was built against c268c75. A matching registry does not verify API compatibility or end-to-end CI.

| Providers | Evidence and boundary |
| --- | --- |
| InstaBox | Native usage and start quota checks, REST access through `ic api`, CLI delegation, Worker lifecycle and experimental [runner pools](capacity.md). Worker lifecycle tested with simulated APIs. Paid guests have not been tested live. |
| Kubernetes, Incus system containers and VMs | [Batch execution](platforms.md), independent of the PandaCode bridge. A [disposable Kubernetes cluster](../tests/kind-smoke) passed a restricted Job, non-root identity and token isolation checks. The [Incus system container test](../tests/incus-smoke) passed UID/GID 1000 and cleanup checks. The VM test requires KVM. |
| Kata, nerdctl and gVisor | Experimental local engines and remote host probes. Require live validation on a configured Linux host. |
| Apple container | Native Linux ARM64. Two coordinated jobs and a private workspace test passed, followed by cleanup. |
| Podman | Two rootless Linux x64 guests passed the [guest compatibility workflow](../.github/workflows/guests.yml), including cleanup. |
| Windows x64 and macOS ARM64 | GitHub-hosted VMs passed the pinned runner download, checksum, extraction and listener startup checks. External VM provisioning and JIT registration on those platforms remain unverified. |
| Docker | Local bridge lifecycle and GitHub App canary exercised. The native standalone agent also completed two live GitHub jobs and removed the containers and registrations. |
| AWS EC2, Google Cloud, DigitalOcean, Vultr, Hetzner, RunPod | Optional bridge. Check machine image, SSH or management-agent readiness and cleanup per account. The bridge's AWS sandbox selects Linux even though PandaCode has separate Windows desktop commands. |
| Daytona, Cloudflare, E2B, Modal, Vercel, CodeSandbox, Runloop, Blaxel, Tensorlake, Freestyle, boat, Google Colab | Boat, E2B and Daytona also have native Linux adapters. Remaining services use the optional bridge. Unverified for persistent background processes, runner dependencies, credentials, connectivity and lifetime. |
| Railway, AWS AgentCore | Project or interpreter lifecycle only. Excluded from runner placement. |

## API boundaries

- The [bridge](../bridge/driver.rs) exposes the upstream sandbox operations for provisioning, inspection, power, keep-alive, commands, detached processes and file transfer where supported. See [fleet inspection](fleet.md#inspect-a-fleet-before-launching-work) for the catalog and 13 key-login adapters. Its check reports a configured adapter's unattended runtime. It does not prove a runner can boot or that a start is free.
- Provider-specific image and region catalogs, desktop streaming and input, Colab runtime management and deployment tools do not have a common InstantCompute API. AI model and coding-agent APIs are outside the compute integration.
- The [legacy fleet](fleet.md) uses one serial slot, local start limits and Linux bootstrap. The [native agent](capacity.md) supports InstaBox, Apple container, Docker, Podman and dedicated Daytona and E2B paths and dedicated or shared Boat hosts. Podman is outside the PandaCode catalog. The GitHub routing Action chooses a label before queueing. It cannot move an already queued job to a GitHub-hosted runner.

## Next work in priority order

1. Prove provisioning, JIT pickup, cancellation, expiry and deletion with one supervised canary per OS. Collect redacted guest logs and verify the final provider bill and remaining inventory.
2. Exercise native paginated inventory against live, multi-page accounts. Retry a failed placement only after confirming no machine or runner can still pick up work. Keep ambiguous creates blocked.
3. Verify scoped grants and shared direct/fleet spending caps under production load. Automate provider-specific exports for the existing invoice importer.
4. Define a Rust capability interface for OS, architecture, image, sizing, health, quota, command delivery and cleanup. Add a provider only after passing the same lifecycle suite. Pin and periodically compare the upstream registry and supported operations.

Run `tests/bridge-contract` with the optional helper on PATH for an offline check of registry IDs, route and capability metadata types, and rejection of relative profile paths for every ID. This check never provisions resources. The native [Firecracker backend](firecracker.md) is independent of that registry.
