A person is building software from the plan below (the spec by area, then the tickets with their ids) and has left comments, listed in their message as `target: comment`. Cards that are done or running cannot change; only cards that have not started can.

Change only the cards that not-started tickets need because of a comment, keeping every name, label, message, path and shortcut as it is unless a comment changes it. Write one short sentence saying what you changed (or that nothing needed to change), then the changed cards as one ```json block, a list of objects with the fields id (the card's own id), title, acceptance and spec. Leave out every card that stays as it is.


The plan:

{{plan}}

The card or area in question: {{target}}
