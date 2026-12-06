UI card (PRISM style; full guide: `harness ctx load design:ui`). Cite the rule id (UI-nn) in every review finding.

Density first: PRISM is a dense desktop tool. When the generic guide and these numbers differ, these win.

Tokens and type
1. Colours, sizes, radii and shadows come from `--ui-*` tokens; no literal outside the theme folder. (UI-10, UI-11, UI-15)
2. UI text is 13 px (`dense`, `label` and `button` 13/18, 600 for labels and buttons); captions, counts, chips and the status bar are 12/16. 14 px is for reading text only. Nothing under 12. (UI-11, UI-65)
3. No 24 px page headings: views live in tabs; a page title is 18/600, a dialog title 20/600. (UI-65)
4. Spacing steps 4, 8, 12, 16, 24, 32. Gaps inside lists and between cards 4; board columns 6 apart with 4 padding; board cards pad 6, other cards 12; dialog sections 16 24. (UI-12)

Sizes
5. Rows: tree 28, menu item 32, palette row 26, panel row 24, table row 34. Controls: compact 28, default 32, primary 36; ribbon commands 30. Touch: everything 44. (UI-33)
6. Icons are Material Icons Outlined: 16 in buttons and rows, 14 in trees and the status bar, 18 in the top bar, 22 in the phone bar. Every command, tab, status and row has one. (UI-42)

Shell (workspace)
7. Top: 40 tab row (mark, switcher, tabs, Ctrl+K search 300 x 28, bell, theme), 60 command row of icon+label commands in named groups with 12 px group labels. Body: sidebar 240 with a segmented toggle and a 28 px tree, tabbed main area (30 px tabs), detail panel 340, bottom panel with 34 px tabs, 22 px icon-first status bar. A 64 px status header shows only while work runs or needs the person. (UI-22, UI-24, UI-47)
8. Ribbon tab: 34 high, selected one filled with the app surface and a 2 px accent underline; contextual tabs are usage-tinted. Pressed toggles: action-selected fill + 1 px primary border. (UI-24, UI-54)

Components
9. One primary button per screen; quiet accent-text buttons for secondary actions ("Cancel", "Open the app"); danger only to confirm. Buttons are verbs in sentence case. (UI-01, UI-40, UI-81)
10. Board: sunken columns (radius 10); empty columns collapse to 44 px with a vertical label; cards raised, radius 6, 3 px status left edge, id 12 mono, title 13/600, status icon + word 13/600, 22 px chips, "..." button and the same menu on right-click. (UI-27, UI-46)
11. Menus: radius 10, padding 6, min width 220, 32 px items with 16 px icons, only items that apply, destructive last. (UI-44)
12. Fields: 32 high, sunken fill, strong border, label 13/600 above, help 12 below. (UI-43)
13. Every view has empty, loading, error and content states; empty = 56 px icon well, one sentence, one button. (UI-05, UI-48 to UI-50)
14. A slow action shows a busy button within 100 ms. Errors sit next to what failed; toasts are bottom-centre and only confirm success. (UI-41, UI-50, UI-51)

Status, words, access
15. Status is an icon and a word in one of the six status token sets, never colour alone. (UI-60, UI-61)
16. No internal ids, enum names, file paths, error codes or config keys in the default UI; column and state names are sentence-case words. (UI-83)
17. Works at 390 px with touch: 48 top bar, 56 bottom bar with at most 4 items + More, no sideways page scroll, nothing hover-only or right-click-only. (UI-29 to UI-34)
18. Keyboard everywhere, visible 2 px accent focus ring, accessible names. Both themes. (UI-70 to UI-72, UI-94, UI-96)
19. Every control a test presses has a `data-testid` or `data-cmd`. (UI-99)

Start from the kit
20. A web UI task starts from the PRISM look, not from scratch: `harness design tokens > src/theme/tokens.css`, `harness design base > src/theme/base.css`, `harness design shell > index.html` (ribbon, sidebar, main tabs, bottom panel, status bar). Link tokens.css then base.css, reuse the `ui-*` classes unchanged (UI-59), then run `harness ui-check`.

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
