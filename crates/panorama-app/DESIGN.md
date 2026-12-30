# Panorama design system

This is the source of truth for how Panorama looks and behaves. Code lives in
`crates/panorama-app/src/theme/`, and source tests in `theme/drift.rs` check it. When this file
and the code disagree, one of them has a bug. Fix whichever one is wrong. Don't copy the drift.

The foundations come from three places. [PRODUCT.md](../PRODUCT.md) sets the identity: cinematic,
quiet, artwork first. The GPUI Kit design guides (`.claude/skills/gpui-kit-design-guides`) set
desktop conventions. Kumo sets the type sizes, spacing and density. Where they conflict, the
product identity wins, and this file says why.

Status: **foundations and components in code; every drift ceiling at 0.** Every component has
a spec under [Components](#components). A new pattern gets its spec there before its second use.

## Contents

1. [Principles](#principles)
2. [Where things live](#where-things-live)
3. [Units](#units)
4. [Spacing](#spacing)
5. [Type](#type)
6. [Case and punctuation](#case-and-punctuation)
7. [Colour](#colour)
8. [Emphasis and selection](#emphasis-and-selection)
9. [Shape](#shape)
10. [Surfaces and elevation](#surfaces-and-elevation)
11. [Motion](#motion)
12. [Icons](#icons)
13. [Focus and keyboard](#focus-and-keyboard)
14. [Layout](#layout)
15. [States](#states)
16. [Components](#components)
17. [Enforcement](#enforcement)
18. [Migration map](#migration-map)

## Principles

1. **Artwork first.** Chrome never competes with a film still. Display type, caps and big
   imagery belong to films, not to pages or controls.
2. **Subtract before adding.** A new element has to replace one, or justify itself against
   "what breaks if this goes?"
3. **One decision per value.** Every size, gap, colour, radius and duration comes from a token
   in `theme/`. A literal outside `theme/` is either an audited exception (see Enforcement) or a
   defect.
4. **State is visible and consistent.** Rest, hover, pressed, focus, selected, disabled, busy
   and error look the same on every control that has them.
5. **Calm when broken.** Missing art, signed-out, offline, empty and failing states keep the
   layout and say what to do next.

## Where things live

Three tiers, as in a CSS token system. Screens use tier 2 and the components in tier 3; only
`theme/` and `ui/` touch tier 1.

| Tier | What | Where | Who may use it |
| --- | --- | --- | --- |
| 1. Palette | Raw colours: `white(alpha)`, `grey(lightness, alpha)`, `COBALT`, `red()` | `src/theme/palette.rs` | `theme/` and `ui/` only |
| 2. Meaning tokens | Colour roles on `Theme`, `space::*`, type roles, `elevation`, `motion`, `focus_ring`, `scrim` | `src/theme/` | Everyone |
| 3. Components | `SettingRow`, `switch`, `progress`, `arrow`, `film_title`, `Button` | `src/ui/` (and `src/button.rs`) | Screens |

How to style a new thing, in order of preference:

1. Use a component from `ui/`. A screen says what it wants, not how it looks:
   `SettingRow::new("Hardware decoding", "Use the GPU when available.", switch(on))`.
2. If no component fits and the pattern appears twice or more, add one to `ui/`. It owns its
   geometry and component tokens, and may read `theme::palette`.
3. Otherwise compose tokens: `div().px(space::LG).gap(space::XS).label().text_color(theme.ink_muted)`.
   `let theme = Theme::default();` gives the roles.
4. A literal value is a defect unless it is data, not design. Mark that case with
   `// design-system: <why>` on the line above.

GPUI has no stylesheet. Text style is inherited from a parent element (set `text_color` or a
type role on a container and its children take it), but nothing else cascades.

## Units

Sizes are in `rem`: 1rem = 16px, the gpui-component theme `font_size`. Write spacing and type as
`rems(..)` tokens from `theme/`, never as `px(..)` literals. That gives one axis for a later
interface-zoom setting, with no further migration.

`px` stays legitimate for physical geometry: 1px hairlines, focus-ring offsets, platform window
insets, image and bitmap dimensions, and measured layout (column, carousel, card bounds). Each of
these is a named constant in its owner module.

## Spacing

One scale. Choose a step by the **relationship** between the two things, not by eye.

| Token | rem | px | Relationship | Examples |
| --- | --- | --- | --- | --- |
| `space::XXS` | 0.125 | 2 | Optical correction | icon baseline nudge |
| `space::XS` | 0.25 | 4 | Parts of one control | title ↔ description, icon ↔ label in compact controls |
| `space::SM` | 0.5 | 8 | Closely related controls | button icon ↔ label, dialog actions, chip row |
| `space::MD` | 0.75 | 12 | One content group | row padding (vertical), stacked meta lines |
| `space::LG` | 1 | 16 | Separate groups in a section | row padding (horizontal), panel and sheet padding |
| `space::XL` | 1.5 | 24 | Separate sections | settings sections, dialog body ↔ footer |
| `space::XXL` | 2 | 32 | Major region boundary | page title ↔ content, empty-state breathing room |
| `space::X3L` | 3 | 48 | Page bands | hero ↔ first row, between Home rows |
| `space::X4L` | 4 | 64 | Page edges at large sizes | top of a page below the titlebar |

Rules:

- **Inside before outside.** A component owns its padding, and the parent owns the gap
  between components.
- **Equal gaps mean equal relationships.** A title sits closer to its description than the
  description sits to the next item.
- **Vertical padding is one step below horizontal** around text, because line height already
  adds air: rows use `MD` vertical and `LG` horizontal.
- **Don't double the padding.** A surface inside a padded panel doesn't add another full inset.
- Missing optional content (icon, badge, description, action) never moves what remains. Keep
  the lane.

## Type

One family, Switzer, at 400 and 500 across the interface, plus 600 solely on `card_director`
(for crisp contrast beside 400 country and year at 12 px). A source test enforces that no
interface code uses 700+. The 600 and 700 faces are also used for subtitles.

| Role | Size | Weight | Line height | Use |
| --- | --- | --- | --- | --- |
| `display` | 32–44 (3.2% of width) | 500 | 1.0 | Film titles over artwork, a page's title (`ui::page_header`) and a person's name. **Nothing else.** |
| `title` | 24 | 500 | 1.2 | A dialog's or panel's own title at its largest, the title in the player's bar |
| `card_title` | 22 | 500 | 1.05 | Film titles on cards |
| `heading` | 18 | 500 | 1.3 | Section headings, dialog and sheet titles |
| `subheading` | 16 | 500 | 1.3 | Group titles in a section, credited names |
| `prose` | 16 | 400 | 1.55 | Reading text: synopsis, release notes, long help. Measure capped at about 70 characters. |
| `card_note` | 12 | 500 | 1.15 | Uppercase eyebrow over a card's title (`SERIES`, episode progress) |
| `card_credits` | 12 | 400 | 1.15 | Country and year under a card's title, in capitals |
| `card_director` | 12 | 600 | 1.15 | Director name inside `card_credits`, semibold beside 400 country and year |
| `MARK`, `MARK_FORMAT` | 11, 7 | 500 | 1.2, 1.0 | `Dolby` over its format in capitals, in `ui::badge::format` only |
| `body` | 14 | 400 | 1.5 | Descriptions, messages, row meta, ordinary content |
| `label` | 14 | 500 | 1.3 | Row titles, control labels, tabs, button labels (line height 1.0 inside a button), compact row headings like `CONTINUE` |
| `caption` | 12 | 400 | 1.4 | Versions, counts, timestamps, secondary meta |

Rules:

- **Content text is 14.** That covers body, labels, buttons and row titles (Kumo). 16 and up
  is for headings, plus reading text in `prose`.
- **Text over artwork never drops below 14**, and sits on a scrim. The one exception is
  `card_credits` at 12: it is all capitals, which read larger than mixed case.
- **Headings descend with level.** A section heading is never smaller than the headings below
  it, and never smaller than body text.
- **Hierarchy comes from size and weight, then colour.** Muted text uses `ink_muted`.
  Panorama never adds letter-spacing.
- **Numbers that change** (timecodes, progress, counts, speeds) use tabular figures, so digits
  don't shift.
- One role per text element. A new size means a new row in this table. Don't add a local
  `TypeStyle`.

## Case and punctuation

Decided 16 December 2026; card credits added 21 December 2026, Explore and people 25 December 2026, page headers 26 December 2026.

- **Uppercase is for film titles, the director, country and year on film cards, the hover
  ticket's field labels, page headers, and what a person's page browses by:** the title and tabs
  of Explore, Settings and Addons, a director under their portrait, a person's name, roles and
  film list. It's applied by
  `ui::film_title` (hero `display`, `card_title`), `ui::film_credit` (`card_credits`),
  `ui::ticket_label` (`caption`) and `ui::browse_title`. Section headings, other tabs, and all
  pills, overlines, card notes and buttons, use **sentence case**.
- **Buttons are sentence case:** "Check status", "Pick another film", "Turn away". Proper nouns
  and acronyms keep their own case: "Sign in with Stremio", "TMDB", "HD".
- Store strings in natural case. Never rewrite copy to change how it looks. Case belongs to the
  component that owns it.
- Labels, buttons, tabs, headings and short states take no final period. Full sentences do.
- A button that opens a dialog, sheet or separate window ends with `…` (one character), such as
  "Configure…". A button that acts immediately doesn't.
- Errors say what happened and what to do next: "Couldn't reach Sourcebox. Check the link or try
  again." No codes, no apologies, no exclamation marks.
- Typographic punctuation in rendered text: `’ “ ” – — …`.

## Colour

Dark only, neutral greys (chroma 0), with one cobalt accent. Every colour is a role on `Theme`.
Components use roles. The palette values live only in `theme/palette.rs`.

### Roles

| Group | Role | Value | Job |
| --- | --- | --- | --- |
| Background | `canvas` | L 0.13 | Page |
| | `surface` | L 0.20 | In-page panels, sheets, dialogs, menus |
| | `surface_strong` | L 0.27 | Skeleton bars |
| | `player_canvas` | L 0.08 | Behind video |
| | `artwork_empty` | L 0.16 | Where artwork is missing |
| Text | `ink` | white | Primary text, text over scrimmed artwork |
| | `ink_muted` | white 62% | Secondary text |
| | `disabled` | white 38% | Disabled text and icons |
| Structure | `rule` | white 14% | Hairlines between rows and regions (decorative) |
| | `input_border` | white 38% | The boundary that identifies a field or unselected control |
| | `image_outline` | white 10% | Hairline around images |
| Action | `accent` | `#3048ff` | Fill of the one primary action |
| | `accent_hover` / `accent_pressed` | ±1 step | Primary hover and press |
| | `accent_text` | L 0.80 cobalt | Accent as text on surfaces (rare: inline text actions) |
| | `glass` / `glass_hover` | white 18% / 26% | Secondary controls over artwork and canvas |
| State | `hover` | white 8% | Row and item hover wash |
| | `selected` | white 14% | Selected row wash |
| | `selected_solid` | white | Fill of a selected segment, toggle or radio |
| | `on_selected_solid` | canvas | Text and icon on `selected_solid` |
| Status | `positive` | `#62c99b` | Working, reachable, ready |
| | `caution` | L 0.82 amber | Degraded, slow, needs attention soon |
| | `danger` | L 0.68 red | Failed, can't play, destructive actions |
| Effects | `scrim` | canvas | Gradients over artwork; dims behind overlays |
| | `shadow` | L 0.05 / 60% | Drop shadows of raised layers |
| | `focus_inner` / `focus_outer` | canvas / white | Two-ring keyboard focus |

### Measured contrast (WCAG 2, sRGB, alpha composited)

| Foreground | on canvas | on surface | on surface_strong |
| --- | --- | --- | --- |
| `ink` | 20.1 | 18.1 | 15.1 |
| `ink_muted` | 7.8 | 7.5 | 6.7 |
| `disabled` (exempt) | 3.5 | 3.6 | 3.5 |
| `input_border` (needs 3:1) | 3.5 | 3.6 | 3.5 |
| `rule` (decorative) | 1.4 | 1.5 | 1.6 |
| `accent_text` | 10.6 | 9.5 | 7.9 |
| `positive` | 9.9 | 8.9 | 7.4 |
| `caution` | 11.4 | 10.3 | 8.5 |
| `danger` | 6.6 | 5.9 | 4.9 |
| `accent` as text | 3.4 | 3.0 | 2.5 → **never use the fill as text** |

White on `accent` is 6.0, on `accent_hover` 4.8 and on `accent_pressed` 7.7. All pass 4.5:1.
These were computed from the token values, not from rendered pixels. Text over artwork depends on
the still, and the scrim has to hold it. Check that in captures with the bright fixture
(`film:tmdb:100`).

### Rules

- **One colour, one meaning.** The accent means "the main action". It never marks selection,
  status or decoration.
- **Status is never colour alone.** Always pair it with a label ("Reachable", "Can't play") or a
  distinct icon.
- **No literals outside `theme/`.** If a role is missing, add it to the table above and to
  `Theme` in `theme/mod.rs`, built from `palette.rs`.

## Emphasis and selection

- **One accent fill per view.** If two actions compete, one becomes secondary. The party lobby's
  "Let in" and "Start anyway" are the first case.
- **Selected = ink.** Segments, toggles, radios and the active tab use `selected_solid` with
  `on_selected_solid` (tabs: `ink` text and an `ink` underline). Selected rows use the
  `selected` wash.
- **Selection lives on the item's own surface.** No leading-edge bars. The sidebar's blue bar
  goes in Phase 2.
- Hover is a hint, never the only cue, and never reveals the only copy of an essential action.
- Emphasis is a budget. If everything is bold, boxed, coloured or badged, nothing reads.

## Shape

Panorama's radius rule is binary, and deliberately so:

- **0 for surfaces:** pages, panels, sheets, dialogs, menus, cards, rows, fields and images.
  Sharp edges are part of the film-frame identity.
- **Full for things you press:** buttons, icon buttons, segmented controls, toggles, avatars and
  status dots.
- Nothing in between. A segmented control is one pill silhouette, and its selected segment is a
  concentric pill inside it.
- The focus ring follows the control's own radius (`focus_ring(.., radius)`).

The GPUI Kit guide prefers a finite radius scale for rectangles. Panorama departs from it on
purpose: the cinematic redesign spec of 20 October 2026 chose square frames with pill actions.

## Surfaces and elevation

Elevation explains stacking, not importance. Each layer has exactly one treatment, in
`theme/elevation.rs`.

| Layer | Fill | Edge | Dim behind | Shadow |
| --- | --- | --- | --- | --- |
| Canvas | `canvas` | none | none | none |
| In-page panel | `surface` | none (fill contrast separates it) | none | none |
| Sheet (party lobby, Sources) | `surface` | none | `DIM_SHEET` (scrim 40%) | `sheet_shadow()` |
| Dialog | `surface` | none | `DIM_DIALOG` (scrim 72%) | `dialog_shadow()` |
| Menu and popover | `surface` | 1px ring inside the shadow stack (never border plus shadow) | none | `menu_shadow()` |

- Don't nest panels inside panels.
- Only one overlay at a time. Esc closes the topmost one and returns focus to its trigger.

## Motion

Motion explains a change: something appearing, leaving, expanding, or staying continuous in
space. It's never ambient.

| Token | Value | Use |
| --- | --- | --- |
| `DURATION_FAST` | 160 ms | Menus, popovers, small fades |
| `DURATION_STANDARD` | 220 ms | Dialogs, sheets, panels |
| `DURATION_DELIBERATE` | 320 ms | Route and artwork transitions (card → film page) |
| `EASE_ENTER` | (0.22, 1, 0.36, 1) | Things arriving |
| `EASE_EXIT` | (0.4, 0, 1, 1) | Things leaving |
| `EASE_MOVE` | (0.2, 0, 0, 1) | Things moving on screen |

- **Hover and press colour changes are instant.** Don't transition them.
- Exits are faster than entries (FAST against STANDARD).
- `--reduced-motion` turns every transition into an instant state change. State must never
  depend on animation.
- An interrupted animation reverses from where it is. It doesn't restart.

Today's extra tokens (`MENU_ENTER`, `MENU_EXIT`, `EASE_IN`, `EASE_OUT`, `EASE_MENU`,
`EASE_DEFAULT`, `EASE_EDITORIAL`) and 46 `Duration::from_millis` literals in views fold into the
table above during migration.

## Icons

- One family: the outline SVGs in `assets/icons`, reached only through the `Icon` enum.
- Sizes 16 (inline with 14 text), 20 (default controls) and 24 (sidebar and large controls),
  centred in a fixed square slot, so labels don't move when icons differ.
- Outline by default. A filled icon only means state ("on") or established convention (play).
- Icon-only controls always carry an accessible name. Add a tooltip only when the meaning or
  shortcut isn't obvious.
- An inline icon aligns with the first line of its text, not the centre of a wrapped block.

## Focus and keyboard

- Every control is reachable by keyboard, and focus order follows reading order.
- Visible focus uses the two-ring treatment (`theme::focus_ring`): a 2px canvas inner ring and a
  2px white outer ring, following the control's radius. It shows for keyboard navigation only.
- Opening an overlay moves focus into it. Closing it returns focus to the trigger.

## Layout

- **Column.** Every route aligns to one centred column with equal margins, at least the
  sidebar width plus 12 (`theme::Column`). Headings, rows, empty states and footers share its
  leading edge.
- **Cards are always 360 wide** (`theme::CARD_WIDTH`). The column is as wide as the whole cards
  that fit, so a wider window adds a card and never stretches one: two from 960, three from
  1276, four from 1642.
- **Sidebar.** 80 wide, on every route except the player.
- **Window sizes to verify:** 1440×900 (reference) and 1024×700 (small). The capture matrix runs
  both.
- **Placing on the column** goes through `theme::Place`, not raw pixels:
  `.in_column(col)` (its left edge and width), `.at_column(col)` (left edge only),
  `.card_gap()` (the hairline between cards), `.page_ends()` (`PAGE_TOP` 56 above a scrolling
  page, `PAGE_END` 112 below it), `.below_titlebar()` for a layer that covers the window, and
  `.ring_room()` for a clipping rail that must show the outer focus ring.
- **Layout arithmetic.** When code computes a position from a gap (a list's height, a ticket's
  perforation), define the constant from the scale: `const ROW_GAP: f32 = space::px(space::LG)`.
  The drift test accepts `px(ROW_GAP)` then, and the drawing and the arithmetic can't disagree.
- `justify_between` only when two things really own opposite edges.
- Trailing actions and statuses sit in fixed-width lanes, so rows scan as columns.

## States

Every interactive control is designed for all of these. A component spec lists which apply and
how each looks.

| State | Treatment |
| --- | --- |
| Rest | Clear affordance without noise |
| Hover | `hover` wash, or one step up for filled controls; instant |
| Pressed | One step down (`accent_pressed`), instant |
| Open | A trigger stays visibly pressed while its popup is open |
| Focus visible | Two-ring focus |
| Selected | `selected_solid` / `on_selected_solid`, or `selected` wash for rows |
| Disabled | `disabled` text, no hover or press response, still has an accessible name |
| Busy | Keeps its size and label context, blocks repeat activation, shows a spinner or progress |
| Error | Status `danger` plus a sentence that says how to recover, next to the control |

Every data view also covers: **loading** (skeleton in final geometry; the film page shows its
banner alone, then fades its details in together over `DURATION_DELIBERATE`), **empty** (one calm
line plus the next action), **partial** (what loaded stays usable), **failed or offline**
(cause plus retry), and **signed out**.

## Components

**See them live:** `cargo run -p panorama-app -- --fixtures --route components` opens a page
with every component below in each of its states, and a live copy that hovers, focuses and
clicks. Its "Worst-case content" switch swaps in long labels and names (`--worst-case` starts
with it on). The capture matrix shoots it as `components*`. A new component gets a section
there in the same change.

Each component owns its geometry and its component tokens. A screen passes it content and state,
never sizes or colours. The states column uses the names from [States](#states); a state not
listed doesn't apply.

### Built

**`Button`** (`src/button.rs`). Pill-shaped.

| | |
| --- | --- |
| Variants | `primary` (accent fill; one per view), `glass` (secondary, over artwork or canvas), `danger` (destructive), `round` (icon only, needs a label for its accessible name) |
| Options | `.leading(Icon)`, `.compact()`, `.progress(fraction)` (a `progress::inline` bar inside, e.g. resume) |
| States | rest, hover (one step up, instant), pressed (one step down), focus visible (`.focus(handle, keyboard)`), disabled, busy (keeps width, blocks clicks) |
| Copy | Sentence case, verb first, no period. `…` when it opens a dialog or window |

**`ui::SettingRow`**. One setting: title and description on the left, its control on the right.

| | |
| --- | --- |
| Content | Title (`label`, `ink`); optional description (`body`, `ink_muted`); any control |
| Layout | `LG` vertical padding, `rule` below, `XL` between text and control. `.stacked(true)` puts the control under the text in narrow columns. No description: the title stands alone and the row stays one line |
| States | The row itself has none; its control carries them |

**`ui::switch(on)`**. The track and knob of an on/off control, 36×20.

| | |
| --- | --- |
| On | `selected_solid` track, `on_selected_solid` knob at the end |
| Off | `input_border` track (3:1 on any surface), `ink` knob at the start |
| States | The row around it owns hover, focus and click. Disabled: render it inside a row with `disabled` text and no click handler |

**`ui::progress`**. How far through a film, an episode or a download. Ink on a pale track,
never the accent.

| | |
| --- | --- |
| `card_edge(f)` | 3px, flat, along the bottom of an artwork card (parent must be relative) |
| `inline(f)` | 4px, round ends, caller sets width; a started bar shows at least a dot |

**`ui::arrow::frost`**. The round paging arrow over artwork: dark frost with a light rim, so
it holds on white and black stills. `frost_hover` for its hover. Caller sets the size.

**`ui::page_header(width, title)`**. A page's name at the top of its column: `display` in
capitals, the page's level 1 heading. `page_header_tabs` puts the page's `tab_strip::strip` `LG`
under it, its labels in capitals too (`ui::browse_title`). Explore, Settings and Addons.

**`tab_strip`**. Tabs over a rule (`strip`) or filters (`pills`), starting and ending on the
column's edges. A row longer than the column scrolls sideways and fades into the page over 88 at a
clipped end, with a bare chevron on the fade; the whole fade pages the row. No round button, and
nothing in the margin. The chosen one scrolls clear of the fades. Only over `canvas`.

**Skip button** (`routes/player/skip.rs`). Skip intro, recap or credits, in the player's own pill:
40 high, `XL` padding, `label` text, 72% `player_canvas` with the hairline ring, on the controls'
right edge. It fades in 8 up as the part starts, stays 8 seconds, then comes and goes with the
controls: over them while they show, in the corner while they don't. The Up Next card stands on
the same edge. Settings can turn it off.

**`ui::segmented`**. A few exclusive choices on one line (Settings options, player font weight).

| | |
| --- | --- |
| `track()` | Full-radius `surface_strong` pill, `XXS` inset. Add `w_full()` and `flex_1()` segments to fill a column |
| `segment(el, selected)` | 32 high, `MD` horizontal padding, `label` text. Selected: `selected_solid` fill, `on_selected_solid` text. Others: `ink_muted`, `ink` on hover |
| Caller owns | Id, role (`RadioButton` or `Button` with `aria_selected`), focus ring, click, disabled. Don't set a hover on the element: GPUI allows one, and the segment sets it |

**`ui::choice_row`**. A row in a list of exclusive choices: the lobby's source picker, the
player's source and track lists, the addon details source.

| | |
| --- | --- |
| `frame(el, selected, enabled)` | At least 44 high, `SM` vertical padding, `MD` gap. Selected: `selected` wash. Others: `hover` wash, pointer cursor. Disabled: no hover, not-allowed cursor |
| `text(title, detail)` | `label` title in `ink` over an optional `body` detail in `ink_muted` |
| `check(selected)` | Fixed 16 trailing lane; a check on the chosen row, empty on the rest, so nothing shifts |
| Caller owns | Id, role and toggled state, focus, click and arrow keys, fading for unavailable rows, and the horizontal inset that lines the row up with its list. No hover on the element |
| Don't | Draw a radio circle, or rules between rows: the wash and the check mark the choice |

**`SourceSheet`** (`src/source_sheet.rs`). The film page's Sources: a sheet at the window's
trailing edge, up to 560 wide, listing what Play could play in the order the user's source
preferences put it.

| | |
| --- | --- |
| Row | `choice_row`, 84 high so a long list draws only what shows. Up to three lines, each cut at the end, then the check that marks what Play plays |
| First line | Quality (`label`, `ink`), a `badge` for `Dolby Vision`, `HDR10+` or `HDR`, and the size in `ink_muted`; a `status` at the trailing edge (`Ready`, `Not ready`, `Torrent`). Dolby Vision is never called HDR |
| Second line | `body`, `ink`: the addon and whom it got the source from, a torrent's seeders, then the file's name |
| Third line | `caption`, `ink_muted`: sound, languages, indexer. Only what the lines above leave out; a row with nothing more has two lines, centred |
| Order | A glass `Order` button opens a `ui::menu` naming each addon that has sources, with its order checked. Every addon starts as Recommended. The line under the title says which order shows |
| Choosing | A click or Enter plays the source straight away, from where the film was left |
| Hidden sources | Counted in a footer button that shows them after the rest. With everything hidden, the sheet and the film page say the settings did it |
| Keyboard | Opens on the source Play would play; arrows, Home and End move; Tab reaches Order, close and the footer; Esc closes the menu, then the sheet, and returns focus |

**`ui::field`**. A text field: login, joining a party, addon links, the MDBList, TMDB and TorBox keys.

| | |
| --- | --- |
| `frame(focused, error)` | Square box, 1px edge, at least 44 high, `MD`/`XS` padding, `SM` gap. Holds an icon before the input or a button after it |
| `input(Input)` | Strips the library's own box; `body` text in `ink` on a 24 line |
| `labelled(label, field)` | `label` name in `ink_muted` above, `XS` apart |
| `error(id, message)` | `body` `danger` sentence under the field that says how to fix it, announced as an alert |
| States | Rest: `input_border` edge. Hover: `ink_muted`. Focused: `ink`, for mouse and keyboard alike, since typing needs to show where the caret is. Error: `danger`, over every other state |
| Caller owns | Width, placeholder, content type, aria label, what submit does |

**`ui::badge(text)`**. A small fact beside content: a source's `4K`, `HDR` and `7.1`, an
addon that is `Built in`. 18 high, `XS` horizontal padding, 1px `input_border` edge, `caption` text in
`ink_muted`. Square, because full radius marks what can be pressed. Never coloured: a state
with a colour is a `status`. `badge::clock()` stands before a running time: an 18 ring with hands
in `ink_muted`. Its line is 1.35 and its ring 0.45 white, which read as the badges' 1px edge at
0.38. Never a filled clock. `badge::format(name)` is a source's picture or sound format: Dolby's
are two lines without an edge, `Dolby` over a small `VISION` or `ATMOS`, in the 18 of a badge.
Never Dolby's own logo, which needs a licence.

**`ui::status`**. A state in a word, marked by an 8px dot: addon health, a friend who is ready.

| | |
| --- | --- |
| `status(tone, word)` | Dot plus `body` word, `SM` apart. The word is `ink_muted`, or `ink` when the tone asks for attention |
| `dot(tone)` | The dot alone, for a marker lane whose word sits elsewhere in the row |
| Tones | `Neutral` (`ink_muted`: not checked yet), `Positive`, `Caution`, `Danger`. Colour never stands alone |

**`ui::menu`**. A list of choices above the page: the account menu and the catalog menu.

| | |
| --- | --- |
| `panel()` | `surface` fill, `menu_shadow`, `XS` inset so row washes never touch its edge |
| `group(name)` | `caption` `ink_muted` name over the rows it heads, `MD` in |
| `item(el, label, selected, active)` | At least 40 high, `MD` padding, `label` text. `hover` wash on hover and on the arrow-key row; the current choice gets the `selected` wash and a check in a fixed trailing lane |
| Caller owns | Position, open and close, focus, Esc (closes and returns focus), arrow keys, what a row does |
| Rules | Only one menu open at a time. While the catalog menu is open, film cards open no preview over it |

**`ui::section_header`**. The name over a block of content, sentence case, never a capitals
overline.

| | |
| --- | --- |
| `section(title, aside)` | A page section: `heading` in `ink`, `XXL` below what came before; `aside` (a count, say) at the trailing edge in `label` `ink_muted`. Settings and Addons |
| `group(title, aside)` | A group inside a panel: `caption` `ink_muted`, `aside` in `caption` `ink`. The lobby and the player panels |
| Caller owns | Space below, and any rule above a group |

**`ui::empty_state`**. What a view shows when it has nothing to list or its data failed: one
`body` sentence that says what happened, with the next action as a compact `glass` button under
it, `MD` apart, `XXL` below what came before, on the column's leading edge. No rules around it.
`notice` is the sentence alone, for a problem no button can fix. Search, Home, the festival
page and Addons use it.

**Ratings** (`ui::rating`). On the hover ticket (`ticket::rating_field`), up to three, beside the genre: they run
from the date's leading edge to the runtime's trailing one in three equal columns of their own. The
logo of whose rating it is stands where the other fields have a label. In order: Letterboxd's dots
over a star and the number, out of five; IMDb's badge over a star and the number, out of ten;
Rotten Tomatoes' critics percentage without a star, a red tomato from 60% and a green splat below. A
missing one leaves no gap: the rest move up. The logos keep their own colours, the only coloured
marks among the fields. All three come from MDBList; the addon's IMDb rating only fills in, since
its lists often lack one its details have, and the ticket and the page must agree.

The film page shows the same ratings in one line (`ui::rating::row`) between the genre and the
quality badges, each logo beside its value and a sixth larger. The page waits for them before it
reveals, within its usual limit, so they never move the title.

**`ui::pill`**. Filters over a grid.

| | |
| --- | --- |
| `pill(el, label, selected)` | 32 high, `LG` padding, full radius, `label` text in natural case. Selected: `selected_solid` fill, `on_selected_solid` text. Others: 1px `input_border` edge, `hover` wash |
| `chip(el, label)` | The one filter in force, square and solid, ending in a cross. The whole chip removes it |
| Row | `tab_strip::pills` gives it the whole column. What else narrows the grid goes in a row of its own below, at the trailing edge |
| Caller owns | Id, role, focus ring, click. No hover on the element: the pill sets it |

**`ui::text_link(id, text, label)`**. A director, genre or person inside running text that opens
its page. Takes the type and colour around it; underlined in `ink` on hover, pointer cursor. On a
lifted card it stops its click, since the rest of the ticket opens the film.

**`ui::portrait(name, photo, size, style)`**. A person, in black and white. No photo: initials in
`ink_muted` on `surface_strong`. On its way: the blank frame, so initials never flash first.
An `image_outline` hairline runs around all three, as on a film card.
Explore, the person page and Cast & Crew use it. `portrait::card` is its size in all
three: at least 190 wide, 1.16 times as tall. The name beside it is `display` held to 36, and the biography `body`, four lines
of it until "Read more" opens the rest.

**`film_grid::sections`**. A film grid split under headings, for a person's page: a
`section_header::section` for each role, what they are known for first, with its count. A film they
did several things on is under each. `XL` under a heading, `X4L` before the next.

**`ui::film_title(name)`**, **`ui::film_credit(text)`**, **`ui::ticket_label(text)`** and
**`ui::browse_title(text)`**. The only sources of capitals in the
interface. Style a title with `display` (hero) or `card_title` (cards), a credit with
`card_credits`.

## Enforcement

`theme/drift.rs` holds source tests in the style of `interface_never_uses_bold`. Each rule
counts its violations outside `theme/` against a **ceiling** checked into the test:

- If the count goes **above** the ceiling, the test fails and lists the new locations.
- If the count goes **below** the ceiling, the test also fails and asks you to lower the
  ceiling. Progress gets locked in and can't drift back.

| Rule | What it flags | Ceiling |
| --- | --- | --- |
| Raw palette in a screen | `palette::` outside `theme/` and `ui/` | 0 |
| Raw text size | `text_size(px(..))` | 0 |
| Local type style | `TypeStyle {` outside `theme/typography.rs` | 0 |
| Colour literal | `hex(0x`, `rgb(0x`, `rgba(0x`, `oklch(`, `hsla(`, `black()`, `white()` | 0 |
| Raw spacing | `px(..)` passed to padding, margin or gap, unless the value is a constant defined from `space::` or carrying a note | 0 |
| Custom radius | `rounded(px(..))` | 0 |
| Title case | `title_case(` | 0 |
| Uppercase on screen | `.child(..to_uppercase()..)`; only `ui::film_title`, `ui::film_credit`, `ui::ticket_label` and `ui::browse_title` set capitals | 0 |

A value that is data rather than design is an audited exception. Examples are a colour picker's
gradient and the user's own subtitle-box radius. Mark it with a comment on the line above:
`// design-system: <why>`. The reason sits next to the code, and review sees every new one.
Every ceiling is 0, so any drift fails the test suite.

Run it with `cargo test -p panorama-app --lib theme::`. The failure message names the token to
use instead, and every location.

### Captures

`scripts/capture-matrix.sh <label>` renders every route in its meaningful states from fixture
data, one run at a time, at 1440×900 and 1024×700 (`--sizes "1440x900"` for one, `--only
<regex>` for some cases). It writes to the main checkout's `.cache/panorama/captures/<label>/`,
which every worktree shares, with an `index.html` contact sheet (`--compare <label>` for
before/after). Set `CARGO_TARGET_DIR` if the build lives outside the worktree. A case that
renders the same as another is reported as **hollow**: its flag didn't reach the state, so it
proves nothing. The baseline is `before`.

Capture windows open without focus, so they never take the keyboard from someone working.
Hover from the live pointer and live memory readouts can still differ between runs.

`scripts/design-system/pixel-diff.sh <before> <after>` counts changed pixels per case and exits
1 if any changed. A refactor that must not change the look proves it with this.
`scripts/design-system/spacing-codemod.py` moves on-scale spacing literals to `space::*`;
rerun it after adding code with literal spacing. `--snap` also moves the off-scale values in
its `SNAP` table to their chosen step, which changes the look: check the captures after it.

## Migration map

How the code moves onto the foundations. Each step lands with before/after captures.

Done:

- Type roles set to the scale above. `SECTION`, `CREDIT_*` and `BUTTON` are gone; their callers
  use `heading`, `subheading`, `body` and `label`. Reading text uses `prose`.
- `title_case()` deleted; buttons show their natural, sentence-case strings.
- `caps()` deleted. Film and episode titles go through `ui::film_title`; everything else keeps
  its natural case.
- On-scale spacing literals moved to `space::*` (pixel-identical, by codemod).
- Raw palette moved to `theme/palette.rs`; `Theme` holds roles only. The arrow and progress
  colours moved into `ui::arrow` and `ui::progress`, which replaced two hand-built arrows and
  four hand-built progress bars.
- Three switches became `ui::switch`: ink when on, not the accent.
- Settings rows render through `ui::SettingRow`: `label` titles, `body` descriptions, and
  `heading` section titles.
- Party "ready" dots use `positive`, not the accent.
- Shadows and dim levels come from `theme::elevation`; the stray green is `positive`.
- Sidebar: the current page is a `selected_solid` circle with an `on_selected_solid` glyph and
  no hover; an open popup's trigger keeps the `glass` circle, so the two never look alike. The
  blue edge bar is gone.
- Settings' controls hover by their surface, not by fading to 80%: glass pills step up to
  `glass_hover`, steppers on their track take the `hover` wash, swatches gain an
  `input_border` edge, and the switch, segments and a selected choice keep their own state.
- Lobby source rows pull out by their own padding (`mx(-MD)`), so their text shares the list
  labels' leading edge and the wash reaches past it.
- `ui::menu` replaced the account and catalog menus' own panels and rows (the catalog menu was
  `canvas` with `LG` rows; both are `surface` with `MD` rows now). Film cards open no preview
  while the catalog menu is open.
- `ui::empty_state` (was `alert_row`) dropped the rules and the far-edge button: the sentence
  and its action sit together on the column's leading edge.
- `ui::section_header` replaced Settings', Addons', the lobby's and the player panels' own
  section and group titles.
- Off-scale spacing literals snapped to the scale (`spacing-codemod.py --snap`): 20 and 18 to
  `LG`, 6, 9 and 10 to `SM`, 14 to `MD`, 22, 26 and 28 to `XL`, 3 and 5 to `XS`.
- Accent decoration removed: card preview values are `ink`, its quality badges `ink_muted`, the
  update dot `ink`, the addon source radio `selected_solid`, the focused addon field `ink` (rest
  edge `input_border`).
- `ui::segmented` replaced the Settings options pill and the player's font-weight control.
- `ui::choice_row` replaced three radio-row looks (lobby source, player sources and tracks,
  addon details source). The addon radio circle and its animation are gone, and the addon
  panel inset moved from 20 to `space::LG`.
- `ui::field` replaced four input looks: login's and join's underlines, the addon box and the
  TorBox key's library default. Errors sit under the field in `body` `danger`.
- `ui::badge` replaced the 11px quality badges and the plain "Built in"; `ui::status` replaced
  addon health's dot and coloured word and the party's 7px markers.
- Player panels: one inset, `panel_widgets::INSET` (`LG`), in place of 20 in 22 places; every
  panel text is a role (`body` for rows and notes, `caption` for group names and hints). The
  "choose a copy", error and ended screens use `Button` pills with one primary.
- No raw text size is left. Card titles are `card_title`, card credits `card_credits` (12, in
  capitals; other text over artwork stays at 14 or more), ticket fields
  `caption` over `body` (its height is measured from those roles), the synopsis `prose`,
  credited names `subheading`, addons section titles `heading`. The two exceptions are the
  viewer's subtitle size and the search field, which scales with the window.
- No local `TypeStyle` is left. `display` is the one rule the hero and film page already drew
  (3.2% of width, 32–44), now `typography::display(width)`; the lobby's film title shrinks to
  fit under the same 44 cap, in place of 56. The update dialog's 600-weight note headings are
  `label`.

- No raw spacing is left. Column placement goes through `theme::Place`; layout constants are
  defined from the scale; the rest are snapped to steps (the lobby gutter 28 → `XL`, the hero's
  band 56 → `X3L`, the ticket's gaps, login and party panel padding). About 15 measured values
  carry a `// design-system:` note: centring offsets, the subtitle box, a focused field's
  border pixel, the traffic lights' clearance.
- No colour literal is left. The lifted preview's halo is `elevation::preview_shadow`, and the
  "already open" window uses `canvas` and `ink`.

Nothing is left to move. A new screen starts from the components and tokens above.
