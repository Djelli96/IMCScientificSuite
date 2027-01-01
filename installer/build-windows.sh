#!/usr/bin/env bash
# Cross-build Windows x64/MSVC binaries and a per-user MSI from Linux.
# Requires cargo-xwin, clang-cl, lld-link, llvm-lib, ninja, wine64, python3 and wixl.
set -euo pipefail

repo_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
cd -- "$repo_dir"
package_only=false
if [[ ${1:-} == --package-only ]]; then
    package_only=true
    shift
fi
if (( $# )); then
    echo "Usage: installer/build-windows.sh [--package-only]" >&2
    exit 2
fi

for tool in cargo python3 wixl msiextract; do
    command -v "$tool" >/dev/null || { echo "Missing required tool: $tool" >&2; exit 1; }
done

metadata_file=$(mktemp)
trap 'rm -f -- "$metadata_file"' EXIT
cargo metadata --locked --no-deps --format-version 1 > "$metadata_file"
app_version=$(python3 - "$metadata_file" <<'PY'
import json, sys
metadata = json.load(open(sys.argv[1]))
print(next(p['version'] for p in metadata['packages'] if p['name'] == 'scientific_suite'))
PY
)
target_dir=$(python3 - "$metadata_file" <<'PY'
import json, sys
print(json.load(open(sys.argv[1]))['target_directory'])
PY
)
target=x86_64-pc-windows-msvc

if [[ $package_only != true ]]; then
    for tool in cargo-xwin clang-cl lld-link llvm-lib ninja wine64; do
        command -v "$tool" >/dev/null || { echo "Missing cross-build tool: $tool" >&2; exit 1; }
    done
    # Keep global flags from overriding the target-specific static CRT option.
    # Older distro Wine versions mishandle inherited TMPDIR in containers.
    env -u RUSTFLAGS -u CARGO_ENCODED_RUSTFLAGS -u TMPDIR \
        CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS='-C target-feature=+crt-static' \
        CMAKE_MSVC_RUNTIME_LIBRARY=MultiThreaded \
        CMAKE_x86_64_pc_windows_msvc="$repo_dir/installer/cmake-windows-hdf5.py" \
        cargo xwin build --locked --release --bins --target "$target" --xwin-arch x86_64
fi

binaries_dir="$target_dir/$target/release"
stage_dir="$target_dir/installer/windows-$app_version"
mkdir -p -- "$stage_dir"
for exe in scientific_suite.exe imc-info.exe imc_convert.exe imc_test.exe imc_finalize.exe imc_studio.exe imc_compare_runs.exe; do
    install -m 755 -- "$binaries_dir/$exe" "$stage_dir/$exe"
done
for doc in README.md LICENSE THIRD_PARTY_NOTICES.md docs/FORMAT_SUPPORT.md \
    docs/VALIDATION_0.7.1.md docs/STUDIO_TEST_HANDOFF.md docs/LOCAL_MEASUREMENT_PREVIEW.md \
    examples/acceptance-profile.json \
    docs/screenshots/v095_01_daten.png docs/screenshots/v095_02_schwingung.png \
    docs/screenshots/v095_04_frequenz.png docs/screenshots/v095_06_bericht.png \
    docs/screenshots/v095_07_stromstoss.png docs/screenshots/v095_08_powercurve.png; do
    install -D -m 644 -- "$repo_dir/$doc" "$stage_dir/$doc"
done
python3 "$repo_dir/installer/collect-licenses.py" "$stage_dir/THIRD_PARTY_LICENSES.txt" --target "$target"
installer_file="$target_dir/installer/Didi-Scientific-IMC-Suite-Setup-$app_version-x64.msi"
wixl --arch x64 -D "AppVersion=$app_version" -D "SourceDir=$stage_dir" \
    "$repo_dir/installer/ScientificSuite-linux-cross.wxs" -o "$installer_file"
python3 "$repo_dir/installer/validate-msi.py" "$installer_file"
msiextract --list "$installer_file"
printf 'Windows installer: %s\n' "$installer_file"
