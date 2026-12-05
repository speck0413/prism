# UI guide for egui (PRISM density)

`design:ui` for an egui app, written against **egui 0.35** and measured from PRISM's own window.
Rule ids match `design:ui`. Where `design:ui` gives a roomier generic value, the PRISM value below
wins: PRISM is a dense desktop tool (13 px UI text, rows of 24-32 px, 4-6 px gaps).

Setup: `ctx.set_theme(ThemePreference::System)`; per theme `ctx.set_style_of(theme, style(theme))`.
All values live in one `theme.rs`; no `Color32` literal elsewhere (UI-10).

## Fonts (UI-11, UI-17)

egui's bundled Ubuntu-Light is the wrong face and has no bold; `RichText::strong()` only recolours.
Embed Noto Sans Regular and Bold (OFL) with `include_bytes!` (on Windows prefer Segoe UI /
Segoe UI Semibold from `C:\Windows\Fonts` when present). Families: `Proportional` = [Noto Sans
Regular, egui defaults]; `Name("semibold")` = [Noto Sans Bold, Noto Sans Regular]. Mono: bundled Hack.

| Style | Size/line | Family | Use |
|---|---|---|---|
| `Name("h2")` | 20/28 | semibold | dialog and settings-section titles |
| `Name("page")` | 18/24 | semibold | page titles ("Settings"); no 24 px page h1 |
| `Name("h3")` | 16/22 | semibold | status-header state word |
| `Name("title")` | 14/20 | semibold | titles inside cards |
| `Body` | 14/20 | regular | reading text, composer |
| `Name("dense")` | 13/18 | regular | **default UI text**: tabs, rows, menu items, chat messages |
| `Name("label")`, `Button` | 13/18 | semibold | labels, ids, card titles, buttons |
| `Small` | 12/16 | regular | captions, counts, group labels, chips, status bar |
| `Monospace` | 12/16 | Hack | ids, commands, logs |

Touch or phone: +2 on body, dense, label, button (16, 14, 14, 15). Nothing under 12.

## Style (the density lives here)

```rust
s.spacing.item_spacing = vec2(8.0, 4.0);      // not (8, 8)
s.spacing.button_padding = vec2(8.0, 4.0);
s.spacing.interact_size = vec2(24.0, 24.0);   // minimum target, NOT the button height
s.spacing.indent = 12.0;
s.spacing.icon_width = 14.0; s.spacing.icon_spacing = 6.0;
s.spacing.window_margin = Margin::ZERO;       // dialog sections pad themselves
s.spacing.menu_margin = Margin::same(6);
s.spacing.scroll = egui::style::ScrollStyle::thin();
s.interaction.tooltip_delay = 0.4;
s.animation_time = if reduced_motion { 0.0 } else { 0.12 };
```

Touch: `interact_size = (44, 44)`, `item_spacing.y = 8`, `button_padding = (12, 12)`.
Heights are set per control by helpers with `min_size`, never globally:

| Control | Height | Padding x | Notes |
|---|---|---|---|
| ribbon command | 30 | 8 | icon 16 + label 13, gap 6 |
| tab-row control (switcher, search, icon buttons) | 28 | 8-10 | icon buttons 30 x 28 |
| ribbon tab | 34 | 12 | bottom-aligned in the 40 row |
| compact button | 28 | 8 | |
| default button, text field | 32 | 12 / 8 | |
| primary button | 36 | 16 | one per screen |
| menu item | 32 | 8 | min width 220 |
| tree row / palette row / panel row | 28 / 26 / 24 | 8 | |
| chip | 22 | 6-8 | pill |
| table row | 34 | 10 | cells 8 10 |

## Colours (Visuals)

| Token | Light | Dark | egui |
|---|---|---|---|
| surface-app | F3F4F7 | 14161A | `panel_fill`; command row, selected ribbon tab |
| surface-paper | FFFFFF | 1C1F25 | `window_fill`; tab row, sidebar, file tabs, bottom panel, status bar |
| surface-raised | FFFFFF | 23272F | cards, menus |
| surface-sunken | ECEEF2 | 171A1F | `extreme_bg_color`, `text_edit_bg_color = Some(..)`, `code_bg_color`, board columns, search box |
| action-hover | E9ECF2 | 2A2F39 | `widgets.hovered.{bg_fill,weak_bg_fill}`, `widgets.open.*` |
| action-selected | DCE6FB | 26365C | `selection.bg_fill`, `widgets.active.*`, pressed toggles, selected rows |
| text primary / secondary / disabled | 1B1F27 / 586172 / 8D95A3 | E6E9EF / A3ACBA / 6B7482 | `fg_stroke.color`; `weak_text_color = Some(secondary)` |
| border hairline / strong | E1E4EA / C5CAD3 | 2E333D / 434A57 | `window_stroke`, `noninteractive.bg_stroke` / `inactive,hovered.bg_stroke` |
| primary / hover / contrast | 2458D3 / 1D49B3 / FFFFFF | 3564DB / 3F6DE3 / FFFFFF | primary helper |
| accent-fg / soft | 1D49B3 / E4ECFC | 8FB0FF / 1B2747 | `hyperlink_color`, `selection.stroke` (2 px focus ring), tab underline, quiet buttons |
| scrim | 141821 a=107 | 000000 a=153 | `Modal` backdrop |

Status (`fg / bg / border / solid / on_solid`), one `StatusColors` per status and theme:

| Status | Light | Dark |
|---|---|---|
| needs_you | B3261E FDE7E4 F0A8A0 B3261E FFFFFF | FF9A8D 3B1714 8A3129 E5594B 1F0503 |
| waiting | 4A5362 ECEEF2 C5CAD3 586172 FFFFFF | B4BCC9 262A32 434A57 8791A1 14161A |
| usage | 6B35C2 F1E9FD C9B1F2 6B35C2 FFFFFF | C9AEFF 2B2142 5B4691 A583F5 160B33 |
| ok | 17693F E1F4E9 9AD3B3 1A7F4B FFFFFF | 6FD9A4 12301F 256B45 3BB67A 05210F |
| error | B3261E FDE7E4 F0A8A0 B3261E FFFFFF | FF9A8D 3B1714 8A3129 E5594B 1F0503 |
| running | 8A4B00 FFF1D6 E9B44C B45309 FFFFFF | FFC66B 3A2A0C 7A5718 F2A93B 1B1300 |

`warn_fg_color` = running.fg (the yellow), `error_fg_color` = error.fg. Selected list rows: action-selected
fill with **primary text**, never accent-soft with accent text.

## Radius, shadow, focus (UI-13, UI-72)

Control 4 (`widgets.*.corner_radius`), card 6, menu and board column 10 (`menu_corner_radius`),
dialog 12 (`window_corner_radius`), pill 255. Shadows: cards `Shadow{offset:[0,1],blur:2}` light
alpha 20 / dark 102 (hover: popup shadow); `popup_shadow` light `[0,4] 14` alpha 36, dark `[0,6] 18`
alpha 128; `window_shadow` light `[0,16] 48` alpha 61, dark `[0,18] 56` alpha 166. Focus ring:
`selection.stroke = Stroke::new(2.0, accent_fg)`, never `Stroke::NONE`.

## Shell (UI-22, UI-24, UI-28)

Panels with `egui::Panel::{top,bottom,left,right}(id).exact_size(..)` in this order:

1. top "tabs" 40, paper: 22 px app mark (radius 6), workspace switcher (28, 13/600, chevron 16),
   ribbon tabs, flexible space, Ctrl+K search box (300 x 28, sunken, hairline, radius 6, 12 px
   text, `Ctrl K` kbd chip), bell, theme, collapse (30 x 28 icon buttons, 18 px icons).
2. top "ribbon" 60 (42 without group labels), surface-app, hairline below, padding 4 12 2: groups of
   commands (row 32, 2 px gaps), 12 px caption label centred under each group, 10 px side padding,
   hairline divider between groups, "..." overflow at the right. Narrowing: drop group labels below
   820 px, then low-priority labels, then spill to "...".
3. top "file tabs" 30, paper: tabs padding 0 12, 13 px (600 active), 2 px accent **top** border and
   surface-app fill on the active tab, hairline between tabs, closable 20 px x.
4. top "status header" min 64 (only while working or needs you): 36 px state circle, state word
   16/600 status fg + 12 px line, "1 of 3 tasks done" + 6 px bar, "Spent so far" + 14/700 amount,
   one primary button, "..." menu. Needs-you: needs-you bg and border.
5. bottom "status bar" 22, paper, hairline above, padding 0 8, 12 px secondary, 14 px icons,
   items 20 high; icon-first facts; a pressed toggle uses action-selected.
6. bottom "panel" default 260, resizable: tab row 34 (16 px icon + 13 px label, 2 px accent
   underline when active, count 12 secondary; refresh and close at the right), content padding 6.
7. left "sidebar" 240 (200 under 1180 wide), paper, padding 4: segmented toggle (well raised,
   radius 6, padding 2, gap 2; segments 26 high, radius 4, 13/600, selected action-selected), then
   tree rows 28 (status icon 14, id 13/600, title 13, ellipsis).
8. right "detail" 340 only while something is selected; Esc closes.
9. central: board padding 12; pages 16 x 12; reading column max 720-760.

Commands: one `Vec<Command>` registry (UI-25) drives the ribbon, the Ctrl+K palette (480 wide,
search row 36, rows 26: tab name 12 secondary, label 12, help 12 secondary right), context menus
and the phone bar. Disabled commands stay visible, reason in the tooltip.

## Components (UI-40 to UI-59)

- Buttons: outlined default (paper, 1 px strong, `Button` style), primary (one per screen), quiet
  (no frame, accent-fg 13/600; "Cancel", "Open the app"), danger only to confirm. Ribbon commands
  are frameless with hover fill; toggles pressed = action-selected + 1 px primary border.
- Fields: label 13/600 above, 4 px gap, 32 px sunken field with strong border; focus = accent
  border; help 12 secondary below; error 12 error.fg below. `labelled_by` the label.
- Card: raised, hairline, radius 6, padding 6 on a board, 12 elsewhere, 3 px status-solid left edge
  painted inside, 4 px between cards. Content: id line 12, title 13/600 (3 lines max), status line
  icon 16 + word 13/600 in status fg, chips 22. "..." 24 px top-right. Never let a child widget
  escape the card: lay out inside the frame, not over a painted rect.
- Board columns: sunken, radius 10, padding 4, 6 between columns, header 12/600 + count; an empty
  column collapses to 44 px with its name drawn vertically (`TextShape::with_angle`).
- Menus: `context_menu` + a visible "..." button (UI-34); 32 px items with 16 px icons, separators,
  only items that apply.
- Dialogs: `egui::Modal`, width 560 or 420, title 20/600 padded 16 24 with a hairline under it,
  body 16 24, footer 12 24 with a hairline above, buttons right, cancel first.
- Tables (`egui_extras::TableBuilder`): header 12/600 secondary, strong rule under it; rows 34,
  13 px, hairline between rows; numbers right-aligned in the proportional face.
- Empty state: 56 px sunken circle with a 24 px icon, heading 14/600, one 13 px secondary line,
  one button; compact (in panels) 40 px.
- Toast: bottom centre, raised, status border, radius 6, status icon + 13 px text + close; success
  only, 3 s (6 s with Undo). Errors are inline (UI-50).
- Busy (UI-41): disable, `Spinner` 14 + "-ing" label, keep width with `min_size`.

## Icons (UI-42)

PRISM uses Material Icons Outlined from `@mui/icons-material` (MIT; glyphs Apache 2.0). Keep their
24 x 24 SVG path strings in `icons.rs`, parse with `kurbo::BezPath::from_svg`, fill with
`vello_cpu` as epaint does for glyphs, cache a white alpha texture per (icon, physical px) and tint
with the text colour. kurbo 0.13.1 and vello_cpu 0.0.9 are already in the lock via epaint. Sizes:
16 buttons and rows, 14 tree and status bar, 18 tab-row buttons, 22 phone bar. No emoji icons.

## Width and touch (UI-08, UI-21, UI-29 to UI-39)

Width class from `ctx.content_rect().width()`: phone < 600, medium < 1024, wide. Medium: sidebar
behind a button, detail panel overlays. Phone: 48 top bar, 56 bottom bar with at most 4 items +
More (one-word labels, 22 px icons), ribbon, tab-row tabs and status bar hidden, dialogs full screen.

## Carry over unchanged from design:ui

Wording UI-80 to UI-88; status UI-60 to UI-63 (icon + word, six statuses); states UI-05, UI-48 to
UI-50; keyboard UI-71 (Tab order = add order, Esc closes the top layer, arrows in ribbon, menus,
tabs); AccessKit names for every widget (UI-70, UI-99: tests find by name and role); themes UI-94
to UI-97; motion UI-90 to UI-93 with an app "Reduce motion" setting (egui cannot read the OS one).
