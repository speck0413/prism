H="harness task add"
$H "Apply the house style" --body "harness design kit assets in place (tokens, base, shell); app frame follows the shell
harness ui-check passes" --workflow standard --milestone "Editor" --review none --model sonnet --ui
$H "Folder editor: server, file tree, tabs, quick-open, autosave" --body "node server.js --root <dir> --port <p> (Node built-ins only) serves the UI; 'Files' tree shows nested folders and files; click opens a tab named by file; Ctrl+P 'Go to file' filters, Enter opens first match; editor fills window; non-markdown files get syntax highlighting only
Typing autosaves to disk within 1s; Ctrl+N asks a name and creates a file, F2 renames the open file; Margin creates nothing else in root and keeps its settings outside the root
Light/dark themes; at 390px no horizontal scroll; shortcuts other than Ctrl ones never fire while typing in a text field" --workflow standard --milestone "Editor" --review light --model sonnet --ui
$H "Markdown Live preview, Source/Reading modes, wiki links, todo checkboxes" --body "Markdown opens in one editor in Live preview (marks hidden except at cursor, MD-10/MD-11); 'Mode' control has Source, Live preview, Reading; Reading has no caret and only task checkboxes are clickable
[[Wiki links]] clickable in Live preview and Reading; click opens the note, creating it with no prompt if missing
'- [ ]'/'- [x]' render as checkboxes; clicking toggles it in the file" --workflow standard --milestone "Editor" --review full --model sonnet --ui
$H "Notes features: Backlinks, Tasks view, daily note, Search, help" --body "'Backlinks' panel lists notes linking to the open note, click opens; 'Tasks' view lists open todos from all files grouped by file, click jumps to line, due:YYYY-MM-DD sorts by date and marks overdue
Ctrl+D opens/creates today's YYYY-MM-DD.md in root; Ctrl+F searches all files in a 'Search' panel; '?' shows help overlay listing shortcuts (not while typing in a text field)
Works in light/dark and at 390px with no horizontal scroll; run the app and verify end to end" --workflow standard --milestone "Notes" --review full --model sonnet --ui
harness task list 2>&1 | tail -8