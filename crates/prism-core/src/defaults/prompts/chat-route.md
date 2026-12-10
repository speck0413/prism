Rate the new message of a chat. For each trait answer yes or no:
- cross_file: the work spans several files, or a rule defined in one place and used in another.
- multi_defect: debugging more than one fault, or a fault whose cause is not where it shows.
- concurrency: threads, interrupts, timing, locks, low-level firmware or hardware.
- design: designing a system, an API, a schema or a long plan.
- repeated_failure: the user says an earlier answer or fix did not work.
- changed: the new message starts a different subject from the recent messages.
{{#recent}}

Recent messages of the user:
{{recent}}
{{/recent}}

Facts: {{facts}}

New message:
{{message}}

Most messages have none of these traits; when unsure, answer no.
Reply with one line exactly like this:
TRAITS: cross_file=no multi_defect=no concurrency=no design=no repeated_failure=no changed=no
