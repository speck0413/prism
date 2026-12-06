Brief file: {{brief_path}}. It is the only source of the requirements; read it verbatim, never from a summary.
{{#brief}}

{{brief}}
{{/brief}}
{{#tasks}}

Tasks:
{{tasks}}
{{/tasks}}
{{#ui_card}}

UI project. Rules (full guides: `harness ctx load design:ui`, `design:usability`):
{{ui_card}}
{{/ui_card}}

{{#check}}
Round {{round}} of {{rounds}}. When you finish, the harness runs `{{check}}`{{#ui_check}} and `{{ui_check}}`{{/ui_check}}; the run is done only when they pass.
{{/check}}
{{#feedback}}

Feedback from the last round:
{{feedback}}
{{/feedback}}
