# Provider and API coverage

See [lifecycle and failure-recovery checks](certification.md) for the test matrix and how to reproduce it.

Compared the installed bridge's `ic-panda providers` IDs against [PandaCode's sandbox registry at 17a9f20](https://github.com/aicodeking/pandacode/blob/17a9f20bfb53d7d4c527414f9c1a7e8f9d78a743/src-tauri/src/cloud/sandbox.rs). All 22 matched. The bridge was built against c268c75. A matching registry does not verify API compatibility or end-to-end CI.

| Providers | Evidence and boundary |
| --- | --- |
| InstaBox | Native usage and start quota checks, REST access through `ic api`, CLI delegation, Worker lifecycle and experimental [runner pools](capacity.md). Worker lifecycle tested with simulated APIs. Paid guests have not been tested live. |
| Kubernetes, Incus system containers and VMs | [Batch execution](platforms.md), independent of the PandaCode bridge. A [disposable Kubernetes cluster](../tests/kind-smoke) passed a restricted Job, non-root identity and token isolation checks. The [Incus system container test](../tests/incus-smoke) passed UID/GID 1000 and cleanup checks. The VM test requires KVM. [Incus failure tests](https://github.com/hongkongkiwi-cloudflare/cf-instantcompute/actions/runs/50639363493) passed in both modes, including deadline expiry and empty inventory. |
| Kata, nerdctl and gVisor | Experimental local engines and remote host probes. Require live validation on a configured Linux host. |
| Apple container | Native Linux ARM64. Two coordinated jobs and a private workspace test passed, followed by cleanup. |
| Podman | A [controller crash and restart](https://github.com/hongkongkiwi-cloudflare/cf-instantcompute/actions/runs/50639716847) left no orphan or slot marker. Two rootless Linux x64 guests passed the [guest compatibility workflow](../.github/workflows/guests.yml), including cleanup. |
| Windows x64 and macOS ARM64 | GitHub-hosted VMs passed the pinned runner download, checksum, extraction and listener startup checks. External VM provisioning and JIT registration on those platforms remain unverified. |
| Docker | After a local exit 23, the next offline job saw a clean filesystem and the slot returned to idle. Local bridge lifecycle and GitHub App canary exercised. The native standalone agent also completed two live GitHub jobs and removed the containers and registrations. |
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

## Backend selection for 0.8

Choose a workload boundary before choosing a vendor. An API that can run a command may lack the background execution, registration, guest reset and cleanup support a runner needs. The classifications below describe what to evaluate next. They do not confer live certification.

| Placement target | Recommendation | Qualification test |
| --- | --- | --- |
| Existing Linux hosts and private clusters | Start here when paid starts are disabled. Use a local engine, a restricted Kubernetes namespace or a restricted Incus project. | Verify UID, network policy, capacity and cleanup. The [Incus canary](https://github.com/hongkongkiwi-cloudflare/cf-instantcompute/actions/runs/50637782181) exercised both a system container and a QEMU VM. The [Kubernetes canary](https://github.com/hongkongkiwi-cloudflare/cf-instantcompute/actions/runs/50636652292) ran a restricted Job on kind. |
| InstaBox, Boat | First candidates for multiple isolated jobs per paid start. Use sequential mode for bursts that fit a single slot and concurrent mode when CPU and RAM permit. | Prove fresh workspace, peak resource use, observed provider starts and deletion. KVM must work inside the specific allocation. |
| EC2, Google Compute Engine, Azure VMs | Consider selected VM families for nested workloads. Treat cloud region, VM family, OS, capacity, storage and network costs as independent constraints. Azure DevOps integration does not provision Azure VMs. | Verify the specific SKU and VM configuration, then boot a real guest before granting credentials. See [provider priorities](platforms.md#provider-priorities) and [Azure Dsv5](https://learn.microsoft.com/en-us/azure/virtual-machines/sizes/general-purpose/dsv5-series). |
| DigitalOcean, Vultr, Hetzner | Enroll an existing machine first. Consider [Vultr bare metal](https://docs.vultr.com/product-overviews/bare-metal) or dedicated hardware if nested guests are essential. | Verify access to KVM, host ownership and out-of-band cleanup. Keep ordinary VMs eligible for simpler container jobs. |
| RunPod | Use GPU-specific jobs with a single workload and an explicit price. [RunPod's Pod guide](https://docs.runpod.io/pods/manage-pods) lists Docker Compose as unsupported. | Verify driver/runtime compatibility, accelerator allocation, disk retention and stop versus terminate billing. |
| E2B, Daytona, Modal, Vercel, Cloudflare Sandboxes | Prefer a fresh sandbox per short task. [Vercel](https://vercel.com/docs/sandbox) uses Firecracker internally. The [Cloudflare Sandbox security model](https://developers.cloudflare.com/sandbox/sdk/concepts/security/) describes its isolation boundary. | Check maximum lifetime, secure command transport, egress and cleanup. Managed VM isolation alone gives no assurance of guest KVM access. |
| Runloop, Tensorlake | Validate adapters together using [Runloop's migration tests](https://docs.runloop.ai/docs/transitions/runloop-to-tensorlake-validation). Track [Tensorlake concurrency](https://docs.tensorlake.ai/faqs/pricing-limits-faq) separately from start caps. | Compare code/file round trips, suspension, timeouts and deletion before migrating workloads. |
| CodeSandbox, Blaxel, Freestyle, Sprites | Evaluate for interactive development and previews. Sprites is a prospective integration outside the bridge. | Check persistence and reset semantics, access revocation and residual disk charges before allowing CI. |
| Colab | Retain as an experimental bridge target for compatible workloads. [Colab Enterprise idle shutdown](https://docs.cloud.google.com/colab/docs/idle-shutdown) needs explicit review. | Confirm product-specific automation rights, background runtime and availability. |
| Railway, AWS AgentCore | Keep out of runner placement. Use the existing project or interpreter lifecycle only. | Reassess if the upstream adapter gains complete runner lifecycle support. See [AgentCore session management](https://docs.aws.amazon.com/bedrock-agentcore/latest/devguide/code-interpreter-session-characteristics.html). |

## Release evidence

An upgrade to stable support for a new backend should include all of the following.

- Record the tested image digest, client version, OS, architecture, isolation runtime and actual guest identity. A passing probe establishes eligibility only.
- Test success, nonzero exit, cancellation, coordinator downtime, lost create response and a failed delete. Verify recovery from the journal. Avoid automatic retry while ownership is uncertain.
- Confirm that credentials, processes, caches and uncommitted files cannot cross job boundaries. Check the relevant network and filesystem policies on the real target.
- Compare provider start counters and invoices before and after sequential and concurrent runs. Record active slots, queue delay and cost per successful job. Keep a source disabled if billing is uncertain.
- Drain, upgrade, roll back and restore an encrypted backup. Reconcile final inventory with the provider and the CI control plane. Keep evidence containing account or deployment details private.
