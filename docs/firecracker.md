# Firecracker runners on Linux

**Experimental.** Each job starts a new Kata sandbox through containerd and nerdctl. The host controls the kernel, root filesystem, networking and hypervisor. InstantCompute selects the runtime, checks the pinned guest image, starts the job as UID 1000 and removes the labelled sandbox. The adapter has command and policy tests. A live KVM boot is still required to qualify a host.

## Prepare the host

Use a dedicated Linux host with accessible `/dev/kvm`. Follow [Kata's Firecracker setup](https://github.com/kata-containers/kata-containers/blob/main/docs/how-to/how-to-use-kata-containers-with-firecracker.md) and [Firecracker's host guidance](https://github.com/firecracker-microvm/firecracker/blob/main/docs/prod-host-setup.md). Install [nerdctl](https://github.com/containerd/nerdctl), configure CNI and devmapper, and verify that the `containerd-shim-kata-fc-v2` wrapper actually selects the Firecracker configuration. The agent and containerd must be able to resolve the shim. Treat access to the daemon as privileged. Keep its socket out of the guest.

Run Kata's sample with the Firecracker runtime before enrollment. Confirm the Firecracker process on the host and check that outbound access matches your CI policy. An executable name alone cannot establish which hypervisor a host administrator configured. Use a separate deployment and network for untrusted repositories.

## Enroll and test

Import a trusted Linux [runner image](operations.md) into the same containerd namespace and snapshotter used by the service. Run these as the controller identity.

```sh
nerdctl --namespace instantcompute --snapshotter devmapper load -i runner.tar
ic init fc.local.json --local-only
ic provider add firecracker --file fc.local.json --name fc \
  --image ic-runner:local --daily-limit 5
ic runner fc.local.json --check
ic ci --file fc.local.json check github
ic report fc.local.json
```

The configuration check is offline. The CI check uses one start and verifies the guest environment and listener without registering it with GitHub. Confirm that the guest disappeared with `nerdctl --namespace instantcompute --snapshotter devmapper ps -a`. Configure [coordinator authorization](runners.md) and run `ic serve fc.local.json` for GitHub dispatch. Use the exact enrolled label.

```yaml
runs-on: instantcompute-shared-pool-firecracker-x64
```

ARM hosts use the `-arm64` suffix. Shared slots mean multiple independent guests on the Linux host. Auto enrollment checks for a configured Firecracker runtime before Docker and Podman. The dedicated label is reserved by the native controller. Restrict Worker grants to the actual Firecracker agent too. A grant authenticates a controller and cannot attest to its underlying hardware.

The adapter uses `io.containerd.run.kata-fc.v2` with the devmapper snapshotter. It does not provision the host, configure storage, enable nested virtualization, or install a shim. A failed launch consumes its reservation. Inspect `ic logs fc.local.json` and the host's containerd diagnostics before retrying.

### Live qualification

On an otherwise idle, dedicated Linux host with procps and jq, run `tests/firecracker-smoke fc.local.json` after enrollment. This consumes one additional configured start. It checks for a live Firecracker process alongside the labelled guest, verifies the runner listener and absence of mounted daemon sockets, then checks that both the guest and process disappear. The check assumes a process named `firecracker` visible to the operator. A passing check supports host qualification and does not provide hardware attestation.
