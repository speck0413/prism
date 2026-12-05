UI card (condensed must-rules from design:ui; full guide: `harness ctx load design:ui`). Cite the rule id (UI-nn) in every review finding.

Before writing UI, hold these. Each links to the full rule.

1. Colours, font sizes, radii and shadows come from `--ui-*` tokens. No literal outside the one theme file. (UI-10, UI-11, UI-15)
2. Use the shared classes or components for buttons, fields, cards, dialogs, menus, tables and states. Do not restyle them per feature. (UI-59)
3. One primary button per screen. Buttons are verbs in sentence case: "Export", "Add a page". (UI-01, UI-40, UI-81)
4. Every view has four states: empty, loading, error, content. (UI-05, UI-48 to UI-50)
5. An action that takes time shows a busy button within 100 ms. (UI-41)
6. Errors appear next to the control that failed, in plain words, with one thing to do. Never in a toast. (UI-50)
7. Status is an icon and a word, coloured with one of the six status tokens. (UI-60, UI-61)
8. It works at 390 px wide with touch: no sideways scrolling, targets at least 44 px, nothing that needs hover, a right-click or a keyboard. (UI-29, UI-33, UI-34)
9. On a phone the ribbon is replaced by a top bar and a bottom bar with "More". Every command is still reachable. (UI-30 to UI-32)
10. Everything works from the keyboard, has a visible focus ring and an accessible name. (UI-70 to UI-72)
11. No internal ids, file paths, error codes or developer words in the default UI. (UI-83)
12. Both themes. Never assume a light or dark background. (UI-94, UI-96)
13. Every control a test presses has a `data-testid` or `data-cmd`. (UI-99)

---
