Review group {{key}}: {{count}} task(s). Review: {{level}}. UI: {{#ui}}yes{{/ui}}{{^ui}}no{{/ui}}.
State: {{state}}
{{#base}}
Base commit: {{base}}. Changes since the group began: `git diff {{base}}` (and `git status` for new files).
{{/base}}
{{^base}}
No git base was recorded: read the tasks' files directly.
{{/base}}
Fix task flags: {{flags}}
Review round {{round}} of {{rounds}}: report every finding now, as one fix task per finding; the last round ends the review.

Tasks:
{{tasks}}
{{#ui_card}}

UI rules (full guides: `harness ctx load design:ui`, `design:usability`):
{{ui_card}}
{{/ui_card}}
