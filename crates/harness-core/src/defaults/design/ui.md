# UI guide

The default design for apps built here. They run as desktop apps and as web apps that a person opens on a phone, so every screen works with a mouse, a keyboard and a thumb. Same tokens, same components, same wording rules everywhere.

Who reads this:

- **Implementer:** read "Quick card" every time. Read a later section only when what you build is covered by it (a dialog: UI-45; a table: UI-52).
- **Reviewer:** go to "Review" at the end. Cite the rule id in every finding.

Each rule has an id and a level: `must` (a broken one is a defect to fix) or `should` (note it).

Markdown surfaces follow `design:markdown` (UI-98).

---

## Quick card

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

## 1. Principles

- **UI-01** (must) One primary action per screen or dialog: one filled button (`ui-btn-primary`). Everything else is outlined or quiet.
- **UI-02** (must) Content first. Top chrome on a wide window is at most 84 px (app bar 40 + command row 44), 140 px while a status header shows. On a phone: 48 px top bar, 56 px bottom bar.
- **UI-03** (must) A command is defined once (UI-25) and looks and reads the same wherever it appears: ribbon, menu, palette, bottom bar.
- **UI-04** (must) Colour never carries meaning alone: pair it with an icon and a word.
- **UI-05** (must) Every view that loads or lists something has an empty, a loading and an error state, not only the full one.
- **UI-06** (must) Every press gives visible feedback within 100 ms: a pressed state, a busy button, a new view.
- **UI-07** (should) Prefer showing over asking: sensible defaults, no setup screen before the first useful thing.
- **UI-08** (must) One layout that adapts. Do not build a separate phone app or hide a capability at a size (UI-32).
- **UI-09** (must) Nothing that loses the person's work happens without a confirmation that names the thing, or an Undo (UI-56).

## 2. Tokens and styling

- **UI-10** (must) No colour literal outside the one theme file: no hex, `rgb()`, `hsl()` or colour name. Use `var(--ui-...)`; with MUI use `theme.palette.*` and the theme's own token object.

  | Need | Token |
  |---|---|
  | Window background | `--ui-surface-app` |
  | Bars, panels, dialogs | `--ui-surface-paper` |
  | Cards, popovers | `--ui-surface-raised` |
  | Wells, board columns, chips | `--ui-surface-sunken` |
  | Hover / selected row or pressed toggle | `--ui-action-hover` / `--ui-action-selected` |
  | Text / help text / disabled only | `--ui-text-primary` / `-secondary` / `-disabled` |
  | Hairline / input and outlined-button border | `--ui-border-hairline` / `--ui-border-strong` |
  | Primary button fill, hover, its text | `--ui-primary`, `--ui-primary-hover`, `--ui-primary-contrast` |
  | Links, focus ring, active tab / soft accent fill | `--ui-accent-fg` / `--ui-accent-soft` |
  | Status | `--ui-status-<name>-<fg|bg|border|solid|on-solid>` (UI-60) |
  | Behind a dialog | `--ui-scrim` |

- **UI-11** (must) Set type with a token: `font: var(--ui-type-body)`. No font size under 12 px anywhere. Names: `h1` 24, `h2` 20, `h3` 16, `title` 14 bold, `body` 14, `dense` 13, `label` 13 bold, `caption` 12, `button` 13 bold, `mono` 12, `input`. Sizes grow by themselves at phone width.
- **UI-12** (must) Spacing uses the steps 4, 8, 12, 16, 24, 32 (`--ui-space-1`, `-2`, `-3`, `-4`, `-6`, `-8`). Card padding 16 (12 on a board), dialog padding 24, gap between cards 8, between form fields 16.
- **UI-13** (must) Radius and shadow by role: control 4, card 6, panel and menu 10, dialog 12, pill for chips. Flat with a hairline by default; `--ui-elevation-1` cards, `-2` menus and popovers, `-3` dialogs. No other shadows.
- **UI-14** (must) The app's own colour is set in one place (six values per theme: primary, primary-hover, primary-contrast, accent-fg, accent-soft, action-selected), and it meets the contrast rules of UI-73. Never change a status colour or a surface to brand the app.
- **UI-15** (must) No colour in an inline style (`style="color: ..."`, `style={{ background: ... }}`, `el.style.color = ...`). Use a class or `data-status`. Inline styles may set a size, a position or a custom property (`el.style.setProperty('--pen', value)`).
- **UI-16** (must) Colours that belong to the content, not the chrome (a document page that is white in both themes, pen colours, chart series, syntax colours), are named by purpose in one content-colour file and used through those names.
- **UI-17** (must) Nothing is loaded from another site: no web fonts, CDN scripts, remote stylesheets or images. The app works offline and self-hosted. The font is the system font stack in the tokens.
- **UI-18** (must) One stylesheet per feature, in the feature's folder, with class names that start with the feature's id (`pages-thumb`). A feature never styles an element selector (`button { }`), a `p-` class or another feature.

React + MUI: build the MUI theme from the same tokens (`createTheme`); use `sx` with theme keys (`color: 'text.secondary'`, `bgcolor: 'background.paper'`, the status tokens (`status.ok.fg`)), never a literal. `theme.spacing(1)` is 4 px.

## 3. Layout

- **UI-20** (must) Pick one shell by the size of the app and say which in the specification. Do not mix.

  | Shell | Use when | Examples |
  |---|---|---|
  | **Simple tool** (UI-23) | One job; up to about 7 commands; 1 to 5 sections | A converter, a merge tool, a job sender for a machine |
  | **Workspace** (UI-24) | The person edits a document or project; more than about 7 commands | PDF viewer, spreadsheet, documents, slides, whiteboard |
  | **Data** (UI-27) | The person browses and changes records | A tracker, an inventory, a board, a dashboard |

- **UI-21** (must) Three widths and no others: **phone** below 600 px, **medium** 600 to 1023, **wide** 1024 and up. In CSS: `@media (max-width: 599px)` and `@media (max-width: 1023px)`. Touch sizing also applies to `(pointer: coarse)` at any width; the tokens do this for you.
- **UI-22** (must) Shell rows on a wide window, top to bottom: **app bar** 40 (app mark, title, tabs or sections, search, theme) · **command row** 44 (workspace only) · **status header** 56 (only while UI-47 applies) · **body** (side panel 240 · main · detail panel 340) · **status bar** 24 (optional, facts only: position, zoom, saved time). Markup: `ui-app` > `ui-appbar`, `ui-ribbon`, `ui-status-header`, `ui-body` (`ui-side`, `ui-main`, `ui-detail`), `ui-statusbar`, `ui-bottombar`.
- **UI-23** (must) **Simple tool.** App bar with the title and the sections as tabs; the main area holds one task as a single column no wider than 720 px, its primary button at the end of the form. No command row, no palette, no side panels. Phone: sections move to the bottom bar (UI-31); the primary button is full width.
- **UI-24** (must) **Workspace.** App bar tabs name command groups ("Home", "Insert", "View"); the command row shows the selected tab's commands as icon + label buttons in named groups (`role="toolbar"`, one `role="group"` with `aria-label` per group, Left/Right move between commands, Tab leaves the row). A contextual tab appears while something is selected and never steals the current tab. Commands that do not fit go behind a "More commands" button at the end of the row. At medium width low-priority commands become icon-only with a tooltip.
- **UI-25** (must) **Command registry.** Every command is one entry in one list, and the ribbon, the palette, keyboard shortcuts, context menus, the phone bottom bar and the "More" sheet are all drawn from it. A feature adds its commands from its own folder; it never edits the shell. Minimum shape:

  ```ts
  interface Command {
    id: string;                 // 'pages.rotate': also the data-cmd attribute
    label: string;              // verb, sentence case; ends with … when it asks for more first
    icon: string;
    tab: string; group: string; // where it sits in the ribbon; the group headings of the More sheet
    shortcut?: string;
    priority: 'keep' | 'normal' | 'low' | 'overflow'; // what stays labelled as the window narrows
    phone: 'bar' | 'sheet';     // bottom bar (at most 4 per context) or the More sheet
    wideOnly?: string;          // reason it cannot work on a phone; rare, listed in the specification
    kind: 'button' | 'toggle' | 'menu';
    enabled(ctx): true | string; // a string is the reason, shown as the tooltip of the disabled button
    pressed?(ctx): boolean;
    run(ctx): void | Promise<void>;
  }
  ```

- **UI-26** (must) **Command palette** (workspace shell): Ctrl+K (Cmd+K on a Mac) and the search box in the app bar open it; it lists every command from the registry grouped by tab, with shortcuts, filtered as the person types; Enter runs, Esc closes. On a phone the "More" sheet is the palette (UI-32).
- **UI-27** (must) **Data.** App bar with the collections as sections; a filter row (search, at most three filters, one "Add ..." primary button); then the collection as a table (UI-52), a card list or a board; selecting a record opens the detail panel. A board is columns of cards (`ui-board`), each column with a heading and a count, cards per UI-46; moving a card always has a menu path ("Move to ..."), not only drag (UI-34).
- **UI-28** (must) **Panels.** The side panel (navigation, outline, thumbnails) is 240 px, the detail panel 340 px. The detail panel shows only while something is selected and closes with Esc and a close button. At medium width the side panel hides behind a button and the detail panel overlays the main area instead of squeezing it. Phone: UI-38.
- **UI-29** (must) Only the main area and the panels scroll; bars stay in place. The page never scrolls sideways at any width from 320 px up (a table, board or canvas scrolls inside its own box). Reading text and forms are at most 720 px wide.

React + MUI: the shell is your own layout components over the registry; do not use MUI `AppBar` colours (it paints primary). `useMediaQuery(theme.breakpoints.down('sm'))` is the phone test (`sm` = 600, `md` = 1024 in the theme).

## 4. Phone

Applies below 600 px and is checked at 390 × 844 with touch. This is what the ribbon becomes.

- **UI-30** (must) **Composition.** Top: **app bar** 48 px with a back or menu button when there is somewhere to go, the title (one line, ellipsis), and at most two icon buttons. Bottom: **bottom bar** 56 px. The command row, the app-bar tabs and the status bar are not shown. The main area fills the rest.
- **UI-31** (must) **Bottom bar.** At most five items, each an icon with a one-word label, each at least 44 px wide. Workspace and data shells: up to four commands marked `phone: 'bar'` for the current context, then **More**. While something is selected the bar shows that selection's commands and the app bar shows "Done". Simple tool: the bar holds its 2 to 5 sections and no "More"; with one section there is no bottom bar. Never a bottom bar of sections and a bar of commands together.
- **UI-32** (must) **More sheet.** "More" opens a bottom sheet with a search field on top and every command of the registry under its tab name as a heading. Nothing is lost: every command is in the bar or the sheet. The only exception is a command with `wideOnly` and a reason; it is listed in the specification.
- **UI-33** (must) **Targets.** With touch every control is at least 44 × 44 px with 8 px between neighbours (the shared classes do this through `--ui-control-*` and `--ui-target`). With a mouse the smallest target is 24 × 24 and buttons are 28, 32 or 36 high.
- **UI-34** (must) **No hover-only, no right-click-only, no drag-only, no shortcut-only.** Anything reached that way also has a visible control: a "..." button for a context menu, "Move to ..." for drag, a button for a shortcut, a visible label or help line for a tooltip. Hover styles sit inside `@media (hover: hover)`.
- **UI-35** (must) **Safe areas.** Bars add `--ui-safe-top` / `--ui-safe-bottom` padding (the shell classes do); nothing a person must read or press sits under the notch or the home indicator. Full-screen layers do the same.
- **UI-36** (must) Every page has `<meta name="viewport" content="width=device-width, initial-scale=1, viewport-fit=cover">`. Never `user-scalable=no` or `maximum-scale`: people may zoom.
- **UI-37** (must) **Typing.** Text fields are 16 px on a phone (`font: var(--ui-type-input)`), or the phone zooms the page. Give each field the right `type`, `inputmode`, `autocomplete` and `enterkeyhint`. Heights use `dvh`, not `vh`, and the focused field and the form's primary button stay visible above the keyboard.
- **UI-38** (must) **Layers.** On a phone a dialog fills the screen (title bar with a close button on top, its buttons full width at the bottom); a menu or popover becomes a bottom sheet; the side and detail panels become full pages with a back button. The system back gesture or button closes the top layer first, then leaves the view. One layer at a time: never a sheet over a sheet.
- **UI-39** (must) **Wide content.** A table becomes one card per row (UI-52). A board shows one column per screen and swipes sideways, with the column names as a row of chips to jump. A document, sheet or canvas opens fit-to-width, zooms with pinch and pans with one finger; its own toolbar is the bottom bar.

React + MUI: `Dialog fullScreen={isPhone}`; replace `Menu`/`Popover` with a bottom `Drawer` on a phone; `Tooltip` content must also exist as visible text or an `aria-label`.

## 5. Components

Use the class in brackets (vanilla) or the MUI component named in the note. Sizes come from tokens.

- **UI-40** (must) **Buttons** [`ui-btn`]. Four kinds: primary (`ui-btn-primary`, one per screen), default (outlined), quiet (`ui-btn-quiet`, in bars and rows), danger (`ui-btn-danger`, only on the confirming button of a destructive dialog). Label: a verb, sentence case, at most three words; "…" at the end when it opens something that asks for more. A disabled button stays focusable and its tooltip says why.
- **UI-41** (must) **Busy.** Any action that waits for the backend, a file or the network: within 100 ms the button gets `aria-busy="true"` and `disabled`, shows the spinner, changes its label to the "-ing" form ("Saving…", "Exporting…") and keeps its width. It returns to rest on success, or to rest plus an inline error (UI-50) on failure. A second press does nothing.
- **UI-42** (must) **Icons and icon-only buttons** [`ui-btn-icon`]. One icon set for the whole app, drawn as inline SVG with `stroke="currentColor"` so it follows the theme, 16 px in buttons and 22 px in the bottom bar. An icon-only button has an `aria-label` and a tooltip with the same words. The same icon always means the same command.
- **UI-43** (must) **Fields** [`ui-field`, `ui-input`, `ui-select`, `ui-textarea`, `ui-check`]. A visible label above the field (`<label for>`), optional help below in caption text, the error below in the error colour with `aria-invalid` and `aria-describedby`. A placeholder is an example, never the label. Validate when the person leaves the field or submits, not on every key. One column; group with a heading, not a box.
- **UI-44** (must) **Menus** [`ui-menu`, `ui-menu-item`]. `role="menu"`, arrow keys move, Enter runs, Esc closes and returns focus to the button that opened it. Items are verbs; a destructive item is last, after a divider. At most two levels. Phone: a bottom sheet (UI-38).
- **UI-45** (must) **Dialogs** [`<dialog class="ui-dialog">`]. Use one only when the person must decide or fill something before going on; otherwise use the page or a panel. Title says what it does ("Export pages"), body, then buttons right-aligned: cancel first, the primary action last and named by its verb, never "OK" or "Yes". Focus starts on the first field (or the primary button when there is none), is trapped inside, and returns to the opener. Esc and the close button cancel.
- **UI-46** (must) **Cards with status** [`ui-card`, `data-status`]. A status line (icon + word, `ui-status`) when the card has a state, the title, at most three lines of detail, then its actions. A card with a status gets the 3 px left edge in that status colour. The whole card is one target only when it has a single action; otherwise the title is the link and the rest are buttons.
- **UI-47** (must) **Status header** [`ui-status-header`, `aria-live="polite"`]. Only for an app with a long job or a state the person must act on (an export, a sync, a machine job). It shows, in this order: the state as icon + word, progress in words and a bar ("7 of 12 pages"), what is happening now, one primary button for the next step. One function decides the state word and the button from the app's state, and nothing else in the app shows a competing headline. It never drops the state word, the progress or the button; on a phone the rest moves to the details.
- **UI-48** (must) **Empty state** [`ui-state`]. A 56 px round icon, one sentence as a heading ("No file is open"), one line saying what to do, one primary button that does it. Never a blank area or "No data".
- **UI-49** (must) **Loading.** Under 300 ms show nothing new. Up to about 2 s: a spinner in the control that was pressed (UI-41), or skeleton shapes (`ui-skeleton`) where content will appear. Longer: progress in words with a number when one is known ("Reading page 7 of 40"), and a way to cancel. Content never jumps when it arrives: reserve its space.
- **UI-50** (must) **Errors** [`ui-inline-error`, `role="alert"`]. Shown next to the control or in the view that failed, never in a toast or a banner across the window. Three parts: one plain sentence saying what did not happen ("The export did not finish."), one thing to do as a button or link, and a closed "Details" holding the raw technical text. What the person typed or made stays.
- **UI-51** (must) **Toasts** [`ui-toasts`, `ui-toast`, `role="status"`]. Only to confirm something that already succeeded ("Copy saved"), one line, gone after about 3 s, bottom left (above the bottom bar on a phone). With an "Undo" it stays 6 s. Never for an error, a question or anything the person must read.
- **UI-52** (must) **Tables** [`ui-table` inside `ui-table-wrap`]. Header in caption size and secondary colour; numbers right-aligned with `ui-num`; row actions in a "..." menu in the last column; sort by pressing a header (`aria-sort`). Every `<td>` carries `data-label` with its column name: below 600 px each row becomes a card with the first column as its title and the others as "label: value" lines. A table with more than about six columns picks at most four for the phone card and shows the rest in the detail page.
- **UI-53** (must) **Lists and selection** [`ui-list`]. Rows are at least the target height; the selected row uses `--ui-action-selected` plus `aria-selected` or `aria-current`. Single press opens. Multi-select uses visible checkboxes, never a modifier key alone.
- **UI-54** (must) **Tabs** [`ui-tabs`, `ui-tab`]. `role="tablist"`, arrow keys move, the active tab has the accent underline and `aria-selected="true"`. Tabs switch views of the same thing; they do not start actions.
- **UI-55** (should) **Tooltips.** Label, shortcut, one line of help; 400 ms delay; never the only place a fact lives (UI-34).
- **UI-56** (must) **Destructive actions.** Prefer Undo (toast, 6 s) for what can be restored. Otherwise confirm in a dialog whose title names the thing ("Delete page 3?"), whose body says what is lost, and whose confirm button is `ui-btn-danger` with the verb ("Delete page"). Focus starts on Cancel.
- **UI-57** (must) **Saving.** One model per app, stated in the specification: either everything saves by itself and the status bar says "Saved 4:33 PM", or there is an explicit Save and unsaved changes are marked in the title and asked about before closing. Never both in one app.
- **UI-58** (must) **Files.** Opening and saving work in both homes: the system file dialog in the desktop app; a file picker button and a download in the browser. Drag and drop is an extra, with the button always present. On a phone the picker is the system one.
- **UI-59** (must) **Reuse.** If a shared class or component covers the need, use it unchanged. A new shared component, or a change to the shell, is made once for everyone, not per feature.

React + MUI: `Button` (`variant="contained"` only for the one primary), `TextField` with a real `label`, `Menu`, `Dialog`, `Alert severity="error"` for UI-50, `Snackbar` for UI-51, `Skeleton`, `Table`. Set heights, radii, the focus ring and touch sizes in the theme once.

## 6. Status colours

- **UI-60** (must) Six statuses and no seventh. Map every state of the app onto one:

  | Token name | Means | Typical words |
  |---|---|---|
  | `needsYou` | The person must act before things continue | "Needs you", "Needs a password", "Check this" |
  | `waiting` | Idle, paused, not started, waiting on something that is not the person | "Not started", "Paused", "Queued" |
  | `usage` | Held by a limit that lifts by itself (a quota, a cool-down, a locked resource) | "Out of usage", "Cooling down" |
  | `ok` | Done, saved, found, connected | "Saved", "Done", "Connected" |
  | `error` | Failed, not usable | "Failed", "Not found", "Offline" |
  | `running` | Work in motion | "Exporting", "Syncing", "Cutting" |

- **UI-61** (must) A status is always an icon and a word; the colour reinforces it. One icon per status, the same everywhere.
- **UI-62** (must) Use the five roles as named: `fg` for status text and icons on any surface; `bg` + `border` for a tinted chip or box; `solid` + `on-solid` for a bar, a left edge or a strong button. Set `data-status="<name>"` on a `ui-chip`, `ui-card`, `ui-status` or `ui-progress` and the class picks the roles.
- **UI-63** (must) Status colours are for status only: never for decoration, categories, branding or charts (UI-16). At most one `needsYou` thing competes for attention per screen; several are counted ("3 need you").

## 7. Typography

- **UI-65** (must) One `h1` per page (the page or document title), then `h2`, `h3` in order without skipping. Dense UI (bars, cards, tables, panels) uses `dense` and `label`; reading text uses `body`.
- **UI-66** (must) 12 px is the floor for anything a person reads; 16 px for text fields on a phone (UI-37).
- **UI-67** (must) Numbers that change or line up (costs, counts, times, table columns) use `ui-num` (tabular figures). Ids, paths and commands, where they are shown at all (UI-83), use `mono`.
- **UI-68** (must) Long text never breaks the layout: one-line labels end in an ellipsis and the full text is in a tooltip and the accessible name; free text wraps (`overflow-wrap: anywhere`). Test with a 60-character name.
- **UI-69** (should) No bold for whole paragraphs, no italics for emphasis in UI text, no underline except links.

## 8. Accessibility

- **UI-70** (must) Every control has an accessible name: a visible label, `aria-label` or `aria-labelledby`. Images that carry meaning have `alt`; decorative ones have `alt=""` or `aria-hidden="true"`.
- **UI-71** (must) Everything works from the keyboard: Tab order follows the reading order, Enter or Space activates, Esc closes the top layer, arrow keys move inside toolbars, menus, tabs and lists. No keyboard trap outside dialogs.
- **UI-72** (must) The focus ring (2 px `--ui-accent-fg`, set once) is never removed or hidden behind another element.
- **UI-73** (must) Contrast: text at least 4.5:1 on its background, icons and control borders at least 3:1. The tokens meet this when used for their role (UI-10); `--ui-text-disabled` is for disabled controls only, never for information.
- **UI-74** (must) Changes a person did not cause are announced: the status header `aria-live="polite"`, errors `role="alert"`, toasts `role="status"`, a busy button `aria-busy`.
- **UI-75** (must) Use the real element: `<button>` for actions, `<a href>` for navigation, `<label>`, `<table>`, `<dialog>`, `<nav>`, `<main>`, and `<html lang>`. A `div` with a click handler is a defect.
- **UI-76** (must) The page still works when the browser text size is 200% and when zoomed to 400% at 1280 px wide (it then uses the phone layout). Sizes that hold text grow with it: `min-height`, not `height`.
- **UI-77** (should) Do not rely on a gesture with no alternative: pinch has zoom buttons, swipe has a button or a menu item (UI-34).

## 9. Wording

- **UI-80** (must) Plain words a person outside software uses. Short sentences. Say what happened and what to do.
- **UI-81** (must) Sentence case everywhere: headings, buttons, tabs, menu items ("Add a page", not "Add A Page" or "ADD"). No forced upper case.
- **UI-82** (must) Buttons and menu items are verbs ("Export", "Delete page"); headings and tabs are nouns ("Pages"); a state is a word ("Saved"), not a sentence.
- **UI-83** (must) Nothing internal in the default UI: no database or object ids, slugs, enum names (`IN_PROGRESS`), file paths, stack traces, error codes, JSON, or words like "payload", "null", "invalid input". Raw detail lives only behind a closed "Details" (UI-50).
- **UI-84** (must) One word per concept. The specification's glossary fixes the words (for example "page", never also "sheet" or "slide" for the same thing), and every screen uses them.
- **UI-85** (must) Numbers before nouns with the right plural ("1 page", "3 pages"); the person's own clock and locale for dates and times ("4:33 PM", "Today", "12 March"); durations as "3 min"; sizes as "2.4 MB". Use `Intl` formatters.
- **UI-86** (must) An error message says what did not happen and what to do next ("The file could not be opened. It may be damaged. Try another file."). It does not blame the person, apologise or say "Oops".
- **UI-87** (must) No "please", no exclamation marks, no "successfully". "…" on a command means it asks for more before acting.
- **UI-88** (should) Use "you" and "your" for the person; the app does not call itself "I" or "we".

## 10. Motion

- **UI-90** (must) Three durations: `--ui-motion-fast` 120 ms (hover, press, a menu appearing), `-standard` 200 ms (a panel or sheet opening, a colour changing state), `-slow` 320 ms (a progress bar's width). Easing `--ui-easing`. Nothing longer.
- **UI-91** (must) Only three things may loop: a spinner, the pulse of a skeleton, and one mark on something that is `running` or `needsYou`. No decorative animation.
- **UI-92** (must) Under `prefers-reduced-motion: reduce` loops stop and transitions are instant (a feature's own animation needs the same media query).
- **UI-93** (should) Animate `opacity` and `transform` only. Nothing moves the content the person is reading.

## 11. Light, dark, system

- **UI-94** (must) Three choices: Light, Dark, System. System is the default and follows the device live. The theme is set before the first render and the choice is stored.
- **UI-95** (must) The choice is one control: an icon button in the app bar on a wide window, "Theme" in the More sheet (or in Settings) on a phone. It says the current choice in words.
- **UI-96** (must) Every screen is checked in both themes. Never assume a background: an icon, a border or a shadow that only shows on white is a defect.
- **UI-97** (must) Images and icons follow the theme (`currentColor`). Content that has its own colours keeps them in both themes and sits on a named content surface (UI-16).

## 12. Markdown, and test hooks

- **UI-98** (must) Any place the app edits or shows markdown (notes, descriptions, help, documents), mermaid diagrams included, follows `design:markdown`. Do not invent a second editor or renderer.
- **UI-99** (must) Test hooks: each feature's root has `data-testid="feature-<id>"`, each section link `data-testid="nav-<id>"`, each command control `data-cmd="<command id>"` wherever it is drawn (ribbon, bottom bar, More sheet, palette), and any other control a test presses has a `data-testid` in kebab-case that says what it is. Tests never select by visible text that may be reworded, or by a CSS class.

---
---

## Review

For reviewers. Look at what a machine cannot judge.

**How to look.** For every screen the change touches, look at four pictures: 1280 × 800 and
390 × 844 (touch), each in light and dark. At 390 px do the screen's main task from start to finish
with taps only.

**What to check, in this order** (stop at the first `must` you can prove and report all you saw):

1. Phone: the main task completes with taps only; nothing is cut off or scrolls sideways; the bottom bar and "More" reach every command (UI-29 to UI-34, UI-38, UI-39).
2. States: empty, loading, error and busy exist and read as this guide says (UI-41, UI-48 to UI-50).
3. One primary action; shared components unchanged; status as icon + word from the six (UI-01, UI-59 to UI-63).
4. Words: sentence case, verbs on buttons, nothing internal, one word per concept (UI-80 to UI-87).
5. Keyboard and names: reach and operate everything with Tab, Enter, Esc and arrows; the focus ring is visible (UI-70 to UI-75).
6. Both themes look right; no element assumes a background (UI-96, UI-97).
7. Markdown surfaces follow the markdown guide (UI-98).

**How to report.** One finding per defect, starting with the rule id, then where, what you saw and
the one fix:

> UI-33: "Rotate" in the page list is 28 px high at 390 px wide (screenshot 04-pages-phone.png). Fix: use `ui-btn` without `ui-btn-compact` so it takes the touch height.

**How strict.**

- Review of a change: a broken `must` rule in the UI the change touched is sent back with the id. A `should` goes in the summary only. A defect in UI the change did not touch is not its problem.
- Acceptance of a whole app: **major** when a person cannot finish a promised task on a phone or with the keyboard, cannot read something (contrast under 3:1, text under 12 px, text cut off), can lose work without a confirmation, or meets internal text in place of a message (UI-83 in an error). **Minor** for every other broken rule.
