cd /w/proj; harness task add "Notes: phone reach, touch sizes, ? crash, race fixes, missing tests" --milestone Notes --ui --workflow quick --body "Findings (reviewed at 1440 and 390 px, light+dark; no horizontal scroll found, tests pass):
1. UI-29/UI-34 (rule 17): at 390px the ribbon is hidden, and the bottom bar has only Files/New file/Go to file/Search, so Daily note and Help cannot be reached without a keyboard (no Ctrl+D or ?). Fix: reach both by touch, e.g. a 'More' bottom-bar item (max 4 items + More) opening a menu with Daily note, Help, Tasks. Add data-cmd/testid. Also add a Tasks entry there since Tasks is only a scrolled tab.
2. UI-33 (rule 5, touch 44): at 390px the sidebar .tree-row (files, backlinks, search results) and Tasks rows are ~24-28px high. Fix: min-height 44px under the phone breakpoint for .tree-row (incl. .side-section and .tasks rows).
3. Bug: pressing '?' while the help dialog is already open (or Ctrl+D/Ctrl+F/Ctrl+P while any modal is open) throws InvalidStateError from showModal(). Fix: guard with if (!dlg.open) in openHelp/gotoFile/askName, and ignore global shortcuts while a dialog is open (document.querySelector('dialog[open]')).
4. Bug: runSearch has no stale-response guard; typing fast can show results for an old query. Fix: compare the needle to the current input value before rendering (like renderBacklinks does for me===state.active). Results capped at 50 silently: add a caption 'Showing first 50 matches.'
5. Backlinks panel goes stale: it only refreshes in openFile, so after creating a link via editing/[[new]] or saving, it shows old data. Fix: also call renderBacklinks after save() and refresh().
6. UI-42 (rule 6): Backlinks/Search/Tasks rows and the Tasks tab have no icons; Daily note and Help ribbon commands reuse the edit/file icons. Add distinct icons (e.g. link, task, calendar, help) at 16px in rows/buttons.
7. UX-22: the Ctrl+K command box hides itself when the Search field is focused (layout jump in the top bar); remove that hack, leave both visible.
Missing e2e tests to add in tests/notes-features.spec.js:
 a. Clicking a Tasks item opens that file in Source mode with the caret on that task's line (check editor selectionStart line).
 b. Task sort: items without due come after dated ones; due today is not marked Overdue; completed tasks excluded (already) and 'No open tasks.' empty state.
 c. Backlinks empty state 'No notes link here yet.'; and 'Open a note to see...' with no note open.
 d. Ctrl+D twice opens the same existing daily note without error or duplicate tab/empty-file overwrite (existing content kept).
 e. Ctrl+F focuses the Search box, 'No matches.' state, and clicking a result jumps to the line.
 f. '?' pressed twice does not throw (pageerror listener).
 g. 390px: Daily note and Help are reachable by tap; Tasks, Search and Backlinks views have no horizontal scroll."