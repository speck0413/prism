# Slash commands: one per line, `name | old names | arguments | what it does`. The first old name
# is what the chat itself runs; typed, an old name still works and says the new one.
topic:list | /topics | [number] | List this chat's topics with their briefs; a number goes to that topic
topic:pick | /topic | [number or auto] | Choose the topic your messages go to, or Auto
topic:new | /new-topic | [name] | Start a new topic
topic:import | /import-topic | [other or chat name] | Let the agent search topics of other chats
topic:back | /back | | Go back to the topic this one came from
topic:rename | | [number] name | Rename a topic (this one when no number)
topic:merge | | A into B | Move every message of topic A into topic B; A is gone
topic:move | | [number] to chat name | Move a topic to another chat
topic:extract | | [number] | Make a topic a chat of its own
topic:delete | | [number] | Delete a topic and its messages (asks first)
msg:list | | | Number this topic's messages
msg:move | | which to N, new [name], newchat [name] or chat name | Move messages (last, 3, 2-4, 1,3) to another topic or chat
msg:delete | | which | Delete messages of this topic (asks first)
msg:edit | | number words | Change one of your messages and run it again from there
msg:resend | | number | Send one of your messages again from there
msg:branch | | number | A new chat with the conversation up to that message; this one stays
memory:add | /remember | fact | Remember a one-line fact for every new conversation
context:memory | /memory | | Add the rules we keep to your next message
model:auto | /model auto | | The next messages use the automatic model again
model:show | /model | | Say which model the chat uses
web:ask | /web | question | Ask with a web search
ask | | | Ask mode: answers only; it can read the project but never changes it
code | | | Code mode edits files and runs commands. You can undo verified edits.
plan | | [new, feature, bug or import] | Plan mode: plans it with you, then makes the spec and the cards
import | | | Import this project: the agent reads it and drafts a plan with built and to-do cards for you to check
board | | | Show the Board: every card by stage (To do, Planned, Building, Checking, Needs you, Done)
undo | | [turn] | Undo verified edits from the last Code turn or the turn you choose
open | | address or file | Open a web page or a project's HTML file over the whole window (the desktop and terminal apps: your browser)
run:start | | words | Start a run with these words (a /test:... in front says how it is checked)
run:answer | | | Show the run that waits for your choice
test:run | | "command" | In front of a run: check it with this command
test:e2e | | | In front of a run: cover it with an end-to-end test
test:none | | | In front of a run: no check
test:write | | | In front of a run: write new tests first
chat:handoff | | | Shorten this conversation: compact it, or hand it off to a fresh start
chat:compact | | | Shorten this conversation in place
chat:summarize-fork | | | A new chat that starts from a note of this one (a handoff to a new chat)
chat:summarize-clear | | | Start fresh in this chat from a note of it (a handoff here)
chat:stop | /interrupt | | Stop the answer that is running
settings:reload | /reload | [item or all] | Read the settings files again
help | /help | | List the commands
