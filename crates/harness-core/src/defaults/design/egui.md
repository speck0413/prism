# UI guide for egui

`design:ui` translated for an egui app (names as in egui 0.31; older versions call `CornerRadius` "Rounding"). Rule ids are the same as in `design:ui`. egui has no CSS, classes or ARIA: tokens become `Visuals`/`Style` values set once in one `theme.rs`, and shared widgets become helper functions.

Setup: `ctx.set_theme(egui::ThemePreference::System)` (UI-94), then per theme `ctx.set_visuals_of(Theme::Light, light())` and `ctx.set_style_of(...)`. Build `light()`/`dark()` from `Visuals::light()` / `Visuals::dark()` and override only what the tables name. `rgb(0xRRGGBB)` below means `Color32::from_rgb(r, g, b)`.

## Colour tokens

| Token | Light | Dark | egui target |
|---|---|---|---|
| surface-app | F3F4F7 | 14161A | `panel_fill` (central panel) |
| surface-paper | FFFFFF | 1C1F25 | `window_fill`; `Frame::fill` of bars, side panels, dialogs; `widgets.noninteractive.bg_fill`, `widgets.inactive.weak_bg_fill` |
| surface-raised | FFFFFF | 23272F | `Frame::fill` of cards and popovers |
| surface-sunken | ECEEF2 | 171A1F | `extreme_bg_color` (text fields), `faint_bg_color` (stripes), `code_bg_color`, board columns |
| action-hover | E9ECF2 | 2A2F39 | `widgets.hovered.bg_fill` and `weak_bg_fill`, `widgets.open.bg_fill` |
| action-selected | DCE6FB | 26365C | `selection.bg_fill`, `widgets.active.bg_fill` |
| text-primary | 1B1F27 | E6E9EF | `widgets.{noninteractive,inactive,hovered,active}.fg_stroke.color` |
| text-secondary | 586172 | A3ACBA | `weak_text_color`; `RichText::color` for help text |
| text-disabled | 8D95A3 | 6B7482 | only for custom-painted disabled text (`add_enabled(false, ..)` fades widgets itself) |
| border-hairline | E1E4EA | 2E333D | `window_stroke`, `widgets.noninteractive.bg_stroke` (1 px) |
| border-strong | C5CAD3 | 434A57 | `widgets.inactive.bg_stroke`, `widgets.hovered.bg_stroke`, `widgets.active.bg_stroke` (1 px) |
| primary | 2458D3 | 3564DB | primary button `Button::fill` (app helper) |
| primary-hover | 1D49B3 | 3F6DE3 | primary button fill while `response.hovered()` |
| primary-contrast | FFFFFF | FFFFFF | primary button text |
| accent-fg | 1D49B3 | 8FB0FF | `hyperlink_color`, `selection.stroke` (2 px, also the focus ring), active tab underline |
| accent-soft | E4ECFC | 1B2747 | soft fill of the active tab or chip (app helper) |
| scrim | 141821 @ 0.42 (alpha 107) | 000000 @ 0.6 (alpha 153) | `Color32::from_rgba_unmultiplied`, painted full-screen behind a dialog |

Status colours (UI-60 to UI-63) are not in `Visuals`: keep `struct StatusColors { fg, bg, border, solid, on_solid }` and one value per status and theme. Also set `warn_fg_color` = needs-you fg and `error_fg_color` = error fg.

| Status | Light fg / bg / border / solid / on-solid | Dark fg / bg / border / solid / on-solid |
|---|---|---|
| needs-you | 8A4B00 / FFF1D6 / E9B44C / B45309 / FFFFFF | FFC66B / 3A2A0C / 7A5718 / F2A93B / 1B1300 |
| waiting | 4A5362 / ECEEF2 / C5CAD3 / 586172 / FFFFFF | B4BCC9 / 262A32 / 434A57 / 8791A1 / 14161A |
| usage | 6B35C2 / F1E9FD / C9B1F2 / 6B35C2 / FFFFFF | C9AEFF / 2B2142 / 5B4691 / A583F5 / 160B33 |
| ok | 17693F / E1F4E9 / 9AD3B3 / 1A7F4B / FFFFFF | 6FD9A4 / 12301F / 256B45 / 3BB67A / 05210F |
| error | B3261E / FDE7E4 / F0A8A0 / B3261E / FFFFFF | FF9A8D / 3B1714 / 8A3129 / E5594B / 1F0503 |
| running | 1D49B3 / E4ECFC / A9C0F3 / 2458D3 / FFFFFF | 8FB0FF / 1B2747 / 34509A / 3564DB / FFFFFF |

## Shadows, radii, spacing, sizes

| Token | Value | egui target |
|---|---|---|
| elevation-1 | light `0 1 2` rgba(20,24,33,.08); dark `0 1 2` rgba(0,0,0,.4) | `Frame::shadow` of cards: `Shadow { offset: [0,1], blur: 2, spread: 0, color }`, alpha 20 / 102 |
| elevation-2 | light `0 4 14` alpha 36; dark `0 6 18` black alpha 128 | `popup_shadow` (menus, popovers) |
| elevation-3 | light `0 16 48` alpha 61; dark `0 18 56` black alpha 166 | `window_shadow` (dialogs) |
| radius-control 4 | | `widgets.*.corner_radius = 4` |
| radius-card 6 | | `Frame::corner_radius(6)` |
| radius-panel 10 | | `menu_corner_radius = 10`, panel frames |
| radius-dialog 12 | | `window_corner_radius = 12` |
| radius-pill 999 | | `CornerRadius::same(255)` (clamps to half the height) |
| space 4, 8, 12, 16, 24, 32 | steps 1, 2, 3, 4, 6, 8 | `spacing.item_spacing = (8, 8)`, card `Frame::inner_margin(16)`, dialog 24, form fields 16 apart; only these values |
| control heights | compact 28, default 32, primary 36, touch 44 | `spacing.interact_size.y`; with touch (`ctx.input(\|i\| i.has_touch_screen())` or a phone-width layout) 44 and `button_padding.y` to match |
| smallest target | 24 mouse, 44 touch | `spacing.interact_size.x` |
| shell | appbar 40 (48 phone), bottom bar 56, command row 44, status header 56, status bar 24, side panel 240, detail panel 340, reading width 720 | `TopBottomPanel::exact_height`, `SidePanel::exact_width`, `ui.set_max_width(720.0)` |
| motion 120 / 200 / 320 ms | fast / standard / slow | `style.animation_time = 0.12`; `ctx.animate_value_with_time(id, v, 0.2)` |
| tooltip delay | 400 ms | `style.interaction.tooltip_delay = 0.4` |

## Type

egui has no `font:` shorthand or font weight. Define `TextStyle::Name("h1".into())` etc. in `style.text_styles` (size in points; one point = one CSS px at 100% zoom). Use the bundled fonts or embed one with `include_bytes!` (UI-17: nothing fetched); register a bold `FontFamily::Name("bold")` for the 600 weight (`RichText::strong()` only recolours).

| Token | Size (weight) | Phone / touch | egui |
|---|---|---|---|
| h1 | 24 (600) | 22 | `Name("h1")` |
| h2 | 20 (600) | 20 | `Name("h2")` |
| h3 | 16 (600) | 17 | `Name("h3")` |
| title | 14 (600) | 16 | `Name("title")` |
| body | 14 | 16 | `TextStyle::Body` |
| dense | 13 | 14 | `Name("dense")` |
| label | 13 (600) | 14 | `Name("label")` |
| caption | 12 | 12 | `TextStyle::Small` |
| button | 13 (600) | 15 | `TextStyle::Button` |
| mono | 12 | 13 | `TextStyle::Monospace` |
| input | 14 | 16 | `Name("input")`, used by `TextEdit::font` |

Line heights (body 20, dense 18, caption 16, h1 32 ...) via `RichText::line_height`. Floor 12 for anything read (UI-11, UI-66).

## Rules that carry over unchanged

- Wording (all of it): UI-80 to UI-88, UI-65, UI-69, UI-85 (use a formatting crate or helper instead of `Intl`).
- Principles and content: UI-01 to UI-09, UI-12, UI-13, UI-60 to UI-63, UI-73 (the values above meet it).
- Layout and phone: UI-20 to UI-23, UI-27 to UI-34, UI-38, UI-39, UI-77. Pick the width class from `ctx.screen_rect().width()` (phone below 600, medium 600 to 1023, wide from 1024) and draw one UI that adapts (UI-08).
- Components, by behaviour: UI-40 (verbs, one primary), UI-42, UI-46 to UI-48, UI-53 to UI-57, UI-59.
- Keyboard and focus: UI-71 (Tab order is the order widgets are added; Esc closes the top layer; arrows in toolbars, menus, tabs), UI-72 (focus ring = `selection.stroke`, 2 px accent-fg; never set it to `Stroke::NONE`).
- Theme: UI-94 to UI-97 (ThemePreference System/Light/Dark; icons are painted with the text colour; check both themes).
- Motion: UI-90, UI-91, UI-93. Do not request repaints for decoration; a looping spinner or pulse is the only continuous repaint (`ctx.request_repaint()`).

## Rules that become egui-specific

- UI-10, UI-14 to UI-16: no `Color32` literal outside `theme.rs`; the app accent is six values per theme there; content colours get names in the same module.
- UI-11, UI-66, UI-67: text via the named text styles above. egui has no tabular figures: right-align numbers and use the mono style where columns must line up.
- UI-17: embed fonts and icons; no network fetch at paint time.
- UI-18: one module per feature, one `fn` per shared widget, instead of classes; a feature does not restyle `Visuals` or another feature's widgets.
- UI-25, UI-26: the command registry is a `Vec<Command>` (same fields as in `design:ui`, `run: fn(&mut App)`); the palette is an `egui::Window` opened by Ctrl+K from `ctx.input`.
- UI-24: the ribbon is a `TopBottomPanel` of grouped `ui.horizontal` buttons; overflow goes behind a "More commands" menu button. No `role="toolbar"`; keep arrow-key movement by handling `Key::ArrowLeft/Right` and `request_focus`.
- UI-35: bars add the safe-area inset where the integration reports it; otherwise a settings value.
- UI-37: only the 16 px field size carries over (input style above); the soft keyboard must not cover the focused field, so scroll it into view with `response.scroll_to_me`.
- UI-41: on press set a `busy` flag, `ui.add_enabled(false, ..)`, show `egui::Spinner` and the "-ing" label within 100 ms; keep the button width with `min_size`.
- UI-43: `Label` above `TextEdit`, link them with `response.labelled_by(label.id)`; error text below in error fg. A placeholder is `hint_text`, an example only.
- UI-44, UI-45: menus are `ui.menu_button`/`context_menu`; dialogs are `egui::Modal` (close when `should_close()` reports Esc or a click outside, unless the dialog must decide) over the scrim token, buttons right-aligned, cancel first; focus the first field with `request_focus`.
- UI-49 to UI-51: skeletons are `Frame`s of `surface-sunken` with a pulsing alpha; errors are an inline frame (error status colours) next to the control, never a toast; toasts are your own bottom-left overlay `Area`, 3 s (6 s with Undo).
- UI-52: tables use `egui_extras::TableBuilder`; below 600 px draw one card per row; sort by clicking the header.
- UI-55: `on_hover_text` with the delay above; a tooltip is never the only place a fact lives.
- UI-58: native file dialog (for example `rfd`) on desktop, browser file input and download on web.
- UI-68: `Label::truncate()` with the full text in the tooltip and the accessible name; wrapped free text.
- UI-70, UI-74, UI-75: accessibility is AccessKit. Give every widget a name (`widget_info`, `labelled_by`, `on_hover_text` for icon buttons). egui has no `aria-live`: keep a state in one label that changes in place. Real elements become real widgets (`Button`, `TextEdit`, `Checkbox`), never a `Sense::click` rectangle.
- UI-76: honour the OS scale and offer `ctx.set_zoom_factor`; sizes that hold text grow with the font.
- UI-92: egui does not read `prefers-reduced-motion`; add an app setting (and on web read the media query) that sets `animation_time = 0.0` and stops loops.
- UI-98 and `design:markdown`: MD-01, MD-10 to MD-17, MD-20 to MD-24 and MD-40 to MD-42 carry over in meaning; the engine rules do not (below).
- UI-99: no `data-testid`; tests find widgets by AccessKit label and role (`egui_kittest`), so UI-70 names double as test hooks. Never find by text that may be reworded: give the control a stable name.

## Rules that do not apply

- UI-36 (viewport meta tag): HTML only. A web build's host page still needs it.
- UI-21's CSS media queries and UI-22's class names: replaced by the width check and panels above.
- The "React + MUI" notes after UI-14, UI-29, UI-38, UI-59: MUI and React only.
- UI-37 `inputmode`, `autocomplete`, `enterkeyhint`, `dvh`: HTML attributes and units.
- UI-34's `@media (hover: hover)`: no CSS; keep hover styling optional and never the only cue.
- MD-02, MD-03, MD-04, MD-30 to MD-35, MD-41, MD-43, MD-44, MD-50 to MD-52: CodeMirror, markdown-it, Mermaid, DOMPurify, `innerHTML` and ARIA roles are web tools; pick an egui markdown/text-edit approach and keep the behaviour in `design:markdown`.
