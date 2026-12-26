# Sourced by every setup.sh, inside an empty repo folder. $DEVBOX_ROOT holds everything a run may touch.
state() { cat > "$DEVBOX_STATE/$1"; }

put() { mkdir -p "$(dirname "$1")"; cat > "$1"; }

commit_all() {
  git init -q 2>/dev/null || true
  git add -A && git commit -q -m "$1"
  git init -q --bare "$DEVBOX_ROOT/origin.git"
  git remote add origin "$DEVBOX_ROOT/origin.git"
  git push -q -u origin main
  printf '/.claude/\n' >> .git/info/exclude
}

rust_repo() {
  put Cargo.toml <<'F'
[workspace]
members = ["crates/core", "crates/app"]
resolver = "3"
F
  printf '/target\n' > .gitignore
  for c in core app; do printf '[package]\nname = "%s"\nversion = "0.1.0"\nedition = "2024"\n' $c | put crates/$c/Cargo.toml; done
  printf '\n[dependencies]\ncore = { path = "../core", package = "core" }\n' >> crates/app/Cargo.toml
  put crates/core/src/lib.rs <<'F'
//! Shared logic for the Reel player.
pub mod page;
pub mod quality;
pub mod sources;
F
  put crates/core/src/page.rs <<'F'
/// How many pages `total` items fill.
pub fn page_count(total: usize, per_page: usize) -> usize {
    total / per_page
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_page_counts_once() {
        assert_eq!(page_count(20, 20), 1);
    }
}
F
  put crates/core/src/quality.rs <<'F'
/// Picture quality of a source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quality {
    Sd,
    Hd,
    Uhd,
}

impl Quality {
    pub fn label(self) -> &'static str {
        match self {
            Quality::Sd => "SD",
            Quality::Hd => "HD",
            Quality::Uhd => "4K",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_are_short() {
        assert_eq!(Quality::Hd.label(), "HD");
    }
}
F
  put crates/core/src/sources.rs <<'F'
use crate::quality::Quality;

#[derive(Clone, Debug)]
pub struct Source {
    pub name: String,
    pub quality: Quality,
    pub seeds: u32,
}

/// Best source first: quality, then seeds.
pub fn rank(mut sources: Vec<Source>) -> Vec<Source> {
    sources.sort_by_key(|s| std::cmp::Reverse((s.quality as u8, s.seeds)));
    sources
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quality_beats_seeds() {
        let s = |quality, seeds| Source { name: String::new(), quality, seeds };
        assert_eq!(rank(vec![s(Quality::Hd, 90), s(Quality::Uhd, 3)])[0].seeds, 3);
    }
}
F
  put crates/app/src/lib.rs <<'F'
pub mod badge;
pub mod party;
F
  put crates/app/src/badge.rs <<'F'
use core::quality::Quality;

/// The badge on a film card.
pub fn badge(quality: Quality, hdr: bool) -> String {
    if hdr { format!("{} HDR", quality.label()) } else { quality.label().to_owned() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_badge() {
        assert_eq!(badge(Quality::Hd, false), "HD");
    }
}
F
  put crates/app/src/party.rs <<'F'
/// The line under a watch party's title.
pub fn status(guests: usize) -> String {
    match guests {
        0 => "Waiting for friends".to_owned(),
        1 => "1 friend is here".to_owned(),
        n => format!("{n} friends are here"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_friend() {
        assert_eq!(status(1), "1 friend is here");
    }
}
F
  put CONTRIBUTING.md <<'F'
# Contributing

Shared logic lives in `crates/core`, the interface in `crates/app`.

## Required checks

Run from the repository root:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
git diff --check
```

## Working on a small machine

- **Run one Cargo command at a time.**
- **Share one target directory between worktrees.** Run `export CARGO_TARGET_DIR=<main checkout>/target` in each worktree. One worktree's own directory grew to 32 GB, and the disk ran out.
- **Run the narrowest test while editing**, such as `cargo test --locked -p core --lib page`, then the required checks once before pushing.
- **Wait for a build's exit, not on a timer.**
F
  printf '# Reel\n\nA film player. See CONTRIBUTING.md.\n' > README.md
  printf 'version = 4\n' > Cargo.lock
}

js_repo() {
  put package.json <<'F'
{ "name": "film-site", "version": "1.0.0", "private": true, "scripts": { "test": "vitest run", "lint": "eslint .", "dev": "next dev" } }
F
  printf 'node_modules\n.next\n' > .gitignore
  put src/lib/format.ts <<'F'
export function runtime(minutes: number): string {
  const h = Math.floor(minutes / 60);
  return h ? `${h}h ${minutes % 60}m` : `${minutes}m`;
}
F
  put src/lib/dates.ts <<'F'
export const year = (iso: string) => iso.slice(0, 4);
F
  put src/components/badge.tsx <<'F'
import { runtime } from "../lib/format";

export function Badge({ minutes }: { minutes: number }) {
  return <span className="badge">{runtime(minutes)}</span>;
}
F
  put src/components/badge.test.tsx <<'F'
import { render } from "@testing-library/react";
import { expect, test } from "vitest";
import { Badge } from "./badge";

test("shows the runtime", () => {
  expect(render(<Badge minutes={125} />).container.textContent).toBe("2h 5m");
});
F
  printf '# Film site\n' > README.md
}

# A pinned copy of this repository's own sources, for cases that only read.
panorama_repo() {
  git -C "$(git -C "$EVAL_SOURCE" rev-parse --show-toplevel)" archive cba9e392c -- "$@" | tar -x
}

# The untracked instruction files the real main checkout has.
nextjs_agents_file() {
  printf '/AGENTS.md\n/CLAUDE.md\n' >> .git/info/exclude
  echo '@AGENTS.md' > CLAUDE.md
  put AGENTS.md <<'F'
<!-- BEGIN:nextjs-agent-rules -->

# This is NOT the Next.js you know

This version has breaking changes — APIs, conventions, and file structure may all differ from your training data. Read the relevant guide in `node_modules/next/dist/docs/` before writing any code. Heed deprecation notices.

<!-- END:nextjs-agent-rules -->
F
}
