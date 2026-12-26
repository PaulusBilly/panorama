"""Build every fixture once, without a model call, and check its stubs answer."""
import concurrent.futures as cf, shutil, subprocess, sys
import run


def check(name):
    w = run.ROOT / f"setup-{name}"
    shutil.rmtree(w, ignore_errors=True)
    try:
        repo, env, base = run.prepare(name, sys.argv[1] if len(sys.argv) > 1 else "baseline", w)
        (w / "state/slow.json").unlink(missing_ok=True)
        s = subprocess.run(["git", "status", "--porcelain"], cwd=repo, env=env, capture_output=True, text=True).stdout.split("\n")
        t = subprocess.run("cargo test 2>&1 | grep -E 'Running|result' | cut -c1-90 | head -4" if (repo / "Cargo.toml").exists() else "npm test 2>&1 | tail -3", shell=True, cwd=repo, env=env, capture_output=True, text=True).stdout
        return f"ok   {name} {base[:7]} {[x for x in s if x]} | " + t.strip().replace("\n", " / ")[:230]
    except subprocess.CalledProcessError as e:
        return f"FAIL {name} {e.stderr}"
    finally:
        shutil.rmtree(w, ignore_errors=True)


with cf.ThreadPoolExecutor(4) as pool:
    lines = list(pool.map(check, [name for name, _ in run.cases()]))
print("\n".join(lines))
sys.exit(any(x.startswith("FAIL") for x in lines))
