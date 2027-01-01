#!/usr/bin/env python3
"""Collect dependency license/NOTICE texts from the locked Cargo source tree.

Usage: collect-licenses.py [OUTPUT] --target TRIPLE

Only crates resolved for the given platform are included. Crates linked into
the shipped programs must end up with at least one license text; otherwise
the script lists them and exits with status 1. Many crates.io
packages declare a license without including its text. For those, a standard
text without a per-project copyright line is used as a marked fallback.
"""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import sys

REPO = Path(__file__).resolve().parents[1]
FONT_SUFFIXES = {'.ttf', '.otf', '.ttc', '.woff', '.woff2'}
LICENSE_NAME = re.compile(
    r'^(UN)?LICEN[SC]E|^COPYING|^COPYRIGHT|^NOTICE|^PATENTS$|^(OFL|UFL)([-._]|$)|[-_. ]LICEN[SC]E([-_. ]|$)', re.IGNORECASE)
CODE_SUFFIXES = {'.rs', '.py', '.c', '.h', '.cpp', '.hpp', '.cmake', '.in', '.sh', '.js', '.html', '.toml', '.json', '.yml', '.a', '.lib'}
# Fonts embedded in shipped code whose license text is only inside the font file.
FONT_NOTES = {
    'sctk-adwaita': 'Embeds the font Cantarell-Regular.ttf under the SIL Open Font License 1.1.\n'
                    'Copyright notice and full license text are stored in the font\'s name table\n'
                    'and therefore remain part of the program. The OFL 1.1 text is also included\n'
                    'below epaint_default_fonts.',
}


def license_files(root):
    """License files, plus text files documenting fonts in the same directory."""
    files = [path for path in root.rglob('*') if path.is_file() and not path.is_symlink()]
    font_dirs = {path.parent for path in files if path.suffix.lower() in FONT_SUFFIXES}
    for path in sorted(files):
        name = LICENSE_NAME.search(path.name) and path.suffix.lower() not in CODE_SUFFIXES
        beside_font = path.parent in font_dirs and path.suffix.lower() == '.txt'
        if (name or beside_font) and path.stat().st_size <= 1_000_000:
            yield path


def shipped_packages(metadata, packages):
    """Crates linked into the programs: normal dependencies without proc macros."""
    nodes = {node['id']: node for node in metadata['resolve']['nodes']}
    pending, found = [metadata['resolve']['root']], set()
    while pending:
        package_id = pending.pop()
        if package_id in found:
            continue
        found.add(package_id)
        for dependency in nodes[package_id]['deps']:
            proc_macro = any('proc-macro' in target['kind'] for target in packages[dependency['pkg']]['targets'])
            if not proc_macro and any(kind['kind'] is None for kind in dependency['dep_kinds']):
                pending.append(dependency['pkg'])
    return found


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('output', nargs='?', type=Path, default=REPO / 'target/installer/THIRD_PARTY_LICENSES.txt')
    parser.add_argument('--target', required=True, help='Rust target triple of the packaged programs')
    args = parser.parse_args()

    command = [os.environ.get('CARGO', 'cargo'), 'metadata', '--locked', '--format-version', '1']
    metadata = json.loads(subprocess.check_output(command, cwd=REPO))
    packages = {package['id']: package for package in metadata['packages']}
    external = sorted((p for p in metadata['packages'] if p.get('source')), key=lambda p: (p['name'], p['version']))
    metadata = json.loads(subprocess.check_output(command + ['--filter-platform', args.target], cwd=REPO))
    resolved = {node['id'] for node in metadata['resolve']['nodes']}
    shipped = shipped_packages(metadata, packages)
    texts = {p['id']: [(path.relative_to(Path(p['manifest_path']).parent).as_posix(), path.read_text(encoding='utf-8', errors='replace'))
                       for path in license_files(Path(p['manifest_path']).parent)] for p in external}

    # License texts without a project-specific copyright line can be reused verbatim.
    standard = {'Apache-2.0': (REPO / 'LICENSE').read_text(encoding='utf-8')}
    for spdx, heading in (('MPL-2.0', 'Mozilla Public License Version 2.0'), ('BSL-1.0', 'Boost Software License - Version 1.0')):
        for package in external:
            match = next((text for _, text in texts[package['id']]
                          if package.get('license') == spdx and text.lstrip().startswith(heading)), None)
            if match:
                standard[spdx] = match
                break

    fallback, missing, parts = [], [], []
    for package in external:
        if package['id'] not in resolved:
            continue
        name = f'{package["name"]} {package["version"]}'
        spdx = package.get('license') or 'See package source'
        found = texts[package['id']]
        # Font licenses alone do not cover the code of a crate that bundles fonts.
        covers_code = any(not re.search(r'OFL|UFL|font|hack|icon', file, re.IGNORECASE) for file, _ in found)
        parts.append(f'\n{"=" * 78}\n{name}\nSPDX: {spdx}\nSource: {package.get("repository") or package["source"]}\n')
        if package['id'] in shipped and package['name'] in FONT_NOTES:
            parts.append(f'\n{FONT_NOTES[package["name"]]}\n')
        for file, text in found:
            parts.append(f'\n--- {file} ---\n{text}\n')
        if covers_code or package['id'] not in shipped:
            continue
        # Without any file, a combined license (AND) cannot be covered by one text.
        choice = None if ' AND ' in spdx and not found else next((key for key in standard if key in re.split(r'[\s()/]+', spdx)), None)
        if choice:
            fallback.append(f'{name} ({spdx})')
            parts.append(f'\nThe package contains no license text for its code. Distributed under {choice};\n'
                         f'see "Standard license texts" at the end of this file.\n')
        else:
            missing.append(f'{name} ({spdx})')

    parts.append(f'\n{"=" * 78}\nStandard license texts\n')
    for spdx, text in standard.items():
        parts.append(f'\n--- {spdx} ---\n{text}\n')
    header = ("Third-party license texts for Didi's Scientific IMC Suite\n"
              f'Generated from Cargo.lock for {args.target}.\n')
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(header + ''.join(parts), encoding='utf-8')
    print(args.output)
    if fallback:
        print(f'{len(fallback)} shipped crates without their own license text use a standard text:', file=sys.stderr)
        print(''.join(f'  {entry}\n' for entry in fallback), end='', file=sys.stderr)
    if missing:
        print('ERROR: no license text found for these shipped crates:', file=sys.stderr)
        print(''.join(f'  {entry}\n' for entry in missing), end='', file=sys.stderr)
        return 1
    return 0


if __name__ == '__main__':
    sys.exit(main())
