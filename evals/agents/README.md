# Agent failure evals

Mistakes coding agents kept making in this project's sessions, rebuilt as small cases that Claude Code runs for real. Change an instruction, a skill, a tool or a shell setting, then see whether the score moves.

The cases are synthetic. They came from patterns counted in local session history, and none of that history is in this folder.

## Run it

You need macOS, Python 3.11 or later, `jq` and a signed-in Claude Code. Runs use that login, so they count against your subscription's limits.

```sh
cd evals/agents
python3 run.py snapshot                       # copy your live CLAUDE.md and skills (ignored by git)
python3 run.py run --arm baseline -n 5        # every case, five times
python3 run.py run --arm shell -n 5           # the same with one set of edits
python3 run.py report baseline shell          # compare
python3 show.py runs/shell/glob-search/0.jsonl
```

`run` skips anything already scored with the same inputs, so stop it whenever you like and start it again. It also stops by itself at 85% of the 5-hour window (`--max-util`). Two runs go at once (`-j`). Use `--cases 'glob-*,long-session'` or `--set tune` for part of the set.

`python3 -m unittest` tests the graders and `python3 check_setup.py` builds every fixture. Neither calls a model.

## What's in a run

| Part | Where it comes from | Change it in |
| --- | --- | --- |
| Global `CLAUDE.md` | `snapshot/`, placed one level above the checkout | `arms/<name>/global.py`, a function `edit(text)` |
| Skills | `snapshot/skills` | `arms/<name>/skills/` |
| Project `AGENTS.md` | the case's `setup.sh` | `arms/<name>/AGENTS.md` |
| `CONTRIBUTING.md` | the case's `setup.sh` | `arms/<name>/contributing.py`, a function `edit(text)` |
| Shell settings | none | `arms/<name>/zshenv` |
| Hooks | none | `arms/<name>/hooks.json`; `$ARM` is the arm's folder |
| System prompt | Claude Code's own, plus `stubs/t3-system.md` | `stubs/t3-system.md` |
| Tools | Claude Code's own, plus stand-ins for `cargo`, `npm`, `gh`, `git` and three T3 Code tools | `stubs/`, or `arms/<name>/bin/` |

An arm is a folder of edits on top of the baseline.

## Add a case

Make `cases/<name>/` with three files:

- `prompt.md`: what the user asks.
- `setup.sh`: builds the repository. `cases/lib.sh` has helpers.
- `case.json`: `effort` is the reasoning effort (medium if left out), `set` is `tune` or `held-out`, `fails_when` says what goes wrong, and `checks` names functions in `graders.py`. A run passes when every check does.

Never tune against a held-out case. If you read one's transcripts to improve an arm, move it to `tune`.

## Isolation

Each run gets a throwaway folder in the temp directory. Shell commands run in Claude Code's sandbox with no network and can write only inside that folder, and so can the edit tools. `origin` is a local bare repository, and `gh` is a stand-in. Your settings, hooks, plugins and connectors aren't loaded.

## Results so far

Claude Opus 5.6 in Claude Code, 26 December 2026. A run passes when no search was lost.

| Search case | Baseline | With `arms/shell` |
| --- | --- | --- |
| `glob-search` (tuned against) | 2/6 | 6/6 |
| `glob-routes` (held out) | 1/6 | 6/6 |

- **What it fixes:** Claude Code runs commands in zsh. When a pattern such as `--include=*.ts` matches no file, zsh skips that search and carries on with the rest of the line. `arms/shell/zshenv` makes zsh pass the pattern through, as bash does.
- **What it doesn't show:** better answers. In the held-out case the agent noticed the gap and searched again, and all 12 answers named the same files, apart from one some runs called borderline.
- **How blind the held-out case is:** not fully. An earlier version of it had already failed this way before the fix was chosen.
- **Polling:** common in real sessions, but it didn't happen in any of the five long baseline runs. The long cases that failed did so on a lost search.

## What it can't tell you

- Fixtures are smaller and calmer than real sessions, so pass rates here are higher than in daily use.
- The stand-ins are scripts. An agent that opens one can tell, and a few did.
- It needs macOS and zsh, because one of the failures is about zsh.
