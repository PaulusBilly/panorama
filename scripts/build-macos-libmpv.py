import hashlib
import json
import os
import pathlib
import platform
import shutil
import subprocess
import sys
import tarfile

from libmpv_cache import (forget, needs_patch, patched, reuse_build, reuse_source, signature,
                          use_target)

root = pathlib.Path(__file__).resolve().parents[1]
manifest_path = root / 'libmpv/macos.json'
manifest = json.loads(manifest_path.read_text())
cache = root / '.cache/panorama/macos-libmpv'
prefix = cache / 'current'
sources = cache / 'sources'
downloads = cache / 'downloads'
builds = cache / 'builds'
tools = root / '.cache/panorama/macos-build-tools'
if platform.system() != 'Darwin' or platform.machine() != 'arm64':
    sys.exit('The macOS native runtime requires an Apple Silicon Mac.')
for directory in (prefix, sources, downloads, builds):
    directory.mkdir(parents=True, exist_ok=True)
env = dict(os.environ, PATH=f'{tools}/bin:/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin',
           PKG_CONFIG_LIBDIR=f'{prefix}/lib/pkgconfig', PKG_CONFIG_PATH='',
           CMAKE_PREFIX_PATH=str(prefix), MACOSX_DEPLOYMENT_TARGET=manifest['deploymentTarget'],
           CFLAGS=f'-I{prefix}/include', CXXFLAGS=f'-I{prefix}/include',
           LDFLAGS=f'-L{prefix}/lib')

def run(args, cwd=root):
    subprocess.run([str(arg) for arg in args], cwd=cwd, env=env, check=True)

if not (tools / 'bin/meson').exists():
    run([sys.executable, '-m', 'venv', tools])
    run([tools / 'bin/pip', 'install', 'meson==1.7.2', 'mako==1.3.10',
         'jinja2==3.1.6', 'packaging==24.2', 'MarkupSafe==3.0.3'])

paths = {}
checksums = {item['name']: item['sha256'] for item in manifest['sources']}
for item in manifest['sources']:
    archive = downloads / item['archive']
    if not archive.exists():
        temporary = archive.with_suffix('.download')
        run(['curl', '--fail', '--location', '--retry', '2', item['url'], '-o', temporary])
        temporary.rename(archive)
    if hashlib.sha256(archive.read_bytes()).hexdigest() != item['sha256']:
        sys.exit(f"Checksum mismatch: {item['name']}")
    destination = sources / item['name']
    if not reuse_source(destination, item['sha256']):
        forget(builds, item['name'])
        extracted = destination.with_name(destination.name + '.unpacked')
        for leftover in (destination, extracted):
            if leftover.exists():
                shutil.rmtree(leftover)
        destination.mkdir()
        with tarfile.open(archive) as content:
            members = content.getmembers()
            for member in members:
                parts = pathlib.PurePosixPath(member.name).parts
                if '..' in parts or member.name.startswith('/'):
                    sys.exit('Unsafe source archive')
            content.extractall(destination, filter='data')
        for metadata in destination.glob('.DS_Store'):
            metadata.unlink()
        children = list(destination.iterdir())
        if len(children) == 1 and children[0].is_dir():
            children[0].rename(extracted)
            destination.rmdir()
            extracted.rename(destination)
        # Last, so an interrupted run unpacks it again.
        (destination / '.sha256').write_text(item['sha256'])
    paths[item['name']] = destination

use_target(builds, manifest['deploymentTarget'])
jobs = min(os.cpu_count() or 2, 6)

def meson(name, options):
    build = builds / name
    wanted = signature(checksums[name], options)
    if reuse_build(builds, name, wanted):
        return
    run(['meson', 'setup', build, paths[name], f'--prefix={prefix}', '--libdir=lib',
         '--buildtype=release', '--wrap-mode=nodownload', '-Ddefault_library=static',
         '-Db_staticpic=true', '-Db_ndebug=true', *options])
    run(['meson', 'compile', '-C', build, '-j', jobs])
    run(['meson', 'install', '-C', build])
    (build / '.installed').write_text(wanted)


def cmake(name, options):
    build = builds / name
    wanted = signature(checksums[name], options)
    if reuse_build(builds, name, wanted):
        return
    run(['cmake', '-S', paths[name], '-B', build, '-G', 'Ninja',
         f'-DCMAKE_INSTALL_PREFIX={prefix}', '-DCMAKE_BUILD_TYPE=Release',
         '-DCMAKE_POSITION_INDEPENDENT_CODE=ON', '-DBUILD_SHARED_LIBS=OFF', *options])
    run(['cmake', '--build', build, '--parallel', jobs])
    run(['cmake', '--install', build])
    (build / '.installed').write_text(wanted)

(prefix / 'lib/pkgconfig').mkdir(parents=True, exist_ok=True)
shutil.copytree(paths['vulkan-headers'] / 'include', prefix / 'include', dirs_exist_ok=True)
shutil.copy2(paths['moltenvk'] / 'MoltenVK/dynamic/dylib/macOS/libMoltenVK.dylib', prefix / 'lib/libMoltenVK.dylib')
(prefix / 'lib/pkgconfig/vulkan.pc').write_text(
    f'prefix={prefix}\nlibdir=${{prefix}}/lib\nincludedir=${{prefix}}/include\n'
    'Name: Vulkan\nDescription: Pinned MoltenVK\nVersion: 1.4.310\n'
    'Libs: -L${libdir} -lMoltenVK\nCflags: -I${includedir}\n')
cmake('glslang', ['-DENABLE_OPT=OFF', '-DBUILD_EXTERNAL=OFF', '-DENABLE_GLSLANG_BINARIES=OFF',
                 '-DENABLE_SPVREMAPPER=OFF', '-DENABLE_HLSL=OFF', '-DBUILD_TESTING=OFF'])
cmake('freetype', ['-DFT_DISABLE_ZLIB=ON', '-DFT_DISABLE_BZIP2=ON', '-DFT_DISABLE_PNG=ON',
                  '-DFT_DISABLE_HARFBUZZ=ON', '-DFT_DISABLE_BROTLI=ON'])
meson('harfbuzz', ['-Dglib=disabled', '-Dgobject=disabled', '-Dcairo=disabled',
                  '-Dicu=disabled', '-Dfreetype=disabled', '-Dtests=disabled', '-Ddocs=disabled', '-Dutilities=disabled'])
meson('fribidi', ['-Ddocs=false', '-Dbin=false', '-Dtests=false'])
# mpv guesses a subtitle file's encoding with uchardet; without it, a CP1251 or GBK
# .srt is read as Latin-1 and shows as garbage.
cmake('uchardet', ['-DBUILD_BINARY=OFF', '-DCMAKE_POLICY_VERSION_MINIMUM=3.5'])
meson('libass', ['-Dfontconfig=disabled', '-Dcoretext=enabled', '-Dtest=disabled'])
meson('dav1d', ['-Denable_tools=false', '-Denable_tests=false'])
shutil.copytree(paths['fast-float'] / 'include', paths['libplacebo'] / '3rdparty/fast_float/include', dirs_exist_ok=True)
placebo_patch = root / 'libmpv/patches/libplacebo-prefix.patch'
placebo_applied = paths['libplacebo'] / '.panorama-patch'
if needs_patch(placebo_applied, placebo_patch):
    run(['patch', '-p1', '-i', placebo_patch], paths['libplacebo'])
    patched(placebo_applied, placebo_patch)
host_import_patch = root / 'libmpv/patches/libplacebo-moltenvk-host-import.patch'
host_import_applied = paths['libplacebo'] / '.panorama-host-import-patch'
if needs_patch(host_import_applied, host_import_patch):
    run(['patch', '-p1', '-i', host_import_patch], paths['libplacebo'])
    patched(host_import_applied, host_import_patch)
    forget(builds, 'libplacebo')
meson('libplacebo', ['-Dauto_features=disabled', '-Dvulkan=enabled', '-Dvk-proc-addr=enabled',
                    f"-Dvulkan-registry={paths['vulkan-headers']}/registry/vk.xml",
                    '-Dglslang=enabled', '-Dshaderc=disabled', '-Ddovi=enabled',
                    '-Ddemos=false', '-Dtests=false'])
ffmpeg = builds / 'ffmpeg'
ffmpeg_options = ['--disable-autodetect',
                  '--disable-programs', '--disable-doc', '--disable-debug', '--disable-shared', '--enable-static',
                  '--enable-pic', '--enable-securetransport', '--enable-videotoolbox', '--enable-audiotoolbox',
                  '--enable-libdav1d', '--enable-zlib', '--pkg-config-flags=--static']
ffmpeg_wanted = signature(checksums['ffmpeg'], ffmpeg_options)
if not reuse_build(builds, 'ffmpeg', ffmpeg_wanted):
    ffmpeg.mkdir()
    run([paths['ffmpeg'] / 'configure', f'--prefix={prefix}', *ffmpeg_options], ffmpeg)
    run(['make', f'-j{jobs}'], ffmpeg)
    run(['make', 'install'], ffmpeg)
    (ffmpeg / '.installed').write_text(ffmpeg_wanted)

patch = root / 'libmpv/patches/panorama-macvk.patch'
if patch.exists():
    applied = paths['mpv'] / '.panorama-patch'
    digest = hashlib.sha256(patch.read_bytes()).hexdigest()
    if applied.exists() and applied.read_text() != digest:
        sys.exit('MPV patch changed; remove only the cached mpv source and build directories before rebuilding.')
    if not applied.exists():
        run(['patch', '-p1', '-i', patch], paths['mpv'])
        applied.write_text(digest)
audio_patch = root / 'libmpv/patches/mpv-coreaudio-channel-layout.patch'
audio_applied = paths['mpv'] / '.panorama-audio-patch'
audio_digest = hashlib.sha256(audio_patch.read_bytes()).hexdigest()
if audio_applied.exists() and audio_applied.read_text() != audio_digest:
    sys.exit('MPV audio patch changed; remove only the cached mpv source and build directories before rebuilding.')
if not audio_applied.exists():
    run(['patch', '-p1', '-i', audio_patch], paths['mpv'])
    audio_applied.write_text(audio_digest)
    (builds / 'mpv' / '.installed').unlink(missing_ok=True)
meson('mpv', ['-Dauto_features=disabled', '-Ddefault_library=shared', '-Dprefer_static=true',
              '-Db_lundef=true', "-Dobjc_link_args=['-lc++', '-liconv', '-framework', 'Metal', '-framework', 'IOSurface']", '-Dlibmpv=true', '-Dcplayer=false', '-Dgl=enabled', '-Dgl-cocoa=enabled',
              '-Dplain-gl=enabled', '-Dvulkan=enabled', '-Dvideotoolbox-gl=enabled',
              '-Dvideotoolbox-pl=enabled', '-Dcoreaudio=enabled',
              # Matroska compresses subtitle tracks with zlib (most PGS); without it mpv
              # lists those tracks but skips every packet, so they never show.
              '-Dzlib=enabled',
              # uchardet names a subtitle file's encoding and iconv converts it; macOS keeps iconv in
              # its own libiconv, hence `-liconv` in the link arguments above. On a clean build Meson looks
              # for it with the C compiler, whose link arguments replace LDFLAGS.
              '-Duchardet=enabled', '-Diconv=enabled', f"-Dc_link_args=['-L{prefix}/lib', '-liconv']",
              '-Dcocoa=enabled', '-Dswift-build=disabled'])
licenses = prefix / 'licenses'
licenses.mkdir(exist_ok=True)
for name, source in paths.items():
    target = licenses / name
    target.mkdir(exist_ok=True)
    for candidate in source.rglob('*'):
        if candidate.is_file() and candidate.name.lower().startswith(('license', 'copying', 'copyright')):
            relative = candidate.relative_to(source)
            (target / relative.parent).mkdir(parents=True, exist_ok=True)
            shutil.copy2(candidate, target / relative)
shutil.copytree(root / 'libmpv/macos-licenses', licenses / 'moltenvk-dependencies', dirs_exist_ok=True)
shutil.copy2(root / 'libmpv/patches/libplacebo-prefix.patch', licenses / 'libplacebo-prefix.patch')
shutil.copy2(host_import_patch, licenses / host_import_patch.name)
shutil.copy2(audio_patch, licenses / audio_patch.name)
shutil.copy2(manifest_path, licenses / 'macos-libmpv.json')
if patch.exists():
    shutil.copy2(patch, licenses / patch.name)
print(f'Native runtime installed: {prefix}')
