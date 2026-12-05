# Usability guide for long-session engineering apps

For desktop and web apps people use for hours (VS Code, JMP, IDE-style tools). Rule ids are `UX-nn`.
It adds to the owner's `ui-guide.md` (ids `UI-nn`) and `house-style.md` (ids `HS-nn`). Where a rule
exists there, this guide cites its id and does not restate it. Where a source disagrees with the
owner's guides, the owner's guides win (see "Conflicts").

Levels: `must` (a broken one is a defect), `should` (note it). Every rule ends with how to check it
and a source key, e.g. [S3], listed in "Sources". Items marked **UNVERIFIED** were not confirmed from
a primary source in this pass; treat them as house judgement, not research.

## 1. Principles

1. Simple by default, discoverable on demand: the first screen shows what most people need; the rest is one visible step away (max two levels deep) [S3].
2. Frequent actions are within 2 clicks or 1 shortcut. (The "2 clicks" number is a house target, **UNVERIFIED** as published research; the frequency-based split itself is from [S3].)
3. Recognition over recall: show options, recents and shortcuts; do not make people remember commands [S4].
4. Consistency: same word, same icon, same place, same shortcut as the platform and the rest of the app [S1].
5. Visible system status: every wait, save and failure is visible, with the response-time limits of [S2].
6. Error prevention and undo before warnings and confirmations [S1][S9].
7. Sensible defaults: most people never change settings, so the default must be right [S12].
8. Experts get accelerators that novices can ignore: shortcuts, palette, customisation [S1][S7].
9. Never trap, never steal: keyboard focus and attention stay where the person put them [S5][S15].

## 2. Rules

### Placement, navigation, search

- **UX-01** (must) Frequency decides placement. The few commands used in most sessions sit in the always-visible command row; common ones one step away; the rest only in the palette. Put "frequent" on data (usage counts or task analysis), not taste. Check: list the 5 most-used commands from usage or the spec; each is visible and reachable in at most 2 clicks or 1 shortcut. Source: [S3] (split by frequency of use), [S1] heuristic 7. Builds on UI-24, UI-25.
- **UX-02** (must) Everything is reachable from the command palette, with its shortcut shown. The registry (UI-25) feeds it; a command missing from the palette is a defect. Check: pick 5 random menu or ribbon commands; each is found by typing part of its name. Source: [S13] (VS Code: the palette gives access to all functionality), [S7]. Palette behaviour: UI-26. NN/G has no command-palette article found (**UNVERIFIED**; the 404 was checked), so the palette rule rests on VS Code docs and [S7].
- **UX-03** (should) Offer pin, recent and favourites for things people return to (files, projects, runs, views): "Recent" lists on welcome and in the palette, a pin or star on items, and pinned items sort first. Check: after using three items, they are listed as recent without any setup. Source: [S4] (surface recent activity; favourites). Sort order: UI-102, HS-32.
- **UX-04** (must) Navigation is at most 3 levels deep (section, view, item); disclosure of detail is at most 2 levels (UX-13). A deeper path needs a search or palette shortcut. Check: count clicks from the home view to the deepest ordinary screen. Source: [S3] (more than 2 disclosure levels lowers usability); the "3 levels of navigation" figure is a house number, **UNVERIFIED**.
- **UX-05** (must) Search works everywhere a list can exceed one screen: lists, tables, settings, help, the palette, file trees. It filters as you type, keeps the typed text on error, and says how many matched. Esc or a clear button resets it. Check: every long list has a search or filter field reachable by keyboard. Source: [S4] (search and recognition cues), [S13] (settings search). Filter row: UI-27.
- **UX-06** (should) Remember the last state: open tabs, panel sizes, sort, filters, scroll or selection per project, the last open project. Restore on start, with a visible way back to a clean state. Check: close and reopen; the layout matches. Source: [S13] (VS Code reopens in the state it was last closed in), [S4].
- **UX-07** (must) Context menus mirror visible actions: every item also exists in a menu, ribbon or palette, and a visible "..." or menu key opens it. Keep under about 12 items, most-used first, destructive last, disabled instead of hidden, with shortcuts shown. Check: right-click an item; each command is also reachable without right-click. Source: [S8]. Items: UI-34, UI-44, UI-103, HS-42.

### Settings

- **UX-08** (must) Settings are grouped into named categories, with a search box that filters them live, and a "Commonly used" group first. Check: the settings page has a category list and a search field; searching a known setting finds it in one step. Source: [S14] (VS Code: groups, search box, Commonly Used), [S10].
- **UX-09** (must) Every setting has a sensible default and a way back to it: a per-setting "Reset", and a changed-from-default marker (VS Code uses a left-edge bar). Check: change a value; a marker shows and Reset restores the default. Source: [S14] (Reset Setting, modified marker), [S12] (defaults).
- **UX-10** (should) Settings that differ by project or machine have scopes (user, project), the scope is visible, and the narrower scope overrides the wider one. Check: same setting shown in both scopes with the active one labelled. Source: [S14] (User vs Workspace tabs; workspace overrides user).
- **UX-11** (must) A change applies immediately: no Apply or Save button on a settings page, and nothing needs a restart unless unavoidable. If a restart is needed, say so next to that one setting and offer "Restart now" and "Later". Check: toggle five settings; each takes effect live, or states why not. Source: [S10] (reflect the change immediately, no confirmation button). VS Code restart indicators were not described on the fetched page (**UNVERIFIED**).
- **UX-12** (should) Fewer settings beat more. Do not expose a setting to settle a design argument; commands people use in their workflow do not belong on a settings page; rare ones go in an expander. Use a toggle for on/off and radios for up to 5 exclusive choices. Check: for each setting ask "who changes this, how often". Source: [S10], [S12]. Advanced hiding: UI-105, HS-21. Microsoft's "four or five settings" cap fits small apps, not an IDE-scale app; here use categories (UX-08) instead.

### Progressive disclosure, density

- **UX-13** (must) Advanced options sit behind one clearly labelled control ("Advanced", "More options"), at most 2 disclosure levels, with a label that says what is inside. Features needed together are not split apart. Check: no screen shows more than about 7 primary choices; each disclosure control names its contents; no third level. Source: [S3], [S6] (Hick's law: fewer choices, faster decisions). Overlaps UI-101, UI-105, HS-21.
- **UX-14** (should) Highlight the recommended choice and split long tasks into short steps, but only where steps are independent; interdependent steps stay on one screen. Check: a multi-step flow has steps that can be completed in order without going back. Source: [S3] (staged disclosure), [S6].
- **UX-15** (must) Targets: with a mouse at least 24 x 24 CSS px, or spaced so a 24 px circle on each does not overlap a neighbour, or the same function exists elsewhere on the page. This is WCAG's floor, and UI-33 already sets 24 minimum and 28 to 36 buttons. Check: measure the smallest control in a dense toolbar. Source: [S5e] (WCAG 2.5.8). Fitts's law: size and closeness make targets faster, spacing prevents slips [S6].
- **UX-16** (should) Compact and touch are two density modes of one layout. Compact (UI-100, HS-01) is the default on a mouse; touch mode (44 px or more, UI-33) follows `(pointer: coarse)` and can also be forced in Settings. Frequent targets (primary button, tab, palette entry) can be made larger than rare ones; targets at screen edges or corners are fastest to hit. Check: switch to touch mode; every control grows without a layout break. Source: [S6] (Fitts), [S5e], Material 3 density (**UNVERIFIED**: the M3 density page text did not load; the 48 dp touch target is from memory, so confirm before citing).
- **UX-17** (must) Compact does not mean cramped: keep 4 px minimum gaps between targets, keep the focus ring visible and not cut off (UX-20), and keep text at 12 px or more (UI-11). Check: tab through the densest toolbar; every ring is fully visible. Source: [S5d] (WCAG 2.4.11 focus not obscured), [S5e].

### Keyboard

- **UX-18** (must) Everything that works with a mouse works with a keyboard, with no timing-dependent keystrokes. Check: complete the app's main task with the mouse unplugged. Source: [S5a] (WCAG 2.1.1, level A). Overlaps UI-71; this rule adds the walk-through test.
- **UX-19** (must) No keyboard trap: focus can always leave a component with Tab, arrows or Esc, and if it needs another key, the UI says which. Terminal, editor and canvas panes need a documented exit, and a visible hint. Check: Tab into the editor, terminal and any embedded view; leave each. Source: [S5b] (WCAG 2.1.2, level A).
- **UX-20** (must) Focus order follows meaning (reading order, left to right, top to bottom, panel by panel), focus is always visible, and a focused control is never entirely hidden behind a sticky bar, toast, panel or overlay. F6 (or a documented key) moves between panes. Check: Tab through a screen; ring always visible, order logical, nothing covered. Source: [S5c] (2.4.3, level A), [S5f] (2.4.7, AA), [S5d] (2.4.11, AA), [S7] (F6 next pane). Ring style: UI-72.
- **UX-21** (must) Shortcuts follow the platform: Ctrl on Windows and Linux, Cmd on Mac, with the same letter for Copy, Paste, Undo, Save, Find, Close, Print and the Mac Settings key (Cmd+,). Never override well-known shortcuts, and never assign a bare letter key outside a text-free focus context. Check: compare against the platform's table. Source: [S7] (common accelerators table), [S1], [S9b]. Apple's keyboards page did not load as text; Apple's specifics are **UNVERIFIED** here.
- **UX-22** (must) Shortcuts are shown where the command is: right-aligned and visually quiet in menus and the palette, appended to tooltips (UI-55), and in the ribbon's label or tooltip. Display the shortcut for the person's OS. Check: hover and open every menu; each shortcut-bearing command shows its keys. Source: [S9] (show inline, styled differently, in tooltips), [S7] (document in menu label or tooltip), [S13] (VS Code lists shortcuts beside commands).
- **UX-23** (should) A "?" key (or Help > Keyboard shortcuts) opens a searchable cheat sheet built from the command registry, so it cannot drift from reality. NN/G calls cheat sheets a last resort that few people open, so it supplements UX-22 and never replaces it. Check: press "?" outside a text field. Source: [S9]. Keybinding customisation: [S9] suggests users define their own; make it a "should".
- **UX-24** (should) Reveal shortcuts gradually: when the person uses a command by mouse that has a shortcut, the tooltip or status bar shows it ("Tip: Ctrl+Shift+P"). Do not add accelerators for rarely repeated actions, and never make one the only way (UI-34). Check: a mouse-only action with a shortcut offers the hint once. Source: [S9].
- **UX-25** (must) Drag and drop always has a keyboard and a menu alternative ("Move to...", "Move up/down", paste, a file picker). Check: reorder or move one item with keyboard only. Source: [S5a] (2.1.1; WCAG 2.2 also has 2.5.7 Dragging Movements, not fetched here, **UNVERIFIED**). Overlaps UI-34, UI-58.

### Feedback, errors, destructive actions

- **UX-26** (must) Response-time limits: up to 0.1 s feels instant (show the result, no extra feedback; direct manipulation such as selection must update within it); up to 1 s keeps flow (no indicator needed, but the delay is noticed); over 1 s show that work is happening (busy button, cursor, spinner); about 10 s and over needs a percent-done indicator and a visible Cancel. Check: throttle the backend; time each state. Source: [S2]. UI-06, UI-41, UI-49 implement this: 100 ms feedback, nothing new under 300 ms. Where UI-49 and [S2] differ (300 ms vs 1 s for a spinner) the owner's number stands.
- **UX-27** (must) Show system status after the fact too: what saved, when, what is running, what is queued. Check: after an action, the new state is visible without a hunt. Source: [S1] heuristic 1. Saved model: UI-57; status bar and header: UI-22, UI-47.
- **UX-28** (must) Never show "No results" or an empty state while content is still loading. Source: [S11]. Four states: UI-05.
- **UX-29** (must) Empty states teach and offer a first action: say why it is empty, what this area does, and give one button that starts the key task (or loads sample data). Use in-context hints instead of a forced tutorial. Check: open every list with no data. Source: [S11]. Visual form: UI-48.
- **UX-30** (must) Error messages sit next to the thing that failed, use plain words, say what happened (specific, not "An error occurred"), why if known, how to fix it, and offer the fix as a button where possible; they never blame the person ("invalid"), keep the person's input, and hide codes behind "Details". Check: trigger three errors; each has cause, fix and a button. Source: [S11b]. UI-50, UI-83 and UI-86 already set this; UX-30 adds "cause" and "fix as a one-click button". Errors are not toasts (UI-50), which also matches [S11b] on proximity.
- **UX-31** (must) Prefer undo over confirm for anything reversible (delete to trash, rename, move, edit): do it, then show Undo. Keep multi-step Undo and Redo with the standard shortcuts, plus a visible way in (toast or Edit menu). Check: delete an item; Undo restores it. Source: [S9c] (NN/G user control and freedom: undo and redo, visible undo; the article notes the snackbar disappearing in seconds is a weakness, so keep Undo in the Edit menu too). UI-56 says the same, 6 s toast.
- **UX-32** (must) Confirm only destructive or irreversible actions (permanent delete, discard unsaved work, overwrite, publish). The dialog names the thing, says what is lost, uses a verb button (UI-45, UI-56). Do not confirm routine actions: habituation turns an always-answered "Yes" into no check at all. Check: count confirmations in a normal session; each guards a loss. Source: [S9c] (confirm when reversal is hard or work is lost), Raskin on habituation [S16] (secondary summaries only, **UNVERIFIED** as to exact text). Overlaps UI-09.
- **UX-33** (should) Prevent errors before showing them: constraints, good defaults, disabled controls with the reason in the tooltip (UI-40), and warnings before commit. Slips (mis-clicks) and mistakes (wrong goal) need different fixes: spacing and defaults for slips, clearer information for mistakes. Check: find the three most likely wrong inputs and see what stops them. Source: [S1] heuristic 5, [S12]. Validation timing: UI-43.

### Consistency, modes, notifications, onboarding

- **UX-34** (must) One word and one icon per concept across menu, palette, tooltip, docs and errors; the same command has the same label and icon everywhere; labelled icons beat icon-only until the icon is common. Check: grep the labels for one concept; search the icons for duplicates. Source: [S1] heuristic 4, [S4] (label icons). Owner rules: UI-42, UI-84, UI-03.
- **UX-35** (must) Command names are short verbs ("Export", "Split pane"); ellipsis only when more input is needed; no brand terms. Check: scan the palette. Source: [S9d] (NN/G UI copy). Sentence case follows UI-81, not Apple's title case.
- **UX-36** (should) Avoid hidden modes. If a mode exists (insert, select, record, edit versus view), show it persistently in the status bar or cursor, make it easy to leave (Esc), and prefer a held key or transient mode to a sticky one. Check: after each mode change, the screen shows the mode without a hunt. Source: Raskin on modes [S16] (**UNVERIFIED** against the book; the summary is from secondary pages). Cooper on modelessness: not accessible, **UNVERIFIED**, not used.
- **UX-37** (must) Notifications never steal focus. A toast, badge or banner does not take keyboard focus or move the cursor; it is announced politely (UI-74), and is not placed over the focused control (UX-20). Check: type in a field while a background job finishes; typing continues uninterrupted. Source: [S5d] (focus not obscured), [S5b]. The no-focus-steal wording is a house rule based on these; no primary source found for notification batching (**UNVERIFIED**).
- **UX-38** (should) Batch notifications: many background events become one counted item ("3 need you", "5 runs finished"), not 5 toasts; needs-you items live in a list the person can open, not in a vanishing toast. Check: finish five background tasks; at most one new visible item. Source: house rule, **UNVERIFIED** as published research. Related: UI-51, UI-63, UI-102, HS-11.
- **UX-39** (should) Onboard by doing, not touring: sensible defaults, an empty state with the first action (UX-29), a sample project, contextual tips tied to the current screen shown once, and a dismissible hint rather than a mandatory tutorial. Check: a new profile reaches a first useful result without a tour. Source: [S4] (replace generic tutorials with contextual tips), [S11] (learning cues in empty states). UI-07 states the same default.

## 3. Conflicts and decisions

- Microsoft's settings page advice (max width about 1000 px, 4 to 5 settings) conflicts with HS-30 (content spans the window) and the size of a VS Code-class app. Rule: HS-30 wins; use categories and search (UX-08).
- Apple's menu guidance uses title case; UI-81 requires sentence case. UI-81 wins.
- NN/G allows no indicator up to 1 s; UI-49 shows nothing under 300 ms and a spinner after. UI-49 wins.
- WCAG 2.5.8 floor is 24 px; the owner's touch rule is 44 px (UI-33), which is stricter. Keep both.

## 4. Review checklist (screenshots plus a keyboard walk-through)

A reviewer looks at screenshots (UI guide sizes, both themes) and walks the main task with the keyboard only. Cite the id on every finding.

1. Main task completes with the keyboard only, no mouse; no trap anywhere, including editor and terminal panes (UX-18, UX-19, UX-25).
2. Tab order is logical; the focus ring is visible and never covered by a bar, panel or toast (UX-20, UX-17).
3. Five most-used commands are within 2 clicks or 1 shortcut; 5 random commands are in the palette with shortcuts (UX-01, UX-02).
4. Menus, tooltips and the palette show shortcuts for this OS; "?" opens the cheat sheet; no OS shortcut overridden (UX-21, UX-22, UX-23).
5. Right-click items all exist elsewhere too; a visible "..." opens the same menu (UX-07).
6. Recent, pinned and favourites exist; last state is restored on reopening (UX-03, UX-06).
7. Every long list, table and the settings page has search; nothing says "No results" while loading (UX-05, UX-28).
8. Settings: categories, search, defaults, per-setting reset, applied live, restart stated if any, scopes shown (UX-08 to UX-12).
9. Advanced options hidden behind one labelled control, at most 2 levels; no screen with more than about 7 primary choices (UX-13, UX-04).
10. Throttle the backend: instant under 0.1 s, a busy indicator after 1 s, percent and Cancel at about 10 s (UX-26, UX-27).
11. Every empty state says why, and gives one first action (UX-29, UX-39).
12. Three forced errors each give cause, fix and a button, beside the control, with no codes shown and no input lost (UX-30).
13. Delete, rename and move offer Undo; only destructive or irreversible actions confirm, naming the thing (UX-31, UX-32).
14. Smallest mouse target is at least 24 px or spaced; touch mode grows all controls (UX-15, UX-16).
15. One word and one icon per concept; command labels are short verbs (UX-34, UX-35).
16. Any mode is visible and has an obvious exit (UX-36).
17. A background job finishing mid-typing neither steals focus nor interrupts; many events are batched (UX-37, UX-38).
18. A new profile reaches a first useful result without a tour (UX-39).
19. Anything marked UNVERIFIED in this guide is `should` at most; do not fail a slice for it.

## 5. Sources

Fetched and read in this pass unless marked.

- [S1] NN/G, 10 usability heuristics: https://www.nngroup.com/articles/ten-usability-heuristics/
- [S2] NN/G, Response times: the 3 important limits: https://www.nngroup.com/articles/response-times-3-important-limits/
- [S3] NN/G, Progressive disclosure: https://www.nngroup.com/articles/progressive-disclosure/
- [S4] NN/G, Recognition vs recall: https://www.nngroup.com/articles/recognition-and-recall/
- [S5a] WCAG 2.2 SC 2.1.1 Keyboard (A): https://www.w3.org/WAI/WCAG22/Understanding/keyboard.html
- [S5b] SC 2.1.2 No keyboard trap (A): https://www.w3.org/WAI/WCAG22/Understanding/no-keyboard-trap.html
- [S5c] SC 2.4.3 Focus order (A): https://www.w3.org/WAI/WCAG22/Understanding/focus-order.html
- [S5f] SC 2.4.7 Focus visible (AA): https://www.w3.org/WAI/WCAG22/Understanding/focus-visible.html
- [S5d] SC 2.4.11 Focus not obscured, minimum (AA): https://www.w3.org/WAI/WCAG22/Understanding/focus-not-obscured-minimum.html
- [S5e] SC 2.5.8 Target size, minimum (AA): https://www.w3.org/WAI/WCAG22/Understanding/target-size-minimum.html
- [S6] Laws of UX, Fitts's law and Hick's law (secondary summaries of the primary papers; Fitts 1954, Hick 1952): https://lawsofux.com/fittss-law/ and https://lawsofux.com/hicks-law/
- [S7] Microsoft, Keyboard accelerators (Windows apps): https://learn.microsoft.com/en-us/windows/apps/design/input/keyboard-accelerators
- [S8] NN/G, Contextual menus: https://www.nngroup.com/articles/contextual-menus/
- [S9] NN/G, Accelerators maximise efficiency: https://www.nngroup.com/articles/ui-accelerators/
- [S9b] Apple HIG, Keyboards (page text did not load; **UNVERIFIED**): https://developer.apple.com/design/human-interface-guidelines/keyboards
- [S9c] NN/G, User control and freedom: https://www.nngroup.com/articles/user-control-and-freedom/
- [S9d] NN/G, UI copy: command names and shortcuts (read through a search snippet only): https://www.nngroup.com/articles/ui-copy/
- [S10] Microsoft, Guidelines for app settings: https://learn.microsoft.com/en-us/windows/apps/design/app-settings/guidelines-for-app-settings
- [S11] NN/G, Designing empty states: https://www.nngroup.com/articles/empty-state-interface-design/
- [S11b] NN/G, Error message guidelines: https://www.nngroup.com/articles/error-message-guidelines/
- [S12] NN/G, The power of defaults (search snippet only, not opened): https://www.nngroup.com/articles/the-power-of-defaults/
- [S13] VS Code, User interface: https://code.visualstudio.com/docs/getstarted/userinterface
- [S14] VS Code, Settings: https://code.visualstudio.com/docs/configure/settings
- [S15] Apple HIG, Menus (page text did not load; **UNVERIFIED**): https://developer.apple.com/design/human-interface-guidelines/menus
- [S16] Raskin, The Humane Interface (modes, quasimodes, habituation); read only through secondary summaries: https://www.raskincenter.org/rchi/core-principles
- Material Design 3 density and spacing (page text did not load; **UNVERIFIED**): https://m3.material.io/foundations/layout/understanding-layout/density
- Not found: NN/G pages on command palettes and on keyboard shortcuts (both 404). Alan Cooper on modelessness: no accessible source found.
