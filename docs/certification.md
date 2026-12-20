# Provider lifecycle and recovery checks

A passing controller test qualifies the recovery logic for the cases below. Only a live run exercises a particular provider account, image and permission set. See the [provider audit](provider-audit.md) for the live coverage and remaining gaps.

## Repeatable checks

Run these from the repository root. The first two commands use fake credentials, loopback HTTP and a temporary helper. They never provision cloud machines. The bridge test requires Unix. The final command compares the installed optional `ic-panda` helper with the checked-in [provider list](../tests/provider-ids).

```sh
cargo test --locked --bin ic runner::tests::lifecycle
cargo test --locked --bin ic bridge_restart_matrix
tests/bridge-contract
```

| Target | Failure injected | Required outcome |
| --- | --- | --- |
| Native InstaBox, Boat, Daytona, E2B | Create response lost, foreign or duplicate inventory entries, throttling, paginated recovery | Keep the start and spend reservation. Recover only one matching owner and job. Never create a replacement while ownership is uncertain. |
| Same four native adapters | Failed readiness before registration, held job, unavailable or malformed status, expired deadline | Wait for a valid release decision while within the deadline. Clean up expired jobs without waiting for the coordinator. |
| Same four native adapters | Failed delete, failed lookup, wrong machine ID, accepted delete with delayed removal, lost or malformed cleanup acknowledgement | Persist retirement before deletion. Recheck the exact ID before retrying. Keep the slot until the machine is absent and the coordinator answers. |
| 19 fleet profiles | Failed helper delete, stale or malformed inventory, coordinator outage, lost create | Keep the journal across restarts. After acknowledged deletion, retry inventory and acknowledgement without another delete. A lost create requires manual reconciliation. |
| Three other registry entries | Attempt to place a fleet runner | Reject Railway and AgentCore lifecycle-only entries and route InstaBox through its native adapter. |

The bridge matrix exercises one common helper protocol with 19 profile IDs. Individual vendor implementations, inventory completeness and account permissions require separate qualification. A profile that cannot list its machines can block cleanup. Restore access and inspect the original profile before retrying.

Check `ic report <file>` for `retiring` during machine deletion and `cleanup_pending` while either deletion or the coordinator acknowledgement is outstanding. Such hosts report zero free slots. Prometheus exposes the same flags as `instantcompute_retiring` and `instantcompute_cleanup_pending`.

## Disposable live environments

These checks use temporary configurations and independent start budgets on GitHub-hosted workers. Run them through the linked workflows. They require no cloud provider keys.

- [CI](../.github/workflows/ci.yml) runs [Kind](../tests/kind-smoke) on pushes. Three restricted Jobs cover success, a clean filesystem after replacement, exit 23 and a deadline. Check the Job condition for a timeout because Kubernetes can remove the Pod before logs are read. The test verifies the configured TTL and explicitly deletes Jobs and checks for remaining Pods.
- [Incus lifecycle](../.github/workflows/incus.yml) runs [the batch suite](../tests/incus-smoke) on a system container and again as a VM when KVM is present. Check the log for `vm-verified` before recording VM coverage. Each mode requires success, exit 23, timeout 124, three charged starts and empty inventory after every job.
- [Guest compatibility](../.github/workflows/guests.yml) checks rootless Podman concurrency, quotas and [controller crash recovery](../tests/engine-recovery). The crash test kills its own controller after a file appears inside the guest. The next offline job must reconcile the recorded orphan, start clean and leave both the engine and the journal empty. The Windows and macOS jobs check runner bootstrap only.

## Qualifying an external account

Use a dedicated test account with explicit spending approval and a low start limit. Record initial inventory, quota and billing counters privately. Run a successful job and a failed job, interrupt the controller during provisioning and teardown, then reconcile IDs, runner registrations and charges after restart. Check that an unrelated machine survives and that a replacement cannot read the previous workspace. Keep the account out of production placement if ownership, cleanup or billing remains uncertain. Never clear a pending journal to force another start.
