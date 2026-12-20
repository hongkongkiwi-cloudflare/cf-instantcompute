# More jobs per machine start

Choose a policy per pool. A single InstaBox account can serve all three policies using distinct labels and one account budget. See [the complete example](../examples/reuse.json). Replace the placeholder image with your own immutable Linux runner image before starting the agent.

| Policy | Setting | Guest lifecycle |
| --- | --- | --- |
| Dedicated | Omit `shared` | A new provider machine for each job |
| Sequential | `shared.mode = "sequential"` with one slot | Remove the old guest, confirm release, then check the queue again in the same polling cycle |
| Concurrent | `shared.mode = "concurrent"` with 2–16 slots | Separate guests run together and each released slot can take more work |

Use distinct workflow labels for different trust requirements. Configure grants for every slot. Use `max_hosts: 1` to serialize an entire pool. With several sequential hosts, one job can run on each host at the same time.

## Sequential pool

```json
{
  "name": "serial",
  "label": "instantcompute-shared-pool-serial-x64",
  "max_hosts": 1,
  "idle_seconds": 0,
  "shared": {
    "mode": "sequential",
    "runtime": "auto",
    "slots": 1,
    "max_jobs": 20,
    "max_age_seconds": 3000,
    "poll_seconds": 3,
    "cpus": 2,
    "memory_mib": 3072,
    "image": "ghcr.io/example/runner@sha256:0000000000000000000000000000000000000000000000000000000000000000"
  }
}
```

With explicit mode and zero idle time, the agent offers the cleaned host to queued work once before deleting it. A positive `idle_seconds` keeps the empty host available for up to 1800 seconds. Completion detection is polling-based. The next claim still takes network time and each replacement guest must start. Drain, timeouts and failed startup prevent keeping the last guest warm. Cleanup errors block the handoff and retain the journal for retry.

## Configure the trade-offs

| Setting | Default | Meaning |
| --- | --- | --- |
| `shared.poll_seconds` | 10 | Controller polling interval, 1–300 seconds. Short intervals increase requests. |
| `shared.max_jobs` | Unset | Retire an InstaBox host after this many assignments, including failed attempts. Active guests finish first. |
| `shared.max_age_seconds` | 3500 | Latest age for admission on an existing InstaBox host, 1–3500 seconds. Leaves time for the final job before provider cleanup. |
| `shared.cpus` | 2 | CPU limit per guest, 1–64 |
| `shared.memory_mib` | 4096 | Memory per guest, 128–262144 MiB |
| `shared.host_snapshot` | Unset | Optional InstaBox snapshot ID for a preconfigured Linux host. Defaults to the CI template. |
| `shared.runtime` | Auto with an explicit mode | InstaBox guest engine. Choose `auto`, `firecracker`, `docker` or `podman`. |

Choose pool-level `vcpus` and `memory_mib` for the outer VM if automatic sizing is unsuitable. Leave room for the OS and runtime. Check the provider's available machine sizes, pricing and limits before increasing concurrency. Older pools without explicit mode or runtime keep Docker on InstaBox and retain their original idle behavior.

## Runtime selection and trust

Run `ic provider probe --image ic-runner:local` to inspect local engines without launching anything. Local enrollment chooses once and pins the engine. On an explicitly configured shared InstaBox pool, the agent probes each new host before requesting JIT credentials. Auto tries a [Kata Firecracker](firecracker.md) smoke boot when KVM, the shim and devmapper are available. Otherwise it tries Docker and Podman with the pinned image. Setup can download images. A custom snapshot cannot add missing KVM support.

The selected runtime is recorded in the host journal and shown by `ic report FILE`. Explicit runtime requirements never downgrade. A failed workload is never replayed by the runtime probe. Use the reserved `instantcompute-shared-pool-firecracker-x64` label and require `firecracker` when container fallback is unacceptable.

Every job receives a new filesystem and runner registration. There are no shared workspace mounts or host engine sockets. Ordinary containers share the host kernel and can reach resources permitted by the host network. Keep mutually untrusted jobs on dedicated machines. A fresh guest does not reset the entire host.

## How starts are counted

The native account journal and local spend ledger charge a remote VM creation once. Reusing it is allowed even when the account has exhausted its start cap. Local engine guests still consume one local start each.

The hosted coordinator conservatively counts each claim unless a **trusted scoped slot grant** has `"allow_host_reuse": true`. Enable it on each eligible slot. A reuse must refer to an earlier registered cold claim on the same host, account, repository, route and requested label within 3500 seconds. Only then can it skip `FLEET_BUDGET` and `FLEET_START_LIMITS` charges. Scoped workload rules and pause controls still apply. This trusts the controller's report of host continuity. Keep ordinary bearer tokens and untrusted agents on per-claim accounting. Check `ic jobs` for the coordinator's `reused` decision and `ic report FILE` for host assignment counts.
