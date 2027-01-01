#!/usr/bin/env bash
# Build a native amd64 Debian package; the executables are built on the host ABI.
set -euo pipefail
suite_repo=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
cd "$suite_repo"
suite_cargo=${CARGO:-cargo}
if [[ ${1:-} != --package-only ]]; then
    "$suite_cargo" build --locked --release --bins
fi
suite_metadata=$("$suite_cargo" metadata --no-deps --locked --format-version 1)
suite_version=$(python3 -c 'import json,sys; print(next(p["version"] for p in json.load(sys.stdin)["packages"] if p["name"]=="scientific_suite"))' <<< "$suite_metadata")
suite_target=$(python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])' <<< "$suite_metadata")
suite_arch=$(dpkg --print-architecture)
[[ "$suite_arch" == amd64 ]] || { echo 'This packaging recipe currently targets amd64.' >&2; exit 1; }
suite_stage=$(mktemp -d)
trap 'rm -rf -- "$suite_stage"' EXIT
suite_pkg=didis-scientific-imc-suite
suite_doc="$suite_stage/usr/share/doc/$suite_pkg"
install -d "$suite_stage/DEBIAN" "$suite_stage/usr/bin" "$suite_stage/usr/share/applications" "$suite_stage/usr/share/icons/hicolor/scalable/apps" "$suite_doc"
suite_tools=(scientific_suite imc-info imc_convert imc_test imc_finalize imc_compare_runs imc_studio)
for suite_bin in "${suite_tools[@]}"; do
    [[ -x "$suite_target/release/$suite_bin" ]] || { echo "Missing release executable: $suite_bin" >&2; exit 1; }
    install -m755 "$suite_target/release/$suite_bin" "$suite_stage/usr/bin/$suite_bin"
done
ln -s scientific_suite "$suite_stage/usr/bin/scientific-suite"
ln -s imc_convert "$suite_stage/usr/bin/imc-convert"
install -m644 README.md LICENSE THIRD_PARTY_NOTICES.md "$suite_doc/"
install -d "$suite_doc/docs/screenshots"
install -m644 docs/FORMAT_SUPPORT.md docs/VALIDATION_0.7.1.md docs/STUDIO_TEST_HANDOFF.md docs/LOCAL_MEASUREMENT_PREVIEW.md "$suite_doc/docs/"
install -Dm644 examples/acceptance-profile.json "$suite_doc/examples/acceptance-profile.json"
for suite_shot in v095_01_daten v095_02_schwingung v095_04_frequenz v095_06_bericht v095_07_stromstoss v095_08_powercurve; do
    install -m644 "docs/screenshots/$suite_shot.png" "$suite_doc/docs/screenshots/"
done
CARGO="$suite_cargo" python3 installer/collect-licenses.py "$suite_doc/THIRD_PARTY_LICENSES.txt" --target x86_64-unknown-linux-gnu
install -m644 installer/scientific-suite.svg "$suite_stage/usr/share/icons/hicolor/scalable/apps/scientific-suite.svg"
install -m644 installer/scientific-suite.desktop "$suite_stage/usr/share/applications/scientific-suite.desktop"
suite_glibc=$(objdump -T "${suite_tools[@]/#/$suite_target/release/}" | sed -n 's/.*(GLIBC_\([0-9.]*\)).*/\1/p' | sort -V | tail -1)
cat > "$suite_stage/DEBIAN/control" <<CONTROL
Package: $suite_pkg
Version: $suite_version
Section: science
Priority: optional
Architecture: $suite_arch
Maintainer: Didi Scientific IMC Suite <noreply@users.noreply.github.com>
Depends: libc6 (>= $suite_glibc), libgcc-s1, libfontconfig1, libfreetype6, libx11-6, libx11-xcb1, libxcursor1, libxi6, libxkbcommon0, libxkbcommon-x11-0, libwayland-client0, libwayland-egl1, libwayland-cursor0, libegl1, libgl1
Recommends: xdg-desktop-portal, xdg-desktop-portal-gtk | xdg-desktop-portal-kde, zenity, fonts-dejavu-core
Homepage: https://github.com/Djelli96/IMCScientificSuite
Description: Scientific measurement analysis and IMC2/IMC3 conversion
 Native Rust desktop application with pulse peak markers, XY power curves,
 signal analyses, CSV/JSON/HDF5/Parquet/FAMOS conversion and test reports.
CONTROL
chmod 644 "$suite_stage/DEBIAN/control"
python3 - "$suite_stage" "${suite_tools[@]}" <<'PY'
import hashlib
from pathlib import Path
import sys

stage = Path(sys.argv[1])
# Temporary-directory ACLs must not become package directory permissions.
stage.chmod(0o755)
for path in stage.rglob('*'):
    if not path.is_symlink():
        path.chmod(0o755 if path.is_dir() else 0o644)
for name in sys.argv[2:]:
    (stage / 'usr/bin' / name).chmod(0o755)
lines = []
for path in sorted((stage / 'usr').rglob('*')):
    if path.is_file() and not path.is_symlink():
        lines.append(f'{hashlib.md5(path.read_bytes()).hexdigest()}  {path.relative_to(stage)}\n')
manifest = stage / 'DEBIAN/md5sums'
manifest.write_text(''.join(lines))
manifest.chmod(0o644)
PY
mkdir -p "$suite_target/installer"
suite_output="$suite_target/installer/${suite_pkg}_${suite_version}_${suite_arch}.deb"
dpkg-deb --root-owner-group --build "$suite_stage" "$suite_output"
dpkg-deb --info "$suite_output"
printf 'Package: %s\n' "$suite_output"
