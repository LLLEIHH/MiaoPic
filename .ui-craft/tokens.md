# MiaoPic Token Spine — Atelier 极境画室

Canonical 3-layer token contract governing both:
- **Qt Quick / QML Desktop App:** `v3/apps/desktop-qt/qml/theme/Theme.qml`
- **Browser Capture Extension:** `v3/extensions/browser-capture/shared/theme.js` (`--mp-*` CSS variables)

No component or panel may introduce ad-hoc `#hex`, `Qt.rgba()`, arbitrary `radius`, arbitrary `fontSize`, or bespoke animation `duration` outside this spine. Legitimate domain data (user folder swatch presets, HSV color wheel gradients, photographic dual-stroke crop guides) are explicitly categorized and isolated from UI chrome tokens.

---

## Layer 1 — Primitives

### 1.1 Zero-Cast Neutral Ramp (Achromatic for Color-Accurate Viewing)

| Step | Hex | Role in Palette |
|---|---|---|
| `neutral-0` | `#FFFFFF` | Pure highlight / Daylight elevated card |
| `neutral-50` | `#FAFAFC` | Daylight HUD solid |
| `neutral-100` | `#F5F5F7` | Daylight main canvas (`bgCanvas`) |
| `neutral-150` | `#ECECEF` | Daylight sidebar (`bgSidebar`) |
| `neutral-200` | `#E4E4E8` | Daylight stage / deep recessed backdrop |
| `neutral-300` | `#D4D4DC` | Darkroom body ink (opaque) |
| `neutral-400` | `#9494A0` | Darkroom secondary ink (opaque) |
| `neutral-500` | `#666672` | Daylight muted ink (WCAG AA ≥ 4.5:1 on `#F5F5F7` / `#ECECEF`) |
| `neutral-600` | `#52525E` | Daylight glass muted ink / strong secondary |
| `neutral-700` | `#2E2E36` | Daylight body ink |
| `neutral-800` | `#1F1F23` | Darkroom card hover |
| `neutral-850` | `#18181B` | Darkroom card (`bgCard`) |
| `neutral-900` | `#111113` | Darkroom canvas (`bgCanvas`) |
| `neutral-950` | `#0C0C0E` | Darkroom sidebar (`bgSidebar`) |
| `neutral-980` | `#08080A` | Darkroom stage (`bgStage`) |

### 1.2 Accent Presets (4 Curated Presets, Light & Dark Optically Balanced)

| Preset | Light Base / Hover / Pressed / Text | Dark Base / Hover / Pressed / Text | `textOnAccent` (Light / Dark) |
|---|---|---|---|
| **orange** (default, Vermilion) | `#E04A14` / `#C93D0B` / `#B23307` / `#C93E0C` | `#FF642B` / `#FF7B4A` / `#E6521C` / `#FF8254` | `#FFFFFF` / `#FFFFFF` |
| **cobalt** | `#2563EB` / `#1D4ED8` / `#1E40AF` / `#1D4ED8` | `#4C8DFF` / `#69A1FF` / `#3575E6` / `#6BA3FF` | `#FFFFFF` / `#FFFFFF` |
| **emerald** | `#059669` / `#047857` / `#065F46` / `#047857` | `#22C993` / `#3AD6A5` / `#13B07E` / `#38D9A9` | `#FFFFFF` / `#FFFFFF` |
| **mono** | `#18181D` / `#0B0B0E` / `#000000` / `#121216` | `#EAEAEF` / `#FFFFFF` / `#D2D2DC` / `#F5F5F7` | `#FFFFFF` / `#111114` |

### 1.3 Status Bases

| Status | Light Base / Soft / Ring / TextOn | Dark Base / Soft / Ring / TextOn |
|---|---|---|
| **ok** | `#10B981` / `#1610B981` / `#4210B981` / `#FFFFFF` | `#34D399` / `#2234D399` / `#5234D399` / `#0B1410` |
| **busy / warn** | `#D97706` / `#16D97706` / `#45D97706` / `#FFFFFF` | `#F59E0B` / `#22F59E0B` / `#54F59E0B` / `#171104` |
| **error / danger** | `#DC2626` / `#14DC2626` / `#48DC2626` / `#FFFFFF` | `#F87171` / `#22F87171` / `#5CF87171` / `#FFFFFF` |
| **syntax / info** | `#0369A1` | `#38BDF8` |

> **Contrast Rule:** Never place `#FFFFFF` over dynamic `Theme.accent` (breaks on Dark + `mono`, 1.1:1) or `Theme.statusOk` in dark mode (`#34D399`, 1.9:1). Always bind `Theme.textOnAccent`, `Theme.textOnDanger`, `Theme.textOnStatusOk`.

### 1.4 Type Scale (6 Distinct Steps — Desktop Dense Workstation)

- **Families:** `fontSans` (Sarasa UI SC / system UI fallback), `fontMono` (JetBrains Mono / Cascadia Mono / Consolas).
- **Sizes:**
  - `fontSize2xs`: `11px` — micro badges, shortcut keycaps, unit suffixes (`px`, `EV`)
  - `fontSizeXs`: `12px` — captions, metadata labels, compact buttons, tooltips
  - `fontSizeSm`: `13px` — dense sidebar nav, context menu items, inspector values, secondary body
  - `fontSizeMd`: `14px` — primary controls, inputs, modal body, card titles
  - `fontSizeLg`: `16px` — top HUD titles, modal headers, section heroes
  - `fontSizeXl`: `19px` — empty-state headlines, hero numeric KPIs
- **Weights:** `weightRegular` (`Font.Normal` / `400`), `weightMedium` (`Font.Medium` / `500`), `weightEmphasis` (`Font.DemiBold` / `600`).
- **Tabular Numerals:** `MText { tabularNums: true }` enables OpenType `{ "tnum": 1 }` (CSS `font-variant-numeric: tabular-nums`) on all dynamic counters, percentages, EXIF readouts, zoom HUDs, VRAM meters, and timestamps.

### 1.5 Spacing Scale (4pt / 8pt Rhythm)

| Token | Value | Usage |
|---|---|---|
| `spacingXs` | `4px` | Icon-to-label gap, micro badge padding |
| `spacingSm` | `8px` | Sibling controls, compact row gaps |
| `spacingMd` | `12px` | Standard panel padding, section internal rhythm |
| `spacingLg` | `16px` | Modal inner margin, inter-section gap |
| `spacingXl` | `24px` | Major layout separation, empty-state breathing room |

### 1.6 Radii Scale (Varied by Element Role)

| Token | Value | Element Role |
|---|---|---|
| `radiusXs` | `6px` | Small chips, keycaps, inline badges, compact inputs |
| `radiusSm` | `8px` | Buttons, text fields, menu items, sidebar rows |
| `radiusCard` (`radiusMd`) | `12px` | Gallery cards, popovers, settings cards, sub-panels |
| `radiusHud` / `radiusInspector` | `16px` | Modals, floating inspector, HUD panels |
| `radiusSearch` | `17px` | 34px-tall omnibar capsule (`height / 2`) |
| `radiusDock` | `21px` | 42px-tall floating bottom/board docks (`height / 2`) |
| Pill / circular | `Math.round(height * 0.5)` (`9999px` CSS) | Pills, avatars, circular icon buttons |

### 1.7 Motion Scale & Reduced-Motion Contract

- **Easing philosophy:** Tween-based crisp deceleration (`Easing.OutCubic` / `Easing.OutQuart`, CSS `cubic-bezier(0.22, 1, 0.36, 1)`). **Zero** `Easing.OutBack`, `OutBounce`, or `OutElastic` on functional UI.
- **Durations (gated through `Theme.motion(ms)` which returns `0` when `reducedMotion` is active):**
  - `animInstant`: `90ms` — press micro-push (`scale: 0.97`), active highlight, fast tooltip
  - `animExit`: `115ms` — modal/popover/bar dismissal (~65–70% of enter duration)
  - `animMicro`: `130ms` — color/border hover transitions, focus rings
  - `animFast`: `185ms` — popovers, toggles, sliding nav pills, tab swaps
  - `animModal`: `210ms` — modal & split-modal entrances
  - `animNormal`: `240ms` — sidebar/inspector slide, view transitions
  - `animPulse`: `520ms` — active streaming / thinking indicator pulse (preserved softly as essential status signal)

### 1.8 Z-Index / Layering Tiers (AppModalsHost)

- `0` Base workspace (Sidebar + Gallery/Board)
- `10` Floating HUD chrome (TopSearchHud, BottomDock, FloatingInspector, AiChatSidebar)
- `15` Popovers, Menus, Filter/Hue bars
- `20` Fullscreen media overlays (LightboxOverlay, CompareOverlay)
- `30` Standard modals & studios (`MModal`, `MGlassSplitModal`, Preferences, Plugins, Import, Sync, Insights)
- `40` System/context priority modals (`LibraryLockModal`, Trash/Delete confirms, Rename, Format Convert)
- `50` Command Palette (`CommandPaletteModal`)
- `60` AI confirmation & action dialogs (`PluginActionDialog`, `AiConfirmModal`)
- `80` Toasts & Dock notices (`MToast`, `DockNoticeBanner`)
- `90` Tooltips (`MTooltip`)

---

## Layer 2 — Semantic Tokens

Key semantic additions extending existing `Theme.qml` properties:

- **Typography & Contrast:** Tightened opaque `textMuted` (`#666672` light / `#888896` dark) for WCAG AA legibility; `textOnDanger: "#FFFFFF"`, `textOnStatusOk` (`#0B1410` dark / `#FFFFFF` light), `disabledOpacity: 0.40`.
- **Status Soft/Ring Completeness:** `statusOkSoft`, `statusOkRing`, `statusOkText` alongside existing `statusBusy*` and `danger*`.
- **Interactive Control Surfaces:** `bgTrack`, `sliderTrack`, `sliderThumb`, `switchTrackOff`, `switchTrackOffHover`, `switchKnob`, `bgSegmentPill`, `highlightPrimaryTop`.
- **Modal & Overlay Surfaces:** `bgModalFallback`, `bgModalSidebar`, `bgDropOverlay`, `cropMaskScrim` (`#9E000000`).
- **Focus Ring:** `focusRingColor` (`accentRing`), `focusRingWidth: 2`.
- **Folder Color Presets:** Canonical `Theme.folderColorPresets` single source of truth shared by `GlassFolderCard`, `FolderCardAtlas`, `FolderColorMenuRow`, and `FolderColorPickerModal`.

---

## Layer 3 — Component & Layout Dimensions

- **Control Heights:** `controlHeightSm: 26`, `controlHeight: 32`, `dockHeight: 42`, `topHudHeight: 52`, `modalFooterHeight: 44`.
- **Panel Widths:** `drawerWidth: 228`, `inspectorWidth: 316`, `inspectorKeyWidth: 64`, `formLabelWidth: 72`.
- **Modal Width Tiers:** `modalWidthSm: 420`, `modalWidthMd: 540`, `modalWidthLg: 720`, `modalWidthXl: 820`.
- **Browser Extension Alignment:** `v3/extensions/browser-capture/shared/theme.js` mirrors `Theme.qml` exact hexes (`#111113` / `#18181B` / `#F5F5F7` / `#FF642B` / `#E04A14` / `#4C8DFF` / `#22C993` / `#EAEAEF` / `#18181D`), spacing tokens (`--mp-space-*`), radius tokens (`--mp-radius-*`), focus rings, and `@media (prefers-reduced-motion: reduce)`.
