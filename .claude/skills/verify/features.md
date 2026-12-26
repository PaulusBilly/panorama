# Recipes by feature

Each starts from a fresh `launch` with the flags shown. `drive` is `.claude/skills/verify/scripts/drive`.
When a recipe fails, first suspect the app, and update the recipe only if the app changed on purpose.

## Moving between pages

Launch `--fixtures --reduced-motion --size 1200x800`.

- Click: `drive click Explore --role Link`. Same for `Search`, `Home`, `Addons`, `Settings`.
- Keys: `drive key /` opens Search, `drive key cmd-,` opens Settings, `drive key alt-left` goes back.
- Proof: `drive find Explore --role Link` ends with `(Current page)`, and the screenshot shows the page.

Film pages and the player have no sidebar. Leave them with `drive click Back` or `drive key escape`
in the player.

## Search

Launch as above.

- `drive click Search --role Link`, `drive type after`, `drive key enter`.
- Proof: `drive wait "Open details for Aftersun"`. The field reads `="after"` in the tree.
- Results come only after Enter.

## Film page

Launch as above.

- From Home: `drive click "Open details for Aftersun, 80% watched"`, a card under Continue.
- From a row further down: `drive scroll 700`, then `drive click "Open details for Aftersun" --nth 1`.
  Names repeat across rows.
- Proof: `drive wait "Choose a source"`.

## Player

Launch `--size 1200x800 --play-file <file>`. Use a silent clip, since the sound is real:

```sh
ffmpeg -f lavfi -i testsrc2=size=640x360:rate=30:duration=120 -f lavfi -i anullsrc \
  -shortest -c:v libx264 -preset ultrafast -pix_fmt yuv420p -c:a aac clip.mp4
```

- The controls hide after a moment and leave the tree with them. Move the pointer first:
  `drive hover 600,420`, with a different point each time.
- Pause and play: `drive key space`. Proof: the button's name turns from `Pause` to `Play`.
- Seek: `drive key right`, or click along `Playback position`, such as `drive click 900,767`.
  Proof: the times in the screenshot. The slider has no value in the tree.
- Leave: `drive key escape` goes to the film page.
- The title reads Big Buck Bunny whatever the file is.
