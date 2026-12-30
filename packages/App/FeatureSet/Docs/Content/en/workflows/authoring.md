# Authoring a Workflow

You build a workflow in its **Builder**: a canvas where you add blocks, connect them and fill in their settings. This page walks through creating a workflow, [adding blocks](#add-blocks), [connecting](#connecting-blocks) and [configuring](#configuring-a-block) them, [passing values between them](#using-values-from-earlier-blocks), and [turning the workflow on](#turning-it-on).

To create a workflow, open **Workflows** and click **Create Workflow**. The **Create a workflow** dialog asks how you want to start, then for a name. A template that needs settings of its own, such as a Slack webhook URL, asks for them in one more step and saves them as workflow variables, so you can change them later without editing the workflow. A template that pages people asks in that step who to page, picked from your project's users, teams, on-call schedules or on-call policies.

Choose how to begin:

- **Start from scratch**, at the top of the dialog, gives you an empty canvas. Most workflows start here.
- **Or start from a template** lists a few **Recommended** templates. For the others, choose a category beside the search box, such as **Incidents**, **Monitors** or **Jira**, or **All templates**, or type into **Search templates…**. Every word you type has to match.

Click a template to see what it does: its trigger, the blocks it is made of, and the settings it will ask for. Then click **Use this template**, or double-click the template. In the search box, the arrow keys pick a template and **Enter** uses it. `/` takes you back to the search box.

Workflows are created switched off, so their trigger doesn't start them until you turn them on. A new workflow opens in the **Builder**, the canvas where you design it.

You can also describe a workflow to Ask AI and let it build one for you. It finds the trigger and the steps, sets them up and connects them, and asks you to approve the workflow before it is saved. A new workflow starts turned off: read it in the Builder, fill in any password, token or webhook URL it left for you, because Ask AI never asks for those in the conversation, and then turn it on yourself. Ask AI can change a workflow the same way. Asked from a workflow's page, "this workflow" means that one. It saves as you, so it can only do what you can do in the Builder, and the Builder shows its changes as soon as they are saved. If the workflow is saved while Ask AI's change waits for your approval, by you in the Builder or by someone else, approving it keeps what was saved. When the two changes are to different steps, Ask AI makes its change on top of what was saved, and says so. When they touch the same step, nothing is changed: Ask AI says the workflow changed and proposes its change again on the workflow as it is now. Ask AI writes a change from the workflow as it last read it. If the workflow was saved after that, and the change would undo some of what was saved, the card says so before you approve it and names the steps, for example "This change undoes what was saved after Ask AI read the workflow: Send Message to Slack." To keep what was saved, skip the change and ask Ask AI to read the workflow again. Moving cards never counts, and nor does a setting changed on a step that Ask AI's change leaves as it is. If Ask AI never read the workflow's steps, the card says that too. In Auto-run, where nobody approves actions, Ask AI does not make such a change: it reads the workflow again and makes its change on the workflow as it is now.

## The canvas

A workflow from scratch opens with a single dashed block reading **Choose what starts this workflow**. That block is the starting point — click it to pick a trigger. A workflow created from a template opens with its blocks already in place.

Every workflow has exactly one **trigger** at the top. Everything else is a **component** that does something. To change the trigger, delete it: the dashed placeholder comes back in its place, and clicking it lets you pick another. Deleting a block deletes its lines too, so connect the new trigger to the first block again.

Changes save automatically, a moment after you make them. A pill in the toolbar tracks it: **Saving…** while the change is on its way, then **Saved**. If a change could not be saved, the pill says **Could not save**, with the reason when you hover it, and **Try again** beside it. Your changes stay on the canvas meanwhile, and the next change you make tries again. Leaving the page before a change is saved asks you first. The canvas has no Save button and no separate publish step. A mistake is saved too, so the Builder keeps every change you can take back: see [Undo, redo and version history](#undo-redo-and-version-history).

Two people can have the same workflow open. If someone else saves it after you opened it, in another Builder or through the API, the Builder does not save your change over theirs: the pill says **Not saved**, and a dialog lists what they changed. **Show their changes** puts their version on the canvas, and **Undo** brings yours back. **Keep mine** saves your version, and theirs stays in the version history. Nothing is lost either way.

## Add blocks

| To add          | Click                                                           | Panel that opens  |
| --------------- | --------------------------------------------------------------- | ----------------- |
| The trigger     | The dashed placeholder block, or **Add Trigger** in the toolbar | **Add Trigger**   |
| Any other block | **Add Component**, in the toolbar above the canvas              | **Add Component** |

The toolbar's button says **Add Trigger** until the workflow has a trigger, and **Add Component** once it has one.

Both panels open on the blocks most workflows use, under **Popular**, followed by the other built-in blocks. Under **OneUptime resources**, click a resource such as **Incident** to see what you can do with it; **Browse all resources** lists every one. Or search: type a few words, such as `create incident`, and the closest match comes first. Press `/` to jump to the search box, the arrow keys to move through the results, and **Enter** to add the highlighted block. Clicking a block adds it.

A new block lands below the lowest block on the canvas, and a new trigger takes the dashed block's place at the top. The new block is selected, and if it landed out of view, the canvas scrolls just far enough to show it. Its settings don't open by themselves: click the block when you're ready to set it up. Until its required settings are filled in, it says **Click to set up**.

Drag blocks wherever you like; the canvas snaps to a grid as you go. Block positions are saved, so the next person sees the same arrangement you left behind.

## What's on a block

| Field                         | What it does                                                                                                                                                                                                                                                                                       |
| ----------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Identifier** (under **ID**) | The short ID shown on the block, like `log-1`. This is how other blocks refer to this one, so renaming it breaks every `{{local.components.…}}` reference pointing at it. The block's heading is the component's own name and can't be changed.                                                  |
| **Settings**                  | What the block needs to do its job — a URL, a Slack channel, a message body. Optional fields are labelled **(Optional)**; everything else is required. An on/off switch carries neither, because it always holds a value. Less-used settings are folded under **More fields**, whose header names them and shows the ones that are set. |
| **Input**                     | The dot on the top edge, where lines come in from earlier blocks. Triggers don't have one — nothing runs before them.                                                                                                                                                                              |
| **Outputs**                   | The dots along the bottom edge, labelled just above them, where lines go out to the next blocks. Many blocks have separate **Success** and **Error** outputs so you can handle both cases.                                                                                                         |

## Connecting blocks

Drag from a dot on the bottom of one block down to the dot on the top of the next. The line you draw decides what runs next.

- If you connect from **Success**, the next block only runs when the earlier one worked.
- If you connect from **Error**, the next block only runs when the earlier one failed.
- If you don't connect an output, that path just stops.

```mermaid title="Only the output a block takes leads anywhere"
flowchart TB
    hook["Webhook"] -->|"Out"| check{"If / Else"}
    check -->|"Yes"| post["API Post (JSON)"]
    check -->|"No"| ends(["Nothing connected,<br/>so the run ends"])
    post -->|"Success"| slack["Send Message to Slack"]
    post -->|"Error"| log["Log"]
```

You can connect one output to several blocks. All of them run — but one after another, in a single queue, not in parallel. Don't rely on the order between branches, and don't count on them overlapping in time.

Each block runs at most once per run. A line that leads to a block that has already run — back up the canvas, or from a second branch after the first one reached it — stops the run with an error, so a workflow can't loop.

## Configuring a block

Click a block to open its settings in a dialog, or move to it with **Tab** and press **Enter**. Fill in the settings and click **Save**.

Each setting has the input its value needs:

| The setting holds                           | You get                                                                     |
| ------------------------------------------- | --------------------------------------------------------------------------- |
| Words: a message, a prompt, a value to log  | A box that grows as you type. **Enter** starts a new line.                  |
| A short value: a URL, an ID, a subject line | A single line.                                                              |
| Code or HTML                                | A code editor.                                                              |
| JSON                                        | A JSON editor.                                                              |
| On or off                                   | A switch with its name beside it. Click the switch or its name to flip it. |

The dialog opens on what you most likely came for. For a **Webhook** trigger that is its URL, with a **Copy URL** button, the methods it accepts and an example request. For a **Manual** trigger it is how the workflow gets started. Every other block opens on its settings. A block with no settings has no **Settings** section at all.

Below that, from top to bottom:

- **ID**, **Inputs** and **Outputs**, side by side — the block's identifier, where it is reached from, and what runs after it.
- **Returns** — the data this block hands to later steps. Each value shows the exact reference that reads it, with a button to copy it.
- **How to use** — what the block does in one sentence, the steps to set it up, an example to copy, and the mistakes people commonly make. The example is built from your workflow: it uses this block's ID, and the trigger's values where it puts data into a message. **Learn more** opens the longer explanation, and the links go to the full guide. Every block has one, and the **How to use** button at the top of the dialog jumps straight to it.

The footer holds:

- **Delete** — remove this block. It asks first, and names the block by its kind and identifier, such as **Send Email (send-email-2)**, so you know which of several alike blocks goes.
- **Run just this step** — run this one block on its own, without the rest of the workflow. Values it would have read from other steps come through empty, and anything it sends, writes or deletes really happens. It skips every condition before the block, so only people who can edit the workflow can use it.

### Using values from earlier blocks

Most settings can use a value from an earlier block or a variable — that's how data flows from one block to the next. Every such setting has a **{ }** button at its end. It opens a list of the values you can use: each earlier block by its name, with every value it returns — what it's called, what it holds and its type — then your workflow's variables and your global ones. Search it, pick one with the mouse or the arrow keys and **Enter**, and the value goes where your cursor is.

In the setting, a value shows as a chip such as **Webhook › Request Body**. Hover it to see the reference it stands for, `{{local.components.webhook-1.returnValues.request-body}}`, which is what's saved. The cursor steps over a chip in one go, **Backspace** removes it whole, and copying it copies the reference. If you know the syntax, type `{{` instead: the same list opens under the setting, narrowed down as you type.

- **Values that are there come first, and the rest are listed apart.** The trigger and the blocks that run before this one are offered. A block that runs before this one only on some runs — after one output of an **If / Else**, say — says so, because its values can be empty here. A block that runs later, or on a branch that doesn't lead here, is listed at the end, folded and greyed, with why, and its values can't be picked. Until a block is connected, only the trigger's values are listed, and the list says so.
- **A record opens to its fields.** A Find One or On Create block returns a whole record. Pick it to see its fields: first the ones the block passes on, which its **Fields to pass on** names, then, apart, the ones it doesn't, which are empty here. A JSON value or a set of headers can be opened to a box where you type a path, such as `title` or `alerts[0].status`.
- **Once a block has run, the list knows what's inside its values.** Each value says what it held in the latest run — `"production"`, or `3 fields` — and a JSON value or a set of headers opens to the fields it had, each with what it held. So from a Webhook's **Request Body** you pick **incident.title** instead of typing a path. Searching finds these fields too: type `title`, or `{{` and the start of a path. A record's fields show what they held as well. The fields come from the latest run, so one that a later request leaves out is empty in that run. A value that looks like a secret, such as an `Authorization` header, a token or a password, is listed without what it held.
- **A Webhook that hasn't received a request yet says so** at the top of its values, with **Copy test request**: a `curl` command that sends `{"message": "Hello"}` to the workflow's webhook URL. Run it in a terminal while the list is open, and the request's fields turn up in it once the run it starts has finished, usually within seconds. Only people who can see the webhook URL get the button. While the workflow is off, its URL turns requests away, so the list offers **Test with Run Workflow** instead: the fields of the request you send from there turn up the same way. An Incoming Email trigger that hasn't received an email yet says so in the same place; send an email to its address, and its headers and attachments turn up the same way.
- **Code editors have Insert value in their toolbar.** In JSON it adds the quotes a value needs inside a document. **Run Custom JavaScript** reads values through its **Arguments**, so its code has no picker.
- **Numbers, passwords, switches and dates keep their own control,** with **{ }** beside it. A picked value replaces the control, and **abc** goes back to typing one.

A chip turns amber when what it reads isn't there: a block that was renamed or deleted, a value the block doesn't return, a block that runs later, a record's field its block doesn't pass on, or a variable that doesn't exist. Its tooltip says which. See [Variables](/docs/workflows/variables) for the reference syntax.

## Checks as you build

The Builder checks the whole graph every time you change it, and reports what it finds in a pill in the toolbar. Click the pill to open **Problems with this workflow**, which lists each issue and jumps you to the block responsible. On the canvas, a block whose required settings are still empty says **Click to set up**, and a block with any other problem carries a badge in its corner: red for an error, amber for a warning. Hover the badge to read what's wrong.

It catches the mistakes that are otherwise invisible until a run goes wrong:

- a workflow with no trigger;
- two blocks sharing an ID, or an ID with a dot in it;
- a block nothing connects to;
- a required setting left empty;
- malformed JSON;
- spaces inside `{{ }}`;
- references to a step or a return value that doesn't exist.

One thing it can't check: whether a variable name exists. A block's settings can — a reference to a variable that doesn't exist shows there as an amber chip. Anywhere else, a renamed variable only shows up in the run's log.

## Your first workflow

The quickest way to feel out the canvas is a two-block workflow you start by hand:

:::steps
1. Click the dashed placeholder block, then click **Manual** in the **Add Trigger** panel.
2. Click **Add Component**, then click **Log** under **Popular**. The new block lands below the trigger. Connect the trigger's **Execute** dot down to the Log block's input dot.
3. Click the Log block, which says **Click to set up**, and type `Hello from ` in its **Value**. Click **{ }**, then click **JSON** under **Manual**. The setting shows **Manual › JSON**, and saves `{{local.components.manual-1.returnValues.value}}`. `manual-1` is the trigger's **Identifier**, shown on the trigger block. Click **Save**.
4. Back on the **Builder**, click **Run Workflow**, put `{ "name": "Ada" }` in the **JSON** field, click **Run Workflow Manually**, and confirm with **Run**. The workflow is still off, and it doesn't need to be on: a run you start yourself is a **Test run**.
5. A **Workflow Run** panel opens by itself and follows the run. It says **Test run** at the top, and the log shows `Value:` followed by `Hello from` and the JSON you typed.
:::

That cycle — add, connect, configure, run, read the log — is how you'll build every workflow.

> [!TIP]
> JSON typed into **Run Workflow** reaches the Manual trigger as JSON. To read one field of it, such as `name`, add the field's name to the reference: `{{local.components.manual-1.returnValues.value.name}}`. Once the workflow has run, the value picker lists the fields too: open **JSON** under **Manual**.

## Turning it on

New workflows start disabled, and so does any workflow you duplicate or import. Off pauses the workflow's trigger, so nothing starts it on its own, but you can still test it. While a workflow is off, the Builder says so above the canvas, with a **Turn on workflow** button.

The **Enabled** switch is at the top of the **Builder**, next to **Add Component** and **Run Workflow**. It is also on the workflow's **Overview** page, whose **Workflow Details** card shows the current state as a green **Enabled** or grey **Disabled** pill: click **Edit Workflow** and open **More fields**. Only people who can edit the workflow can turn it on or off; anyone else sees the switch greyed out.

While a workflow is off, what starts it decides whether it runs:

| Started by                                             | While the workflow is off                                                                                                                                                     |
| ------------------------------------------------------ | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Its trigger: a schedule, a OneUptime event or an email | Ignored.                                                                                                                                                                      |
| **Run Workflow** or **Run just this step**             | Runs, as a **Test run**. Its blocks run for real: a message is really sent and a record is really changed. The run is marked **Test run** in the run lists and at the top of the run, with who started it. |
| A call to its webhook URL                              | Refused with HTTP 400 and "This workflow is turned off, so its trigger can't start it. Turn it on with the Enabled switch at the top of its Builder, then try again."           |
| Another workflow's **Execute Workflow** block          | That block takes its **Error** path, and the error names the workflow it called. This holds in a test run too: a workflow it calls has to be on.                             |

So the order is: build it, test it with **Run Workflow** while it's still off, read the run's log, and switch **Enabled** on when you're ready for its trigger to fire. To test a single block without running the whole thing, use **Run just this step** in that block's settings.

To pause a workflow without deleting it, switch **Enabled** off. Its trigger stops starting runs. A run that is mid-execution finishes, but one its trigger started that is parked on a **Sleep** block is cancelled when it wakes and recorded as an error. A test run carries on.

## Tidying up

- Drag blocks to move them. The layout is saved.
- To delete a line, drag either of its ends off the dot and drop it on empty canvas.
- To delete a block, click it and use **Delete** at the bottom of its settings dialog. Selecting a block or a line and pressing Backspace also removes it.
- There's no way to duplicate a single block. **Duplicate Workflow** on the workflow's **Settings** page copies the workflow, with its description and labels. Its variables, **Run As**, webhook secret and owners stay with the original. The copy's name is filled in, numbered past the project's workflows ("Nightly Sync" is copied as "Nightly Sync 2"), and the copy opens, disabled.
- Stack blocks top to bottom so they read in the direction they run — inputs are on the top edge, outputs on the bottom, so the flow naturally goes downward.

## Undo, redo and version history

Every change you make on the canvas can be taken back, even though it was saved straight away.

- **Undo** and **Redo** are at the start of the toolbar. Hover either one to see what it would take back or make again, and which block that is. Each change is one step: adding, deleting or moving a block, connecting or disconnecting two blocks, and saving a block's settings. Dragging a block is one step, however far you drag it.
- The keyboard works too: ⌘Z on a Mac, or Ctrl+Z, undoes, and ⇧⌘Z, Ctrl+Shift+Z or Ctrl+Y redoes. While you type in a field or a code editor, the same keys undo your typing instead.
- An undo is saved like any other change. Undo goes back over what you did since you opened the Builder; the version history goes back further.

**Version history**, in the toolbar, lists every saved version of the workflow, newest first: who saved it, when, and what it changed, such as `Added "Send Email" (send-email-1)`. The changes you save within 10 minutes of each other are one version, so a version is a piece of work rather than every click. Changes made through the API are versions too, and each change Ask AI makes is a version of its own, saying Ask AI made it for you. Restoring the version before it takes back exactly what Ask AI did. When Ask AI's change was made on top of a change you had not seen yet, the Builder shows them as two steps: Undo takes back Ask AI's change alone, and the change saved before it is the next step back.

To go back to an earlier version:

:::steps
1. Click **Version history** in the toolbar.
2. Click **Preview** on the version. The preview lists what restoring it would change, and shows the version on a canvas of its own. Click a block on it to read its settings.
3. Click **Restore this version**. The version goes back on the canvas and is saved straight away.
:::

Restoring is a change like any other. It is saved as a new version that says which version it restored, so you can undo it, or restore the version you had before. Anyone who can open the workflow can see its history; restoring a version takes permission to edit the workflow. The newest 100 versions of each workflow are kept.

## Next steps

:::cards
- [Triggers](/docs/workflows/triggers): The five ways a workflow can start.
- [Components](/docs/workflows/components): Every block you can add, with its settings and outputs.
- [Variables](/docs/workflows/variables): Move data between blocks, and keep secrets out of them.
- [Runs](/docs/workflows/runs-and-logs): Check what each run did, step by step.
:::
