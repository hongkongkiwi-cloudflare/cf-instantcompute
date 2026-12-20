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
# Verify each configured isolation runtime with the pinned guest before JIT.
sandbox() {
    "$@" --rm --pull=never --user=1000:1000 --cap-drop=ALL --security-opt=no-new-privileges --pids-limit=512 --cpus="$cpus" --memory="${memory}m" "$image" sh -ec 'test "$(id -u)" = 1000 && test -x /opt/actions-runner/run.sh'
}
if [ "$policy" = auto ] || [ "$policy" = kata ]; then
    if [ -c /dev/kvm ] && [ -r /dev/kvm ] && [ -w /dev/kvm ] &&
        command -v containerd-shim-kata-v2 >/dev/null &&
        nerdctl --namespace instantcompute pull "$image" &&
        sandbox nerdctl --namespace instantcompute run --runtime io.containerd.kata.v2; then exit 43; fi
fi
if [ "$policy" = auto ] || [ "$policy" = gvisor ]; then
    if [ "$(docker info --format '{{if .Runtimes.runsc}}yes{{end}}' 2>/dev/null)" = yes ] &&
        docker pull "$image" && sandbox docker run --runtime runsc; then exit 44; fi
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
if [ "$policy" = auto ] || [ "$policy" = nerdctl ]; then
    if command -v nerdctl >/dev/null && nerdctl --namespace instantcompute pull "$image" && sandbox nerdctl --namespace instantcompute run; then exit 45; fi
fi
exit 1
