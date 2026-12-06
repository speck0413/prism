UI card for egui 0.35, PRISM style (full guides: `harness ctx load design:egui` and `design:ui`). Cite the rule id (UI-nn) in every review finding.

Theme
1. Every colour, size, radius and shadow is a value in `theme.rs`; no `Color32` literal anywhere else. (UI-10, UI-14, UI-15)
2. Fonts: embedded Noto Sans Regular + Bold (`Name("semibold")` family for 600); never egui's Ubuntu-Light; `strong()` is not bold. Mono: Hack. (UI-11, UI-17)
3. Text styles: `dense` 13 is the default UI text; `label`/`Button` 13 semibold; `Small` 12 for captions, counts, chips, status bar; `Body` 14 only for reading text; `page` 18 and `h2` 20 for page and dialog titles. No 24 px page headings. (UI-11, UI-65)

Density (the part most often wrong)
4. `item_spacing = (8, 4)`, `button_padding = (8, 4)`, `interact_size = (24, 24)`, `indent = 12`, `menu_margin = 6`, `window_margin = 0`, `ScrollStyle::thin()`. Touch: 44 targets, `item_spacing.y = 8`. (UI-12, UI-33)
5. Heights come from helpers with `min_size`, never from `interact_size`: ribbon command 30, top-bar controls 28, compact 28, button and field 32, primary 36, menu item 32, tree row 28, palette row 26, panel row 24, table row 34, chip 22.
6. Paddings: board card 6, other cards 12, board 12, pages 16 x 12, dialog sections 16 24; 4 between cards, 6 between board columns.

Shell
7. `egui::Panel` order: tabs 40 · ribbon 60 (42 without group labels) · file tabs 30 · status header 64 (only while working or needs you) · status bar 22 · bottom panel (34 px tabs, default 260) · sidebar 240 (segmented toggle + 28 px tree) · detail 340 · central. (UI-22, UI-24, UI-28)
8. One `Vec<Command>` registry feeds the ribbon, Ctrl+K palette, context menus and the phone bar; disabled commands stay visible with the reason as tooltip. (UI-25, UI-26)

Widgets
9. Icons: Material Icons Outlined paths rasterised with kurbo + vello_cpu (already in the lock via epaint), tinted with the text colour; 16 buttons/rows, 14 tree/status bar, 18 top bar. No emoji. (UI-42)
10. One primary button per screen; quiet accent-text buttons for secondary actions; danger only to confirm; verbs in sentence case. (UI-01, UI-40, UI-81)
11. Cards: raised, hairline, radius 6, 3 px status edge inside, everything laid out inside the frame. Board columns sunken radius 10; empty ones collapse to 44 px with a vertical label. Right-click menu plus a visible "..." button with the same items. (UI-27, UI-34, UI-46)
12. Fields: label 13 semibold above, 32 px sunken field, strong border, accent on focus, `labelled_by`. (UI-43)
13. Dialogs: `egui::Modal`, 560 or 420 wide, title 20 semibold with a hairline, footer with a hairline, cancel first. (UI-45)
14. Empty, loading, error and content states; busy buttons within 100 ms; errors inline, toasts bottom-centre for success only. (UI-05, UI-41, UI-48 to UI-51)

Status, words, access
15. Status is an icon and a word in one of the six status colour sets. Selected rows: action-selected fill, primary text. (UI-53, UI-60, UI-61)
16. No ids, enum names, paths, error codes or config keys in the default UI. (UI-83)
17. Width class from `ctx.content_rect().width()` (phone < 600): 48 top bar, 56 bottom bar with at most 4 items + More, nothing hover-only. (UI-29 to UI-34)
18. Keyboard everywhere; focus ring = `selection.stroke` 2 px accent, never removed; AccessKit name on every widget. Both themes via `ThemePreference::System`. (UI-70 to UI-72, UI-94, UI-96)
19. Tests find widgets by AccessKit name and role (`egui_kittest`), never by reworded text. (UI-99)

House style (must; full text in `design:ui`, HS-nn)
- HS-01 The reference is PRISM's real app. Dense, not airy: 13 px UI text, 12 px captions (nothing smaller), rows 24-32 px, controls 28 px with a mouse (44 px targets on touch), spacing 4/8/12/16, no large heading over every view.
- HS-02 Every main screen, welcome and empty states included, sits in the PRISM frame: tab row with Ctrl+K, ribbon, sidebar, tabbed main, bottom panel, icon-first status bar.
- HS-10 Status: green done, yellow (amber in dark) running or in progress, red failed, blocked or needs you (waiting for approval), grey queued or idle, purple held by a usage limit; 3-4 px left edge + icon + status word, never colour alone.
- HS-11 "Needs you" is red like failed, told apart only by a solid badge naming the reason; tinted card. Sort: needs you, failed, running, waiting, done; newest first within each. No other colour.
- HS-20 Plain words ("Writing tests", "Waiting for you"); never `tdd-red`, `0001`, `human_note`.
- HS-21 Model names and pickers sit behind one "Show advanced choices" setting; by default the model reads "Auto". Raw values, formulas and log text go behind a closed "Details".
- HS-22 Nothing feels like a command line: sign-in is a button, then the browser, then an optional "Paste the code" box, then "You're signed in". An error is one plain sentence plus one action button.
- HS-30 Content spans the window, like VS Code. No fixed-width centred column. Only long paragraphs of reading text wrap at about 720 px. Documents use one live-preview editor, never a side-by-side split preview.
- HS-31 Everything that can grow collapses; finished items start closed, active, failed and queued items start open.
- HS-40 Enter sends; Shift+Enter or Ctrl+J adds a line; Esc never stops work (stopping is its own confirmed action); typing while work runs is queued ("Queued – read at the next step") and never interrupts.

Usability (must; full text `harness ctx load design:usability`, UX-nn)
- UX-01 Frequent actions are within 2 clicks or 1 shortcut; the rest sit in the command palette (UX-02).
- UX-08 Settings in named categories with a live search box; a change applies at once.
- UX-18 to UX-20 Everything works by keyboard, with a visible focus ring and no trap.
- UX-22 Shortcuts are shown in every menu, tooltip and the palette.
- UX-13 Progressive disclosure: simple by default, the rest behind one labelled control.
- UX-31 Undo over confirm; confirm only the irreversible (UX-32).
- UX-30 Errors in plain words with a fix, next to what failed.
