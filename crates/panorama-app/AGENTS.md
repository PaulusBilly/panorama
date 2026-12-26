# panorama-app: working on the interface

Read `DESIGN.md` in this folder before you change how anything looks. It is the design
system: tokens, type roles, colour roles, components, case rules and enforcement.

The short version:

- Style through the tiers. Use a component from `src/ui/` first, tokens from `src/theme/`
  second (`space::LG`, `.label()`, `theme.ink_muted`, `elevation::menu_shadow`). Never write a
  raw size, colour or spacing value in a screen.
- Text: one type role per element, chosen by what it is (`caption`, `body`, `label`, `prose`,
  `subheading`, `heading`, `title`, `display`). Weight never goes above 500.
- Case: sentence case everywhere. Capitals are only for film titles (`ui::film_title`), page
  headers and their tabs (`ui::page_header`), and what Explore and a person's page browse by
  (`ui::browse_title`). Store strings in natural case.
- Colour: white/ink marks what is selected. The accent marks only the main action on a
  view. Status colours (`positive`, `caution`, `danger`) always come with a label or icon.
- A pattern you need twice belongs in `src/ui/` as a component.

Checks to run after UI changes, one at a time (this machine has 8 GB of RAM):

1. `cargo test -p panorama-app --lib theme::`: the drift test. If a count went down, lower
   its ceiling in `src/theme/drift.rs` as the message says. If it went up, use the token it
   names.
2. `cargo build -p panorama-app`, then `scripts/capture-matrix.sh <label> --compare before`.
   Open the contact sheet and look at every screen you touched. UI work is done only when
   you've checked the screenshots.
3. For a change that must not alter the look: `scripts/design-system/pixel-diff.sh <a> <b>`.

To use the running app as a person would (click, type, press keys, play a file) on macOS, follow
`.claude/skills/verify/SKILL.md`.
