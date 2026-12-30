# Building a Form

A form's **Build** page is where you decide what it asks, and how its page looks. The questions are on the left, in the order the public page shows them; **Add a Question**, on the right, lists everything you can add. Above the questions, folded, is the form's [Branding](#branding): its logo and favicon. Named sets of answers people can start the form from — each of which can also make a question required, optional or hidden for its own case — are on its **Templates** page: see [Templates](#templates).

:::cards
- [The builder](#the-builder): Add, edit, move and save questions.
- [What you can add](#what-you-can-add): Your own questions, the record's fields, custom fields and the submitter.
- [Hidden questions](#hidden-questions): Answered by a template, never by the person submitting.
- [Templates](#templates): One form, and one link, for every case your team reports often.
:::

## Where each answer goes

```mermaid title="Where each kind of answer goes"
flowchart LR
    answer["An answer, submitted"]
    answer -->|"A field of<br/>the record"| field["That field of the new<br/>incident or event"]
    answer -->|"A custom field"| custom["That custom<br/>field's value"]
    answer -->|"A question of<br/>the form's own"| note["A line on the<br/>private note"]
    answer -->|"Your Name,<br/>Your Email"| who["Who submitted,<br/>on the private note"]
```

Every answer is also kept with the submission, on the form's **Submissions** page. A field the form does not ask, or that is left empty, is filled in from the form's [On Submit settings](/docs/forms/on-submit).

## The builder

:::steps
### Add a question

Pick what to add in **Add a Question**. The new question is inserted after the selected one, or at the end, and selected.

### Edit it where it is

Select a card to edit it: its question, help text, answer type and options, whether it is required or hidden, and the buttons to duplicate or delete it. **Done** closes it.

### Put it in its place

Drag a card by its handle to move it, or use **Move Up** and **Move Down** on the selected card — on a phone, or from the keyboard.

### Save the form

**Save Changes** saves every change at once. Until you save, the builder says **Unsaved changes** and offers **Discard Changes**. Leaving the builder before you save asks first. A link in the side menu, the breadcrumbs or the top bar, or your browser's back and forward buttons, open **Leave without saving?** with three choices: **Save Changes** saves the questions and then goes on to the page you were opening, **Keep Editing** stays in the builder with your changes, and **Discard Changes** goes on without saving. Closing or reloading the tab asks with your browser's own dialog.
:::

- **The form's header** shows its name and description as the public page will. **Edit Name and Description** changes them.
- **The questions** are cards. Each shows the question as people will see it, with a badge that says what it is linked to — **Incident · Severity**, **Custom Field · Region**, **Submitter · Email**, or its answer type for a question of the form's own. A red asterisk marks a required question, and a **Hidden** badge a [hidden](#hidden-questions) one.
- **Limits.** A form can have up to 50 questions. People who may read a form but not edit it see the builder read-only.

## Branding

**Branding**, folded above the questions, is how the form's page looks: your logo at the top of the page, above the form's name, and your favicon in the browser tab while the form is open. Until you upload your own, the form shows the OneUptime logo and favicon.

Folded, the section lists **Logo** and **Favicon** — drawn as set once the form has its own — and says which OneUptime ones are still in force. Open it to see both as the page shows them: the logo as it sits at the top of the page, and the favicon in a browser tab beside the form's name, which is the tab's title.

**Edit Branding** changes them in one dialog:

| Field | What it is |
| --- | --- |
| **Logo** | Shown at the top of the form's page, above its name, in place of the OneUptime logo. A PNG, JPEG, GIF, WebP or SVG image of 512 KB or less. Remove it to go back to the OneUptime logo. |
| **Logo Alt Text** | What the logo says, read out by screen readers: usually your organization's name. Asked once there is a logo. Leave it empty and screen readers skip the logo — the form's name follows it anyway. Removing the logo clears it too. |
| **Favicon** | The icon in the browser tab while the form is open, in place of the OneUptime favicon. A PNG, JPEG, GIF, WebP, SVG or ICO image of 128 KB or less; a square PNG, SVG or ICO works best. Remove it to go back to the OneUptime favicon. |

The logo keeps the height of the OneUptime logo it replaces, and a wide one is fitted to the page's width. Every image is checked when it is saved — from the dashboard, the API, Terraform or a workflow: it must have been uploaded in the form's own project, be one of the types above, and be no larger than its limit. A logo that is not one of those images is refused with "The logo must be a PNG, JPEG, GIF, WebP or SVG image.", one that is too large with "The logo must be 512 KB or smaller.", and one whose upload is gone — or that was uploaded in another project — with "The logo's file could not be found. Upload the logo again." A favicon is refused the same way, with "The favicon must be a PNG, JPEG, GIF, WebP, SVG or ICO image.", "The favicon must be 128 KB or smaller." and "The favicon's file could not be found. Upload the favicon again."

**Preview** shows the logo as the page does. People who may read a form but not edit it see its branding without **Edit Branding**. The logo and favicon reach the form's page only inside the form itself — see [Sharing & Security](/docs/forms/sharing-and-security#what-protects-a-form).

## What you can add

**Add a Question** lists four groups: **Questions** of the form's own, **Incident Fields**, **Alert Fields** or **Scheduled Maintenance Fields** of what the form creates, **Custom Fields**, and **Submitter**.

### Questions of the form's own

| Answer type | What the submitter gives |
| --- | --- |
| **Short Answer** | One line of text. |
| **Paragraph** | Several lines of text. |
| **Rich Text** | Text with formatting and links. |
| **Number** | A number. |
| **Dropdown** | One choice from a list. |
| **Multi-Select** | Any number of choices from a list. |
| **Checkbox** | A box to tick, such as a confirmation. |
| **Date** | A day. |
| **Date and Time** | A day and a time. |
| **File** | One file, such as a screenshot or a signed document. |
| **Multiple Files** | Up to 10 files, such as screenshots and logs. |

A dropdown or multi-select lists the **Options** you give it, each with an optional color (the button beside an option opens a set of named colors, with **Custom color** for an exact code), between one and 100 of them. Switching a question between **Dropdown** and **Multi-Select** keeps its options; a question that becomes one starts with two you can rename, and one that stops being one drops them. **Duplicate** copies a question of the form's own, right below it.

The answers to these questions are kept with the submission and listed on the private note of what the form creates — they do not fill in a field of it. To fill in a field, add the field itself, from the next two groups.

A **File** or **Multiple Files** question takes files from the submitter's computer and attaches them to the private note, where your team downloads them. To keep the files in a custom field of the incident or event instead, add a **File** or **Multiple files** custom field.

### Fields of what the form creates

The fields of an incident, an alert or a maintenance event that a submitter can answer. The answer becomes the field's value.

| Incident field | Answered with |
| --- | --- |
| **Title** | One line, up to 500 characters. |
| **Description** | Rich text, up to 20,000 characters. |
| **Severity** | One of your incident severities. |
| **Monitors** | Any of the monitors you offer — the incident's affected monitors. |
| **Labels** | Any of the labels you offer. |
| **Impact Started At** | A date and time: when the problem started, as the submitter remembers it. |

| Alert field | Answered with |
| --- | --- |
| **Title** | One line, up to 500 characters. |
| **Description** | Rich text, up to 20,000 characters. |
| **Severity** | One of your alert severities. |
| **Monitor** | One of the monitors you offer — the alert's monitor. An alert is about one monitor. |
| **Labels** | Any of the labels you offer. |
| **Impact Started At** | A date and time: when the problem started, as the submitter remembers it. |

| Scheduled maintenance field | Answered with |
| --- | --- |
| **Title** | One line, up to 100 characters. |
| **Description** | Rich text, up to 20,000 characters. |
| **Starts At** | A date and time. Always asked and always required. |
| **Ends At** | A date and time after **Starts At**. Always asked and required. |
| **Monitors** | Any of the monitors you offer. |
| **Status Pages** | Any of the status pages you offer. |
| **Labels** | Any of the labels you offer. |

Each field can be asked once; the list marks the ones already on the form **Added**. A field the form does not ask — or that is left empty — is filled in from the form's [On Submit settings](/docs/forms/on-submit).

**Choices Offered.** A public page must not list your whole project to strangers, so a field answered by choosing records offers only the ones you pick. **Monitors**, **Monitor**, **Labels** and **Status Pages** list exactly the choices you offer, and are not asked until you offer at least one. **Severity** offers every incident severity, or every alert severity on an alert form, unless you narrow it, since severities are not secret. Answers outside the offered choices are refused.

### Custom fields

Your incident custom fields — or alert custom fields for an alert form, and scheduled maintenance custom fields for a maintenance form — each one a question whose answer becomes the field's value. The question takes its type and options from the custom field, and starts with its name as the question and its description as the help text, which you can change. A **File** or **Multiple files** custom field is asked as a file question, and its files go into the field.

A form asks only the custom fields you add to it, whatever **Show on Create** says: every field a form asks shows its name, description and options to anyone with the link. When a custom field is deleted, its question stays on the form but is no longer asked, and its card says so — delete the question. A field created again with the same name is a new field: add it again.

A custom field that copies its value from a monitor custom field says so on its card: when the incident or event has monitors that agree on a value for it, that value replaces the submitter's answer.

### Submitter

**Your Name** and **Your Email** ask who is submitting. They are kept with the submission and named on the private note, so your team can follow up, and are never shown on the incident or event itself. With **Follow-Ups** on, as they are for every new form, the submitter is emailed a private link to their request, each reply and each change of its state: see [Following Up on a Submission](/docs/forms/follow-ups). With them off, OneUptime never emails the submitter. Leave the two questions out, or make them optional, to take anonymous submissions.

The email must be one ordinary address, such as `ada@example.com` — not a name with the address in angle brackets, and not a list of addresses. Name and email are up to 100 characters each.

## A new form's questions

A new form starts with the questions it should almost always ask, so it works the moment it is created: the **Title**, required; the **Description**; for a maintenance form, **Starts At** and **Ends At**; and **Your Name** and **Your Email**, required. Their wording is in your dashboard's language. Change, hide or remove them as you like — except a maintenance event's start and end, without which no event can be scheduled. When your own questions say everything, hide the **Description** rather than leave a box nobody should type in: see [Hidden questions](#hidden-questions).

## Required questions

**Required** means the form cannot be submitted without an answer. An answer of nothing but spaces, tabs or line breaks counts as no answer, and a required **Checkbox** must be ticked. The server checks every required question again when the form is submitted, so a request made without the page is held to them too.

A question that is not required may be left empty: its field is then filled in from the On Submit settings, as if the form had not asked it.

## Hidden questions

Turn on **Hidden** on a card and the question is no longer shown on the form. Nobody is asked it, so it is never required, and a submission cannot answer it — the request is not even read for it. Only the [template](#templates) a submission starts from answers it, and it stays unanswered when the submitter starts from no template, or from one that leaves it empty. A template can also ask a hidden question after all, for its own case: see [How a template asks each question](#how-a-template-asks-each-question).

Hide a question when its answer is your team's to decide, not the submitter's:

- **The incident's Description**, when the questions you added say everything. Hidden, it no longer invites people to type there; give each template the standard text you send for its case, or let incidents start without one.
- **A custom field your workflows or rules read**, such as a notification type, set by each template.
- **A question of the form's own** whose answer only your team needs on the private note.

A hidden question keeps its place, its label and its settings, so you can show it again at any time. A field the form's target cannot be created without — a maintenance event's **Starts At** and **Ends At** — cannot be hidden. A hidden question's answer is checked and stored exactly as a typed answer would be, and kept with the submission.

## Templates

A form's **Templates** page holds named sets of answers people can start the form from — one for each case your team reports often, such as **Application Outage**, **Planned Maintenance** or **Service Restored** — so one form, and one link, serves them all.

:::steps
### Add a template

Click **Add Template**. The editor has two parts. **Questions** lists every question of the form with how this template asks it — see [How a template asks each question](#how-a-template-asks-each-question). **Answers** lists them again, hidden ones included and none of them required: fill in what the template should answer, and leave the rest to the person submitting. An answer to a question the template does not ask says so under it — it is used as it is.

### Choose the default

**Default** makes it the template the form opens with. Only one template can be the default, and a form whose only template is its default is simply a pre-filled form.

### Share its link

**Copy Link** copies the template's own link, which opens the form with it filled in. See [Sharing & Security](/docs/forms/sharing-and-security#a-link-for-each-template).
:::

Each template lists what it fills in and the questions it asks its own way, such as **Scheduled Maintenance Date · Hidden**, and has **Edit**, **Duplicate** — a copy right after it, named like **Application Outage 2** — **Move Up** and **Move Down**, for the order the form lists them in, and **Delete**.

On the public page, a form with templates lists them over its questions, under **Start from a template**. Choosing one fills the form in and asks the questions as that template asks them; the submitter can still change any answer before submitting, and choosing another starts the form over from that one. The page opens with the template its link names, otherwise with the default, otherwise with none. **Preview** lists the templates and opens on the default too.

> [!IMPORTANT]
> Everyone who opens the link sees every template's name and its answers to the questions it asks — that is how the page fills itself in. A template's answers to questions it does not ask never leave the server, so keep anything internal in a hidden question.

Every answer of every template is checked against its question when the templates are saved — an option the question offers, a record the form offers, text that fits — and so is every question a template asks its own way, and saving is refused with a message that names the template and the problem, whether it comes from the dashboard, the API or Terraform. A template's name is up to 100 characters and unique within the form, and a form has up to 50 templates. When you later change the questions, a template's answer to a question you removed, or that no longer fits it, is simply not used, and the next save of that template drops it. Saving the other templates is never refused for it: what a template already held is not checked again.

### How a template asks each question

Different cases need different questions: an outage needs the affected application and not a maintenance window, planned maintenance needs the window. Rather than build a form for each case, let each template ask the form's questions its own way. In a template's **Questions**, each question has one of these:

| Setting | When someone starts from the template |
| --- | --- |
| **Form default** | The question is asked as the form asks it — required, optional or hidden, as its card in the builder says. The picker says which, such as **Form default (Hidden)**, and follows the card when you change it. |
| **Required** | The question is asked, and the form cannot be submitted without an answer. |
| **Optional** | The question is asked, and may be left empty. |
| **Hidden** | The question is not asked. The template's own answer to it, if it has one, is the answer, as for a question the form hides. |

One incident form can so serve both cases:

| Question | Application Outage | Planned Maintenance |
| --- | --- | --- |
| Application Name | Required | Required |
| Affected Facilities | Required | Optional |
| Scheduled Maintenance Date | Hidden | Required |

Every question starts on **Form default**, and so does every question you add to the form later, in every template. A maintenance event's **Starts At** and **Ends At** are always asked and always required: no template can change them. A template can hide every other question and answer them itself: its link is then a form of one button, **Submit** — handy for a case such as **Service Restored**.

The page follows the template the submitter chooses: picking another one draws the form again with that template's questions, and **Preview** does the same. The server holds every submission to the questions the template it names asks, whatever sent it: a question the template requires must be answered, and one it hides is not read from the request — the template's own answer is used. A submission that names no template, or a template deleted since, is held to the form's own settings. A question the form hides is shown to the public page only when a template asks it.

## When the builder flags a question

A card with something wrong says what, in amber:

| The card says | What is wrong |
| --- | --- |
| **This custom field was deleted, so the question is not asked. Delete the question.** | The public page leaves the question out. |
| **Choose at least one to offer, or the question is not asked.** | A field answered by choosing records offers none: pick the monitors, labels or status pages it offers. |
| **Add at least one option.** | A dropdown or multi-select has nothing to choose from. |
| **Write the question.** | The question has no text. |

The form cannot be saved while a question has one of the last three: **Save Changes** says which question and what is wrong, and the preview leaves such a question out. Saving checks the questions as a whole too, and is refused with a message that names the problem when, for example, two questions ask for the same field, or a maintenance form does not ask when the maintenance starts and ends — whether the questions come from the builder, the API, Terraform or a workflow.

## Preview

**Preview** opens the form exactly as people see it at its link — the same logo, questions, inputs, options and checks, its list of templates, and only the questions the chosen template asks — and lets you fill it in. Nothing you enter there is submitted: **Submit** only checks your answers, and **Fill It In Again** starts over. The preview shows the questions as they are in the builder, saved or not, and says when it leaves a flagged question out.

## What the submitter sees

The public page shows the form's logo — the OneUptime logo until you upload yours — then the form's name and description, its templates if it has any, the questions it asks — as the chosen template asks them, or the ones it does not hide when no template is chosen — and **Submit**, and the browser tab shows the form's name and its favicon. It is in the submitter's language when OneUptime has it — the language they last chose in OneUptime on that browser, or else the one their browser asks for — and in English otherwise. Your questions, options and help texts are shown as you wrote them.

After submitting, the page says "Thank you — your response was submitted." and gives the number of what was created — "Your reference number is INC-42." — followed by the form's thank-you message, if you wrote one on the **Share** page. **Submit another response** opens an empty form. With **Follow-Ups** on, it also offers **Open your request**, the private link the submitter is emailed too. With them off, the submitter gets no email and no way back to the incident or event.

## Size limits

| Answer | Limit |
| --- | --- |
| An incident's **Title** | 500 characters, not counting spaces at either end. |
| An alert's **Title** | 500 characters, not counting spaces at either end. |
| A maintenance event's **Title** | 100 characters. |
| **Description** | 20,000 characters. |
| Any other text answer | 10,000 characters. |
| A multi-select answer | 100 choices. |
| **Your Name**, **Your Email** | 100 characters each. |
| A file | 10 MB, of the kinds a [file custom field](/docs/incidents/settings#file-fields) takes. |
| A **Multiple Files** question | 10 files. |
| The files of one submission | 10 files, 20 MB together. |

A submission that breaks a limit, leaves out a required answer or gives an answer that does not fit its question is refused with a message that says which, and nothing is created. Answers to questions the form does not ask are ignored.

## Next steps

:::cards
- [What a Submission Creates](/docs/forms/on-submit): How the answers and the On Submit settings become an incident or a maintenance event.
- [Following Up on a Submission](/docs/forms/follow-ups): Let submitters follow what they sent, write to your team and add others.
- [Sharing & Security](/docs/forms/sharing-and-security): Sharing the link, a link for each template, and what protects them.
- [Incident Settings & Automation](/docs/incidents/settings): Incident custom fields and templates.
:::
