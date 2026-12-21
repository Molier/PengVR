# Staged XR run

Use Bash in a fresh staging directory with the offline `cargo-home-k3` cache and a
clean checkout `pvx-xr`. For the incremental bundle, start at `b5ff63b` and run
`git -C pvx-xr pull --ff-only "$PWD/xr-present.bundle" vixr/xr-present` before building. The test installation already
has the M0 and K3 launchers. Keep the installed binaries, checksums and scripts unchanged.
Use a trusted session. The K3 filter blocks IP but exposes host abstract Unix sockets,
including X11. Don't substitute a network-enabled shell or drop the filter.

## Build and smoke test

Start SteamVR and connect the headset at 90 Hz. Run one test at a time.

```bash
set -euo pipefail
export XR_STAGE=$PWD
export CARGO_HOME=$XR_STAGE/cargo-home-k3 CARGO_TARGET_DIR=$XR_STAGE/target-xr
root=/mnt/games/pengvin
k3=$root/vixr-m0/k3
command -v glslangValidator
cd pvx-xr
git log -1 --oneline
cargo build --offline --locked --release -p pengvin
cargo build --offline --locked --release -p pengvin-xr --example hello_xr
cd "$XR_STAGE"
cp -a "$root/bin" bin-xr
install -m755 "$CARGO_TARGET_DIR/release/pengvin" bin-xr/pengvin
install -m755 "$CARGO_TARGET_DIR/release/examples/hello_xr" bin-xr/hello_xr
test -s "$k3/seccomp-xr.bpf"
test -x "$k3/sockprobe"
bash "$k3/run-xr-sandbox-narrow.sh" "$k3/sockprobe"
```

Require denied IPv4, IPv6, netlink and io_uring, working Unix sockets.
The narrow launcher mounts its own directory. Add only the staged binaries to its
read-only mounts and retain the original directory for its filter.

```bash
export K3_DIR=$k3
sed -e 's|^here=.*|here="$K3_DIR"|' \
    -e '/^args=(/a\    --ro-bind "$XR_STAGE/bin-xr" /opt/runtime' \
    "$k3/run-xr-sandbox-narrow.sh" > smoke.sh
bash smoke.sh /opt/runtime/hello_xr --list-only
bash smoke.sh /opt/runtime/hello_xr --seconds 12
```

Require Focused, left red/right blue, advancing frames, Stopping and exit 0.
A segfault **after** the count still fails teardown. Check the client log separately
from any dashboard helper failure. If IPC fails or the server restarts, stop here.

## Stage the title launchers

The wrappers already insert `pengvin run`. Supply only the arguments following it.
The XR wrapper keeps the save lock, backup, digest check and game mounts. Its inner
launcher differs from the smoke test in HOME, config and Steam library visibility.
Use the same Steam path registry and client library as the smoke test. Set
`STEAM_CLIENT` to the absolute path of the SDK's 64-bit steamclient.so symlink. The exact combined
title launch is untested. The baseline uses the original private network namespace.

```bash
for mode in flat xr; do
    wrapper=$root/vixr-m0/run-m0.sh
    if [[ $mode == xr ]]; then wrapper=$root/vixr-m0/run-xr-title.sh; fi
    sed -e 's|LEO_RUNTIME=$PWD/bin |LEO_RUNTIME="$XR_STAGE/bin-xr" |' \
        -e 's|^outdir=.*|outdir="$XR_STAGE/logs"|' \
        "$wrapper" > "run-$mode.sh"
    grep -F 'LEO_RUNTIME="$XR_STAGE/bin-xr"' "run-$mode.sh"
done
export STEAM_CLIENT
test -r "$STEAM_CLIENT"
cat > xr-mounts <<'SH'
client=$(dirname "$(realpath -e "$STEAM_CLIENT")")
args+=(--ro "$client" --env HOME="$HOME" --bind /dev/shm /dev/shm)
SH
sed -i '/^cmd=(/i source "$XR_STAGE/xr-mounts"' run-xr.sh
bash -n run-xr.sh
bash "$k3/run-xr-sandbox-title.sh" --runtime "$XR_STAGE/bin-xr" \
    --prefix "$root/prefix" --logs "$root/logs" -- /opt/runtime/pengvin --version
common=(--set display.output=2560x1440 --set display.upscaler=fsr4
        --set display.upscaler_quality=quality --set display.frame_generation=off
        --set display.frame_interval=0 --set display.vsync=false)
# Run the following separately and check the log after each one.
bash run-flat.sh baseline -- "${common[@]}" --set vr.openxr=off --set vr.late_split=off --bench spin
bash run-xr.sh session -- "${common[@]}" --set vr.openxr=on --set vr.late_split=off --bench spin
bash run-xr.sh stereo -- "${common[@]}" --set vr.openxr=on --set vr.late_split=sbs --set vr.late_split_ipd_mm=63 --bench spin
```

Inspect each run before starting the next. Use the actual IPD for stereo. Stop on
device loss, a server restart, an unstable mirror or discomfort. Keep the head still
for the short X2 check. The view moves with the head. X3 is not implemented.

```bash
grep -hE 'vr\.(openxr|late_split)|FidelityFX|DEVICE_LOST|getifaddrs' \
    logs/*.console.log "$root"/state/log/PengVIn/runs/*.log | tail -100
```

| Stage | Pass | Failure and next check |
|---|---|---|
| Baseline | Normal flat window, no XR activity | Fix flat startup or upscaler first |
| Launcher | Unix-only filter line, title starts | `getifaddrs` denied before startup means wrong binary, settings or filter. Verify both workers and the K3 probe |
| X1 | Centre mirror, Focused, waits and empty ends increasing, no title layer | `continuing flat` names the call. Check loader, manifest, client symlinks, writable Steam logs and GPU selection. A blank headset is expected here |
| X2 | Two swapchains, signs -1/+1, steady pairs, one centred mirror, near objects separate more than distant objects | Empty ends with `missing` in gameplay mean check FSR4 and depth pairing. `invalid` means check tracking. Pairs with black eyes mean inspect source rectangle, transfer and image layouts |
| Stereo quality | Distant detail fuses, correct depth order, stable edges except uncovering | Black borders follow missing FOV. Use `--set vr.late_split_holes=mark` to distinguish magenta disocclusions. Inverted depth or double vision fails |
| Throughput | Compare pairs/s against 60 and period against 11.11 ms | Large wait time suggests runtime pacing. Low wait with falling pairs suggests GPU or mirror pressure. Check VRAM before increasing resolution |

For a controlled fallback test, copy `run-xr.sh` and add
`args+=(--env XR_RUNTIME_JSON=/nonexistent/runtime.json)` after the mounts and before
`cmd=(...)`. Repeat X2 under a new run name. Expect one flat-fallback warning in
the title log, no XR frames, and an unchanged centre mirror.
