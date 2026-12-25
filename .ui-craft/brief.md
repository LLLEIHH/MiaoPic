# MiaoPic Design Brief — Atelier 极境画室

> **Craft Read:** Desktop visual-asset workstation & companion browser extension for designers, illustrators, and photographers, product language, Atelier zero-cast neutral Daylight Gallery / Obsidian Darkroom + vermilion orange default accent (`#E04A14` / `#FF642B`), variance 4, signature bet: color-accurate neutral glass chrome with tabular-numeral precision HUDs and crisp keyboard-first focus craftsmanship.

**Calibrated Knobs:** `CRAFT_LEVEL=8` · `MOTION_INTENSITY=5` · `VISUAL_DENSITY=7` · `DESIGN_VARIANCE=4`

---

## 1. Product Purpose

Local-first visual asset library, reference moodboard, AI-assisted tagging/semantic-search workstation, and companion browser capture extension for organizing tens of thousands of high-resolution images without cloud lock-in.

## 2. Primary User

A visual designer, concept artist, or photographer working in multi-hour Windows desktop sessions (1080p–4K HiDPI / HDR displays, pointer + keyboard shortcuts) who rapidly collects, culls, color-matches, inspects metadata, and composes visual reference boards.

## 3. Operating Principles (Conflict-Resolution Order)

1. **The artwork owns the color; chrome stays zero-cast neutral.** Surfaces (`bgCanvas`, `bgSidebar`, `bgCard`, Acrylic glass) stay strictly achromatic so designers judge image color accurately; brand accent is rationed to one primary CTA per context, active navigation, and focus indicators.
2. **Speed beats decoration.** High-frequency desktop workflows (scrolling, quick rating, lightbox switching, search, shortcuts) must never be slowed by bounce/overshoot curves or sluggish exits; dismissals run faster than entrances (~65–75%) and all non-essential motion honors reduced-motion settings.
3. **Precision numbers never jitter.** Every dynamic or columnar readout (resolution, file size, EXIF exposure, zoom %, EV, VRAM, counts, shortcut keycaps) uses monospace or OpenType tabular numerals (`tnum`) on fixed alignment gutters.
4. **Destructive friction matches blast radius.** Recoverable edits stay fast with clear feedback; irreversible deletions, quarantine purges, cache wipes, model/token resets, and global default resets require explicit confirmation with consequence-named verb buttons.
5. **Keyboard and non-happy states are first-class.** Every interactive control exposes Tab focus rings (`visualFocus`), predictable Escape hierarchy (tool → popover → modal → panel), and `Accessible.*` metadata; empty, filtered-empty, loading, offline, and error states offer a direct recovery action.

## 4. Success Metric

A user locates, compares, tags, or pins a specific reference asset from a 10,000+ item library within 10 seconds using keyboard or pointer — with zero layout jitter, zero light/dark contrast failures, and zero accidental destructive triggers.

## 5. Out of Scope

- Cloud-hosted multi-user realtime collaboration cursors or SaaS billing dashboards.
- Full pixel/layer non-destructive photo editing (MiaoPic inspects, culls, crops references, and hands off to external editors).
- Marketing landing page patterns (decorative gradient blobs, hero carousels, uniform 3-column icon feature grids).
- Touch-first mobile layouts (desktop pointer + keyboard ergonomics govern sizing and visual density).

## 6. Learned Constraints

- **2026-12-25** — Preserve the **Atelier 极境画室** dual-theme identity (Daylight Gallery / Obsidian Darkroom, zero-cast neutral surfaces, 4 accent presets with vermilion orange default `#E04A14`/`#FF642B`, Acrylic glass) at `CRAFT=8, MOTION=5, DENSITY=7, VARIANCE=4`, extending consistency across both the Qt/QML desktop app and `v3/extensions/browser-capture`. *Why:* User confirmed Atelier as the canonical brand direction and requested holistic craft, consistency, accessibility, and token discipline across all surfaces.
