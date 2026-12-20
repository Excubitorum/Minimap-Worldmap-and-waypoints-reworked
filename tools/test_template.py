#!/usr/bin/env python3
"""Validate the modern package boundary and a reversible installer fixture."""
import hashlib
import json
from pathlib import Path
import struct
import subprocess
import tempfile
import tomllib
import zipfile
import horizon
import package


def verify_png_rgba(data: bytes, name: str, expected_w: int, expected_h: int):
    assert data[:8] == b'\x89PNG\r\n\x1a\n', f'invalid PNG signature: {name}'
    length, kind = struct.unpack('>I4s', data[8:16])
    assert kind == b'IHDR' and length == 13, f'invalid IHDR: {name}'
    width, height, depth, color_type = struct.unpack('>IIBB', data[16:26])
    assert (width, height, depth, color_type) == (expected_w, expected_h, 8, 6), (
        f'expected {expected_w}x{expected_h} 8-bit RGBA PNG for {name}, got {(width, height, depth, color_type)}'
    )


def main():
    first = package.package()
    before = Path(first['file']).read_bytes()
    assert package.package()['sha256'] == hashlib.sha256(before).hexdigest()
    manifest, sources = package.inputs()
    compat = json.loads((package.ROOT / 'compatibility.json').read_text())
    # Pure-SDK boundary: no engine modules or mixin injections.
    assert manifest['native'].get('mixin', []) == []
    assert manifest['native'].get('module', []) == []
    assert {'src/key.rs', 'src/disconnect.rs', 'src/atlas.rs',
            'src/menu_background.rs'}.isdisjoint(sources)
    with zipfile.ZipFile(first['file']) as archive:
        assert archive.testzip() is None
        assert set(archive.namelist()) == set(sources)
        assert 'horizon-native.json' not in archive.namelist()
        assert not any(n.endswith('.hnmod') or '/.horizon/' in n for n in archive.namelist())
        assert 'uses.json' in archive.namelist()
        uses = json.loads(archive.read('uses.json').decode())
        assert uses['schema'] == 1
        assert uses['made_for'] == compat['horizon_revision']
        assert uses['entries']
        for name, source in sources.items():
            assert archive.read(name) == source.read_bytes(), name
        cargo = tomllib.loads(archive.read('Cargo.toml').decode())
        assert cargo['dependencies']['horizon-mod-api']['path'] == '.horizon/sdk/api/crates/horizon-mod-api'
        for language in ['en_us', 'ru_ru', 'fr_fr', 'es_es', 'de_de']:
            strings = json.loads(archive.read(f"assets/{manifest['id']}/lang/{language}.json"))
            assert strings and all(key and value for key, value in strings.items())
        # Verify stitched PNG atlas icons (67 unique biomes + unknown + skull + 16 button icons).
        atlas_def = json.loads(archive.read(f"assets/{manifest['id']}/atlases/map_icons.json"))
        dir_sources = {s['source'] for s in atlas_def.get('sources', []) if s.get('type') == 'directory'}
        assert {'mwwr_biome', 'mwwr_icon'}.issubset(dir_sources)
        biome_prefix = f"assets/{manifest['id']}/textures/mwwr_biome/"
        biome_pngs = sorted(n for n in archive.namelist() if n.startswith(biome_prefix) and n.endswith('.png'))
        assert len(biome_pngs) == 68 and f"{biome_prefix}unknown.png" in biome_pngs
        biome_digests = set()
        for name in biome_pngs:
            raw = archive.read(name)
            verify_png_rgba(raw, name, 16, 16)
            if not name.endswith('/unknown.png'):
                biome_digests.add(hashlib.sha256(raw).digest())
        assert len(biome_digests) == 67, 'all 67 biome PNGs must be visually distinct'
        icon_prefix = f"assets/{manifest['id']}/textures/mwwr_icon/"
        expected_icons = {
            'skull': (8, 8),
            'btn_add': (10, 10), 'btn_back': (10, 10), 'btn_edit': (10, 10),
            'btn_delete': (10, 10), 'btn_view': (10, 10), 'btn_save': (10, 10),
            'btn_cancel': (10, 10), 'btn_cache': (10, 10), 'btn_refresh': (10, 10),
            'btn_previous': (10, 10), 'btn_next': (10, 10), 'btn_move': (10, 10),
            'btn_copy': (10, 10), 'btn_teleport': (10, 10), 'btn_toggle': (10, 10),
            'btn_info': (10, 10),
        }
        for stem, (ew, eh) in sorted(expected_icons.items()):
            name = f"{icon_prefix}{stem}.png"
            verify_png_rgba(archive.read(name), name, ew, eh)
    subprocess.run([str(horizon.mod_tool()), 'check', first['file'], '--json'], check=True)
    # Settings/control labels are generated from the same state cycles as the SDK registrar.
    result = subprocess.check_output(['cargo', 'run', '--locked', '--offline', '--quiet', '--example', 'export_settings'], cwd=package.ROOT, text=True)
    labels = {}
    for line in result.splitlines():
        language, key, value = line.split('\t')
        labels.setdefault(language, {})[key] = value
    for language, expected in labels.items():
        file = package.ROOT / 'native/assets' / manifest['id'] / 'lang' / (language + '.json')
        assert json.loads(file.read_text()) == expected, f'regenerate SDK labels: {language}'
    with tempfile.TemporaryDirectory(prefix='sdk-installer-', dir=package.ROOT / 'target') as scratch:
        home = Path(scratch)
        (home / 'horizon-mods.txt').write_text('mod.other:true\nkey.other.open:key.keyboard.p\n')
        destination = home / 'horizon-native-mods'
        destination.mkdir()
        retired = destination / f"{manifest['id']}.hnmod"
        with zipfile.ZipFile(retired, 'w') as archive:
            archive.writestr('horizon-native.json', json.dumps({'id': manifest['id']}))
        original = retired.read_bytes()
        subprocess.run(['bash', str(package.ROOT / 'install-horizon.sh'), '--horizon-dir', str(home)], cwd=package.ROOT, check=True, capture_output=True)
        installed = destination / f"{manifest['id']}.hmod"
        assert installed.read_bytes() == before
        assert retired.with_suffix('.hnmod.legacy').read_bytes() == original and not retired.exists()
        settings = (home / 'horizon-mods.txt').read_text()
        assert 'mod.other:true\n' in settings and 'key.other.open:key.keyboard.p\n' in settings
        assert settings.count(f"mod.{manifest['id']}:true\n") == 1
    print(json.dumps({'status': 'ok', 'flat_hmod': True, 'deterministic': True,
                      'payloads_match': True, 'sdk_labels': len(labels), 'installer': True}, indent=2))


if __name__ == '__main__':
    main()
