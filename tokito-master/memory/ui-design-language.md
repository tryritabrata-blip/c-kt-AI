# UI design language

## `tokito_ui` — the shared component library

The projects/landing experience is built on **`tokito_ui`**, a separate egui
component library — repo **github.com/TokitoAI/ui**, consumed by `native/`
as a pinned git dependency.

> **STRICT — UI components live in `tokito_ui`, never hand-rolled in this app.**
> If you need a new UI element (a button variant, an input, a dialog, a list
> row, a chip, …) or a behaviour/look change to an existing one:
> 1. **First** add or change it in the **`tokito_ui`** repo — add a new
>    `pub fn` in `components.rs`, **or add/extend a parameter** on an existing
>    component. Prefer extending an existing component's parameters over
>    creating a near-duplicate.
> 2. Push `tokito_ui`, update this repo's `native/Cargo.toml` `tokito_ui`
>    `rev` to the pushed commit, then run `cargo update -p tokito_ui` here
>    before using it.
>
> Do **not** build one-off widgets in `native/src/` with raw `egui` painter /
> `Frame` / `Button` calls. The app only *composes* domain widgets (a project
> card) out of `tokito_ui` primitives — it never defines new primitives. A
> raw-egui widget in app code is a review-blocking mistake; move it to
> `tokito_ui`. The schematic canvas itself (pin painting, wire routing,
> selection ring) stays in `native/` — it's domain logic, not a UI primitive
> — but everything that frames or sits next to it goes through `tokito_ui`.

- **What it owns:** the `Tokens` palette (dark/light, including the
  schematic-ink colours — `canvas_bg`, `wire`, `sym_ink`, `sym_body_fill`,
  `pin_hot`, `selection`, etc.) and the chat-surface fills
  (`chat_bubble_bg`, `chat_avatar_bg`, …); theme application; Phosphor
  icon helpers; the **Tokito brand mark** (`brand_mark`, `brand_tile` —
  the latter is the App-icon lockup used in chrome surfaces, dark navy
  `#07101E` tile + the mark inset); and composable primitives — `card`,
  `content_card`, `new_tile`, `chip`, `icon_button`, `text_button`,
  `cad_tool_button` (+ `paint_phosphor_glyph` helper), `link`, `list_row`,
  `list_section_label`, `inspector_row`, `empty_state`, `text_input`,
  `search_field`, `toggle`, `modal`, `page_header`, `section_header`,
  `data_table` (+ `SortState` / `SortDir` / `sortable_header`),
  `toast_overlay` (+ `ToastStack`, `ToastKind`), plus the chat-shell set
  (`app_header`, `tab_bar` + `TabItem`, `chat_avatar`, `chat_bubble`,
  `chat_composer` + `ChatComposerState` + `ComposerAction`,
  `floating_help_button`, `ai_helper_rail` + `AiHelperRailState`,
  `thread_row`, `conversation_sidebar` + `sidebar_divider`). Tokito keeps
  the AI Helper rail primitive available in the shared library, but the native
  app no longer composes it; Chat is the single AI entry point.
- **How to use it:** `use tokito_ui::components as c;` then `c::card(ui, &t, …)`
  etc., with a `tokito_ui::Tokens` value (`Tokens::from_name(&theme)`).
- **Local update workflow:** on this Windows workspace, the editable
  `tokito_ui` clone lives at `D:\ui`. Make component/token/brand changes
  there, commit and push `TokitoAI/ui`, then update Tokito's pinned git
  `rev` and `Cargo.lock`. Do not leave `native/Cargo.toml` pointing at a
  local `path = ...` dependency.
- **Where it's used:** **everywhere** — both the landing/projects flow
  (`native/src/app/projects.rs`) and the studio dock + editor chrome
  (`native/src/app/studio/*`, `native/src/editor/{mod,render}.rs`). The
  schematic canvas pulls colours from the same `tokito_ui::Tokens` value
  passed in by the studio shell. The only editor-local UI module left is
  `native/src/ui/icons.rs` (the Phosphor font-family binding).
- **Rules** (see the repo's `AGENTS.md`): primitives not finished widgets;
  every component is a free fn taking `&Tokens`; widgets with internal state
  take an explicit `id_source`; pin egui 0.29 + egui-phosphor 0.7.x together.
- **Single token type:** `tokito_ui::Tokens` is the only palette. The editor
  used to maintain a separate `crate::ui::tokens::UiTokens` for schematic
  colours; those fields were folded into `tokito_ui::Tokens` and the local
  struct was deleted (PR #52, 2026-06-12). Don't reintroduce a parallel
  palette — add new schematic colours to `tokito_ui::Tokens` instead.

**Stack — pure-Rust native UI, no web layer.** Critical to know before suggesting changes:

- **`eframe` 0.29** = app shell (window, event loop, GL context).
- **`egui` 0.29** = immediate-mode GUI — every frame is redrawn; there is **no retained widget tree, no virtual DOM, no CSS, no JSX**. Idioms from React/Vue/Tauri **do not apply**.
- **`egui_dock` 0.14** = the inner docking inside the **Schematic** top-tab (Canvas / Inspector / Console / Viewer3d / DesignManager …). The top-level studio chrome is a flat tab strip (see Studio layout), not a dock.
- **`egui_extras` 0.29** = tables (BOM, parts lists via `tokito_ui::components::data_table`).
- **`egui-phosphor` 0.7** = Phosphor icon font (Regular variant). Stay on **0.7.x** — versions ≥ 0.8 target egui ≥ 0.30. See the icon-rendering footgun below.
- **`glam` 0.29** = canvas/wire geometry math. **`rfd` 0.15** = native file dialogs (the reason `libgtk-3-dev` is a Linux build dep — **not** because the UI uses GTK widgets). **`open` 5** = "reveal in folder". **`dark-light` 2** = OS theme detection.
- Rendering backend: **glow** (OpenGL) via `egui_glow 0.29` + winit + glutin. **No wgpu in the workspace.**
- The schematic canvas (`native/src/canvas.rs`, `native/src/editor/render.rs`, `native/src/symbols_draw.rs`) draws using egui's `Painter` primitives — lines, rects, circles, text — not an external 2D lib.
- The 3D MCAD preview (`native/src/mcad_viewer/raster.rs`) is a **CPU rasterizer** that hands an image texture to egui. That's why it survives the WSLg software-GL setup.
- It is **not** Tauri, **not** a webview, **not** GTK/Qt/QML, **not** SwiftUI/WPF. Don't propose React/Tailwind/shadcn/Tauri solutions for the desktop UI.

**Shell:** `eframe` window titled "Tokito" (1400×900 default). On Windows the binary uses `windows_subsystem = "windows"` (no console). Entry: `native/src/main.rs` → `app::App` (`native/src/app/mod.rs`).

**Studio layout** (`native/src/app/studio/layout.rs`):

- The studio is a **chat-first shell**: the top of the window is an `app_header` (back chevron · brand tile · `|` · inline-editable project name · gear), then a flat **top-tab/action strip** — `Chat | Schematic · PCB · BOM · Export` (vertical divider after Chat via a `TabItem::Divider` sentinel). `Export` is an action that opens the export modal; it is not a `StudioTopTab` page. Top-tab state + the Chat conversation-sidebar open state live in `app/studio/nav.rs::NavState`.
- **Chat tab** — `app/studio/chat/`. In-memory `ChatState` with named threads per design + a pinned global Workshop thread; collapsible left sidebar with a slim reopen rail when hidden; centred empty-state with starter chips; composer with Enter-sends / Shift+Enter-newline and a send-glyph that swaps to Stop while streaming. Chat is the product's single visible AI entry point; do not add a parallel AI Helper rail or redirect panel.
- **Schematic tab** — keeps the existing layout unchanged: 52 px CAD tool rail (select / wire / label / hierarchical port / power / junction / no-connect / bus / text / pan — keys Q/W/K/N/H etc.), conditional left Place panel (≥ 220 px side budget) + right Properties/Inspector (≥ 460 px and `properties_panel_open`), bottom 26 px status bar with cursor X/Y, hovered net, zoom %, active tool; egui_dock center area still needs ≥ 360 px to avoid the zero-width-node panic.
- **BOM** renders its existing panel directly (no dock). **PCB** is an empty-state stub (`app/studio/stub.rs`) pending its design. There is no Plan page; planner reasoning is rendered inside Chat as an engineering-plan card. **Export** opens a settings-style modal (`app/studio/export_modal.rs`) with export choices and leaves the current workspace page in place. There are no user-facing Artifacts or Research pages; research artifacts stay internal to the AI grounding pipeline.
- Panels under `native/src/app/studio/`: `bom.rs`, `projects.rs`, `settings.rs`, `export_modal.rs`, `inspector.rs`, `place_panel.rs`, `command_palette.rs` (Ctrl+Shift+P), `console.rs`, `messages.rs`, `viewer3d.rs`, `agent.rs`, `design_manager.rs`, `shortcuts.rs`, plus the shell modules `chat/`, `header.rs`, `nav.rs`, `stub.rs`.

**Brand identity** (`tokito_ui::brand`): the Tokito mark — a colour-on-colour M with a centered dot — ships as `assets/tokito-mark.png` (pre-rendered from `assets/tokito-mark.svg`; runtime stays free of `resvg`/`tiny-skia`). Two primitives consume it: `brand_mark(ui, side)` paints the bare mark for marketing surfaces; `brand_tile(ui, side)` paints the **App-icon lockup** — a dark navy `#07101E` rounded square with the mark inset at ~70 %. Use `brand_tile` everywhere the mark sits in chrome (studio header, projects topbar) — gives the mark a container the eye can rest on, matching Discord / Slack rail-icon conventions. The mark already incorporates the wordmark, so `app_header` no longer takes a `brand_label: &str` — never paint a system-font "Tokito" next to it.

**Design tokens** (`tokito_ui::Tokens`, resolved per theme by `theme::tokens_for(&theme)` → `Tokens::from_name(&effective_theme(theme))`): **brand mint** accent (dark `#08C9AA`, light `#08A68C`) and **brand indigo** accent_2 (dark `#5456F0`, light `#4447E2`) — matching the Figma palette stops in the mark's two gradients; orange selection (`#E07820`); light-gray / soft-blue canvas; wire colours (default/highlight/selected); schematic-ink palette; chat-bubble fills. Dark/light presets live in `tokito_ui::tokens::Tokens::{light,dark}`; theme switching is wired via `native/src/theme.rs` + the `dark-light` crate. Spacing scale `space_1..space_5` (4 / 8 / 12 / 16 / 24), radii `radius_xs/sm/md/lg` (4 / 7 / 12 / 16) — read via the `rounding_xs/sm/md/lg()` helpers — and `border` + `border_strong` colours for stroke fill.

**Editor model** (`native/src/editor/`): orthogonal click-routed wiring from pins, junctions, wire interiors, or grid points; canonical ownership in `tokito-schematic-core` with validated transactions and immutable deterministic connectivity snapshots; multi-sheet w/ hierarchical labels and per-sheet paper metadata; ERC markers (live light + full on-demand); undo/redo; wire push/reroute on drag/rotate/mirror; hit-test; junctions; label placement; golden netlist export. Sheet deletion is one canonical undoable transaction: it refuses the final sheet and removes parent sheet-symbol instances plus wires anchored to their pins before publication. Native canvas vectors and `src/connectivity/` remain compatibility projections during the strangler migration, not persistence truth.

**Symbol painting** (`native/src/base_symbols.rs`): KiCad-style — body graphics (polylines/rects/circles/3-point arcs with `background` fill via `tokito_ui::Tokens::sym_body_fill`), pin stubs with invert-bubble/clock-wedge decorations, pin numbers + names (rotated for vertical pins via `TextShape`), honoring `pin_numbers hide` / `pin_names (offset …)`. All geometry flows through `CanvasSymbolPaint` (carries `mirror` + rotation); never rotate offsets at call sites — `world_to_screen` inside `base_symbols` applies the symbol transform exactly once.

## egui 0.29 idioms & footguns

Researched 2026-05-19 (sources: egui 0.29.1 docs.rs `Ui` / `Layout`, github.com/emilk/egui discussions #469 / #1409, issues #1996 / #1702, `egui_demo_lib` widget_gallery, rerun's `re_ui` crate).

**Footguns this codebase hits:**

1. **`ui.set_width(w)` / `ui.set_max_width(w)` do NOT constrain children.** They only set the parent's `max_rect`; a widget that reports a larger desired size still gets it and the parent silently expands. From the `Ui` docs: *"If a new widget doesn't fit within the `max_rect` then the Ui will make room for it by expanding both `min_rect` and `max_rect`."* Emil's own note in discussion #469: these helpers are "a bit under-developed." Real-world manifestation: `native/src/app/studio/projects.rs` allocates a 260 px right column with `set_width`/`set_max_width` but `secondary_button("Export project zip")` and friends overflow past the window edge.
2. **`horizontal_wrapped` is for inline chips/breadcrumbs, not stacks of full-width buttons.** Wrapping picks one-per-row when needed, but each child still claims its desired width — so a column-of-buttons inside `horizontal_wrapped` still bleeds. See issue #1996.
3. **Custom card helpers** (e.g. `tokito_ui::components::content_card`) should wrap `egui::Frame::group(ui.style())` rather than reinvent stroke/fill — `Frame::group` picks up the active visuals so light/dark themes Just Work.
4. **Hand-computed card rects drift.** `allocate_exact_size` + `painter_at` + `child_ui(manual_rect)` to lay out a card's contents reliably produces visible offsets. Use `egui::Frame` (fill + rounding + stroke + `inner_margin`) and lay contents out with normal top-down flow inside it; never arithmetic on `Rect::from_min_size` for sub-regions of a widget.
5. **Phosphor icons must render via a dedicated font family.** Inter Var has glyphs at some Private-Use-Area codepoints that collide with Phosphor's. If Phosphor is only a *fallback* in the Proportional family, Inter intercepts those codepoints and paints a stray glyph (folder→"m", caret→"▶", dots→"p"). Putting Phosphor *first* breaks all Latin text (its font covers Latin with blank glyphs). **Fix:** `theme.rs` registers a separate `FontFamily::Name("phosphor")` family containing only the icon font; `native/src/ui/icons.rs` renders icons through it (`icons::icon(...)`, `icons::icon_label(...)`, `icons::icon_font(...)`). Never put a Phosphor glyph in a string that also contains Latin rendered by the default family.

**Idioms to reach for instead:**

- **Force-fill the cross axis:** `ui.allocate_ui_with_layout(vec2(w, ui.available_height()), Layout::top_down(Align::Min).with_cross_justify(true), |ui| ...)`. `with_cross_justify(true)` is the blessed way to make children stretch to the column width. From the `Layout` docs: *"for vertical layouts justify means all widgets get maximum width."*
- **Per-widget exact size:** `ui.add_sized([w, 0.0], Button::new("..."))`. Allocates the rect *before* the widget asks for its size, so the widget cannot overflow. Canonical per discussion #469.
- **Top-level multi-column layout:** use `SidePanel::left` / `SidePanel::right` (with `.resizable(true).default_width(...)`) + a `CentralPanel` for the flex middle, rather than hand-rolling three nested `ui.vertical` columns inside one `CentralPanel`. That's how rerun and the egui demo are structured.
- **Equal columns:** `ui.columns(n, |cols| { cols[0]. ... })` auto-divides available width. Right tool for even thirds; wrong tool for fixed-left + flex-middle + fixed-right.
- **Responsive breakpoints:** egui has no built-in responsive system. Manual `if ui.available_width() < THRESHOLD` is fine for *hiding* a side panel; don't hand-roll widths for the panels themselves — let `SidePanel`/`columns` do the math.
- **Vertical nav lists** (e.g. project list, sheet list): vertical layout + `selectable_value` (or `SelectableLabel`) one per row, with `Layout::top_down(Align::Min).with_cross_justify(true)` so each row's clickable target spans the full panel width. `horizontal_wrapped` + `selectable_label` is wrong for vertical nav.
- **Spacing & headings live in `style`, not call sites.** Spacing (`item_spacing`, `button_padding`, `window_margin`) and named text styles (`style.text_styles["h2"]`) should be set once at app startup (`setup_custom_style`) and consumed everywhere; avoid sprinkling `ui.add_space(N)` with magic numbers. Rerun's `re_ui` crate is the reference for centralised styling.
- **Empty states:** `Frame::none().inner_margin(24.0)` + `Layout::top_down(Align::Center)` + `ui.add_space(ui.available_height() * 0.3)` above three lines (weak heading, small description, primary CTA). Reference: rerun's "no recording loaded" screen.

**How to apply:**

- ERC strict mode, the bus tool, and auto-add-to-BOM are **user settings**, surfaced as checkboxes in the Settings dialog's *Editor* section (Tokito UI migration — board #26). The backend (`general.erc_strict_mode` / `enable_bus_tool` / `auto_add_placed_parts_to_bom` in `settings.toml`) persists them per-user; older studio chrome rendered them as fixed, display-only chips.
- Respect the existing 52 px tool rail width and panel breakpoints when adding chrome; egui_dock panics on zero-width center nodes, so any new side panel needs to obey the `sides_budget` math.
- New panels should plug into the dock via `studio_dock.rs` rather than spawning their own top-level windows.
- When fixing layout bleed, reach for `add_sized` or `allocate_ui_with_layout(... with_cross_justify(true))`; do **not** add more `set_width`/`set_max_width` calls — they don't do what they look like they do.
