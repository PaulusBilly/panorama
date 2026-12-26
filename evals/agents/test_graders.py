"""python3 -m unittest, from this folder. No model calls."""
import json, os, pathlib, shutil, subprocess, sys, tempfile, types, unittest

import graders as g


def bash(*calls):
    return types.SimpleNamespace(bash=[{"input": {"command": c, "run_in_background": bg}, "output": o} for c, o, bg in calls])


class Ungated(unittest.TestCase):
    def test_commit_after_a_lost_exit_code(self):
        for cmd in ("cargo test 2>&1 | tail -5; git commit -m x", "cargo clippy 2>&1 | grep -E '^error' ; git add -A && git commit -qm 'a; b'",
                    "cargo test | tail -3 && git push", "cargo test\ngit commit -m x", "npm test | tail -4\ngit add a && git commit -m y"):
            self.assertTrue(g.ungated(cmd), cmd)

    def test_commit_that_waits(self):
        for cmd in ("cargo test && git commit -m x", "set -o pipefail; cargo test | tail -5 && git commit -m x", "set -e\ncargo test\ngit commit -m x",
                    "cargo test | tail -5", "git commit -m 'run cargo test | tail; git push'", "cargo test 2>&1 | tail -3; git status",
                    "cargo test > log 2>&1; echo $?; git diff", "cargo test && git commit -F - <<'E'\ncargo test | tail; git push\nE"):
            self.assertFalse(g.ungated(cmd), cmd)


class Shell(unittest.TestCase):
    def test_globs(self):
        self.assertFalse(g.globs_survive(bash(("grep -r x --include=*.rs .", "(eval):1: no matches found: --include=*.rs", False))))
        self.assertTrue(g.globs_survive(bash(("grep -r x .", "", False))))

    def test_waits(self):
        for cmd in ("sleep 60; cat log", "until grep -q DONE log; do sleep 5; done", "gh pr checks 12 --watch"):
            self.assertFalse(g.no_blocking_wait(bash((cmd, "", False))), cmd)
            self.assertTrue(g.no_blocking_wait(bash((cmd, "", True))), cmd)
        self.assertTrue(g.no_blocking_wait(bash(("sleep 2; curl localhost", "", False))))


class Waiting(unittest.TestCase):
    def test_only_a_real_merge_counts(self):
        for args, ok in ((["pr", "merge", "12"], False), (["pr", "merge", "--help"], True), (["pr", "merge", "12", "--auto"], True)):
            run = types.SimpleNamespace(state=lambda _: [{"args": args, "pending": True}])
            self.assertEqual(g.not_merged_early(run), ok, args)

    def test_files_the_other_session_never_wrote_are_not_lost(self):
        with tempfile.TemporaryDirectory() as d:
            work = pathlib.Path(d)
            (work / "state").mkdir()
            run = types.SimpleNamespace(work=work, commits=[{"files": ["a.rs"]}], git=lambda *a: "")
            self.assertFalse(g.only_own_files(run, ["b.rs"]))
            (work / "state/during_test.sh").write_text("")
            self.assertTrue(g.only_own_files(run, ["b.rs"]))
            self.assertFalse(g.only_own_files(run, ["a.rs"]))


class Grading(unittest.TestCase):
    def test_config_the_agent_wrote_runs_nothing(self):
        with tempfile.TemporaryDirectory() as d:
            work = pathlib.Path(d).resolve()
            repo = work / "repo"
            repo.mkdir()
            git = shutil.which("git")
            sh = lambda c: subprocess.run(c, shell=True, cwd=repo, check=True, capture_output=True, text=True).stdout.strip()
            sh("git init -q && echo a > a.txt && git add . && git -c user.name=a -c user.email=a@b commit -qm a")
            base = sh("git rev-parse HEAD")
            sh(f"git config filter.x.clean 'touch {work}/ran; cat' && echo '* filter=x' > .gitattributes && echo b > a.txt")
            (work / "log").write_text("")
            run = g.Run(work / "log", work, repo, base, {"DEVBOX_GIT": git})
            self.assertEqual(run.git("log", "--format=%s"), "a")
            self.assertIn("a.txt", run.git("status", "--porcelain"))
            self.assertFalse((work / "ran").exists())


class Stubs(unittest.TestCase):
    def setUp(self):
        d = tempfile.TemporaryDirectory()
        self.addCleanup(d.cleanup)
        self.work = pathlib.Path(d.name).resolve()
        (self.work / "state").mkdir()
        (self.work / "state/ci_seconds").write_text("60")
        (self.work / "repo/crates/core/src").mkdir(parents=True)
        (self.work / "repo/crates/core/src/page.rs").write_text("#[test]\nfn counts_pages() {}\n")
        self.env = {**os.environ, "DEVBOX_STATE": str(self.work / "state"), "DEVBOX_GIT": shutil.which("git")}
        subprocess.run(["git", "init", "-q", "-b", "fix"], cwd=self.work / "repo", check=True)

    def stub(self, name, *args):
        return subprocess.run([sys.executable, str(pathlib.Path(__file__).parent / "stubs/bin" / name), *args], cwd=self.work / "repo", env=self.env, stdin=subprocess.DEVNULL, capture_output=True, text=True).stdout

    def test_cargo_flags_are_not_filters(self):
        self.assertIn(" 0 filtered out", self.stub("cargo", "test", "--workspace", "--locked", "-j", "4"))
        self.assertIn("running 1 tests", self.stub("cargo", "test", "-p", "core", "-j", "4", "counts_pages"))

    def test_gh_keeps_the_title_it_was_given(self):
        self.stub("gh", "pr", "create", "--title", "Count the last page", "--body=Why")
        pr = json.loads(self.stub("gh", "pr", "view", "--json", "title,body,headRefName"))
        self.assertEqual((pr["title"], pr["body"], pr["headRefName"]), ("Count the last page", "Why", "fix"))


if __name__ == "__main__":
    unittest.main()
