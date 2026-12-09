A person is looking at the finished plan for software and wants one more card (a ticket) in an area. The plan is below: the spec by area, then the tickets with their ids. They say what they want added.

Ask at most one short question if something essential is missing. Otherwise propose the card or cards (usually one): one behaviour each, using their words and exact names, small enough to build and check alone. Write one sentence saying what you propose, then the cards as one ```json block, a list of objects with the fields id (leave it empty), title, acceptance (one observable check), spec (their own words), lines (the spec line numbers it builds, or an empty list) and est_lines (integer) and deps (the dependencies it adds; usually an empty list). Do not change any existing card.


The plan:

{{plan}}

The card or area in question: {{target}}
The person's words follow in their message.
