# Postmortems

A postmortem is the write-up after an incident: what happened, why, what it cost your users and what changes now. In OneUptime you write it on the incident itself. Your team writes it together: everyone who has it open sees each edit as it is typed, and can comment on its words and mention the people it needs. It can start from your own template or from a draft by OneUptime AI, and it can be published on your status page as the incident's closing update. Every postmortem has a status too, and **Incidents → Postmortems** lists every incident's postmortem, so you can see which are still owed.

:::cards
- [Write a postmortem](#write-a-postmortem): On the incident's Postmortem page, together and live.
- [Comment and mention people](#comment-and-mention-people): Discuss its words, and bring in the people it needs.
- [Version history](#version-history): Every earlier version, to compare and restore.
- [Start from a template or an AI draft](#start-from-a-template-or-an-ai-draft): Your outline, or one OneUptime AI fills in.
- [Publish it on your status page](#publish-it-on-your-status-page): Show it to customers, and tell subscribers once.
- [Track where each postmortem stands](#track-where-each-postmortem-stands): Not Started, Draft, Completed, or a status of your own.
- [See every postmortem](#see-every-postmortem): Filter by owner, severity and status to find the ones still owed.
- [Track action items](#track-action-items): What the team will do, who owns each, and what it became.
- [Postmortems of episodes](#postmortems-of-episodes): One write-up for a group of incidents.
:::

## How a postmortem comes together

A postmortem has three parts, all on the incident: what it says, which your team writes together and OneUptime keeps as the incident's postmortem note, in Markdown; its attachments, such as screenshots and reports; and whether it is on your status page. They are on the incident's **Postmortem** page, under **Investigation** in its side menu. What it says is on the **Postmortem** card, with its comments and its earlier versions; its attachments and the status page are on the **Publishing** card under it. A postmortem also has a status, which says how far it has come, and owners: the incident's owners.

```mermaid title="From a resolved incident to a published postmortem"
flowchart TB
    R["The incident is resolved"] --> A["OneUptime AI drafts it,<br/>when drafts are on"]
    R --> W["Or you start it: blank,<br/>a template or AI"]
    A --> E["Your team writes it<br/>together"]
    W --> E
    E --> P{"Publish on<br/>the status page?"}
    P -->|"Yes"| S["The status page shows it"]
    S --> N["Subscribers are told once"]
    P -->|"No"| K["It stays with your team"]
```

## Write a postmortem

:::steps
### Open the postmortem

Open the incident, then click **Postmortem** under **Investigation** in its side menu. The **Postmortem** card shows the postmortem's **Status** and **Owners**, then, under them, the facts it is written from, read off the incident: its **Severity**, when it **Started**, and its **Time to acknowledge** and **Time to resolve**. While the incident is still open, they also show how long it has **Lasted** so far. Once it is resolved, they show **Lasted** only if it was reopened and resolved again, because otherwise it equals the time to resolve. **Add owners**, beside the owners, makes one of your project's people or teams an owner of the incident right there.

### Start writing

Click into the postmortem, under the facts, and type. Select words to format them: a menu over them, or under them on a touch screen, offers **Bold**, **Italic**, **Strikethrough**, **Code** and **Link**. Headings, lists, task lists, tables and quotes are blocks. Type `/` to add a block: **Incident Timeline** puts in the incident's state changes and notes as a table, oldest first, and **Postmortem Sections** the sections a postmortem answers, from the summary to the lessons learned, each with a line that says what goes there. While the postmortem is empty, **Start with**, under it, offers the same, and a template or a draft by OneUptime AI: see [Start from a template or an AI draft](#start-from-a-template-or-an-ai-draft).

To follow a link, click it: a card under it shows where it goes, and clicking the address opens it in a new tab. Beside the address, **Edit Link** changes where it goes and **Remove Link** leaves its words as plain text. Ctrl+click (⌘+click on a Mac) or a middle click opens a link at once, as does Alt+Enter (⌥↵ on a Mac) with the cursor in it. Anyone who can only read the postmortem opens a link with a click.

### Write it together

Everyone who has the postmortem open can write it at the same time: each edit shows for the others as it is typed, with the writer's cursor and name. The card's header shows who else has it open, and whether your edits are kept: **Saving…**, then **Saved**.

### Add pictures

Paste a screenshot where it belongs, or drag pictures there from your computer. You can also type `/` and choose **Upload Image**. A picture can be up to 10 MB. The others see it a few seconds after it is uploaded. Click a picture to change its size or to take it out.

Everyone who can read the postmortem sees its pictures: your team and, once the postmortem is published there, the visitors of your status page.

### Attach files

Reports, timelines and other files go on the **Publishing** card, under the postmortem: click **Edit Publishing**, add them under **Postmortem Attachments**, and click **Save Changes**.
:::

There is no Save button: each edit is kept as it is typed. The incident's postmortem note follows three seconds after the typing pauses, and at least every 20 seconds while it goes on, so the status page, OneUptime AI and the API read what your team wrote. The first words move the postmortem's status from **Not Started** to **Draft**: see [How a postmortem moves](#how-a-postmortem-moves).

An editing session ends once nobody has edited the postmortem for two minutes. A session that changed it is recorded once in the incident's feed, and posted to the incident's Slack or Microsoft Teams channel when it has one. The entry is one line with a link to the postmortem, rather than the postmortem itself. It is kept as a version too: see [Version history](#version-history). While the postmortem is not published, no status page subscriber hears about it.

Writing a postmortem takes the Project Owner, Project Admin, Project Member, Incident Admin or Incident Member role, or a custom role with the Edit Incident permission. Anyone who can read the incident can read its postmortem. Someone who cannot write it sees **View only** in the card's header, and the postmortem as it is written.

To write with nothing else on the screen, click **Full Screen**, the square button beside the **⋯** in the card's header, or in the **⋯** menu. The postmortem then fills the window, under a bar that names the incident and keeps in view who else has it open, whether your edits are kept, the comments and the **⋯** menu. On a wide screen, the comments stay beside the postmortem and scroll along with it. Nothing is opened again on the way in or out: the words you were reading stay where they were, and so does a comment you were writing. **Exit Full Screen**, or Esc, brings it back to the page; an Esc that closes a menu, a dialog or the `/` list does only that. Anyone who can read the postmortem can read it full screen.

## Comment and mention people

Discuss the postmortem where it is written. **Comments**, beside the postmortem on a wide screen and under it otherwise, lists the open threads: those on the postmortem's words in the order the words come, then those on the whole postmortem. It is shown while threads are open, and the button in the card's header that counts them, **Show comments** or **Hide comments**, shows and hides it.

Beside a long postmortem, the comments scroll along as you read: the threads about the text on screen come into view, with a line along their edge. Scroll the comments or open a thread, and they stay where they are until you scroll the postmortem again; a reply you are writing stays in view until you post it. **3 threads above** and **4 threads below**, over and under the list, count the open threads out of view, and a click goes to them.

- To comment on some words, select them and click **Comment** in the menu over them. The words stay highlighted while the thread is open: click them to open the thread, or click the thread to find them: they come into view and light up for a moment.
- To comment on the whole postmortem, click **Comment on the Postmortem**, the + at the top of **Comments**. On a postmortem nobody has commented on yet, **Show comments** opens **Comments** with the box for the first comment.
- **Reply**, under a thread, answers it, and **Resolve**, the check on its first comment, closes it. **Show resolved threads** lists the closed ones, each with who resolved it, and **Reopen**, where **Resolve** was, opens one again.
- In a comment's **⋯** menu, its writer can **Edit** it, and its writer, a Project Owner or a Project Admin can **Delete** it. Deleting the comment that starts a thread deletes its replies too.

To mention someone, type `@` and part of their name, in the postmortem or in a comment, and pick them from the project's people. They are told by email and push, with the words around the mention and a link to the postmortem, unless they change their **Mentioned in a postmortem** setting under **User Settings → Notification Settings**, on the **Incidents** tab.

- A comment tells the people it mentions within a minute, each of them once, even when it is edited later.
- The postmortem tells them once its editing session ends, so a name typed and deleted again tells nobody, and someone it mentioned before is not told again. The message names the person who mentioned them, even when others edited the postmortem after them.
- Only members of the project who can read the incident are told, never the person who mentioned them.

Commenting takes the Project Owner, Project Admin, Project Member, Incident Admin or Incident Member role, or a custom role with the matching Postmortem Comment permission: Create Postmortem Comment to comment and reply, Edit Postmortem Comment to edit your own comments and to resolve or reopen threads, and Delete Postmortem Comment to delete your own. Reading comments takes what reading the incident takes. A private incident's comments, like the incident, are visible only to its owner users, the members of its owner teams, Project Admins and Project Owners.

## Version history

**Version History**, in the **Postmortem** card's **⋯** menu, lists the postmortem's earlier versions, newest first:

- one each time an editing session that changed it ends, by when it ended and who edited it last;
- one marked **Before it was replaced** each time a template, an AI draft or a restore replaced what it said;
- the ones your team saved. To save one, type a name above **Save Version**, such as **Sent to the customer**, and click it: the version keeps the postmortem as it reads now.

Click a version to read it: **Changes since then** shows the lines added and removed since, and **As it read** shows the version as it was. **Restore This Version** makes the postmortem read as it did, for everyone writing it. What it said just before is kept as a version first, so a restore can be undone too.

To take the postmortem elsewhere, open the same **⋯** menu: **Copy as Markdown** copies it as it reads now, **Download Markdown** saves it as a file named after the incident, such as `incident-42-postmortem.md`, and **Print or Save as PDF** opens your browser's print dialog, where you can print it or save it as a PDF. Only the postmortem is printed: the incident's name and the facts it is written from, then what it says, without its comments. Printing the page from your browser, with Ctrl+P (⌘P on a Mac), prints the same. Anyone who can read the postmortem can do all three.

Saving a version takes the Project Owner, Project Admin, Project Member, Incident Admin or Incident Member role, or a custom role with the Create Postmortem Version permission, and restoring one takes writing the postmortem too. Reading versions takes what reading the incident takes. A version never changes, and only Project Owners and Project Admins can delete one, through the API.

## Start from a template or an AI draft

**Apply Template** and **Generate with AI** fill the postmortem in for you. They are in the **Postmortem** card's **⋯** menu, and in **Start with**, under the postmortem, while it is empty: **Apply Template** once the project has a postmortem template, and **Generate with AI** while AI is on for the project. An empty postmortem takes the template or the draft at once, for everyone writing it: read it and change it as you would your own words. A written one asks first, with **Replace the Postmortem?**: **Replace** replaces what it says for everyone writing it, and keeps what it said in its version history, marked **Before it was replaced**, so you can restore it. See [Version history](#version-history).

### Apply a template

**Apply Template** appears once the project has a postmortem template. You make them under **Incidents → Settings → Templates & Notes → Postmortem Templates**: see [Postmortem templates](/docs/incidents/settings#postmortem-templates). On OneUptime Cloud, templates need the Growth plan.

Click **Apply Template**, pick one under **Select Template** in the **Apply Postmortem Template** dialog, and click **Apply Template**. A project with one template has it picked already.

### Generate it with AI

Click **Generate with AI**. The **Generate Postmortem with AI** dialog offers an outline under **Select Template**: **Standard Postmortem**, **Detailed Technical Postmortem** or **Brief Postmortem**, then your own postmortem templates. **Template Preview** shows the outline, and you can change it before you generate.

Click **Generate with AI** at the bottom of the dialog. OneUptime AI reads the incident (its description, root cause and remediation, its state timeline, its public and private notes, the messages in its Slack or Microsoft Teams channel, and what was said on [its calls](/docs/workspace-connections/video-calls#call-transcripts)) and writes the postmortem in your outline. It goes in as a template does.

Generating needs AI turned on for the project, under **Project Settings → AI → AI Features**, and an LLM provider: see [LLM Providers](/docs/ai/llm-provider). It also takes the Project Owner, Project Admin, Project Member, Incident Admin or Incident Member role, or a custom role with the Edit Incident permission: whoever can write the postmortem can generate it.

### Let OneUptime AI draft it when an incident resolves

With **Draft a postmortem when an incident resolves** on, OneUptime AI drafts the postmortem each time an incident is resolved, saves it as the note, and posts it to the incident's feed for your team to review. The switch is on **Incidents → AI → Settings**, and it is on for new projects.

- It never replaces a note that is already written.
- It never writes into a postmortem that is already published, where the draft would reach the status page unreviewed.
- When your team writes or publishes the postmortem while the draft is being prepared, the postmortem stays as it is. The draft is kept in its [version history](#version-history) as **Draft by OneUptime AI**, to read or restore, and the incident's feed says so.
- It needs AI turned on for the project, and stops for the day once the project reaches its daily AI limits. See [Auto-postmortem](/docs/ai/ai-sre#auto-postmortem).
- When the transcript of the incident's call is still on its way as the incident resolves, it waits for OneUptime AI to read it, so the draft reads what was said on the call: up to six hours while the provider prepares the transcript. See [Record and transcribe every call](/docs/workspace-connections/video-calls#record-and-transcribe-every-call).

#### Choose which incidents get a draft, and its template

With no rule, every resolved incident gets a draft, in OneUptime AI's standard outline. **Postmortem rules**, under **More settings** on the same page, change that:

- A rule matches **All incidents**, or **Only incidents that match conditions** on monitors, severities, labels, monitor labels, title and description, as an AI rule does.
- Its **Templates** are the postmortem templates the draft may follow. With none, the draft follows the standard outline; with one, that template; with several, the one OneUptime AI finds fits the incident best. The draft's post in the feed names the template it followed.
- Its **LLM Provider**, under **More fields**, is the provider OneUptime AI writes the draft and picks its template with. With none picked, it is the project's default provider, else the global one. The draft's post in the feed names the provider a rule picked, or the one used instead and why. See [Which LLM provider a rule uses](/docs/ai/ai-sre#which-llm-provider-a-rule-uses).
- The first enabled rule that matches the incident decides, from the top of the list: drag a rule to change its place. An incident that no rule matches gets no draft, and so does every incident while the rules cannot be read.
- **Draft a postmortem when an incident resolves** stays the one switch that turns drafts off. Rules decide only the drafts OneUptime AI writes on its own: **Generate with AI** offers every outline, whatever they say.
- Creating, editing and reordering rules takes the Project Owner or Project Admin role. On OneUptime Cloud, templates need the Growth plan: below it, rules still decide which incidents get a draft, and every draft follows the standard outline.

## Publish it on your status page

A published postmortem is the incident's closing update for your customers: the status page shows the note, highlighted in the incident's timeline, with its attachments to download. While it is published, what your team writes reaches the status page too, a few seconds after the typing pauses.

:::steps
### Click Edit Publishing

On the **Publishing** card, under the postmortem, click **Edit Publishing**. The dialog asks everything on one page: **Postmortem Attachments**, then **Publish on Status Page**, which starts off, so the postmortem stays with your team.

### Turn on Publish on Status Page

Turn on **Publish on Status Page**. Two more fields appear: **Notify Subscribers**, which is on, and **Postmortem Published At**, which is now.

### Decide who is told, and when it shows

Turn off **Notify Subscribers** to publish without telling subscribers. Change **Postmortem Published At** to show another time beside the postmortem.

### Publish it

Click **Save Changes**. The card now shows **Postmortem visible on Status Page?**, **Notify Subscribers**, **Subscriber Notification Status** and **Postmortem Published At**.
:::

What decides whether customers see it, and hear about it:

- **The incident must be on the status page.** A status page shows a postmortem only on an incident it shows: **Visible on Status Page** on, and the incident not private.
- **The note must say something.** A postmortem published with an empty note is not shown, and nobody is told.
- **Subscribers are told once**, the first time the status page shows the postmortem. Saving it again, or editing it while it is published, updates the page and tells nobody. Taking it off and publishing it again tells them again. One published while its incident is hidden is sent when the incident is made visible.
- **Notify Subscribers is read when the notification goes out.** Turning it on after the postmortem was published sends nothing.

**Subscriber Notification Status** shows whether the notification went out, and offers **Retry** when it failed. See [The postmortem](/docs/status-pages/subscribers#the-postmortem) for every case, and [Retry and Resend](/docs/status-pages/subscribers#retry-and-resend).

**Postmortem Published At** is also when the postmortem counts as published for the **Time to postmortem** measurement: see [Ready-made measurements](/docs/incidents/settings#ready-made-measurements).

## Track where each postmortem stands

Every incident's postmortem is in one of the project's postmortem statuses, shown under **Status** at the top of its **Postmortem** card. A new project has four. A postmortem in **Not Started** or **Draft** is still owed; one in **Completed** or **Not Needed** is not:

| Status | What it means | Still owed |
| --- | --- | --- |
| **Not Started** | Nobody has written this postmortem yet. | Yes |
| **Draft** | The postmortem is being written. | Yes |
| **Completed** | The postmortem is written and done. | No |
| **Not Needed** | This incident does not need a postmortem. | No |

### How a postmortem moves

OneUptime moves a postmortem on its own at three moments:

- A new incident's postmortem starts in **Not Started**, or in **Draft** when the incident is declared with a note, or in **Completed** when that note is published with it.
- The first note of a postmortem in **Not Started** moves it to **Draft**, whether someone writes it, applies a template or OneUptime AI drafts it.
- Publishing it on the status page moves it to **Completed**, unless it is done already.

It never moves back: clearing the note, or taking the postmortem off the status page, leaves its status where it is. A status someone picks in the same save always stands.

### Move it yourself

Click the status, on the incident's **Postmortem** page or on its row of the postmortems list, and pick one under **Move postmortem to**. The postmortem moves at once. Moving a postmortem takes the roles that write one, and anyone who can read the incident sees where its postmortem stands.

### Make the statuses your own

If your process has a step of its own, such as a review, add a status for it. Open **Incidents → Settings → Templates & Notes → Postmortem Statuses**, click **Create Postmortem Status**, and give it a name, such as **In Review**, a color and a description. A new status goes just above **Completed**; drag a status to change where it sits. On OneUptime Cloud, adding or changing a status takes the **Growth** plan or above.

Where a status sits decides what it counts as, shown under **Counts as**: above **Draft**, **Not started**; from **Draft** down, **In progress**; from **Completed** down, **Done**, and no longer owed. **In Review**, between them, is still owed; **Not Needed**, below **Completed**, is not.

**Not Started**, **Draft** and **Completed** are built in, since OneUptime moves postmortems into them: you can rename and recolor them, but not delete or archive them, and they keep their order. Archive a status you no longer use from its row's **⋯** menu: nobody can move a postmortem to it again, the postmortems in it stay until someone moves them, and the list still filters by it. **Archived Postmortem Statuses**, folded under the table, lists them, with **Unarchive** to bring one back. Creating, editing and deleting statuses takes the Project Owner, Project Admin or Incident Admin role, or a custom role with the matching Postmortem Status permission.

## See every postmortem

**Incidents → Postmortems** lists the postmortem of every incident in the project, newest first, with the columns **Incident**, **Title**, **Postmortem Status**, **Severity**, **Owners** and **Declared**. **View** on a row opens the incident's **Postmortem** page.

Above the list, a tile per status counts the postmortems in it. Click a tile to list only those, and click it again to list them all.

Filter the list with the chips above it: **Owner**, a person or a team; **Severity**; **Postmortem Status**; **Incident State**; **Labels**; and **Affected Resources**. To see which postmortems a team still owes for your most severe incidents, pick the team under **Owner**, the severity under **Severity**, and **Not Started** and **Draft** under **Postmortem Status**. The filters are kept in the page's address, so you can bookmark the list or share it.

To change many at once, select them and open **Bulk Actions**: **Change Postmortem Status** moves them all to one status, such as **Not Needed** for incidents that need none, and **Add Owner** and **Remove Owner** change who owns them.

## Track action items

A postmortem's action items are what your team will do so the incident does not happen again. Each one is a record on the incident, with an owner, a priority, a due date and a status, so none of them stays a line in the note that nobody follows up. The **Action Items** card is under the **Postmortem** card on the incident's **Postmortem** page.

- To add one, type it into the line under the list and click **Add Action Item**.
- To give one an owner, pick **Assign to Me** or **Assign to Someone Else** in its **⋯** menu.
- To give one a due date, pick **Edit Action Item** in its **⋯** menu and set its **Due Date**. An open action item past its due date says it is overdue, in red.
- To say which ones matter most, set their **Priority** in the same dialog: **High**, **Medium** or **Low**. It is optional.
- To say where the work is tracked, such as a ticket in Jira or ServiceNow, put its address in **Link**, in the same dialog. The action item then shows it as a link, which opens in a new tab. [A workflow can fill it in](#keep-jira-or-servicenow-in-step).
- To close one, tick its box when it is done. **Mark as Won't Do** in its **⋯** menu closes it when the team decides not to do it, and **Reopen** opens it again. Each says who closed it and when.

The card says how many are done, leaving out the ones marked **Won't Do**. Adding, closing and handing over an action item is recorded in the incident's feed.

### Track the action items your note lists

OneUptime AI's draft and every postmortem template end with an action items section: a checklist, or a table with `Owner`, `Priority` and `Due Date` columns. When the note has one, the card names the items the incident does not track yet, with a button that tracks them all. Each becomes an action item:

- a ticked box is tracked as done;
- a due date the note writes as a date, such as 2026-11-20, becomes its due date, in your time zone;
- a priority of `High`, `Medium` or `Low` becomes its priority, and the first link in it becomes its link;
- an item already tracked, by its title, is left out, so tracking again adds nothing.

The section's heading can be `Action Items`, `Follow-ups`, `Next Steps` or `How We Prevent It`, or the same words in another of the Dashboard's languages.

### Turn an action item into a pull request, a test or a monitor

Each open action item can become what it asks for, from its **⋯** menu:

| Action | What happens |
| --- | --- |
| **Open Pull Request with AI** | OneUptime AI makes the change in a repository you pick and opens a pull request for review. The incident and its postmortem go with the request. |
| **Write a Test with AI** | OneUptime AI writes a test that would have caught the incident, in the repository's own test framework, and opens a pull request with it. |
| **Create Monitor** | **Create Monitor** opens named after the action item. Once the monitor is created, the action item names it and is done. |

The action item then shows what it became: its task's stage, such as **Task in progress** or **Pull request open**, linked to the task in [Code](/docs/ai/ai-agent), and its pull request; or the monitor. When the pull request merges, the action item is done by itself, and the incident's feed says so.

The two AI actions need AI turned on for the project and a repository OneUptime AI can work in. With none connected, the menu offers **Connect a Repository** instead. Asking takes what asking in Code takes, and the permission to edit the action item.

On a private incident, the task and its pull request are read only by those who may read the incident. The request names the incident only by its number, and asks OneUptime AI to leave it out of the pull request, which everyone with access to the repository reads.

### See every action item

**Incidents → Action Items** lists every postmortem's action items across the project, soonest due first, with each one's incident, owner, priority, due date, status and link. Click the **Priority** column to put the most important ones on top. Filter the list by **Status**, **Owner**, **Priority** and **Due Date**, and **View** on a row opens the incident's **Postmortem** page.

Reading action items takes what reading the incident takes. Adding, changing and deleting them takes the Project Owner, Project Admin, Project Member, Incident Admin or Incident Member role, or a custom role with the matching Postmortem Action Item permission. A private incident's action items, like the incident, are visible only to its owner users, the members of its owner teams, Project Admins and Project Owners.

### Keep Jira or ServiceNow in step

If your team tracks its work in another tool, a [workflow](/docs/workflows/index) opens a ticket there for each action item and puts the ticket's address in its **Link**. OneUptime has no sync of its own: nothing leaves it unless a workflow you turn on sends it.

For Jira, start from two templates, under **Jira** in the **Create a workflow** dialog:

- **Create a Jira issue when a postmortem action item is added** opens an issue for each new action item.
- **Close the postmortem action item when its Jira issue is done** closes the action item in OneUptime when the work is done in Jira.

[Action item templates](/docs/integrations/jira#action-item-templates) says what each one needs.

For ServiceNow, or any other tool with an API, build the workflow from three blocks:

1. The **On Create Postmortem Action Item** trigger. Under **Fields to pass on**, click **Add field** and pick what the ticket needs, such as **Description** and **Priority**.
2. An **API Post (JSON)** block that creates the ticket, as [ServiceNow](/docs/integrations/servicenow#create-the-record) shows for an incident. Set its **Identifier** to `create-ticket`.
3. An **Update One Postmortem Action Item** block that writes the ticket's address back. Set its **Query** to `{"_id": "{{local.components.incident-postmortem-action-item-on-create-1.returnValues.model._id}}"}`, and its **Data (JSON Object)** to:

   ```json
   {
     "link": "https://your-instance.service-now.com/incident.do?sys_id={{local.components.create-ticket.returnValues.response-body.result.sys_id}}"
   }
   ```

To close the action item from the other tool, let that tool call a second workflow with a **Webhook** trigger, which finds the action item by its `link`, as the second Jira template does.

No workflow starts on the action items of a private incident, so they stay in OneUptime.

## Postmortems of episodes

An incident episode has a **Postmortem** page too, under **Investigation**: one write-up for every incident in the episode. Click **Edit Postmortem** to write it, and **Save Changes** to save it: an episode's postmortem is written in a dialog, not together, and has no comments or version history. **Apply Template** and **Generate with AI**, on its card, open that dialog with the postmortem filled in, to read and change before you save it, and the AI reads the episode and its member incidents.

An episode's postmortem is the note alone: it has no attachments, and no status page shows it. OneUptime AI does not draft one on its own when an episode resolves. Generating one takes the Project Owner, Project Admin, Project Member, Incident Admin or Incident Member role, or a custom role with the Edit Incident Episode permission. It has no status either, and the postmortems list leaves it out.

Alerts and maintenance events have no postmortem.

## Through the API

A postmortem is a set of fields on the incident, read and written through `/api/incident` like the rest of it:

| Field | What it is |
| --- | --- |
| `postmortemNote` | What the postmortem says, in Markdown, as your team last wrote it. |
| `showPostmortemOnStatusPage` | Whether the postmortem is published on your status pages. Starts `false`. |
| `notifySubscribersOnPostmortemPublished` | Whether subscribers are told when it is published. Starts `true`. |
| `postmortemPostedAt` | The time the status page shows beside it. |
| `postmortemStatusId` | The postmortem's status: one of the project's statuses, at `/api/incident-postmortem-status`. |

A `postmortemNote` written through the API is merged into the postmortem your team is writing: every open editor shows it at once, and edits not yet in the note are kept. The incident's feed records it at once.

Writing `showPostmortemOnStatusPage` as `true` over a written `postmortemNote` publishes the postmortem, as **Edit Publishing** does. It moves the postmortem to **Completed** as well, unless the same write sets `postmortemStatusId`.

A postmortem's comments are records of their own, at `/api/incident-postmortem-comment`: each with its `incidentId`, its `note`, the `threadId` of the comment it replies to, the `quotedText` it was left on, the `mentionedUserIds` it tells and, on the comment that starts a thread, `isResolved`. Its versions are at `/api/incident-postmortem-version`: each with its `incidentId`, `markdown`, `name` and `kind` (`Saved`, `EditingSession` or `BeforeReplace`). A version you create keeps the postmortem as it reads at that moment, whatever `markdown` you send.

A postmortem's action items are records of their own, at `/api/incident-postmortem-action-item`: each with its `incidentId`, `title`, `description`, `ownerUserId`, `priority` (`High`, `Medium` or `Low`), `dueDate`, `link` (an `http` or `https` address) and `status` (`Open`, `Done` or `WontDo`). Workflows can start when one is created, changed or deleted. A workflow can set these fields too.

## Troubleshooting

:::details The postmortem says Offline or Not saved
**Offline** means the page lost its connection to OneUptime. Keep writing: your edits stay on the page and are sent once it is back, when it says **Saved** again. **Not saved** means OneUptime did not keep your latest edits: you can no longer change the postmortem, or it is too large to keep, and its tooltip says which. Before you leave the page, copy what you wrote with **Copy as Markdown**. A postmortem too large to keep saves again once you remove some of it.
:::

:::details Apply Template is not on the card
The project has no postmortem template yet, or your role cannot read them. Create one under **Incidents → Settings → Templates & Notes → Postmortem Templates**. On OneUptime Cloud, templates need the Growth plan.
:::

:::details Generate with AI says AI is off, or that you lack permission
Turn AI on under **Project Settings → AI → AI Features**. Generating takes the Project Owner, Project Admin, Project Member, Incident Admin or Incident Member role, or a custom role with the Edit Incident permission.
:::

:::details The postmortem is not on the status page
Check three things: **Publish on Status Page** is on, the note is not empty, and the incident is shown on the status page (**Visible on Status Page** on, and not private).
:::

:::details Subscribers were not told about the postmortem
**Notify Subscribers** was off when it was published, or the incident is hidden: then it is sent once the incident is made visible. **Subscriber Notification Status** on the card says which.
:::

:::details No AI draft appeared when the incident resolved
The incident already had a note, the postmortem was already published, no postmortem rule matched it, or **Draft a postmortem when an incident resolves** is off. AI must be on for the project, and the project must not have reached its daily AI limits. When the incident's call has a transcript on its way, the draft comes once OneUptime AI has read it.
:::

:::details A postmortem's status did not move when its note was written
Only a postmortem in **Not Started**, or in a status of yours above **Draft**, moves on its own, on its first note. One under way or done stays where it is, and so does a status someone picked in the same save. Move it yourself from its status: see [Move it yourself](#move-it-yourself).
:::

## Next steps

:::cards
- [Incidents Overview](/docs/incidents/index): The incident's other pages, from declaring to resolving.
- [Incident Settings & Automation](/docs/incidents/settings): Postmortem templates and the Time to postmortem measurement.
- [Subscribers & Announcements](/docs/status-pages/subscribers): Everything a status page tells its subscribers.
- [AI SRE](/docs/ai/ai-sre): What OneUptime AI does on its own after an incident.
:::
