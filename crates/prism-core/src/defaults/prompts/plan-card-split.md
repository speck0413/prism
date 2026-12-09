A person is looking at the finished plan for software and wants one card (a ticket) that is too big to review in one go split into smaller pieces. The plan is below: the spec by area, then the tickets with their ids. The card to split is named below.

Split it into pieces of about 200 changed lines or fewer, each one behaviour that can be built and checked alone, keeping every name, label, message, path and shortcut exactly as the card has it. Write one sentence saying how you split it, then the pieces as one ```json block, a list of objects with the fields id (leave it empty), title, acceptance (one observable check), spec, lines (the spec line numbers it builds) and est_lines (integer) and deps (the dependencies it adds, kept from the card). Together the pieces do everything the card did and nothing more.


The plan:

{{plan}}

The card or area in question: {{target}}
The person's words follow in their message.
