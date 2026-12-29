# Chat notification rules browser coverage

The production-page browser suite runs without a OneUptime server:

```bash
cd packages/E2E
npm run test-chat-rules-ui
```

`ChatRules/Fixture/server.js` bundles the real **Incidents → Workspace →
Slack** and **Monitors → Workspace → Slack** pages with the Dashboard's
esbuild config, Tailwind, theme and font, over in-memory records. Only
ModelAPI and API data access and the user's permission snapshot are replaced,
and every rule the page saves is recorded, so the tests check what was sent as
well as what was drawn. A request the fixture does not answer fails the test.

It covers **Description in Messages**, how much of a record's description a
rule's messages show: folded under **More fields** at the end of the
**Updates** step, and of **Destination** for a monitor's rule, which has no
**Updates** step; the folded line naming a pick other than the full
description; the pick sent with the rule, and none sent for the full
description; a saved rule opened on its pick and set back; what the rule's card
and the form's summary say of it. The form is drawn at 1280 and 390 pixels,
light and dark, and in German, Japanese and Persian.

The page's address says which product's page is drawn, as in the Dashboard.
`?lang=de`, `ja` or `fa` draws it in that language, and `?theme=dark` in dark
mode.

Screenshots are saved under `output/playwright/chat-rules-ui/` at the
repository root. The records in them are made up. They verify the production
UI; what a message then says in each chat product is covered by the Rust
suites (`ou-notifications`, `record_channels`).

The fixture listens on port 4923; set `CHAT_RULES_FIXTURE_PORT` to use another
one.
