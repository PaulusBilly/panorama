"""python3 -m unittest, from this folder. No model calls."""
import pathlib, shutil, subprocess, tempfile, types, unittest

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


if __name__ == "__main__":
    unittest.main()
