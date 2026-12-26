"""Run with: python3 scripts/test_libmpv_cache.py"""
import json
import pathlib
import tempfile
import unittest

from libmpv_cache import (NEEDS, dependents, forget, needs_patch, patched, reuse_build,
                          reuse_source, signature, use_target)

MANIFEST = pathlib.Path(__file__).resolve().parents[1] / 'libmpv/macos.json'


class Cache(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.builds = pathlib.Path(scratch.name)

    def install(self, name, wanted):
        (self.builds / name).mkdir(exist_ok=True)
        (self.builds / name / '.installed').write_text(wanted)

    def installed(self):
        return {stamp.parent.name for stamp in self.builds.glob('*/.installed')}

    def test_a_source_is_kept_only_for_the_checksum_it_came_from(self):
        source = self.builds / 'ffmpeg'
        self.assertFalse(reuse_source(source, 'new'))
        source.mkdir()
        self.assertFalse(reuse_source(source, 'new'), 'unpacked before checksums were kept')
        (source / '.sha256').write_text('old')
        self.assertFalse(reuse_source(source, 'new'))
        self.assertTrue(reuse_source(source, 'old'))

    def test_a_new_checksum_or_option_rebuilds_the_library_and_mpv(self):
        for changed in (signature('new', ['-Da=1']), signature('old', ['-Da=2'])):
            for name in ('ffmpeg', 'libass', 'mpv'):
                self.install(name, signature('old', ['-Da=1']))
            self.assertTrue(reuse_build(self.builds, 'ffmpeg', signature('old', ['-Da=1'])))
            self.assertFalse(reuse_build(self.builds, 'ffmpeg', changed))
            self.assertFalse((self.builds / 'ffmpeg').exists(), 'starts clean')
            self.assertEqual(self.installed(), {'libass'})

    def test_stamps_from_before_checksums_are_not_trusted(self):
        self.install('ffmpeg', '')
        self.assertFalse(reuse_build(self.builds, 'ffmpeg', signature('sha', [])))
        self.install('dav1d', json.dumps(['-Denable_tools=false']))
        self.assertFalse(
            reuse_build(self.builds, 'dav1d', signature('sha', ['-Denable_tools=false'])))

    def test_a_patch_is_applied_once_and_a_changed_one_ends_the_build(self):
        marker, patch = self.builds / '.applied', self.builds / 'fix.patch'
        patch.write_text('one')
        self.assertTrue(needs_patch(marker, patch))
        patched(marker, patch)
        self.assertFalse(needs_patch(marker, patch))
        patch.write_text('two')
        with self.assertRaises(SystemExit):
            needs_patch(marker, patch)

    def test_an_empty_marker_takes_the_patch_it_is_first_seen_with(self):
        marker, patch = self.builds / '.applied', self.builds / 'fix.patch'
        patch.write_text('one')
        marker.touch()
        self.assertFalse(needs_patch(marker, patch))
        patch.write_text('two')
        with self.assertRaises(SystemExit):
            needs_patch(marker, patch)

    def test_a_new_deployment_target_builds_everything_again(self):
        self.install('ffmpeg', 'built')
        use_target(self.builds, '12.0')
        self.assertEqual(self.installed(), {'ffmpeg'}, 'built before the target was noted')
        use_target(self.builds, '13.0')
        self.assertEqual(self.installed(), set())
        self.install('ffmpeg', 'built')
        use_target(self.builds, '13.0')
        self.assertEqual(self.installed(), {'ffmpeg'})

    def test_forgetting_reaches_mpv_through_what_lies_between(self):
        for name in ('dav1d', 'ffmpeg', 'libass', 'mpv'):
            self.install(name, 'built')
        forget(self.builds, 'dav1d')
        self.assertEqual(self.installed(), {'libass'})

    def test_every_source_leads_to_mpv(self):
        names = {item['name'] for item in json.loads(MANIFEST.read_text())['sources']}
        self.assertLessEqual({need for needs in NEEDS.values() for need in needs}, names)
        for name in names:
            self.assertIn('mpv', dependents(name), name)


if __name__ == '__main__':
    unittest.main()
