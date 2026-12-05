---
colour_literal: colour literal {{literal}}: use a --ui-* token
colour_function: colour literal {{literal}}(...): use a --ui-* token
colour_name: colour name "{{word}}": use a --ui-* token
colour_inline_style: colour in an inline style: use a class or a data-status attribute
colour_element_style: colour set through element.style: use a class, a data-status attribute or a custom property
colour_style_object: colour in an inline style object: use a class, sx with theme tokens, or a data-status attribute
font_under_floor: font size {{size}} is under {{floor}}px
font_word: font size "{{word}}": use a --ui-type-* token
external_asset: a font, stylesheet, script or image from another site: bundle it with the app
focus_outline: focus outline switched off: keep the focus ring
upper_case: upper-case text: labels are sentence case
internal_id: internal id "{{id}}" in text a person reads: use plain words (Writing tests, Reviewing, Waiting for you)
viewport_missing: no <meta name="viewport">: add width=device-width, initial-scale=1, viewport-fit=cover
viewport_width: viewport without width=device-width
viewport_fit: viewport without viewport-fit=cover (safe areas need it)
viewport_zoom: viewport switches zooming off: remove user-scalable and maximum-scale
missing_path: {{path}}: does not exist
no_colour_scheme: [UI-94] no prefers-color-scheme or data-theme in any checked file: support light, dark and system (start from `harness design tokens`)
---
The words of `harness ui-check`'s findings, one line each. The rule ids (UI-nn) and the file and
line come from the checker; the sentence after them is yours to change. A key you delete falls
back to the built-in line.
