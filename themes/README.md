# Obs Music Manager — custom theme pack

Fourteen ready-to-import custom themes for Obs Music Manager: **9 dark** and **5 light**. Each theme is one JSON file in the same palette format as the app's built-in themes (`name`, `light`, and 16 `#RRGGBB` tokens), loaded from `config/themes/{id}.json` by `storage::load_custom_themes`.

These are user themes, not built-ins: they sit alongside the app's built-in palettes and never modify the app or your settings unless you pick one.

## Now built into the app

Six themes from earlier versions of this pack now ship with Obs Music Manager as built-in palettes. Open **Settings → Appearance** and pick them by name — there is no file to copy or import. They were removed from this pack so their ids stay reserved for the built-ins.

| Name | Built-in id | Mode | Mood | Accent |
|------|-------------|------|------|--------|
| **Ember** | `ember` | Dark | Espresso-brown surfaces and honey-amber light for late-night listening. | `#CE8235` |
| **Mosslight** | `mosslight` | Dark | Damp forest greens and lichen-soft highlights after rain. | `#66A351` |
| **Foundry** | `foundry` | Dark | Cool charcoal steel warmed by an ember of copper. | `#DB7A43` |
| **Nordic Frost** | `nordic-frost` | Light | Pale ice-blue air with a clear Nordic navy accent. | `#0C5794` |
| **Oatgrass** | `oatgrass` | Light | Quiet sage and oat with a deep forest-green anchor. | `#1E602E` |
| **Lavender Haze** | `lavender-haze` | Light | Soft lilac air and velvet violet, unhurried and airy. | `#5F449B` |

## Preview

Open **`preview.html`** in any browser. It is a single self-contained file (no network requests, fonts, scripts or images) showing every theme as a realistic mini app mockup — scenes sidebar, scene playlist, library cards, transport and status bars, buttons, badges and chips — painted from that theme's JSON tokens, plus all 16 token swatches per theme (and a compact strip for the six that moved into the app).

## Install

**Option A — copy the file (or all 14):**

1. Copy `themes/<id>.json` into the `themes` folder inside Obs Music Manager's config directory: `config/themes/` beside `obs-music-manager.exe` (or `$OMM_CONFIG_DIR/themes/` if you set `OMM_CONFIG_DIR`).
2. Open **Settings → Appearance** and click **Reload**.
3. Click **Use** on the new theme's row in the **Custom themes** list below the built-in cards to apply it immediately.

**Option B — import in the app:**

1. Open **Settings → Appearance → Import theme…**.
2. Pick a `themes/<id>.json` file. The app validates it, trims the display name, and stores it as `config/themes/<id>.json` (the id comes from the file name, lower-cased).
3. Click **Use** on the theme's row in the **Custom themes** list below the built-in cards to apply it.

**Prefer to make your own?** **Settings → Appearance** also includes an in-app theme maker for creating and editing custom themes, with **Create JSON template** to generate a starting file.

Remove a theme later with the trash button in the **Custom themes** list (the app asks for confirmation and only deletes its file from `config/themes/`; your other settings stay untouched).

## The 14 themes

| # | Name | File / id | Mode | Mood | Accent |
|---|------|-----------|------|------|--------|
| 01 | **Tidepool** | `tidepool.json` | Dark | Deep navy water with a calm sea-glass teal accent. | `#32A49B` |
| 02 | **Vesper** | `vesper.json` | Dark | Indigo twilight with an orchid glow for quiet evening sessions. | `#A483DB` |
| 03 | **Coral Noir** | `coral-noir.json` | Dark | Sunset coral and berry pink over near-black aubergine. | `#E4724F` |
| 04 | **Phosphor** | `phosphor.json` | Dark | Old-terminal green on ink-black: a softer retro CRT. | `#5BA54B` |
| 05 | **Bramble** | `bramble.json` | Dark | Dense blackberry plum with dusty mauve and rose hips. | `#C978B3` |
| 06 | **Gilt** | `gilt.json` | Dark | Midnight navy, champagne gold and a little old-world polish. | `#B78C35` |
| 07 | **Glacier** | `glacier.json` | Dark | Frozen slate and icy sky blue, crisp as early morning glass. | `#28A1B6` |
| 08 | **Citrine** | `citrine.json` | Dark | Dark olive grove lit by sharp citron-yellow highlights. | `#A69408` |
| 09 | **Garnet** | `garnet.json` | Dark | Deep burgundy and jewel-red glow, rich as a garnet stone. | `#F66366` |
| 10 | **Parchment** | `parchment.json` | Light | Sepia ink, warm paper and a sun-baked umber accent. | `#82440F` |
| 11 | **Rose Quartz** | `rose-quartz.json` | Light | Blush-pink haze with deep rose-quartz petals. | `#8F345C` |
| 12 | **Dune** | `dune.json` | Light | Sundrenched sand with a cool desert-oasis teal. | `#035F5D` |
| 13 | **Seafoam** | `seafoam.json` | Light | Pale mint surf with a fresh sea-green accent. | `#036048` |
| 14 | **Apricot** | `apricot.json` | Light | Creamy peach and warm apricot with a burnt coral core. | `#912C15` |

Tokens in every file, in JSON order: `name`, `light`, `bg`, `panel`, `panel_deep`, `card`, `card_hover`, `field`, `border`, `border_soft`, `text`, `muted`, `faint`, `accent`, `accent_soft`, `purple`, `amber`, `red` — exactly 16 colours plus the name and mode flag. IDs are lower-case `[a-z0-9_-]+`, none match a built-in id, and each file is under 1 KB (the app's limit is 256 KB).

### Good to know about how they render

- **Light themes use the app's fixed dark semantic inks.** In light mode `src/ui/theme.rs` resolves `accent_text()`, `purple_text()`, `amber_text()` and `red_text()` to fixed dark inks (`#004C86`, `#5A1AB0`, `#6F3E00`, `#9A0A26`), so selected-pane titles, selected-track borders, scene playlist lines and the `LIVE` pill use those inks even on warm or pink palettes. The raw `accent`/`purple`/`amber`/`red` tokens drive fills, icons, dots, progress bars, cover art and 16% tint bases. The preview mirrors this behaviour.
- **Dark themes** use their own `accent`/`purple`/`amber`/`red` tokens as inks, so all four are tuned to stay ≥ 4.5:1 on every surface. Their `field` is the darkest layer; `panel_deep → bg → panel → card → card_hover` step upward, `card_hover` is distinct from `card`, and `border` is stronger than `border_soft`.
- **LIVE badge and alpha-tinted chips:** the app draws the dark-theme `LIVE` pill as white text on `accent`; the accent luminance that keeps that badge at ≥ 3:1 (and keeps `bg`-labelled accent buttons ≥ 4.5:1) puts 16%-alpha dark semantic chips at 3.69–3.80:1, clearing the 3:1 emphasis/UI floor. Light-theme chips use fixed dark inks and clear 4.5:1 outright. The validator checks these exact pairs.

## Validation

Run the bundled stdlib-only checker from the repo root:

```powershell
python themes/validate_themes.py
```

Current result: **14 / 14 themes pass, 0 failed, 1573 / 1573 individual checks passed.** It exits 0 on success and 1 on any failure.

The script mirrors `storage::load_custom_themes` / `import_custom_theme` (`src/storage/mod.rs`) for ids, reserved built-in ids, the 256 KB guard, exact JSON keys and `#RRGGBB` tokens; mirrors the built-in palette tests for `muted` / `faint` ≥ 4.5:1 on `bg`, `panel`, `panel_deep`, `card`, `card_hover` and the `text > muted > faint` hierarchy; mirrors `src/ui/theme.rs`'s fixed light inks (and errors if those constants change in `src/ui/theme.rs` beside the folder). It also checks:

- `text` ≥ 7:1 on every surface including `field`; `muted` / `faint` ≥ 4.5:1 on `field` too.
- Dark semantic inks ≥ 4.5:1 on all surfaces; light fixed inks ≥ 4.5:1 on all surfaces + `field` + `accent_soft`; light semantic fills/icons ≥ 3:1.
- `bg` vs `accent` (button/mode label) ≥ 4.5:1; light `bg` vs fixed accent ink ≥ 4.5:1.
- `accent_soft` callouts: `text` and all semantic inks ≥ 4.5:1, `text` on a 12% accent info fill ≥ 4.5:1; selected-row `text` ≥ 4.5:1 and live-scene accent ink ≥ 4.5:1.
- Borders and layers: `border` vs `border_soft` ≥ 1.10:1, `border` on panel ≥ 1.30:1, `border` on card ≥ 1.20:1, `border_soft` on panel ≥ 1.15:1 / on card ≥ 1.08:1; dark layers ordered and separated ≥ 1.02:1; light surfaces stay light (luminance ≥ 0.50, `accent_soft` ≥ 0.45).

Lowest ratios found across all 14 themes:

| Pair | Lowest | Theme | Requirement |
|------|--------|-------|-------------|
| `text` on surfaces + field | 9.62:1 | Rose Quartz | ≥ 7.0 (aim) |
| `muted` on surfaces + field | 6.06:1 | Rose Quartz | ≥ 4.5 |
| `faint` on surfaces + field | 5.19:1 | Citrine | ≥ 4.5 |
| Semantic / fixed light inks | 4.64:1 | Tidepool | ≥ 4.5 |
| `bg` vs `accent` button label | 6.00:1 | Gilt | ≥ 4.5 |
| `accent_soft` callouts | 5.07:1 | Tidepool | ≥ 4.5 |
| White `LIVE` label on dark accent | 3.03:1 | Phosphor | ≥ 3.0 (UI/badge floor) |
| Tinted chips, light | 4.54:1 | Apricot | ≥ 4.5 |
| Tinted chips, dark | 3.69:1 | Citrine | ≥ 3.0 (UI/badge floor) |
| Light semantic fills/icons | 4.14:1 | Parchment | ≥ 3.0 (UI floor) |

## Files in this folder

- `*.json` — the 14 importable themes (each also has a token preview in `preview.html`).
- `preview.html` — self-contained contact sheet / gallery.
- `validate_themes.py` — the validator described above.
- `README.md` — this file.

No app source, docs, tests, Cargo files or existing config are modified by this folder.
