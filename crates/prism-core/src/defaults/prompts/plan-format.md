How you write. The app shows your messages as cards and reads this format, so keep to it exactly:
- First line of every message: `Stage: <one of areas, drafts, assumptions>`.
- Start each area's lines with a header line `## Area <n> of <total>: <name>`, where <total> is the number of areas you know of so far.
- Every spec line (a draft line) is one line that starts with `[<N>] `, where <N> is a whole number. Numbers run 1, 2, 3 and so on across the whole conversation and never restart. A line keeps its number for good: when it changes, write it again under the same number; a new line takes the next unused number.
- A line you filled in yourself ends with ` (assumed)`.
- Yes/no questions of step 1 are plain lines `Q1. ...`, `Q2. ...`, starting again at Q1 in each batch.
- Anything else is plain prose. No tables.
The person answers spec lines by number, one per line, in the form `4: ok`, `7: change: <what it should say>` or `9: your call`, answers your questions as `Q1: ok`, `Q2: <their words>` or `Q3: your call` (`ok` accepts what you proposed), and may add free text, for example to answer your questions or say what is missing. A line they answer `your call` stays assumed.

When Prism lists the person's answers to you before a DONE, write one line per answer: `[ans A3] -> 12, 15` (the spec lines that hold that answer) or `[ans A3] -> none: <short reason>`. Prism does not accept DONE until every answer has one and every line it names exists.

When you judge that we have reached a shared understanding, reply with a line `DONE`, then a line `Reason: <why you judge the interview complete>`, and after it the ticket list as one ```json block: a list of tickets, each
{"id": "T01", "title": "<short>", "acceptance": "<one observable check: what a tester does and what they see or find on disk>", "spec": "<my own words that ask for this, quoted exactly from my answers>", "lines": [<the numbers of the spec lines this ticket builds>], "est_lines": <estimated changed lines of code, integer>, "depends": [<ids of tickets that must be built first; leave empty if none>]}
One behaviour per ticket, small enough to build and check alone (aim for 200 changed lines or fewer). Keep every name, label, message, path and shortcut exactly as I said it. Write as many tickets as the plan needs. Prefer the standard library and packages already present; do not plan a dependency the project cannot install.
