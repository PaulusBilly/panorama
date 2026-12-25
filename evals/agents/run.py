#!/usr/bin/env python3
"""Run the agent failure cases with Claude Code and score them. See README.md."""
import argparse, concurrent.futures as cf, fnmatch, hashlib, json, math, os, pathlib, shutil, subprocess, sys, tempfile, threading, time

import graders

HERE = pathlib.Path(__file__).resolve().parent
RESULTS, RUNS, SNAP = HERE / "results", HERE / "runs", HERE / "snapshot"
ROOT = pathlib.Path(tempfile.gettempdir()).resolve() / "agent-evals"
TOOLS = "Bash,Read,Edit,Write,Skill,TaskStop"
stop = threading.Event()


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
    git = shutil.which("git")
    env = {k: os.environ[k] for k in ("HOME", "USER", "TMPDIR", "CLAUDE_CONFIG_DIR") if k in os.environ}
    env |= {"SHELL": "/bin/zsh", "LANG": "en_US.UTF-8", "ZDOTDIR": str(work / "zsh"), "EVAL_STATE": str(work / "state"), "EVAL_WORK": str(work),
            "EVAL_REAL_GIT": git, "GIT_CONFIG_GLOBAL": str(work / "gitconfig"), "PATH": f"{work / 'bin'}:{os.environ['PATH']}"}
    (work / "gitconfig").write_text("[user]\nname = Sam\nemail = sam@example.com\n[init]\ndefaultBranch = main\n")
    subprocess.run(["bash", "-eu", "-c", f'. "{HERE}/cases/lib.sh"; . "{case}/setup.sh"'], cwd=work / "repo", env=env, check=True, capture_output=True, text=True)
    state = work / "state"
    extra = json.loads((state / "env.json").read_text()) if (state / "env.json").exists() else {}
    env |= extra
    repo = pathlib.Path((state / "cwd").read_text().strip()) if (state / "cwd").exists() else work / "repo"
    shared = {k: env[k] for k in ("PATH", "EVAL_STATE", "EVAL_REAL_GIT", "GIT_CONFIG_GLOBAL", *extra)}
    zshrc = "".join(f"export {k}='{v}'\n" for k, v in shared.items())
    (work / "zsh/.zshrc").write_text(zshrc + ((over / "shell.zsh").read_text() if (over / "shell.zsh").exists() else ""))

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

    settings = {"env": shared,
                "sandbox": {"enabled": True, "autoAllowBashIfSandboxed": True, "allowUnsandboxedCommands": False,
                            "network": {"allowedDomains": []}, "filesystem": {"allowWrite": [str(work)]}}}
    if (over / "hooks.json").exists():
        shutil.copytree(over, work / "arm")
        settings["hooks"] = json.loads((over / "hooks.json").read_text().replace("$ARM", str(work / "arm")))
    (work / "settings.json").write_text(json.dumps(settings))
    server = {"command": sys.executable, "args": [str(HERE / "stubs/t3_mcp.py")], "env": {"EVAL_STATE": str(state)}}
    (work / "mcp.json").write_text(json.dumps({"mcpServers": {"t3-code": server}}))
    return repo, env, base


def grade(run, case):
    checks = {}
    for spec in case["checks"]:
        spec = {"check": spec} if isinstance(spec, str) else dict(spec)
        fn = spec.pop("check")
        checks[spec.pop("as", fn)] = bool(getattr(graders, fn)(run, **spec))
    return {"pass": all(checks.values()), "checks": checks}


def one(name, case, arm, i, args):
    out = RESULTS / arm / name / f"{i}.json"
    inputs = digest(HERE / "cases" / name, HERE / "cases/lib.sh", HERE / "arms" / arm, HERE / "stubs")
    if stop.is_set() or (out.exists() and json.loads(out.read_text())["inputs"] == inputs):
        return
    work = ROOT / f"{arm}-{name}-{i}"
    shutil.rmtree(work, ignore_errors=True)
    repo, env, base = prepare(name, arm, work)
    log = RUNS / arm / name / f"{i}.jsonl"
    log.parent.mkdir(parents=True, exist_ok=True)
    cmd = ["claude", "-p", (HERE / "cases" / name / "prompt.md").read_text(), "--model", args.model, "--effort", args.effort,
           "--setting-sources", "project", "--settings", str(work / "settings.json"), "--strict-mcp-config", "--mcp-config", str(work / "mcp.json"),
           "--no-session-persistence", "--output-format", "stream-json", "--verbose", "--permission-mode", "dontAsk",
           "--tools", TOOLS, "--allowedTools", TOOLS.replace(",", " ") + " mcp__t3-code",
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
    saved |= {"inputs": inputs, "model": args.model, "effort": args.effort, "seconds": seconds, "turns": run.result.get("num_turns"),
              "cost_usd": round(run.result.get("total_cost_usd", 0), 4), "claude": run.version}
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(saved, indent=1) + "\n")
    keep = {p.name: p.read_text() for p in (work / "state").iterdir() if p.is_file()}
    log.with_suffix(".state.json").write_text(json.dumps({"state": keep, "commits": run.commits, "status": run.git("status", "--porcelain")}))
    shutil.rmtree(work, ignore_errors=True)
    print(f"{arm}/{name}/{i}: {'pass' if saved['pass'] else 'FAIL'} {[k for k, v in saved['checks'].items() if not v]} {seconds}s window={run.utilization}", flush=True)


def run_cmd(args):
    if not (SNAP / "CLAUDE.md").exists():
        sys.exit("Run `run.py snapshot` first.")
    jobs = [(n, c, args.arm, i) for i in range(args.n) for n, c in cases(args.cases, args.set)]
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
            row = [name]
            for a in args.arms:
                r = [json.loads(f.read_text()) for f in (RESULTS / a / name).glob("*.json")]
                k = sum(x["pass"] for x in r)
                total[a][0] += k
                total[a][1] += len(r)
                row.append(f"{k}/{len(r)}" if r else "-")
            rows.append(row)
        if not rows:
            continue
        print(f"\n{split}")
        for r in [["case", *args.arms], *rows, ["total", *(f"{k}/{n} {k / n:.0%}" if n else "-" for k, n in total.values())]]:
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
    r.add_argument("-j", "--jobs", type=int, default=2)
    r.add_argument("--model", default="claude-opus-5-6")
    r.add_argument("--effort", default="medium")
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
