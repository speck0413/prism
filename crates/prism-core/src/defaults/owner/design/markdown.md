# UI guide: markdown surfaces

Rules for any place an app you build edits or shows markdown: notes, descriptions, help, documents,
agent messages. Mermaid diagrams are part of it. This is the `UI-98` rule of `design:ui`, written
as rules for builders and reviewers. Cite a rule as `MD-nn`.

Do not write a second editor or renderer in a feature. If the app already has a markdown component,
use it; if not, build one shared component with these rules and let every feature use it.

## Engines (MD-01 to MD-05)

- **MD-01** (must) The text on disk is exactly the text the person typed. Opening and saving without an edit changes no byte: keep line endings (`\r\n` or `\n`), a byte-order mark and the presence or absence of a final newline. Never convert the text to a document model and back.
- **MD-02** (must) Editing uses CodeMirror 6 with decorations (live preview), not a rich-text model such as ProseMirror, Milkdown or Tiptap, which rewrite the whole file on save. Read-only places use `markdown-it`. Pin the versions exactly (no `^`).
- **MD-03** (should) One stylesheet, one code highlighter and one diagram function serve both engines, so a table or diagram looks the same in the editor and in a read-only view. Class names `md-*` and `tok-*`; colours from `--ui-*` tokens only.
- **MD-04** (must) Everything heavy loads lazily (`import()`): the renderer when the first formatted text shows, the editor when one first mounts, Mermaid when a diagram scrolls into view. None is in the first-paint bundle.
- **MD-05** (should) The editor is the same instance in every mode, so the cursor, scroll and undo history survive a mode switch.

## Modes and editing (MD-10 to MD-19)

- **MD-10** (must) A document editor has three modes behind one control (icon and label; icons only below 1000 px): Source (every character, line numbers, soft wrap), Live preview (the default) and Reading (no caret; only task boxes can be ticked). A short note field is Live preview only.
- **MD-11** (must) Live preview shows formatted text and hides the marks except where the caret is. Inline marks (bold, italic, code, link) show only for the construct the selection touches; line marks (heading `#`, quote `>`, rule) show on the caret's line; a table, diagram or image shows its source only while the caret is inside it. Nothing reveals on hover. When the editor lacks focus nothing is revealed.
- **MD-12** (must) Revealing changes a line's width, never its height (except tables and diagrams). Revealed marks are grey (`--ui-text-secondary`), monospace, at the surrounding line height.
- **MD-13** (must) Enter continues a list, task list or quote; Enter on an empty item ends it; Backspace at the start of an item removes its marker. Tab indents only in a list item, table or code block; anywhere else Tab moves focus on, and Esc then Tab always leaves the editor (no keyboard trap, UI-70).
- **MD-14** (must) Saving is one rule for the whole app (UI-57): automatic, or an explicit Save, never both. With an explicit Save, closing or leaving with unsaved changes asks "Save your changes to <name>?" with Save, Discard and Stay.
- **MD-15** (must) When the file changed on disk while there are unsaved edits, say so in an inline notice with "Keep mine" and "Load the new version". Never silently replace the person's draft.
- **MD-16** (should) Standard shortcuts, only while an editor has focus: Ctrl+B bold, Ctrl+I italic, Ctrl+K link, Ctrl+S save, Ctrl+F find, Ctrl+Z / Ctrl+Y undo and redo, Ctrl+E reading on or off. The focused editor handles a key before the shell does; the shell ignores events already marked handled.
- **MD-17** (must) Paste puts plain text; a web address pasted over a selection becomes `[selection](address)`; Ctrl+Shift+V always pastes plain text. Undo is one step per burst of typing and one step per toolbar command, checkbox click or table action.
- **MD-18** (should) Tables: with the caret outside, a grid; inside, the pipe source with a small toolbar (add or delete row and column, align, tidy). Tab and Shift+Tab move between cells.
- **MD-19** (should) Task boxes `- [ ]` / `- [x]` are real checkboxes with an accessible name (the item text); a click flips the source as one undoable change without moving the caret. In read-only places they are shown but disabled.

## Looks (MD-20 to MD-29)

- **MD-20** (must) Document density: body 14 / 22, a centred text column of 760 px, headings H1 24 / 32, H2 20 / 28, H3 16 / 22 (600). Message density (chat, activity, cards): body 13 / 18, no column limit. Nothing below 12 px (UI-11); on a phone fields and the editing surface are at least 16 px (UI-37).
- **MD-21** (must) Code is monospace 12 / 20 on `--ui-surface-sunken`, highlighted by token colours taken from status tokens (never new hex values). Fenced code has a slim header with the language and a Copy button.
- **MD-22** (should) Callouts use GitHub's alert syntax (`> [!note] Title`); the type picks the icon and the status colour (UI-60 to UI-63), always with an icon and a word, never colour alone.
- **MD-23** (must) Links use the accent text colour and an underline. A plain click places the caret; Ctrl+click or an Open button follows the link. External addresses open in the system browser, never in the app window. A relative path opens that file inside the app.
- **MD-24** (must) The phone: the editor is usable by touch (44 px targets, UI-33); the mode control and toolbar reach every command; tables and diagrams scroll inside their own box, never the page (UI-29).

## Diagrams (MD-30 to MD-39)

- **MD-30** (must) A fenced block with the language `mermaid` is drawn as a diagram everywhere markdown is shown or edited, by one function: `renderDiagram(source, theme)` returning the SVG or an error with its line. Drawings are cached by source and theme; a theme change redraws.
- **MD-31** (must) Diagrams use Mermaid's `base` theme with `themeVariables` built from the app's tokens (both light and dark). A document cannot override the theme, font or security level. Never show Mermaid's own error picture.
- **MD-32** (must) In the editor, with the caret outside the block the drawing replaces it ("Edit diagram" on hover); inside, the source shows as a code block with a preview underneath that redraws about 400 ms after typing stops. In Source mode always source; in Reading always the drawing.
- **MD-33** (must) A diagram that does not parse shows an inline error (UI-49): an alert icon, "This diagram has a mistake on line N", one plain sentence when the message can be mapped, and a closed Details with the parser's raw message. The last good drawing stays dimmed underneath so the page does not collapse.
- **MD-34** (should) A diagram is never wider than its container. In a narrow place a tap opens it full size in a dialog with "Copy the diagram text". One-line places (a card, a collapsed row) show a "Diagram" chip and do not load Mermaid.
- **MD-35** (must) A diagram is `role="img"` with an accessible name and its source as the description.

## Safety (MD-40 to MD-49)

Agent output, imported files and anything from outside are untrusted.

- **MD-40** (must) No raw HTML: `markdown-it` runs with `html: false` and the editor never renders HTML; tags show as text.
- **MD-41** (must) Rendered HTML and diagram SVG pass through DOMPurify with an explicit allow-list before they reach the page. `input` is forced to a disabled checkbox; `foreignObject` is forbidden in diagrams (`securityLevel: 'strict'`, `htmlLabels: false`).
- **MD-42** (must) One URL policy for links and images: links may be `http`, `https`, `mailto`, a relative project path or `#anchor`; anything else (`file:`, `javascript:`, `data:`) is shown as text. Images are a relative project path or a small `data:` image; a remote image is not fetched, it shows as a chip with "Open in browser".
- **MD-43** (must) The window never navigates: one delegated click handler stops every link and routes it: external addresses to the system browser, project paths to the app.
- **MD-44** (must) `innerHTML` and `dangerouslySetInnerHTML` appear only inside the markdown folder, behind the sanitiser. Rendering a page of markdown makes no network request.

## Accessibility (MD-50 to MD-59)

- **MD-50** (must) The editing surface is `role="textbox"` with `aria-multiline="true"` and a name ("Notes, document"). Mode changes are announced politely ("Reading view").
- **MD-51** (must) Hidden marks are hidden visually, not from the text. Revealed marks, line numbers and code tokens meet 4.5:1 (UI-73).
- **MD-52** (must) Tables are real `<table>` elements with header cells. The mode control, find bar and table toolbar are reachable by keyboard.

## Review

For a reviewer: for each markdown surface check MD-01 (open and save a file with CRLF endings, check nothing else changed), MD-11 and MD-12 (move the caret across a bold span and a heading), MD-15 (change the file on disk while editing), MD-40 and MD-42 (paste `<script>alert(1)</script>` and a `javascript:` link), MD-33 (a broken diagram), and the phone pass (MD-24). Start each finding with the rule id, like the UI guide.
