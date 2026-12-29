# Postmortems browser coverage

The production-page browser suite runs without a OneUptime server:

```bash
cd packages/E2E
npm run test-postmortems-ui
```

`Postmortems/Fixture/server.js` bundles the real **Incidents → Postmortems**
list, an incident's **Postmortem** page, **Incidents → Action Items** and
**Incidents → Settings →
Postmortem Statuses** with the Dashboard's esbuild config, Tailwind, theme and
font, over in-memory records, each page beside its real side menu. Only
ModelAPI data access and the user's permission snapshot are replaced, and
every status move the pages send is recorded and kept, so the tests check what
was sent as well as what was drawn, and the counts and rows follow a move.

It covers the list: a tile per status counting the postmortems in it, a tile's
click listing only those and a second click listing them all, a row's status
moved from its pill (and a move the server refuses put back with the reason),
**Change Postmortem Status** for several rows at once with archived statuses
never offered, a viewer who reads statuses but cannot move them, a project with
no incidents yet, a phone-width screen (tiles without captions), a tablet (two
tiles to a line, each caption whole), dark mode and German (the rows fit the
card at 1280px), the title taking the room a fitting table has, and a refused
move's reason wrapping inside its row. On the incident's page, the postmortem written together (#12070): the
status, owners and the facts it is written from (severity, when it started,
time to acknowledge and to resolve, how long it lasted) at the top of the
card; the live postmortem in the real editor, over an in-memory copy of the
server's shared document (`Fixture/LiveDocument.js`, in place of the
realtime connection); the comment threads beside it, the one on words
highlighted in it; **Version History** comparing a version with the
postmortem now and restoring one; and, while nothing is written, **Start
with**'s Postmortem Sections, Apply Template and Generate with AI as white
bordered buttons, and no discussion beside it until **Comments** asks for
one. Selected words bring the menu over them (bold, italic, strikethrough,
code, link, Comment) in place of a toolbar. A link (#13701): a click shows the
card under it, whose address opens it in a new tab, cut loose from the page,
beside **Edit Link** and **Remove Link**; Ctrl+click (⌘+click on a Mac), a
middle click or Alt+Enter opens it at once; a viewer opens it with a click.
`collaborator=bob` has Bob Jones join: his picture shows
beside the save status, his cursor in his colour with his name, and the
sentence he types arrives as he types it. Words selected and **Comment**
pressed open a thread on them; `@` lists the project's people; `/` lists the
blocks, the incident's timeline first, which goes in as a table of its state
changes and notes. A viewer (`role=viewer`) reads it all, View only, with no
toolbar. **Add owners**, beside the owners or beside "No owners yet."
(`owners=none`), opens the Add owners list right there: a pick writes the
incident's owner row, the card names it at once and the list stays open;
`fail=owner-add` says why in the list; the list is whole on a phone. The
status moves from its pill, and the page fits a phone, dark mode and German.
**Full Screen** (#12705) puts the postmortem alone over the window, under a
bar that names the incident and keeps who is there, the saving, the comments
and the **⋯**: what is typed full screen is saved for everyone; Esc typed in
the postmortem brings it back to the page, the caret still in it, and an Esc
that closes the `/` list or the **⋯** does only that; **Exit Full Screen**
hands the focus back to **Full Screen**; the page behind is covered and
inert; the comments stay beside the postmortem as it scrolls; the words
being read stay where they were on the screen, going in and coming out; a
viewer reads it full screen too; and it fits a phone and dark mode.
The action items under it (#16786, `items=1`): each item's priority as a quiet
pill and the way to its ticket in a new tab, a long address cut to its line on a
phone too; **Edit Action Item** picking a priority and taking the ticket's
address, a ticket's number alone refused with what an address is; and
**Incidents → Action Items** (`page=items`), by due date and, on the first click
of **Priority**, the high ones first.

`note=long` is a postmortem of some 22 pages with 200 threads on its words
(`threads=<n>` for another number), for what shows only on a long one
(#16271). Beside it the comments scroll along: read all the way down and
back up, in the page and full screen, the threads of the text on screen are
in view and marked, no thread is drawn anew for it, and **N threads above**
and **N threads below** count the others and go through every one of them, by
mouse and by keyboard. A wheel over the comments, a reply half written and a
thread pressed leave them where they are until the postmortem is scrolled
again; words commented deep in the text open their thread beside them; and
Bob Jones answering, resolving and pasting further up
(`window.__fixture.bob`) moves nothing that is being read. Someone who asked
for less motion sees the comments change once, when the postmortem has come
to rest; a wheel over a short discussion scrolls the postmortem; and with no
room beside it, on a laptop's half window or a phone, the comments are under
it, neither marked nor counted.

On the settings page: the statuses in order
with what each counts as, the built-in ones marked on their name's line, a
status of the project's own and an archived one.

Screenshots are saved under `output/playwright/postmortems-ui/` at the
repository root: `list.png`, `list-not-started.png`, `row-status-menu.png`,
`bulk-dialog.png`, `list-empty.png`, `list-phone.png`, `list-dark.png`,
`list-german.png`, `tab-written.png`, `tab-live-collaboration.png`,
`tab-selection-menu.png`, `tab-link-card.png`, `tab-comment.png`,
`tab-mention.png`,
`tab-slash-menu.png`, `tab-history.png`, `tab-full-screen.png`,
`tab-full-screen-slash-menu.png`, `tab-full-screen-scrolled.png`,
`tab-full-screen-phone.png`, `tab-full-screen-dark.png`,
`tab-long.png`, `tab-long-full-screen.png`, `tab-long-phone.png`,
`tab-long-dark.png`, `tab-long-full-screen-dark.png`,
`tab-empty.png`, `tab-phone.png`, `tab-dark.png`, `tab-german.png`,
`tab-owners-add-list.png`,
`tab-owners-added.png`, `tab-owners-add-list-phone.png`, `action-items.png`,
`action-item-edit.png`, `action-items-list.png` and their other views (`-phone`,
`-dark`, `-german`, `-persian`), `settings.png` and
`settings-custom.png`. The records in them
are made up. These screenshots verify the production UI; they do not
demonstrate database persistence or the moves the server makes on its own,
which the Common suites cover.

The fixture listens on port 4447; set `POSTMORTEMS_FIXTURE_PORT` to use
another one.
