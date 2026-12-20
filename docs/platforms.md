# Choosing a compute backend

Start with the boundary you need for each workload. Use a separate label, image and source for each trust level. A repository that requires VM isolation should request an exact runtime and have access only to that pool. Keep unrelated tenants on separate hosts.

| Workload | Starting point | What runs |
| --- | --- | --- |
| CI on an existing machine | `ic host register` | Apple container, Docker, Podman, nerdctl, gVisor, Kata or Kata Firecracker |
| Many trusted jobs per rented start | [Shared pools](reuse.md) | One outer InstaBox or Boat machine with a fresh guest per job |
| Command inside an existing cluster | [Kubernetes Job](#kubernetes) | One Job with resource limits and an optional RuntimeClass |
| Linux system image or full VM | [Incus](#incus) | An ephemeral unprivileged system container or a VM |
| Native Windows or macOS build | [Dedicated guest](operations.md#provider-recipes) | One provider VM per job |

## Enroll a host

```sh
ic host probe
ic image verify --engine docker --tag ic-runner:local
ic init --local-only
ic host register --file runner.local.json --engine docker --name builds --per-hour 4
ic ci --file runner.local.json run --cpu 1 --memory-mib 512 -- id
ic ci --file runner.local.json shell
ic host serve --file runner.local.json --check
```

The CI commands use the pinned image and respect the slot's CPU and memory ceilings. The interactive shell consumes one start. For GitHub, [configure the coordinator or standalone repository](operations.md), then omit `--check`. The host keeps control of engine credentials. `ic host ssh-probe ALIAS` runs a read-only probe on a machine that already has `ic` on PATH and a trusted SSH host key. The alias comes from your SSH configuration.

`ic image build --profile python` uses the embedded [recipe](../bridge/Dockerfile) without sending the current directory. General and Rust include Rust. Python, Node and agent profiles add language tooling. The Android profile adds JDK 17 and adb, and requires a separate SDK for Android builds. Use lowercase profile names. `ic image update` rebuilds without the layer cache. Verify the resulting local ID, drain the old pool, then enroll its replacement. `ic image publish --tag REGISTRY/REPO:TAG --expected sha256:ID` checks the local ID before pushing. Use the registry manifest digest for remote pools. Keep credentials and mutable caches out of the image. Treat the build host and registry as trusted.

## Kubernetes

```sh
ic batch --file examples/kubernetes.json -- sh -ec 'id && uname -m'
```

This renders a [Job](https://kubernetes.io/docs/concepts/workloads/controllers/job/) offline. Copy [the example](../examples/kubernetes.json) to `kube.local.json`. Set an explicit kubectl context in `target`, a dedicated namespace, a registry image pinned by manifest digest and the installed [RuntimeClass](https://kubernetes.io/docs/concepts/containers/runtime-class/). Omit `runtime_class` only when the cluster default meets your isolation needs. The example selects Kata QEMU. Check [Kata's class list](https://github.com/kata-containers/kata-containers/blob/main/docs/kata-deploy-runtimeclasses.md) for Cloud Hypervisor and Firecracker variants. A missing handler cannot trigger an automatic downgrade.

After reviewing cost, set a positive daily limit and run `ic batch --file kube.local.json --submit -- id`. The caller needs namespace access to create/get Jobs, list/get Pods and read Pod logs. Use a dedicated restricted namespace with quota, Pod Security admission, network policy and no sensitive service accounts or secrets. Job creation is powerful. The submitting process uses your kubeconfig. Never give an untrusted checkout control of that file or the batch configuration.

The Pod drops capabilities, uses UID/GID 1000, disables privilege escalation and service account token mounting, and requests CPU, memory and 4 GiB ephemeral storage. The Job has a deadline, zero retries and [five minutes of retention](https://kubernetes.io/docs/concepts/workloads/controllers/ttlafterfinished/). The CLI polls by name and checks the UID. It returns success only after Job completion. Logs arrive at termination. A disconnected client leaves cleanup to the cluster. Use idempotent tasks because Kubernetes cannot promise exactly-once execution. Commands are visible in Job specs. Never put secrets in arguments.

This is a pipeline step for an existing cluster. GitHub runner scale sets can use [Actions Runner Controller](https://docs.github.com/en/actions/concepts/runners/actions-runner-controller) independently. InstantCompute does not install a cluster, manage ARC or route JIT registrations to Jobs.

## Incus

[Incus](https://linuxcontainers.org/incus/) manages Linux system containers and VMs through a common client. Use `incus` for LXC system containers with a shared kernel and `incus-vm` for a separate guest kernel. Raw lxc-start and the LXD CLI are different interfaces.

```sh
ic batch --file examples/incus.json -- id
```

Copy [the example](../examples/incus.json) to `incus.local.json`. Supply a trusted remote alias, restricted project, reviewed profile and full local image fingerprint on that remote. Limit disk, devices and networking in the profile. Forbid host mounts and privileged instances. Install GNU timeout and true under /usr/bin. VMs need [incus-agent](https://linuxcontainers.org/incus/docs/main/instance-exec/). Set a positive daily cap and run `ic batch --file incus.local.json --submit -- id`.

The client [launches an ephemeral instance](https://linuxcontainers.org/incus/docs/main/reference/manpages/incus/launch/), checks its ownership marker and runs the command from /tmp as UID/GID 1000. It checks ownership again before forced deletion even on command failure. The deadline bounds the guest command. A client crash or ambiguous launch can leave a running instance. Use the printed name and the project's `user.ic-job` marker to inspect it before manual cleanup. Configure independent expiry checks on unattended hosts.

## Accounting and recovery

Batch mode defaults to rendering. Both examples also set zero daily starts. The optional `daily_limit` resets at UTC midnight. Optional `start_limits` map rolling seconds to counts. The CLI locks a sibling `*.batch-budget.json` and reserves before submission. Each invocation pays for one attempted submission. A failed client call never triggers a second create. Confirm actual inventory before retrying. Use one durable config and ledger per target. Ephemeral CI checkouts lose local history. These caps are separate from the hosted fleet budget. Apply provider limits and cluster quotas separately.

## Provider priorities

1. **InstaBox and Boat** already have native lifecycle adapters. [InstaBox](https://instabox.sh/docs) describes Linux VMs with Docker. Probe the actual host for KVM. [Boat](https://boat.dev/compare/boat-vs-microsandbox) advertises /dev/kvm. Shared Boat requires an explicit mode, a prepared account snapshot and enough resources for all slots. The two-hour TTL stops the sandbox. Verify deletion separately.
2. **Existing Linux KVM machines** can run the agent today. The Kata shim uses its installed hypervisor configuration. Validate that configuration on the host. [KubeVirt](https://kubevirt.io/user-guide/user_workloads/lifecycle/) is the next candidate for cluster-managed full VMs. A KubeVirt VM needs separate boot, disk, readiness and teardown handling.
3. **AWS and Google Cloud** have [EC2](https://docs.aws.amazon.com/AWSEC2/latest/UserGuide/amazon-ec2-nested-virtualization.html) and [Compute Engine](https://docs.cloud.google.com/compute/docs/instances/nested-virtualization/overview) configurations with nested virtualization. Check the exact instance and enablement before provisioning. The [Hetzner Cloud FAQ](https://docs.hetzner.com/cloud/servers/faq/) rules out nested virtualization on its cloud servers. Consider dedicated hardware for KVM.
4. **Dedicated sandboxes** suit short jobs. Keep E2B and Daytona dedicated. Evaluate [Modal](https://modal.com/docs/guide/sandboxes) for short sandbox lifetimes and [Sprites](https://docs.sprites.dev/working-with-sprites/) for persistent development environments. Require clean resets, scoped credential delivery, quota visibility and verified deletion before adding shared placement.

See the [provider audit](provider-audit.md) for native adapters, bridge coverage and outstanding live checks.

## Offline tasks and private previews

`ic ci --file runner.local.json run --offline --checkout -- cargo test --offline` requires a Docker or Podman slot. It disables the network and checks that only loopback is visible before running the command. Bake dependencies into a trusted image for offline tests. The checkout includes committed files only.

For development services use an existing OpenSSH account and trusted host alias. Configure key authentication and verify the host key first. Use a dedicated alias without other forwards. The service must already be reachable at 127.0.0.1 on the originating machine.

```sh
ic expose 3000 --via builder --listen 8000 --expires 1h
ic share 3000 --via builder --user dev --expires 15m
```

`expose` connects local port 8000 to port 3000 on the remote machine. Other users on your workstation can reach loopback. Keep application authentication enabled. `share` forwards local port 3000 to a Unix socket in a private directory on the remote machine. The remote account must allow forwarding and provide a POSIX shell. The account and machine administrators can access the socket. From that account use `curl --unix-socket /tmp/ic-…/preview.sock http://localhost/` with the path printed by the CLI.

Both commands run in the foreground with a 24-hour maximum and SSH agent forwarding disabled. Use Ctrl-C to end the session early. A disconnect may leave a stale socket directory. These commands neither create accounts nor send invitations. They require existing SSH access and do not provide public URLs.
