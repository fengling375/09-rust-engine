---
name: Rust Engine Editor
colors:
  surface: '#121316'
  surface-dim: '#121316'
  surface-bright: '#38393c'
  surface-container-lowest: '#0d0e11'
  surface-container-low: '#1b1b1f'
  surface-container: '#1f1f23'
  surface-container-high: '#292a2d'
  surface-container-highest: '#343538'
  on-surface: '#e3e2e6'
  on-surface-variant: '#c1c7d1'
  inverse-surface: '#e3e2e6'
  inverse-on-surface: '#2f3033'
  outline: '#8b919b'
  outline-variant: '#414750'
  surface-tint: '#9ecaff'
  primary: '#9ecaff'
  on-primary: '#003258'
  primary-container: '#5894d4'
  on-primary-container: '#002b4d'
  inverse-primary: '#17619e'
  secondary: '#b3c8e5'
  on-secondary: '#1c3249'
  secondary-container: '#364b63'
  on-secondary-container: '#a5bad7'
  tertiary: '#f6bd52'
  on-tertiary: '#422d00'
  tertiary-container: '#ba881f'
  on-tertiary-container: '#392600'
  error: '#ffb4ab'
  on-error: '#690005'
  error-container: '#93000a'
  on-error-container: '#ffdad6'
  primary-fixed: '#d1e4ff'
  primary-fixed-dim: '#9ecaff'
  on-primary-fixed: '#001d36'
  on-primary-fixed-variant: '#00497c'
  secondary-fixed: '#d1e4ff'
  secondary-fixed-dim: '#b3c8e5'
  on-secondary-fixed: '#041d33'
  on-secondary-fixed-variant: '#344860'
  tertiary-fixed: '#ffdea8'
  tertiary-fixed-dim: '#f6bd52'
  on-tertiary-fixed: '#271900'
  on-tertiary-fixed-variant: '#5e4200'
  background: '#121316'
  on-background: '#e3e2e6'
  surface-variant: '#343538'
typography:
  headline-lg:
    fontFamily: Inter
    fontSize: 20px
    fontWeight: '600'
    lineHeight: 28px
    letterSpacing: -0.01em
  headline-md:
    fontFamily: Inter
    fontSize: 16px
    fontWeight: '600'
    lineHeight: 22px
    letterSpacing: -0.01em
  headline-sm:
    fontFamily: Inter
    fontSize: 13px
    fontWeight: '600'
    lineHeight: 18px
    letterSpacing: 0em
  body-md:
    fontFamily: Inter
    fontSize: 12px
    fontWeight: '400'
    lineHeight: 16px
    letterSpacing: 0em
  body-sm:
    fontFamily: Inter
    fontSize: 11px
    fontWeight: '400'
    lineHeight: 14px
    letterSpacing: 0em
  label-md:
    fontFamily: Inter
    fontSize: 12px
    fontWeight: '500'
    lineHeight: 16px
    letterSpacing: 0.01em
  label-sm:
    fontFamily: Inter
    fontSize: 11px
    fontWeight: '500'
    lineHeight: 14px
    letterSpacing: 0.01em
  label-xs:
    fontFamily: Inter
    fontSize: 10px
    fontWeight: '600'
    lineHeight: 12px
    letterSpacing: 0.04em
  mono-md:
    fontFamily: JetBrains Mono
    fontSize: 12px
    fontWeight: '400'
    lineHeight: 16px
    letterSpacing: 0em
  mono-sm:
    fontFamily: JetBrains Mono
    fontSize: 11px
    fontWeight: '400'
    lineHeight: 14px
    letterSpacing: 0em
rounded:
  sm: 0.125rem
  DEFAULT: 0.25rem
  md: 0.375rem
  lg: 0.5rem
  xl: 0.75rem
  full: 9999px
spacing:
  gutter: 0.25rem
  margin: 0.5rem
  space-xs: 0.125rem
  space-sm: 0.25rem
  space-md: 0.5rem
  space-lg: 0.75rem
  space-xl: 1rem
---

## Brand & Style

This design system is built for a high-density, dark matte Digital Content Creation (DCC) environment. Its personality is surgical, restrained, and distraction-free, engineered for game developers, technical artists, and engine programmers who spend hours inside complex viewports, scene hierarchies, and property inspectors.

The visual language combines **Minimalism** with **Modern** tooling ergonomics:
- **Matte Charcoal Surfaces:** Low-luminance, neutral dark surfaces eliminate eye strain and ensure 3D viewports, shaders, and color-critical assets remain the sole visual focal point.
- **Hairline Precision:** Razor-sharp 1px dividers define structural boundaries without heavy chrome or wasted pixels.
- **Zero Ornamentation:** There are no neon glows, no marketing gradients, and no bloated cards. Every pixel serves data density, legibility, and immediate manipulation.

## Colors

The palette is intentionally austere, relying on a tight tonal ladder of neutral charcoals and a single muted steel-blue accent.

- **Primary (`#4A88C7`):** Muted steel-blue reserved strictly for active selection states, focused input rings, active tab indicators, and the engine play/simulation state. It must never be used for decorative backgrounds or marketing-style banners.
- **Neutral Surface Ladder:**
  - **Base Canvas (`#141518`):** The deepest background layer behind docked panels and viewport framing.
  - **Panel Surface (`#1B1C20`):** The primary working surface for outliners, asset browsers, and property inspectors.
  - **Elevated Input (`#23252B`):** Interactive controls, text fields, numeric scrubbers, and hovered list rows.
  - **Hairline Divider (`#2A2D35`):** 1px structural borders separating panels, toolbars, and inspector sections.
- **Text & Iconography:** High-contrast off-white (`#E6E8EC`) for primary labels and values, muted slate (`#8E94A0`) for secondary labels and inactive icons, and dimmed slate (`#5B616E`) for disabled states.

## Typography

Typography is tuned for maximum information density and rapid scanning in a desktop DCC workspace.

- **UI Labels & Hierarchy (`Inter`):** Clean, neutral sans-serif for panel headers, menu items, tree-view nodes, and property labels. Sizes are compact (`11px`–`13px` for standard UI, `16px`–`20px` reserved for modal titles or empty-state headers).
- **Tabular Numerals & Telemetry (`JetBrains Mono`):** All numeric readouts—transforms, coordinates, frame times, memory counters, and shader parameters—must use `JetBrains Mono` with `font-variant-numeric: tabular-nums` so values never jitter during real-time scrubbing or simulation playback.

## Layout & Spacing

The layout uses a **fluid dockable grid** engineered to maximize viewport real estate while keeping inspector and outliner panels tightly packed.

- **Workspace Grid:** Panels dock edge-to-edge on a fluid canvas separated by `4px` (`gutter`) splitters. Outer window framing uses `8px` (`margin`) or `0px` when maximized.
- **High-Density Rhythm:** Component padding and element gaps rely on a compressed scale (`2px` to `16px`). Inspector rows use `2px` (`space-xs`) vertical gaps and `4px` (`space-sm`) internal padding, while distinct component groups separate by `8px` (`space-md`) to `12px` (`space-lg`).
- **Responsive Adaptation:** On narrower desktop windows or split-screen layouts, side panels collapse into icon-only rails or tabbed drawers, preserving the central 3D viewport at all times.

## Elevation & Depth

Hierarchy is communicated through **tonal layers** and **low-contrast 1px hairline dividers**, avoiding heavy drop shadows or glowing effects.

- **Docked Surfaces:** Docked panels (`#1B1C20`) sit flush against the base canvas (`#141518`) separated by crisp `1px` borders (`#2A2D35`).
- **Interactive Controls:** Inputs, dropdowns, and buttons step up to `#23252B` to signal interactivity without visual noise.
- **Floating Overlays:** Only transient overlays—context menus, command palettes, and tooltips—use a subtle, tight ambient shadow (`0 4px 12px rgba(0, 0, 0, 0.45)`) paired with a `1px` `#2A2D35` border to separate them from the underlying workspace.

## Shapes

The shape language is **crisp and technical** (`roundedness: 1`).

- **Standard Controls (`0.25rem` / `4px`):** Buttons, input fields, numeric scrubbers, and list selection highlights use a tight `4px` radius to feel precise rather than soft or playful.
- **Containers & Modals (`0.5rem` / `8px`):** Floating popovers, context menus, and dialog windows use `rounded-lg` (`8px`).
- **Docked Panels (`0px`):** Edge-to-edge docked panels and splitters remain square (`0px`) to prevent awkward gaps at intersections.

## Components

All components prioritize compact hit targets, immediate state feedback, and zero visual bloat.

- **Buttons:** Compact `24px`–`28px` height with `4px` radius. Secondary/default buttons use `#23252B` with a `1px` `#2A2D35` border. Primary action buttons (e.g., Play, Build, Apply) use `#4A88C7` with crisp `#FFFFFF` text.
- **Input Fields & Numeric Scrubbers:** `#23252B` background, `1px` `#2A2D35` border, transitioning to `#4A88C7` border on focus. Numeric fields render in `JetBrains Mono` (`tabular-nums`) and support horizontal drag-scrubbing.
- **Lists (Scene Hierarchy / Outliner):** Ultra-dense `22px` row height with `1px` indentation guides. Selected rows use a muted `#4A88C7` tint (`rgba(74, 136, 199, 0.18)`) with a `2px` solid `#4A88C7` left indicator.
- **Checkboxes & Radio Buttons:** `14px` compact controls with `#23252B` fill and `#2A2D35` border; checked states fill with `#4A88C7`.
- **Chips / Tags:** Compact `18px`–`20px` height pills (`4px` radius) for asset types or component filters, styled in `#23252B` with `#8E94A0` text.
- **Cards (Inspector Sections):** Never bloated; implemented as collapsible accordion sections on `#1B1C20` separated by `1px` `#2A2D35` top/bottom hairlines.
- **Transport & Viewport Toolbars:** Floating or docked `32px` strips housing icon-only transform gizmo toggles (Translate, Rotate, Scale) and Play/Pause/Step controls, highlighting active tools in `#4A88C7`.
