#!/usr/bin/env python3
"""Validate the bundled Obs Music Manager custom themes.

Run from anywhere:

    python themes/validate_themes.py

Only Python 3's standard library is used. The script checks every ``*.json``
file beside it for:

* Schema and identity rules that mirror ``storage::load_custom_theme`` /
  ``storage::import_custom_theme`` in ``src/storage/mod.rs``: lower-case
  ``[a-z0-9_-]+`` file-stem ids, reserved built-in ids, the 256 KB guard, a
  JSON object with exactly ``name``, ``light`` and the 16 ``#RRGGBB`` tokens.
* The WCAG checks the app runs on its built-in palettes: ``muted`` and
  ``faint`` >= 4.5:1 on ``bg``, ``panel``, ``panel_deep``, ``card`` and
  ``card_hover``; ``text > muted > faint`` hierarchy; and the fixed light-theme
  semantic inks (``LIGHT_*_TEXT`` in ``src/ui/theme.rs``) >= 4.5:1 on all
  surfaces.
* Extra practical checks for these themes: ``text`` >= 7:1 on every surface
  (including ``field``), semantic inks, button labels, live badges, callout
  tints, alpha-tinted chips and surface/border layering.

Exit code 0 means every check passed; 1 means at least one failed.
"""

from __future__ import annotations

import json
import re
import sys
from dataclasses import dataclass, field
from pathlib import Path

THEMES_DIR = Path(__file__).resolve().parent

TOKENS = (
    "bg",
    "panel",
    "panel_deep",
    "card",
    "card_hover",
    "field",
    "border",
    "border_soft",
    "text",
    "muted",
    "faint",
    "accent",
    "accent_soft",
    "purple",
    "amber",
    "red",
)
REQUIRED_KEYS = ("name", "light", *TOKENS)

# The five building blocks used by the app's built-in contrast tests.
TEXT_SURFACES = ("bg", "panel", "panel_deep", "card", "card_hover")
ALL_SURFACES = TEXT_SURFACES + ("field",)
SEMANTIC = ("accent", "purple", "amber", "red")

# App built-in ids (five originals + the six themes promoted from this pack).
BUILTIN_IDS = {
    "graphite",
    "macchiato",
    "mocha",
    "frappe",
    "latte",
    "ember",
    "mosslight",
    "foundry",
    "nordic-frost",
    "oatgrass",
    "lavender-haze",
}
EXPECTED_FILES = 14
EXPECTED_DARK = 9

MAX_THEME_BYTES = 256 * 1024
MAX_NAME_CHARS = 40

# Derived light-theme inks from src/ui/theme.rs (`Pal::accent_text`,
# `purple_text`, `amber_text`, `red_text`). When the app source sits beside
# this folder the script also verifies these constants still match the file.
LIGHT_INKS = {
    "accent": "#004C86",
    "purple": "#5A1AB0",
    "amber": "#6F3E00",
    "red": "#9A0A26",
}
LIGHT_SOURCE_NAMES = {
    "accent": "LIGHT_ACCENT_TEXT",
    "purple": "LIGHT_PURPLE_TEXT",
    "amber": "LIGHT_AMBER_TEXT",
    "red": "LIGHT_RED_TEXT",
}

ID_RE = re.compile(r"^[a-z0-9_-]+$")
HEX_RE = re.compile(r"^#[0-9A-Fa-f]{6}$")

# Ratios used below. Viewer-facing text needs 4.5:1 (WCAG AA); large text,
# bold badges and UI boundaries need 3:1. The extra text/ink targets are
# deliberately stricter than the app's built-in test.
TEXT_MIN = 7.0
MUTED_MIN = 4.5
FAINT_MIN = 4.5
DARK_INK_MIN = 4.5
LIGHT_INK_MIN = 4.5
BUTTON_MIN = 4.5
LIVE_MIN = 3.0
LIGHT_FILL_MIN = 3.0
LIGHT_CHIP_MIN = 4.5
DARK_CHIP_MIN = 3.0
CALLOUT_MIN = 4.5
SCENE_WASH_MIN = 4.5
SELECTED_TEXT_MIN = 4.5
LIGHT_ACCENT_TEXT_MIN = 4.5
BORDER_STRONG_MIN = 1.10
BORDER_ON_PANEL_MIN = 1.30
BORDER_ON_CARD_MIN = 1.20
BORDER_SOFT_ON_PANEL_MIN = 1.15
BORDER_SOFT_ON_CARD_MIN = 1.08
LAYER_MIN = 1.02
SOFT_TINT_MIN = 1.03
LIGHT_SURFACE_LUM_MIN = 0.50
LIGHT_SOFT_LUM_MIN = 0.45


def srgb_channel(value: int) -> float:
    c = value / 255.0
    return c / 12.92 if c <= 0.04045 else ((c + 0.055) / 1.055) ** 2.4


def relative_luminance(color: str) -> float:
    r, g, b = (int(color[i : i + 2], 16) for i in (1, 3, 5))
    return 0.2126 * srgb_channel(r) + 0.7152 * srgb_channel(g) + 0.0722 * srgb_channel(b)


def contrast(a: str, b: str) -> float:
    la, lb = relative_luminance(a), relative_luminance(b)
    hi, lo = (la, lb) if la >= lb else (lb, la)
    return (hi + 0.05) / (lo + 0.05)


def blend(fg: str, bg: str, alpha: float) -> str:
    """Alpha-composite fg over bg in sRGB, like Rune's Color.alpha()."""
    f = [int(fg[i : i + 2], 16) for i in (1, 3, 5)]
    b = [int(bg[i : i + 2], 16) for i in (1, 3, 5)]
    mixed = [round(fv * alpha + bv * (1.0 - alpha)) for fv, bv in zip(f, b)]
    return "#" + "".join(f"{v:02X}" for v in mixed)


@dataclass(frozen=True)
class Check:
    category: str
    label: str
    ok: bool
    ratio: float | None = None
    need: float | None = None
    detail: str = ""


@dataclass
class ThemeResult:
    path: Path
    theme_id: str = ""
    name: str = ""
    light: bool | None = None
    palette: dict[str, object] | None = None
    checks: list[Check] = field(default_factory=list)
    stats: dict[str, float] = field(default_factory=dict)

    @property
    def failures(self) -> list[Check]:
        return [c for c in self.checks if not c.ok]


def ratio_check(checks: list[Check], category: str, label: str, ratio: float, need: float) -> None:
    # Small epsilon so a printed 4.50 (rounded from 4.499999) still passes.
    checks.append(Check(category, label, ratio + 1e-9 >= need, ratio, need))


def bool_check(checks: list[Check], category: str, label: str, ok: bool, detail: str = "") -> None:
    checks.append(Check(category, label, ok, detail=detail))


def validate_theme(path: Path) -> ThemeResult:
    """Run schema checks first, then the contrast checks once tokens are usable."""
    res = ThemeResult(path=path, theme_id=path.stem)
    checks = res.checks

    # ---- schema + id (mirrors load_custom_themes / import_custom_theme) ----
    try:
        size = path.stat().st_size
    except OSError as exc:
        bool_check(checks, "schema", "file readable", False, str(exc))
        return res
    checks.append(Check("schema", f"file size {size} bytes <= {MAX_THEME_BYTES // 1024} KB", size <= MAX_THEME_BYTES))

    theme_id = path.stem
    bool_check(
        checks,
        "schema",
        f"id '{theme_id}' matches [a-z0-9_-]+ (lower-case file stem)",
        bool(ID_RE.fullmatch(theme_id)),
    )
    bool_check(
        checks,
        "schema",
        f"id '{theme_id}' is not a reserved built-in id",
        theme_id not in BUILTIN_IDS,
        f"reserved: {', '.join(sorted(BUILTIN_IDS))}",
    )

    try:
        raw = path.read_bytes()
    except OSError as exc:
        bool_check(checks, "schema", "file readable", False, str(exc))
        return res
    try:
        text_bytes = raw.decode("utf-8-sig")
        doc = json.loads(text_bytes)
    except (UnicodeDecodeError, json.JSONDecodeError) as exc:
        bool_check(checks, "schema", "valid UTF-8 JSON", False, str(exc))
        return res
    bool_check(checks, "schema", "JSON parses", True)
    if not isinstance(doc, dict):
        bool_check(checks, "schema", "top-level value is a JSON object", False, type(doc).__name__)
        return res

    missing = [k for k in REQUIRED_KEYS if k not in doc]
    extra = sorted(k for k in doc if k not in REQUIRED_KEYS)
    bool_check(
        checks,
        "schema",
        "exact key set: name, light + 16 tokens",
        not missing and not extra,
        f"missing={missing} extra={extra}",
    )

    name = doc.get("name")
    name_ok = (
        isinstance(name, str)
        and bool(name.strip())
        and name == name.strip()
        and len(name) <= MAX_NAME_CHARS
    )
    bool_check(
        checks,
        "schema",
        f"name is a trimmed, non-blank string <= {MAX_NAME_CHARS} chars",
        name_ok,
        repr(name),
    )
    res.name = name.strip() if isinstance(name, str) else ""

    light = doc.get("light")
    light_ok = isinstance(light, bool)
    bool_check(checks, "schema", "light is a boolean", light_ok, repr(light))
    res.light = light if light_ok else None

    tokens_ok = True
    for token in TOKENS:
        value = doc.get(token)
        ok = isinstance(value, str) and bool(HEX_RE.fullmatch(value))
        if not ok:
            tokens_ok = False
            bool_check(checks, "schema", f"{token} is #RRGGBB", False, repr(value))
    bool_check(checks, "schema", "all 16 colour tokens are #RRGGBB strings", tokens_ok)

    if missing or extra or not name_ok or not light_ok or not tokens_ok:
        return res

    palette: dict[str, object] = {k: doc[k] for k in REQUIRED_KEYS}
    res.palette = palette

    def col(token: str) -> str:
        return str(palette[token])

    is_light = bool(light)

    # ---- text tokens on the five app surfaces + field (mirrored + practical) ----
    for token, minimum in (("text", TEXT_MIN), ("muted", MUTED_MIN), ("faint", FAINT_MIN)):
        for surface in TEXT_SURFACES:
            ratio_check(checks, token, f"{token} on {surface}", contrast(col(token), col(surface)), minimum)
        ratio_check(checks, token, f"{token} on field", contrast(col(token), col("field")), minimum)

    # Built-in test: text > muted > faint on panel, card, card_hover. We also
    # keep that hierarchy on bg, panel_deep and field for completeness.
    for surface in ALL_SURFACES:
        ct, cm, cf = (contrast(col(t), col(surface)) for t in ("text", "muted", "faint"))
        bool_check(
            checks,
            "hierarchy",
            f"text > muted > faint on {surface}",
            ct > cm > cf,
            f"{ct:.2f} > {cm:.2f} > {cf:.2f}",
        )

    # ---- surfaces, layering and borders ----
    lum = {token: relative_luminance(col(token)) for token in ALL_SURFACES}
    if is_light:
        bool_check(checks, "surface", "panel <= bg (luminance)", lum["panel"] <= lum["bg"], f"{lum['panel']:.4f} <= {lum['bg']:.4f}")
        bool_check(checks, "surface", "panel_deep <= panel (luminance)", lum["panel_deep"] <= lum["panel"], f"{lum['panel_deep']:.4f} <= {lum['panel']:.4f}")
        bool_check(checks, "surface", "card <= panel (luminance)", lum["card"] <= lum["panel"], f"{lum['card']:.4f} <= {lum['panel']:.4f}")
        bool_check(checks, "surface", "card_hover <= card (luminance)", lum["card_hover"] <= lum["card"], f"{lum['card_hover']:.4f} <= {lum['card']:.4f}")
        bool_check(checks, "surface", "field >= panel_deep (luminance)", lum["field"] >= lum["panel_deep"], f"{lum['field']:.4f} >= {lum['panel_deep']:.4f}")
        for surface in ALL_SURFACES:
            ratio_check(checks, "surface", f"light surface {surface} stays light", lum[surface], LIGHT_SURFACE_LUM_MIN)
        ratio_check(checks, "surface", "light accent_soft stays light", relative_luminance(col("accent_soft")), LIGHT_SOFT_LUM_MIN)
        adjacent = (("bg", "panel"), ("panel", "panel_deep"), ("panel", "card"), ("card", "card_hover"))
    else:
        order = ("field", "panel_deep", "bg", "panel", "card", "card_hover")
        for darker, lighter in zip(order, order[1:]):
            bool_check(
                checks,
                "surface",
                f"{darker} < {lighter} (luminance, dark layering)",
                lum[darker] < lum[lighter],
                f"{lum[darker]:.4f} < {lum[lighter]:.4f}",
            )
            ratio_check(checks, "surface", f"layer contrast {darker} -> {lighter}", contrast(col(darker), col(lighter)), LAYER_MIN)
        ratio_check(checks, "surface", "dark accent_soft is a tint distinct from panel", contrast(col("accent_soft"), col("panel")), SOFT_TINT_MIN)

    ratio_check(checks, "border", "border stronger than border_soft", contrast(col("border"), col("border_soft")), BORDER_STRONG_MIN)
    ratio_check(checks, "border", "border visible on panel", contrast(col("border"), col("panel")), BORDER_ON_PANEL_MIN)
    ratio_check(checks, "border", "border visible on card", contrast(col("border"), col("card")), BORDER_ON_CARD_MIN)
    ratio_check(checks, "border", "border_soft visible on panel", contrast(col("border_soft"), col("panel")), BORDER_SOFT_ON_PANEL_MIN)
    ratio_check(checks, "border", "border_soft visible on card", contrast(col("border_soft"), col("card")), BORDER_SOFT_ON_CARD_MIN)

    # ---- accent fills and button labels ----
    ratio_check(checks, "button", "bg vs accent (button / mode label)", contrast(col("bg"), col("accent")), BUTTON_MIN)

    # ---- tinted chips: ink(t) on alpha-16% tint(t) over every app surface ----
    chip_ratios: list[float] = []
    for token in SEMANTIC:
        ink = LIGHT_INKS[token] if is_light else col(token)
        for surface in TEXT_SURFACES:
            tint = blend(col(token), col(surface), 0.16)
            ratio = contrast(ink, tint)
            chip_ratios.append(ratio)
            ratio_check(
                checks,
                "chip",
                f"{token} chip tint on {surface}",
                ratio,
                LIGHT_CHIP_MIN if is_light else DARK_CHIP_MIN,
            )
    res.stats["chip_light" if is_light else "chip_dark"] = min(chip_ratios)

    # ---- selected-row / live-scene surfaces (real alpha washes in the UI) ----
    for base in ("panel", "card"):
        wash = blend(col("accent"), col(base), 0.16 if is_light else 0.20)
        ratio_check(checks, "selected", f"text on selected wash over {base}", contrast(col("text"), wash), SELECTED_TEXT_MIN)
    scene_wash = blend(col("accent"), col("panel"), 0.12 if is_light else 0.14)
    accent_ink = LIGHT_INKS["accent"] if is_light else col("accent")
    ratio_check(checks, "selected", "accent ink on live-scene wash over panel", contrast(accent_ink, scene_wash), SCENE_WASH_MIN)

    # ---- callouts: text and semantic inks on accent_soft, text on accent tint ----
    ratio_check(checks, "callout", "text on accent_soft", contrast(col("text"), col("accent_soft")), CALLOUT_MIN)
    callout_ratios = [contrast(col("text"), col("accent_soft"))]
    for token in SEMANTIC:
        ink = LIGHT_INKS[token] if is_light else col(token)
        ratio = contrast(ink, col("accent_soft"))
        callout_ratios.append(ratio)
        ratio_check(checks, "callout", f"{token} ink on accent_soft", ratio, CALLOUT_MIN)
    # Real callouts use a 12% accent fill for info cards.
    info_fill = blend(col("accent"), col("panel"), 0.12)
    ratio_check(checks, "callout", "text on 12% accent info fill", contrast(col("text"), info_fill), CALLOUT_MIN)

    if is_light:
        # The app uses fixed dark semantic inks for text, and the raw tokens as
        # UI fills / icon dots (3:1 non-text contrast).
        ink_ratios: list[float] = []
        fill_ratios: list[float] = []
        for token in SEMANTIC:
            ink = LIGHT_INKS[token]
            for surface in ALL_SURFACES:
                ratio = contrast(ink, col(surface))
                ink_ratios.append(ratio)
                ratio_check(checks, "light_ink", f"fixed {token} ink on {surface}", ratio, LIGHT_INK_MIN)
            for surface in ALL_SURFACES:
                ratio = contrast(col(token), col(surface))
                fill_ratios.append(ratio)
                ratio_check(checks, "light_fill", f"{token} fill/icon on {surface}", ratio, LIGHT_FILL_MIN)
        res.stats["ink"] = min(ink_ratios)
        res.stats["fill_light"] = min(fill_ratios)
        # Selected mode segment uses the fixed accent ink as its fill with the
        # page background as its label.
        ratio_check(checks, "button", "bg vs fixed light accent ink (mode label)", contrast(col("bg"), LIGHT_INKS["accent"]), LIGHT_ACCENT_TEXT_MIN)
    else:
        # Dark themes use their own accent/purple/amber/red as text and icon
        # inks, so every semantic ink must clear AA on every surface.
        ink_ratios = []
        for token in SEMANTIC:
            for surface in ALL_SURFACES:
                ratio = contrast(col(token), col(surface))
                ink_ratios.append(ratio)
                ratio_check(checks, "dark_ink", f"{token} ink on {surface}", ratio, DARK_INK_MIN)
        res.stats["ink"] = min(ink_ratios)
        # Dark LIVE pill: white label on accent fill. The accent is tuned so
        # this clears the 3:1 emphasis/UI floor while staying AA on surfaces.
        live_ratio = contrast("#FFFFFF", col("accent"))
        res.stats["badge_live"] = live_ratio
        ratio_check(checks, "badge", "white LIVE label on accent fill", live_ratio, LIVE_MIN)

    res.stats["text"] = min(contrast(col("text"), col(s)) for s in ALL_SURFACES)
    res.stats["muted"] = min(contrast(col("muted"), col(s)) for s in ALL_SURFACES)
    res.stats["faint"] = min(contrast(col("faint"), col(s)) for s in ALL_SURFACES)
    res.stats["button"] = contrast(col("bg"), col("accent"))
    res.stats["callout"] = min(callout_ratios)
    return res


def check_pack(results: list[ThemeResult]) -> list[Check]:
    """Whole-pack invariants: file count, balance, uniqueness, app-source sync."""
    checks: list[Check] = []
    valid = [r for r in results if r.palette is not None]
    bool_check(checks, "pack", f"exactly {EXPECTED_FILES} theme JSON files", len(results) == EXPECTED_FILES, f"found {len(results)}")
    dark = sum(1 for r in valid if r.light is False)
    light = sum(1 for r in valid if r.light is True)
    bool_check(checks, "pack", f"dark/light balance ({EXPECTED_DARK} dark + {EXPECTED_FILES - EXPECTED_DARK} light)", dark == EXPECTED_DARK and light == EXPECTED_FILES - EXPECTED_DARK, f"{dark} dark, {light} light")

    ids = [r.theme_id for r in results]
    dup_ids = sorted({i for i in ids if ids.count(i) > 1})
    bool_check(checks, "pack", "unique theme ids", not dup_ids, f"duplicates={dup_ids}")
    names = [r.name.lower() for r in valid]
    dup_names = sorted({n for n in names if names.count(n) > 1})
    bool_check(checks, "pack", "unique theme names", not dup_names, f"duplicates={dup_names}")
    signatures = [tuple(sorted(r.palette.items())) for r in valid]  # type: ignore[union-attr]
    bool_check(checks, "pack", "unique palettes", len(set(signatures)) == len(signatures))

    # If the app source sits beside themes/, make sure the pinned light inks
    # still match the constants in src/ui/theme.rs.
    source = THEMES_DIR.parent / "src" / "ui" / "theme.rs"
    if source.is_file():
        source_text = source.read_text(encoding="utf-8")
        mismatches = []
        for token, const_name in LIGHT_SOURCE_NAMES.items():
            match = re.search(rf'const\s+{const_name}\s*:\s*&str\s*=\s*"(#[0-9A-Fa-f]{{6}})"\s*;', source_text)
            if not match or match.group(1).upper() != LIGHT_INKS[token]:
                mismatches.append(f"{const_name}={match.group(1) if match else 'missing'} (validator={LIGHT_INKS[token]})")
        bool_check(checks, "pack", "fixed light inks still match src/ui/theme.rs", not mismatches, "; ".join(mismatches))
    return checks


def find_json_files() -> list[Path]:
    return sorted(
        (p for p in THEMES_DIR.iterdir() if p.is_file() and p.suffix.lower() == ".json"),
        key=lambda p: p.name.lower(),
    )


def print_report(results: list[ThemeResult], pack_checks: list[Check]) -> bool:
    all_checks = list(pack_checks) + [c for r in results for c in r.checks]
    failures = [c for c in all_checks if not c.ok]

    print("Obs Music Manager - custom theme validation")
    print(f"Folder: {THEMES_DIR}")
    print()

    # ---- per-theme table ----
    header = f"{'ID':16} {'MODE':5} {'NAME':13} {'TEXT':>5} {'MUTED':>5} {'FAINT':>5} {'INK':>5} {'BTN':>5} {'CHIP':>5}  RESULT"
    print(header)
    print("-" * len(header))
    for r in results:
        status = "PASS" if not r.failures else f"FAIL ({len(r.failures)})"
        if r.palette is None:
            print(f"{r.theme_id:16} {'-':5} {r.name[:13]:13} {'-':>5} {'-':>5} {'-':>5} {'-':>5} {'-':>5} {'-':>5}  {status}")
            continue
        s = r.stats
        mode = "light" if r.light else "dark"
        chip = s.get("chip_light", s.get("chip_dark", 0.0))
        print(
            f"{r.theme_id:16} {mode:5} {r.name[:13]:13} "
            f"{s['text']:5.2f} {s['muted']:5.2f} {s['faint']:5.2f} {s['ink']:5.2f} {s['button']:5.2f} {chip:5.2f}  {status}"
        )

    print()
    print("FOOTNOTES")
    print("  TEXT/MUTED/FAINT = lowest contrast on the 5 text surfaces + field; need >= 7.0 / 4.5 / 4.5.")
    print("  INK = lowest semantic ink on surfaces: dark = accent/purple/amber/red tokens (need >= 4.5);")
    print("        light = fixed LIGHT_*_TEXT inks on 5 surfaces + field + accent_soft (need >= 4.5).")
    print("  BTN = bg vs accent fill label (need >= 4.5).")
    print("  CHIP = lowest alpha-16% semantic chip tint: light needs >= 4.5, dark needs >= 3.0 (badge/UI floor).")

    print()
    print("PACK CHECKS")
    for c in pack_checks:
        mark = "ok " if c.ok else "FAIL"
        tail = f" [{c.detail}]" if c.detail and (not c.ok or c.category == "pack" and "match" in c.label) else ""
        if c.ratio is not None and c.need is not None:
            print(f"  {mark} {c.label}: {c.ratio:.2f} (need >= {c.need:g}){tail}")
        else:
            print(f"  {mark} {c.label}{tail}")

    # ---- lowest ratios found across all themes ----
    def lowest(key: str) -> tuple[float, ThemeResult] | None:
        entries = [(r.stats[key], r) for r in results if key in r.stats]
        return min(entries, key=lambda pair: pair[0]) if entries else None

    print()
    print("LOWEST RATIOS FOUND ACROSS ALL THEMES")
    lowest_rows = [
        ("text on surfaces", "text", ">= 7.0"),
        ("muted on surfaces", "muted", ">= 4.5"),
        ("faint on surfaces", "faint", ">= 4.5"),
        ("semantic / fixed light inks", "ink", ">= 4.5"),
        ("bg vs accent button label", "button", ">= 4.5"),
        ("accent_soft callout inks & text", "callout", ">= 4.5"),
        ("white LIVE label on accent (dark)", "badge_live", ">= 3.0"),
        ("tinted chips (light)", "chip_light", ">= 4.5"),
        ("tinted chips (dark)", "chip_dark", ">= 3.0"),
        ("light semantic fills/icons (UI)", "fill_light", ">= 3.0"),
    ]
    for label, key, need in lowest_rows:
        found = lowest(key)
        if found is None:
            continue
        value, r = found
        print(f"  {label:40} {value:5.2f}:1  {need:7}  ({r.theme_id})")

    # ---- failures ----
    if failures:
        print()
        print(f"FAILURES ({len(failures)})")
        for r in results:
            for c in r.failures:
                if c.ratio is not None and c.need is not None:
                    print(f"  [{r.theme_id}] {c.category}: {c.label} = {c.ratio:.3f}, need >= {c.need:g}")
                else:
                    print(f"  [{r.theme_id}] {c.category}: {c.label}" + (f" ({c.detail})" if c.detail else ""))
        for c in pack_checks:
            if not c.ok:
                print(f"  [pack] {c.label}" + (f" ({c.detail})" if c.detail else ""))

    passed_themes = sum(1 for r in results if not r.failures)
    print()
    print(
        f"SUMMARY: {len(results)} theme files checked ({dark_count(results)} dark, {light_count(results)} light); "
        f"{passed_themes} passed, {len(results) - passed_themes} failed; "
        f"{len(all_checks) - len(failures)}/{len(all_checks)} individual checks passed."
    )
    if failures:
        print("RESULT: FAIL")
        return False
    print("RESULT: ALL PASS")
    return True


def dark_count(results: list[ThemeResult]) -> int:
    return sum(1 for r in results if r.light is False)


def light_count(results: list[ThemeResult]) -> int:
    return sum(1 for r in results if r.light is True)


def main() -> int:
    paths = find_json_files()
    if not paths:
        print(f"No theme JSON files found in {THEMES_DIR}")
        return 1
    results = [validate_theme(p) for p in paths]
    pack_checks = check_pack(results)
    ok = print_report(results, pack_checks)
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
