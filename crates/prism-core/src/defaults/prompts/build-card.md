Build this card of the plan: {{title}}
{{#spec}}

{{spec}}
{{/spec}}
{{#acceptance}}

It is done when: {{acceptance}}
{{/acceptance}}
{{#card}}
Add or extend a test for it in the project's tests (un-skip the test for {{card}} in its own file, the one named for {{card}}; change no other existing test file, and add no line to an existing list of tests such as a mod.rs or __init__.py: a card's test is a file the runner finds by itself), and make the project check pass.
{{/card}}
