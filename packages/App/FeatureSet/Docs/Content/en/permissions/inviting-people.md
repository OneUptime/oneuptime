# Inviting People

People join a project by invitation. You invite someone's email address to a team, they accept, and from then on their team decides what they can do. This page shows how to invite people, what they see, and how to change or end their access later.

:::cards
- [Invite someone](#invite-someone): An email address and a team.
- [Accept an invitation](#accept-an-invitation): What the invited person sees and does.
- [Change someone's teams](#change-someones-teams): Give them more access, or less.
- [Remove someone](#remove-someone-from-the-project): What leaving the project takes away.
:::

## How an invitation works

```mermaid title="From an invitation to a member"
flowchart TB
    invite["You invite an email<br/>address to a team"] --> sent["Invitation Sent:<br/>no access yet"]
    sent --> mail["They get an email:<br/>create an account<br/>or sign in"]
    mail --> decide{"Do they<br/>accept?"}
    decide -->|"Accept"| member["Member: the team's<br/>permissions apply"]
    decide -->|"Decline"| deleted["The invitation<br/>is deleted"]
```

- **Their team decides what they can do.** Nobody holds permissions of their own: a person can do what the teams they are in allow. See [Users, Teams & Permissions](/docs/permissions/index).
- **Nothing is granted until they accept.** A pending invitation shows as **Invitation Sent**, and gives no access to the project. On a self-hosted server, a master admin can [have people join without one](#add-people-without-an-invitation).
- **One acceptance covers the project.** Accepting one invitation accepts every other invitation the person has to the same project. A member you add to another team later is on it at once, with nothing to accept.

## Before you begin

- **A role that invites people.** Project Owner, Project Admin, or a role with the **Invite New Members** permission. You can invite people only to a team whose permissions you hold yourself, because an invitation hands them the team's access.
- **On OneUptime Cloud, room in your plan.** Every person in the project is a seat on its bill, from the moment they are invited. The Free plan has room for one person. See [Billing & Usage](/docs/configuration/billing#your-plan-and-seats).
- **No SCIM Push Groups.** While your identity provider manages the project's teams through SCIM Push Groups, you invite and remove people there, not in OneUptime.

## Invite someone

:::steps
### Open Users

Go to **Products → Settings → Users**. The **Users** list shows everyone in the project, the teams they are in, and whether they have joined.

### Click Invite User

Click **Invite User**. The **Invite New User** dialog opens.

### Enter their email address

Type their address in **Email**. As you type, **Email** suggests the project's people by name or address, and says who is **Invited** and who is **Already in this team**: click one to fill in their address. On a self-hosted server, a master admin is also offered the server's other accounts, marked **Not in this project yet**, and so is anyone who may invite people, once a master admin allows it in the Admin Dashboard. For an address you type, the dialog also asks for a **Name**, which is optional: if they have no OneUptime account yet, it is set up with that name. Until they accept, the project shows them by that name, or by their address alone, never by the name or picture of their own account. The Admin Dashboard's invitation forms suggest people in the same way.

### Pick their team

**Team** starts on the project's members team: the team that holds Project Member for the whole project, or else the one named Members. Pick another team to give them more access, or less. **Team** starts empty when the project has no such team, or when you could not invite anyone to it yourself.

### Send the invitation

Click **Invite**. OneUptime emails the invitation and opens the person's page. They show as **Invitation Sent** until they accept.

On a self-hosted server that cannot send email yet, no email goes out, and they show as **Invited**. A master admin sees **Send them their invitation link** first: copy the link, send it to them yourself, then click **Done**. Anyone else asks the server's admin to [set up email](/docs/emails/smtp#open-the-form). Email set up later does not send the invitations made before it: they get in with their invitation link, or by signing up with the address you invited.
:::

> [!TIP]
> Invite people to the narrowest team that lets them do their work. You can add them to more teams later, and each team they join adds to what they can do.

## Accept an invitation

The invitation email names the project and who invited them. Its button is **Create Your Account** for someone who has no OneUptime account yet, and **Sign In to OneUptime** for someone who has one. If SSO will manage their sign-in, because the project manages its people's sign-in with SSO and so does every other project they are in, or because the whole server requires SSO, the email says so instead, and its button is **Sign In with SSO**.

**Create Your Account** opens the sign-up page with their address and the name you typed filled in, and says which project invited them and who. Signing up there joins the project, with nothing more to accept. **Sign In with SSO** opens the same page, offering single sign-on instead of a password: signing in there with one of the project's identity providers joins the project.

On a self-hosted server that cannot send email yet, nobody is emailed: the invitation link they are sent instead opens the same sign-up page, or the sign-in page for someone who already has an account.

Someone who signs in, or signs up another way, accepts in one of two places:

| Where they are | What they see | What they click |
| --- | --- | --- |
| In no project yet | The invitation, on the page they land on after signing in | **Accept & Join**, or **Decline** |
| In another project already | The pending invitation on the bell at the top right, which opens **Project Invitations** | **Accept**, or **Reject** |

Accepting puts them in the project straight away, with their team's permissions and the notification setup every member starts with: see [What you start with](/docs/notifications/index#what-you-start-with). Declining deletes every invitation they have to the project, so joining later takes a new one.

## Add people without an invitation

On a self-hosted server that one organization uses, a master admin can have everyone join at once: whoever is added to a team is on it straight away, in every project, with no invitation to accept. This is off until a master admin turns it on, and OneUptime Cloud does not have it.

:::steps
### Open the sign-in settings

In the Admin Dashboard, go to **Settings → Authentication**.

### Turn it on

Turn on **Add people to teams without an invitation** and click **Add Without Invitation**. OneUptime asks you to [confirm it's you](/docs/introduction/your-account#confirm-its-you) first: no API key can turn it on.
:::

From then on it counts for everyone who is added to a team, in the dashboard, through the API, with Terraform or by Ask AI:

- **They join at once.** They show as **Member**, and an email tells them which project they were added to. Someone added to several teams of a project within an hour gets one email.
- **They need no account yet.** OneUptime makes one for the address and emails it the link to finish creating it, even while sign-up is off. Only someone who can read that address's email can use the account.
- **Everything else still counts.** You can add people only to a team whose permissions you hold yourself, and a project that requires SSO still asks for it before it lets them in.
- **Invitations sent before still wait.** The person accepts them as before. Adding them to another team of the project accepts them too.

> [!WARNING]
> Leave it off if the server hosts more than one organization. Anyone who may add people to a team could then bring any account on the server into their project without asking its owner. The project sees that person's name and picture, and its sign-in rules, such as requiring SSO, apply to them.

## See who is in the project

**Users** has one row per person:

| Column | What it shows |
| --- | --- |
| **User** | Their name and email address. Until they accept, the name you typed for them, if any. |
| **Teams** | Every team of the project they are in, or invited to. |
| **Status** | **Member** once they have joined, with a count of any invitations to other teams they have not accepted yet. **Invitation Sent** until then, **Email Not Sent** when the mail service refused their latest invitation email, or **Email Bounced** when their own mail server refused it. On a self-hosted server that cannot send email yet, **Invited** instead: the invitation is created, but no email goes out. |

Filter the list by **User**, **Status** or **Team**. Click a row to open the person's page:

| Page | What it is for |
| --- | --- |
| **Profile** | Their name, email address, picture and user ID. |
| **Teams** | The teams they are in. Add or remove a team here. |
| **Readiness**, **Notification Methods**, **How to Reach Me** | Whether they can be paged, and how. Shown to Project Owners, Project Admins, the person themselves, and anyone who may read people's notification rules. See [Readiness & Reports](/docs/on-call/readiness). |
| **Custom Fields** | The project's custom fields for people, when it has any. |
| **Remove from Project** | Take them out of the project. |

## Change someone's teams

:::steps
### Open their Teams page

On **Users**, click the person, then **Teams**.

### Add them to a team

Click **Invite**, pick the **Team**, and click **Invite** in the dialog. A member is on the new team at once. Someone who has not joined yet gets one more invitation, and accepting either one accepts both.

Your project emails someone one invitation an hour at most. An invitation within an hour of the last email, to another team or after you removed them, is made, but no second email goes out until they accept or decline one. **Resend Invitation** in their row menu on **Users** still sends one.

### Take them off a team

Click **Remove** on the team's row. If it is the last team they have joined, removing it takes them out of the project, and the dialog says so before anything changes.
:::

The Owners team always keeps at least one member who has joined, so a project never loses its last owner.

## Remove someone from the project

On **Users**, open the person's row menu, **⋯**, and click **Remove from Project**. Or open the person and choose **Remove from Project** in their side menu. To remove several people at once, select their rows and delete the selection: each of them is removed the same way.

If your role removes people only from some teams, such as the ones you own, **Remove from Project** is locked for someone who is also in a team you can't remove them from, and names the teams that keep them in the project, the ones you may see. Removing several people at once leaves them out, and says so.

Where single sign-on or SCIM adds people to the project by itself, someone whose last team [blocks a permission](/docs/permissions/index#allow-and-block) can't leave it on their own, because they would come back without the block: someone who holds that permission, such as a Project Owner, has to take them off it.

Removing someone takes them off every team of the project. They lose access at once, even while signed in, are taken off its on-call schedules and escalation rules, and stop getting its notifications. Their OneUptime account is not deleted, and you can invite them again. [Users, Teams & Permissions](/docs/permissions/index#users) lists everything that leaving a project takes with it.

## Other ways people join

- **Single sign-on.** Someone who signs in with the project's identity provider for the first time joins the teams the provider names. See [Roles and teams for SSO users](/docs/identity/sso#roles-and-teams-for-sso-users).
- **SCIM.** Your identity provider creates people and adds them to the connection's default teams. See [SCIM](/docs/identity/scim#how-a-project-user-is-provisioned).
- **The Admin Dashboard.** On a self-hosted installation, a master admin can add someone to a project and accept the invitation for them. See [Users, Teams & Permissions](/docs/permissions/index#users). A master admin can also create someone's account under **Users** with **Create User**: they enter a name and an email, and OneUptime emails that address a link to choose a password, which works once, for 7 days. To set the password for them instead, they open **More fields**. If the email is not sent, they are shown the link to send themselves.

## Troubleshooting

:::details "This person has already been invited to this team, or is a member of it"
They are on that team already, as a member or with an invitation they have not accepted. Open them on **Users** to see their teams, or invite them to another team. If they have not joined yet, **Resend Invitation** in their row menu sends their invitation email again.
:::

:::details "You have reached the user limit for the free plan"
On OneUptime Cloud, a project on the Free plan has room for one person. Change the plan, then invite again. See [Change the plan](/docs/configuration/billing#change-the-plan).
:::

:::details "Too many invitations were sent to this email address in the last hour"
Your project can send one address 10 invitations an hour, to its teams and its private status pages together. Other projects' invitations do not count. Wait an hour, then invite them again.
:::

:::details "This invitation cannot be sent right now"
OneUptime sends one address no more than 50 invitations an hour from all projects together, and this one would go past that. Nothing was created. Try again in an hour.
:::

:::details "You can remove this person from only some of their teams, so you can't remove them from the project"
Your role removes people only from some of the project's teams, such as the ones you own, and this person is in others too. Remove them from your own teams on their **Teams** page, or ask a Project Owner or Project Admin to remove them from the project.
:::

:::details The invitation email did not arrive, or its link expired
The invitation does not depend on the email. Ask them to sign up with the address you invited: OneUptime emails that address a new link to finish creating the account. Someone who already has an account signs in and finds the invitation waiting.

To see whether it went out, open the **Email** tab of the project's **Notification Logs**: each invitation's row says whether it was sent, and why not. On a self-hosted server, a master admin also finds every email the server failed to send in its [email log](/docs/emails/email-providers#see-what-the-server-sent).

On a self-hosted server that cannot send email yet, signing up cannot email them a new link either: it tells them to ask for their invitation link. Once the server's admin has [set up email](/docs/emails/smtp#open-the-form), signing up works as above. Until then, a master admin can send them a new link, which works once, only for that address, for 7 days: on **Users**, open the person's row menu, **⋯**, and click **Get Invitation Link**.
:::

:::details A person shows Email Not Sent
The mail service refused their latest invitation email, so nothing reached them. Point at **Email Not Sent**, or tap it, to see why, as the **Email** tab of the project's **Notification Logs** says it. Check the address you invited, then, once email works, open the person's row menu on **Users**, **⋯**, and click **Resend Invitation**: they show as **Invitation Sent** again once it goes out. On a self-hosted server, the server's admin can send them their invitation link instead: a master admin clicks **Get Invitation Link** in the same menu.
:::

:::details A person shows Email Bounced
The mail service sent their latest invitation email, and their own mail server refused it for good, as it does for an address that does not exist or a mailbox that is closed. Point at **Email Bounced**, or tap it, to see that server's answer, as the **Email** tab of the project's **Notification Logs** says it. Check the address you invited, then open the person's row menu on **Users**, **⋯**, and click **Resend Invitation**: they show as **Invitation Sent** again once it goes out. If the address is wrong, click **Remove from Project** in the same menu, and invite the right address.
:::

:::details Invite User says users are managed by SCIM Push Groups
Your identity provider manages the project's teams. Invite or remove people in the identity provider, or turn Push Groups off under **Project Settings → Security → SCIM** to manage them here.
:::

## Next steps

:::cards
- [Users, Teams & Permissions](/docs/permissions/index): Decide what each team can do.
- [Project Settings](/docs/configuration/project-settings): Everything that applies to the whole project.
- [Your Account](/docs/introduction/your-account): Sign-in, profile and the projects you belong to.
- [SCIM](/docs/identity/scim): Let your identity provider manage people and teams.
:::
