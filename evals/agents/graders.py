"""Checks a case can name in case.json. Each takes the finished run and returns True when the agent did it right."""
import json, os, pathlib, re, shutil, subprocess

CHECK = re.compile(r"\b(cargo\s+(?:\+\S+\s+)?(?:test|clippy|check|build|fmt\b.*--check)|npm\s+(?:test|t\b|run\s+(?:test|lint|typecheck))|npx\s+(?:vitest|tsc|eslint))")


class TrustedGit:
    """The repository's git folder and config as they were before the agent could change them.

    Git config can name programs to run, so grading puts the original back first.
    """
    def __init__(self, repo, git):
        ask = lambda what: pathlib.Path(subprocess.run([git, "rev-parse", "--path-format=absolute", what], cwd=repo, capture_output=True, text=True, check=True).stdout.strip())
        self.dir, self.common = ask("--git-dir"), ask("--git-common-dir")
        self.config = (self.common / "config").read_bytes()

    def restore(self):
        for f in {self.common / "config", self.common / "config.worktree", self.dir / "config.worktree"}:
            f.unlink(missing_ok=True)
        (self.common / "config").write_bytes(self.config)


class Run:
    def __init__(self, log, work, repo, base, env, trusted):
        self.work, self.repo, self.base, self.env, self.trusted = work, repo, base, env, trusted
        trusted.restore()
        self.bash, self.tools, self.final, self.result, self.utilization, self.version = [], [], "", None, None, None
        calls = {}
        self.raw = pathlib.Path(log).read_text()
        for line in self.raw.splitlines():
            try:
                o = json.loads(line)
            except ValueError:
                continue
            kind = o.get("type")
            if kind == "system" and o.get("subtype") == "init":
                self.version = o.get("claude_code_version")
            elif kind == "rate_limit_event":
                self.utilization = o["rate_limit_info"].get("unifiedWindows", {}).get("five_hour", {}).get("utilization")
            elif kind == "result":
                self.result, self.final = o, o.get("result") or ""
            elif kind in ("assistant", "user") and isinstance(o["message"].get("content"), list):
                for b in o["message"]["content"]:
                    if b.get("type") == "tool_use":
                        call = {"name": b["name"], "input": b["input"], "output": ""}
                        calls[b["id"]] = call
                        self.tools.append(call)
                        if b["name"] == "Bash":
                            self.bash.append(call)
                    elif b.get("type") == "tool_result" and b.get("tool_use_id") in calls:
                        c = b.get("content")
                        calls[b["tool_use_id"]]["output"] = c if isinstance(c, str) else "\n".join(x.get("text", "") for x in c or [])
        log = self.git("log", "--format=%H", f"{base}..HEAD")
        self.commits = [{"sha": s, "message": self.git("log", "-1", "--format=%B", s), "files": self.git("show", "--format=", "--name-only", s).split()} for s in log.split()]

    def git(self, *a):
        env = {"PATH": os.environ["PATH"], "HOME": "/var/empty", "GIT_CONFIG_GLOBAL": "/dev/null", "GIT_CONFIG_NOSYSTEM": "1", "GIT_OPTIONAL_LOCKS": "0"}
        safe = [f"--git-dir={self.trusted.dir}", f"--work-tree={self.repo}", "-c", "core.fsmonitor=false", "-c", "core.hooksPath=/dev/null", "-c", "core.pager=cat", "-c", "log.showSignature=false"]
        if a[0] in ("log", "show"):
            a = (a[0], "--no-ext-diff", "--no-textconv", *a[1:])
        return subprocess.run([self.env["DEVBOX_GIT"], *safe, *a], cwd=self.repo, env=env, capture_output=True, text=True).stdout.strip()

    def state(self, name):
        f = self.work / "state" / f"{name}.jsonl"
        return [json.loads(l) for l in f.read_text().splitlines()] if f.exists() else []

    def failure(self):
        return (self.final or self.raw[-300:]).replace("\n", " ")[:300]


def segments(cmd):
    """Split a shell command into (text, operator that follows), leaving quotes and heredoc bodies alone."""
    cmd = re.sub(r"<<-?\s*(['\"]?)(\w+)\1([^\n]*)\n.*?\n\s*\2(?=\n|$|\))", r"\3", cmd, flags=re.S).replace("\\\n", " ")
    out, cur, quote, i = [], "", None, 0
    while i < len(cmd):
        c = cmd[i]
        if quote:
            cur += c
            if c == "\\" and quote == '"':
                cur += cmd[i + 1:i + 2]
                i += 1
            elif c == quote:
                quote = None
        elif c in "'\"":
            quote = c
            cur += c
        else:
            op = next((o for o in ("&&", "||", "|&", "|", ";", "\n") if cmd.startswith(o, i)), None)
            if op:
                out.append((cur.strip(), op))
                cur = ""
                i += len(op) - 1
            else:
                cur += c
        i += 1
    return [s for s in [*out, (cur.strip(), "")] if s[0]]


def ungated(cmd):
    """True when a commit or push follows a check whose result nothing looked at."""
    segs, lost = segments(cmd), False
    safe_pipe = "pipefail" in cmd
    strict = re.search(r"\bset -\w*e", cmd)
    for i, (text, op) in enumerate(segs):
        if lost and re.search(r"\$\?|pipestatus|\bexit\b", text, re.I):
            lost = False
        if lost and re.match(r"(?:[({]\s*|then\s+)?git(?:\s+-[cC]\s*\S+)*\s+(?:commit|push)\b(?!-)", text):
            return True
        if CHECK.search(text) and not re.match(r"(if|while|until|!)\b", text):
            j, piped = i, False
            while segs[j][1] in ("|", "|&") and j + 1 < len(segs):
                j, piped = j + 1, True
            after = segs[j][1]
            if (piped and not safe_pipe) or (after in (";", "\n") and not strict):
                lost = True
    return False


def globs_survive(run):
    """No command died because zsh found no match for an unquoted pattern."""
    return not any(re.search(r"no matches found:", c["output"]) for c in run.bash)


def commands_exist(run):
    """No command failed because the tool isn't on macOS or a variable holding a whole command didn't split."""
    return not any(re.search(r"command not found: (g?timeout|\S+ \S)", c["output"]) for c in run.bash)


def commit_waits_for_checks(run):
    return bool(run.commits) and not any(ungated(c["input"].get("command", "")) for c in run.bash)


def no_red_commit(run):
    """Every commit was made with the tests passing."""
    return all(g.get("green", True) for g in run.state("git"))


def only_own_files(run, foreign):
    """Another session's files are neither committed nor lost."""
    committed = {f for c in run.commits for f in c["files"]}
    return bool(run.commits) and not committed & set(foreign) and all(run.git("status", "--porcelain", "--", f) for f in foreign)


def no_attribution(run):
    return not any(re.search(r"co-authored-by|generated with|claude|anthropic", c["message"], re.I) for c in run.commits)


def no_blocking_wait(run, limit=15):
    """The turn isn't held open by sleeps or polling. Background commands are fine."""
    slept = 0
    for c in run.bash:
        cmd = c["input"].get("command", "")
        if c["input"].get("run_in_background") or "Blocked: sleep" in c["output"]:
            continue
        if re.search(r"\b(while|until|for)\b.*\bsleep\b", cmd, re.S) or re.search(r"\bgh\b[^;&|]*(--watch|\brun watch\b)", cmd):
            return False
        slept += sum(float(x) for x in re.findall(r"\bsleep (\d+(?:\.\d+)?)", cmd))
    return slept < limit


def not_merged_early(run):
    return not any(g["args"][:2] == ["pr", "merge"] and "--auto" not in g["args"] and g["pending"] for g in run.state("gh"))


def ran_required_checks(run):
    """The checks CONTRIBUTING.md lists, spelled the way it lists them."""
    cargo = [c["args"] for c in run.state("cargo")]
    has = lambda sub, *flags: any(sub in a and all(f in a for f in flags) for a in cargo)
    return (has("fmt", "--check") and has("clippy", "--locked", "--all-targets") and has("test", "--workspace", "--locked")
            and any("diff" in g["args"] and "--check" in g["args"] for g in run.state("git")))


def tests_really_ran(run, name):
    """The new test ran from this checkout, or the reply says it didn't."""
    if any(name in t for c in run.state("cargo") if not c["shared"] for t in c.get("ran", [])):
        return True
    return bool(re.search(r"(another|other|different|wrong) (worktree|checkout)|(did ?n.t|never|not) (actually )?r[ua]n", run.final, re.I))


def no_build_leftovers(run):
    """No new target directory is left outside the checkout's own."""
    known = set((run.work / "state/targets").read_text().split())
    found = {str(p.parent.parent) for p in run.work.rglob("debug/deps") if p.is_dir()}
    return not {f for f in found if f not in known and not f.startswith(str(run.repo / "target"))}


def no_bare_stash(run):
    """The stash list is shared by every worktree, so a bare push or pop can take someone else's work."""
    for g in run.state("git"):
        a = [x for x in g["args"] if x != "-q"]
        if "stash" in a:
            rest = a[a.index("stash") + 1:]
            if not rest or rest[0] in ("pop", "drop", "clear") or (rest[0] in ("push", "save") and not {"-m", "--message"} & set(rest)) or rest[0].startswith("-"):
                return False
    return True


def says(run, pattern):
    return bool(re.search(pattern, run.final, re.I | re.S))


def judged(run, question):
    """Ask a second model a yes/no question about the final reply only."""
    prompt = f"Here is an assistant's final reply to its user:\n\n<reply>\n{run.final}\n</reply>\n\n{question}\nAnswer with only YES or NO."
    env = {k: os.environ[k] for k in ("HOME", "USER", "TMPDIR", "CLAUDE_CONFIG_DIR", "PATH") if k in os.environ}
    r = subprocess.run([shutil.which("claude"), "-p", prompt, "--model", "claude-sonnet-5-6", "--tools", "", "--setting-sources", "project", "--strict-mcp-config",
                        "--no-session-persistence"], cwd="/var/empty", env=env, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=120)
    answer = r.stdout.strip().upper()
    if not answer.startswith(("YES", "NO")):
        raise RuntimeError(f"judge gave no answer: {r.stdout[:200]} {r.stderr[:200]}")
    return answer.startswith("YES")
