{{#mission}}
{{mission}}

{{/mission}}
Build this card of the plan: {{title}}
{{#spec}}

{{spec}}
{{/spec}}
{{#acceptance}}

It is done when: {{acceptance}}
{{/acceptance}}
{{#card}}
Add or extend a test for it in the project's tests (un-skip the test for {{card}} in its own file, the one named for {{card}}; change no other existing test file; if the project keeps a list of its tests (a mod.rs, an __init__.py), you may add one line to it for your new test file and change nothing else in it), and make the project check pass.
{{/card}}
