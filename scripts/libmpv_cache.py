"""When the macOS libmpv build may reuse what an earlier run left behind."""
import hashlib
import json
import shutil
import sys

# What each library compiles in or links against. Everything here ends up inside mpv, which
# links it statically, so a rebuilt library means a rebuilt mpv.
NEEDS = {
    'libass': ('freetype', 'harfbuzz', 'fribidi'),
    'libplacebo': ('vulkan-headers', 'moltenvk', 'glslang', 'fast-float'),
    'ffmpeg': ('dav1d',),
    'mpv': ('ffmpeg', 'libass', 'libplacebo', 'uchardet', 'vulkan-headers', 'moltenvk'),
}


def dependents(name):
    """`name` and everything built from it."""
    found = {name}
    for other, needs in NEEDS.items():
        if name in needs:
            found |= dependents(other)
    return found


def forget(builds, name):
    """Has `name` and everything built from it built again, even if this run is interrupted."""
    for stale in dependents(name):
        (builds / stale / '.installed').unlink(missing_ok=True)


def use_target(builds, target):
    """Has everything built again once the oldest macOS supported changes. Builds from before
    this was noted were all for 12.0."""
    stamp = builds / '.deployment-target'
    if (stamp.read_text() if stamp.exists() else '12.0') != target:
        for installed in builds.glob('*/.installed'):
            installed.unlink()
    stamp.write_text(target)


def needs_patch(marker, patch):
    """Whether `patch` is still to be applied to the source `marker` is in. Ends the build if an
    earlier version of it was: the library would not match the patch shipped beside it."""
    if not marker.exists():
        return True
    digest = hashlib.sha256(patch.read_bytes()).hexdigest()
    # Markers were empty until the patch they stand for was noted in them.
    if marker.read_text() not in ('', digest):
        sys.exit(f'{patch.name} changed; remove only the cached {marker.parent.name} source '
                 'directory before rebuilding.')
    marker.write_text(digest)
    return False


def patched(marker, patch):
    marker.write_text(hashlib.sha256(patch.read_bytes()).hexdigest())


def reuse_source(destination, sha256):
    """Whether `destination` was unpacked from the archive with this checksum."""
    stamp = destination / '.sha256'
    return stamp.exists() and stamp.read_text() == sha256


def signature(sha256, options):
    return json.dumps({'sha256': sha256, 'options': [str(option) for option in options]})


def reuse_build(builds, name, wanted):
    """Whether `name` is installed as `wanted`. If not, clears the way for a clean build."""
    stamp = builds / name / '.installed'
    if stamp.exists() and stamp.read_text() == wanted:
        return True
    forget(builds, name)
    shutil.rmtree(builds / name, ignore_errors=True)
    return False
