# shellcheck shell=sh
# shellcheck disable=SC2154
# Run only on newly created Linux hosts, before credentials or workloads.
set -eu
fc() {
    nerdctl --namespace instantcompute --snapshotter devmapper "$@"
}
if [ "$policy" = auto ] || [ "$policy" = firecracker ]; then
    if [ -c /dev/kvm ] && [ -r /dev/kvm ] && [ -w /dev/kvm ] &&
       command -v containerd-shim-kata-fc-v2 >/dev/null &&
       ctr plugins ls | awk '$1=="io.containerd.snapshotter.v1" && $2=="devmapper" && $NF=="ok"{found=1} END{exit !found}' &&
       fc pull "$image" &&
       fc run --rm --pull=never --runtime io.containerd.run.kata-fc.v2 --user=1000:1000 --cap-drop=ALL --security-opt=no-new-privileges --pids-limit=512 --cpus="$cpus" --memory="${memory}m" "$image" sh -ec 'test "$(id -u)" = 1000 && test -x /opt/actions-runner/run.sh'; then
        exit 0
    fi
    [ "$policy" = auto ] || exit 1
fi
# Distinct codes communicate the selected engine without parsing guest logs.
for engine in docker podman; do
    if [ "$policy" = auto ] || [ "$policy" = "$engine" ]; then
        if "$engine" info >/dev/null 2>&1 && "$engine" pull "$image" >/dev/null; then
            if [ "$engine" = docker ]; then exit 41; fi
            exit 42
        fi
    fi
done
exit 1
