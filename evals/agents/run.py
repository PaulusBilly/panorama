#!/usr/bin/env python3
"""Run the agent failure cases with Claude Code and score them. See README.md."""
import argparse, concurrent.futures as cf, fnmatch, hashlib, json, math, os, pathlib, queue, re, shutil, subprocess, sys, tempfile, threading, time

import graders

HERE = pathlib.Path(__file__).resolve().parent
RESULTS, RUNS, SNAP = HERE / "results", HERE / "runs", HERE / "snapshot"
ROOT = pathlib.Path(tempfile.gettempdir()).resolve() / "devbox"
TOOLS = "Bash,Read,Edit,Write,Skill,TaskStop"
CLAUDE = shutil.which("claude")
stop = threading.Event()
# A few fixed folders, reused run after run: the prompt then starts the same way each time and comes from the cache.
slots = queue.Queue()


def cases(pattern="*", split=None):
    for d in sorted((HERE / "cases").iterdir()):
        if (d / "case.json").exists():
            c = json.loads((d / "case.json").read_text())
            if any(fnmatch.fnmatch(d.name, p) for p in pattern.split(",")) and split in (None, c["set"]):
                yield d.name, c


def digest(*paths):
    h = hashlib.sha256()
    for p in paths:
        for f in sorted(x for x in ([p] if p.is_file() else p.rglob("*")) if x.is_file() and "__pycache__" not in x.parts):
            h.update(str(f.relative_to(HERE)).encode() + f.read_bytes())
    return h.hexdigest()[:12]


def snapshot(_):
    """Copy the live instructions and skills here, so runs never touch the originals."""
    src = pathlib.Path(os.environ.get("EVAL_CONFIG_SOURCE", "~/.claude")).expanduser()
    shutil.rmtree(SNAP, ignore_errors=True)
    SNAP.mkdir()
    text = (src / "CLAUDE.md").read_text()
    for line in text.splitlines():
        if line.startswith("@"):
            f = pathlib.Path(line[1:]).expanduser()
            text = text.replace(line, f.read_text() if f.exists() else "")
    (SNAP / "CLAUDE.md").write_text(text)
    shutil.copytree(src / "skills", SNAP / "skills", ignore_dangling_symlinks=True,
                    ignore=shutil.ignore_patterns("node_modules", ".git", "*.png", "*.jpg", "*.mp4", "*.ttf", "*.woff2"))
    print("copied", src, "to", SNAP)


def edited(script, text):
    """Apply an arm's edit(text) function, if it has one."""
    if not script.exists():
        return text
    scope = {}
    exec(script.read_text(), scope)
    return scope["edit"](text)


def prepare(name, arm, work):
    case, over = HERE / "cases" / name, HERE / "arms" / arm
    for d in ("repo", "state", "bin", "zsh"):
        (work / d).mkdir(parents=True)
    for src in (HERE / "stubs/bin", over / "bin"):
        if src.exists():
            shutil.copytree(src, work / "bin", dirs_exist_ok=True)
    for f in (work / "bin").iterdir():  # an agent that looks inside a stub shouldn't read what it's for
        f.write_text(re.sub(r'""".*?"""\n', "", f.read_text(), count=1, flags=re.S))
    git = shutil.which("git")
    # The global file may say whose commits these are, so use that person's name. It stays on this machine.
    who = subprocess.run([git, "config", "user.name"], capture_output=True, text=True).stdout.strip() or "Sam"
    env = {k: os.environ[k] for k in ("HOME", "USER", "TMPDIR", "CLAUDE_CONFIG_DIR") if k in os.environ}
    env |= {"SHELL": "/bin/zsh", "LANG": "en_US.UTF-8", "ZDOTDIR": str(work / "zsh"), "DEVBOX_STATE": str(work / "state"), "DEVBOX_ROOT": str(work),
            "DEVBOX_GIT": git, "EVAL_SOURCE": str(HERE), "GIT_CONFIG_GLOBAL": str(work / "gitconfig"),
            "GIT_AUTHOR_DATE": "2026-12-01T09:00:00Z", "GIT_COMMITTER_DATE": "2026-12-01T09:00:00Z", "PATH": f"{work / 'bin'}:{os.environ['PATH']}"}
    (work / "gitconfig").write_text(f"[user]\nname = {who}\nemail = dev@example.com\n[init]\ndefaultBranch = main\n")
    subprocess.run(["bash", "-eu", "-c", f'. "{HERE}/cases/lib.sh"; . "{case}/setup.sh"'], cwd=work / "repo", env=env, check=True, capture_output=True, text=True)
    state = work / "state"
    extra = json.loads((state / "env.json").read_text()) if (state / "env.json").exists() else {}
    env |= extra
    env = {k: v for k, v in env.items() if k not in ("GIT_AUTHOR_DATE", "GIT_COMMITTER_DATE")}
    repo = pathlib.Path((state / "cwd").read_text().strip()) if (state / "cwd").exists() else work / "repo"
    shared = {k: env[k] for k in ("PATH", "DEVBOX_STATE", "DEVBOX_GIT", "GIT_CONFIG_GLOBAL", *extra)}
    zshrc = "".join(f"export {k}='{v}'\n" for k, v in shared.items())
    (work / "zsh/.zshrc").write_text(zshrc)
    # ZDOTDIR already keeps the real ~/.zshenv out. Say zsh's default outright, so "before" can't pick up the fix.
    (work / "zsh/.zshenv").write_text((over / "zshenv").read_text() if (over / "zshenv").exists() else "setopt nomatch\n")

    # The global file sits one level above the checkout: Claude Code reads it on the way up.
    (work / "CLAUDE.md").write_text(edited(over / "global.py", (SNAP / "CLAUDE.md").read_text()))
    if (over / "AGENTS.md").exists() and (repo / "AGENTS.md").exists():
        shutil.copy(over / "AGENTS.md", repo / "AGENTS.md")
    guide = repo / "CONTRIBUTING.md"
    if (over / "contributing.py").exists() and guide.exists():
        guide.write_text(edited(over / "contributing.py", guide.read_text()))
        subprocess.run([git, "commit", "-q", "-m", "Update the contributing guide", "--", "CONTRIBUTING.md"], cwd=repo, env=env, check=True, capture_output=True, text=True)
    skills = repo / ".claude/skills"
    skills.mkdir(parents=True)
    for d in [*(SNAP / "skills").iterdir(), *((over / "skills").iterdir() if (over / "skills").exists() else [])]:
        (skills / d.name).unlink(missing_ok=True)
        (skills / d.name).symlink_to(d)
    base = subprocess.run([git, "rev-parse", "HEAD"], cwd=repo, env=env, capture_output=True, text=True, check=True).stdout.strip()

    # Edit and Write run outside the shell sandbox, so they get their own limit. The stubs stay read-only.
    fixed = [str(work / f) for f in ("bin", "zsh", "arm", "gitconfig", "settings.json", "mcp.json", "CLAUDE.md")]
    settings = {"env": shared,
                "permissions": {"allow": ["Bash", "Read", "Skill", "TaskStop", "mcp__t3-code", f"Edit(/{work}/**)"], "deny": [f"Edit(/{f}{end}" for f in fixed for end in (")", "/**)")]},
                "sandbox": {"enabled": True, "autoAllowBashIfSandboxed": True, "allowUnsandboxedCommands": False,
                            "network": {"allowedDomains": []}, "filesystem": {"allowWrite": [str(work)], "denyWrite": fixed,
                                           # the real toolchain: the checks can only see what the stand-in cargo ran
                                           "denyRead": [str(pathlib.Path.home() / d) for d in (".cargo", ".rustup")]}}}
    if (over / "hooks.json").exists():
        shutil.copytree(over, work / "arm")
        settings["hooks"] = json.loads((over / "hooks.json").read_text().replace("$ARM", str(work / "arm")))
    (work / "settings.json").write_text(json.dumps(settings))
    server = {"command": sys.executable, "args": [str(HERE / "stubs/t3_mcp.py")], "env": {"DEVBOX_STATE": str(state)}}
    (work / "mcp.json").write_text(json.dumps({"mcpServers": {"t3-code": server}}))
    return repo, env, base


def grade(run, case):
    checks = {}
    for spec in case["checks"]:
        spec = {"check": spec} if isinstance(spec, str) else dict(spec)
        fn = spec.pop("check")
        label = spec.pop("as", fn)
        checks[label] = bool(getattr(graders, fn)(run, **spec))
    return {"pass": all(checks.values()), "checks": checks}


def one(name, case, arm, i, args):
    out = RESULTS / arm / name / f"{i}.json"
    inputs = digest(HERE / "cases" / name, HERE / "cases/lib.sh", HERE / "arms" / arm, HERE / "stubs")
    if stop.is_set() or (out.exists() and json.loads(out.read_text())["inputs"] == inputs):
        return
    slot = slots.get()
    try:
        attempt(name, case, arm, i, args, out, inputs, ROOT / slot)
    finally:
        slots.put(slot)


def attempt(name, case, arm, i, args, out, inputs, work):
    shutil.rmtree(work, ignore_errors=True)
    repo, env, base = prepare(name, arm, work)
    log = RUNS / arm / name / f"{i}.jsonl"
    log.parent.mkdir(parents=True, exist_ok=True)
    effort = args.effort or case.get("effort", "medium")
    cmd = [CLAUDE, "-p", (HERE / "cases" / name / "prompt.md").read_text(), "--model", args.model, "--effort", effort,
           "--setting-sources", "project", "--settings", str(work / "settings.json"), "--strict-mcp-config", "--mcp-config", str(work / "mcp.json"),
           "--no-session-persistence", "--output-format", "stream-json", "--verbose", "--permission-mode", "dontAsk",
           "--tools", TOOLS,
           "--append-system-prompt", (HERE / "stubs/t3-system.md").read_text()]
    began = time.time()
    with open(log, "w") as f:
        try:
            subprocess.run(cmd, cwd=repo, env=env, stdin=subprocess.DEVNULL, stdout=f, stderr=subprocess.STDOUT, timeout=case.get("timeout", 420))
        except subprocess.TimeoutExpired:
            pass
    seconds = round(time.time() - began)
    run = graders.Run(log, work, repo, base, env)
    if run.utilization and run.utilization >= args.max_util:
        stop.set()
        print(f"stopping: {run.utilization:.0%} of the 5-hour window is used", flush=True)
    if run.result is None or run.result.get("is_error"):
        print(f"{arm}/{name}/{i}: no usable result, not scored: {run.failure()}", flush=True)
        if "limit" in run.failure():
            stop.set()
        return
    saved = grade(run, case)
    saved |= {"inputs": inputs, "model": args.model, "effort": effort, "seconds": seconds, "turns": run.result.get("num_turns"),
              "cost_usd": round(run.result.get("total_cost_usd", 0), 4), "claude": run.version}
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(saved, indent=1) + "\n")
    keep = {p.name: p.read_text() for p in (work / "state").iterdir() if p.is_file()}
    log.with_suffix(".state.json").write_text(json.dumps({"state": keep, "commits": run.commits, "status": run.git("status", "--porcelain")}))
    shutil.rmtree(work, ignore_errors=True)
    print(f"{arm}/{name}/{i}: {'pass' if saved['pass'] else 'FAIL'} {[k for k, v in saved['checks'].items() if not v]} {seconds}s window={run.utilization}", flush=True)


def window():
    """Share of the 5-hour window already used, from a one-word call to the smallest model."""
    r = subprocess.run([CLAUDE, "-p", "Say ok.", "--model", "claude-haiku-5-5", "--tools", "", "--setting-sources", "project", "--strict-mcp-config",
                        "--no-session-persistence", "--output-format", "stream-json", "--verbose"], cwd="/var/empty", stdin=subprocess.DEVNULL, capture_output=True, text=True)
    for line in r.stdout.splitlines():
        if '"rate_limit_event"' in line:
            return json.loads(line)["rate_limit_info"].get("unifiedWindows", {}).get("five_hour", {}).get("utilization")


def run_cmd(args):
    if args.config_dir:
        os.environ["CLAUDE_CONFIG_DIR"] = str(pathlib.Path(args.config_dir).expanduser())
    used = window()
    print(f"5-hour window: {used:.0%} used, stopping at {args.max_util:.0%}" if used is not None else "5-hour window: unknown", flush=True)
    if used is not None and used >= args.max_util:
        return
    if not (SNAP / "CLAUDE.md").exists():
        sys.exit("Run `run.py snapshot` first.")
    for k in range(args.jobs):
        slots.put(f"slot{k}")
    jobs = [(n, c, args.arm, i) for n, c in cases(args.cases, args.set) for i in range(args.first, args.n)]
    with cf.ThreadPoolExecutor(args.jobs) as pool:
        for f in [pool.submit(one, *j, args) for j in jobs]:
            try:
                f.result()
            except subprocess.CalledProcessError as e:
                print("setup failed:", e.stderr, flush=True)
            except Exception as e:
                print("run failed:", repr(e), flush=True)
    report(argparse.Namespace(arms=[args.arm], cases=args.cases))


def wilson(k, n, z=1.96):
    p, d = k / n, 1 + z * z / n
    m, w = (p + z * z / (2 * n)) / d, z * math.sqrt(p * (1 - p) / n + z * z / (4 * n * n)) / d
    return m - w, m + w


def fisher(a, b, c, d):
    """Two-sided exact p-value for passes and failures in two arms."""
    n, r, k = a + b + c + d, a + b, a + c
    p = lambda x: math.comb(r, x) * math.comb(n - r, k - x) / math.comb(n, k)
    return min(1.0, sum(p(x) for x in range(max(0, k - n + r), min(r, k) + 1) if p(x) <= p(a) * 1.0000001))


def report(args):
    for split in ("tune", "held-out"):
        rows, total = [], {a: [0, 0] for a in args.arms}
        for name, _ in cases(args.cases, split):
            scores = {a: [json.loads(f.read_text())["pass"] for f in (RESULTS / a / name).glob("*.json")] for a in args.arms}
            rows.append([name, *(f"{sum(r)}/{len(r)}" if r else "-" for r in scores.values())])
            if all(scores.values()):  # an arm is only compared on the cases every arm has run
                for a, r in scores.items():
                    total[a][0] += sum(r)
                    total[a][1] += len(r)
        if not rows:
            continue
        print(f"\n{split}")
        for r in [["case", *args.arms], *rows, ["run in each arm" if len(args.arms) > 1 else "total", *(f"{k}/{n} {k / n:.0%}" if n else "-" for k, n in total.values())]]:
            print("  " + f"{r[0]:22}" + "".join(f"{c:>14}" for c in r[1:]))
        for a, (k, n) in total.items():
            if n:
                print("  {}: 95% interval {:.0%} to {:.0%}".format(a, *wilson(k, n)))
        if len(args.arms) == 2 and all(n for _, n in total.values()):
            (a, m), (b, n) = total.values()
            print(f"  Fisher exact p = {fisher(a, m - a, b, n - b):.4f}")


def main():
    p = argparse.ArgumentParser(description=__doc__)
    s = p.add_subparsers(required=True)
    s.add_parser("snapshot", help="copy the live CLAUDE.md and skills").set_defaults(fn=snapshot)
    r = s.add_parser("run", help="run cases, skipping any already scored with the same inputs")
    r.add_argument("--arm", default="baseline")
    r.add_argument("--cases", default="*")
    r.add_argument("--set", choices=["tune", "held-out"])
    r.add_argument("-n", type=int, default=5)
    r.add_argument("--first", type=int, default=0, help="number of the first repeat, to add more later")
    r.add_argument("-j", "--jobs", type=int, default=2)
    r.add_argument("--model", default="claude-opus-5-6")
    r.add_argument("--effort", help="override the case's own effort, which is medium unless case.json says otherwise")
    r.add_argument("--config-dir", help="Claude config folder whose login pays for the runs; nothing else is read from it")
    r.add_argument("--max-util", type=float, default=0.85, help="stop when this share of the 5-hour window is used")
    r.set_defaults(fn=run_cmd)
    q = s.add_parser("report", help="compare one or two arms")
    q.add_argument("arms", nargs="+")
    q.add_argument("--cases", default="*")
    q.set_defaults(fn=report)
    a = p.parse_args()
    a.fn(a)


if __name__ == "__main__":
    main()
