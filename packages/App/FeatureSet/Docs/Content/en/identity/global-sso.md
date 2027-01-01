# Global SSO

Global SSO lets a OneUptime **instance administrator** (master admin) configure a SAML 2.0 or OpenID Connect (OIDC) identity provider **once**, at the instance level, and connect it to any project on the server. Instead of every Project Owner configuring their own identity provider, a master admin sets up one that serves the whole instance.

> [!NOTE]
> Global SSO, including the instance-wide "Require SSO to Sign In" toggle, is part of every OneUptime edition: every self-hosted instance has it, the Community Edition included, and it needs no license. It is instance administration, so it does not apply to OneUptime Cloud. See [Enterprise Edition](/docs/self-hosted/enterprise) for what each edition includes.

:::cards
- [Set up a provider](#setting-up-global-sso): Create it, give your identity provider OneUptime's URLs, and test it.
- [How users sign in](#how-users-sign-in): Existing members only, or newcomers added to the projects you attach.
- [Enforce SSO](#enforcing-sso): Require SSO for one project, or for the whole instance and its sign-in page.
- [Turn a provider off](#turning-a-provider-off-or-deleting-it): What ends, and which changes OneUptime refuses.
:::

## Global SSO vs. Project SSO

|                | Project SSO                            | Global SSO                                      |
| -------------- | -------------------------------------- | ----------------------------------------------- |
| Configured by  | Project Owner or Project Admin (Project Settings) | Instance master admin (Admin Dashboard)         |
| Scope          | A single project                       | The whole instance — connectable to any project |
| Sign-in result | Access to that one project             | Access to every project the user can reach      |

For a single project's own provider, see [SSO](/docs/identity/sso).

## Setting Up Global SSO

:::steps
### Open the provider list

Sign in as a master admin and choose **Admin Dashboard** in your user menu. Then go to **Settings** > **Single Sign-On**. It lists the instance's SAML providers, then its OpenID Connect providers, and ends with the **Require SSO** card.

### Create the provider

:::tabs
@tab SAML
- Click **Add SAML Provider**.
- Enter a **Name**, the **Sign On URL** and **Issuer** from your identity provider, and paste the **Public Certificate**. Everything else is filled in under **More fields**: the **Signature Method** (`RSA-SHA256`), the **Digest Method** (`SHA256`) and a description (`Sign in with` and the name). The two methods are only a note for you: each response says how it is signed, and OneUptime checks it with the certificate. Saving opens the provider's page.
@tab OpenID Connect
- Click **Add OIDC Provider**.
- Enter a **Name**, the **Issuer URL**, and the **Client ID** and **Client Secret** of the app you registered in your IdP. Pasting the IdP's discovery URL into **Issuer URL** works too. Everything else is filled in under **More fields**: the **Discovery URL** (the issuer followed by `/.well-known/openid-configuration`), the **Scopes** (`openid email profile`), the `email` and `name` claim names, and a description (`Sign in with` and the name). Change them only if your IdP needs it. Saving opens the provider's page.
:::

### Copy OneUptime's URLs into your identity provider

:::tabs
@tab SAML
On the provider's page, the **Identity Provider URLs** card shows the **ACS URL (Assertion Consumer Service / Reply URL)** and the **Issuer (Entity ID)**. Paste both into your identity provider (Okta, Microsoft Entra ID, OneLogin, JumpCloud and more).
@tab OpenID Connect
On the provider's page, the **Identity Provider URL** card shows the **Redirect URI (Callback URL)**. Add it to your identity provider's allowed redirect URIs.
:::

### Turn the provider on

A new provider starts switched off. Click **Edit Configuration** on the provider's page and turn **Enabled** on.

Enabling a global provider only adds it to the sign-in page's single sign-on options — it never forces SSO or locks anyone out, so it is safe to enable, test, and disable again if needed. While the whole instance requires SSO, though, the providers that are on are all the sign-in page offers: test a provider before you require SSO.

### Test the provider

Use the link in the **Test this SSO provider** card (**Test this OIDC provider** for OpenID Connect) to run an end-to-end sign-in through your identity provider. **Test Sign-in** in the provider's row on **Single Sign-On** starts the same sign-in in a new tab. You do not need to attach any projects first: the test signs you in to the projects you already belong to. The provider must be enabled for the link to work.
:::

## How Users Sign In

How a global provider behaves depends on whether you attach any projects to it:

```mermaid title="What a global provider does at sign-in"
flowchart TB
    S["Someone signs in"] --> A{"Projects attached?"}
    A -->|"No"| K{"Has an account?"}
    K -->|"No"| R["Refused: invite<br/>them first"]
    K -->|"Yes"| E["Signed in to<br/>their projects"]
    A -->|"Yes"| D{"New, with sign-up<br/>disabled?"}
    D -->|"Yes"| R
    D -->|"No"| P["Added to<br/>attached projects<br/>they are not in yet"]
    P --> E
```

- **No projects attached (default-all / invite-first):** Users can sign in with the provider and reach **any project they are already a member of**. New users are **not** created automatically — a user must be invited to a project first. Use this for company-wide SSO where memberships are managed elsewhere.

- **Projects attached (auto-provisioning):** Open the provider and use the **Attached Projects** table to attach one or more projects, each with a set of default teams. Users who sign in are **auto-provisioned** into those projects and added to the default teams: someone new on their first sign-in, and someone who already has an account, such as one you created by hand, on their next. A project you attach starts on its members team; pick other teams if newcomers should start with different access. An attached project with no teams adds nobody. Add one project + teams at a time to build the list; to change an attachment, delete it and add it again.

Someone who is already a member of an attached project keeps the teams they have there.

Two questions on the provider change this, folded under **More fields**. Each starts on its first answer:

| Question | Answers |
| --- | --- |
| **People without an account** | **Get one on their first sign-in**: they join the attached projects; with none attached, they must be invited first. **Must be invited first**: they must be invited to a project before they can sign in with this provider, even when projects are attached. |
| **Where this sign-in counts as SSO** | **Every project**: projects that require SSO accept a sign-in with this provider. **Attached projects only**: signing in with this provider meets SSO enforcement only in its attached projects, so people already signed in can lose access to the others. |

With **Every project**, signing in with the provider meets SSO enforcement in every project the person belongs to, and attached projects only decide where newcomers are added: neither answer adds anyone to a project. While no project with teams is attached, the provider's page says under **People without an account** that nobody new can sign in yet.

## Email addresses your identity provider has not verified

A global OpenID Connect provider finds the account it signs in by the email address it sends, as a project's provider does, and master admins' accounts are found the same way. So it signs nobody in with an address the provider says it has not verified, with an `email_verified` claim of `false` or of something that is neither true nor false. Otherwise someone could put a master admin's address on their account at the provider, and sign in to the whole instance as them. A provider that sends `email_verified` as `true`, or sends none, as Microsoft Entra ID does, signs people in as before.

Through authentik 2025.10 and later, nobody signs in until you change its `email` scope mapping, and through Keycloak, nobody whose address it has not verified. What to change there, what still signs in and what the person sees are on the [SSO](/docs/identity/sso#email-addresses-your-identity-provider-has-not-verified) page. Master admins with a password can sign in with it while you do, at `/accounts/admin-login` while the whole instance requires SSO.

## Signing out of the identity provider too

Signing out of OneUptime leaves the person signed in at the identity provider, so on a shared computer the next person who signs in with that provider gets in as the one who left. Click **Edit Configuration** on a SAML or an OpenID Connect provider and turn on **Sign Out of the Identity Provider Too** under **More fields**: signing out of OneUptime then ends the provider's session too, and the provider sends the browser back to OneUptime. It is off by default, since on a personal laptop it would also sign the person out of every other app that uses the provider.

:::tabs
@tab SAML
Enter your identity provider's sign-out URL as the **Sign Out URL**, under **More fields**: the switch cannot be turned on without it. Then give your identity provider the **Single Logout URL** that the **Identity Provider URLs** card shows, and the certificate OneUptime signs its sign-out requests with, from **Download Signing Certificate** on the same card. When the person signs out at the identity provider, or of another app that uses it, an identity provider that sends sign-out requests to its apps signs them out of OneUptime too.
@tab OpenID Connect
Register the sign-out redirect URI that the **Identity Provider URL** card shows with your provider, as an allowed post-logout redirect URI. A provider whose discovery document names no `end_session_endpoint`, such as Google, cannot turn it on.
:::

Where Okta, Microsoft Entra ID, Auth0 and Keycloak keep these settings is on the [SSO](/docs/identity/sso) page.

## Signing in again to confirm it's you

Someone who signs in only through a global provider confirms it's them with **Sign In Again** before they change how they sign in or delete their account: OneUptime sends them back to the provider with `ForceAuthn="true"` for SAML, or `prompt=login` and `max_age=0` for OpenID Connect (`prompt=login` alone for Microsoft Entra ID), and counts it only when the provider says, in `AuthnInstant` or `auth_time`, that they signed in at or after that moment. Adding, changing or deleting a global provider asks you to [confirm it's you](/docs/introduction/your-account#confirm-its-you) first.

What to set in Okta, Microsoft Entra ID, Keycloak and Google Workspace is on the [SSO](/docs/identity/sso#signing-in-again-to-confirm-its-you) page.

## Enforcing SSO

Configuring a global provider does not force anyone to use it; password login still works. On a server that cannot send email, though, someone's first sign-in with the provider removes their account's password, passkeys, two-factor authentication and connected MCP clients and signs it out everywhere else, because somebody else could have set them up. The same goes for an account that a project's own SSO made. To require SSO, turn the requirement on for a project or for the whole instance:

- **Per project:** a project can require SSO, and optionally require a _specific_ provider (project or global). With **Manage Sign-In with SSO** also on, people whose every project manages sign-in this way get no password, passkey or two-factor authentication in OneUptime. See [Requiring SSO for Your Project](/docs/identity/sso#requiring-sso-for-your-project).
- **Instance-wide:** the **Require SSO** card at the bottom of **Admin** > **Settings** > **Single Sign-On** has a **Require SSO to Sign In** switch that forces SSO for every user across the instance. It asks you to confirm before it turns on, and saves as soon as you do. Master admins remain exempt so they cannot be locked out. On a server that cannot send email, someone who was made a master admin after signing up should set a new password after their first sign-in with the provider, which removes the one they had.

While the whole instance requires SSO:

- The sign-in page offers only SSO: a button for each global provider that is on, and no password, passkey, emailed link, Google or Microsoft sign-in, or sign-up. It keeps the email lookup that finds a project's own provider only while some project has one.
- OneUptime refuses a password, a passkey, an emailed link, a Google or Microsoft sign-in and a sign-up with "This server requires single sign-on (SSO). Sign in with SSO instead." Only a master admin's password or passkey still signs them in. People get their account by signing in with SSO or by an invitation.
- People other than master admins cannot set a password, a passkey, a security key, an authenticator app, backup codes or two-factor authentication, and a password reset emails them no link. Their **User Profile** has no **Security** section, and its **Overview** names the providers they sign in with. What they set up before stays saved but unused until the requirement is turned off.
- The **Require SSO** card says how many of them still have a password or two-factor authentication saved, which would sign them in again if SSO stopped being required. **Clear Sign-In Settings** deletes their passwords, passkeys, security keys, authenticator apps and backup codes, turns two-factor authentication off and ends the sessions they signed in to without SSO, after asking. It cannot be undone, master admins keep theirs, each person's projects record it in their audit logs, and each person is emailed what was removed and how they sign in now. Clearing asks you to [confirm it's you](/docs/introduction/your-account#confirm-its-you) first.
- On a person's **Authentication** page in **Users**, **Clear Sign-In Settings** does the same for that one person, and **Set Password** and **Send Password Reset Link** say that a password will not sign them in. You cannot clear your own there, and clearing another master admin's asks you to confirm they are one.
- Someone already signed in with a password signs in with SSO to open a project. They land on the project's single sign-on page, which offers the project's own providers and the global providers that sign people in to it. The **Require SSO** card says how many people are still signed in without SSO, and **Sign them out** ends their sessions on every device at once. Master admins stay signed in.
- Master admins sign in with their password at `/accounts/admin-login`, which the sign-in page does not link to. The **Require SSO** card shows the whole address under the switch, as **Master admin sign-in**: keep it, to turn the requirement off if your identity provider stops working.

Turning **Require SSO to Sign In** on needs an SSO provider that signs people in, so nobody is locked out by it:

- For the whole instance, every project that does not require SSO itself needs one: one of its own SAML or OIDC providers that is on, or a global provider that is on and signs people in to it. While a project has none, turning the switch on is refused, and the message names the projects (or, when there are many, the first few and how many). Turn on a global provider, or a provider in those projects, first. A project that requires a specific provider needs that one: while it is off, deleted, or does not sign people in to the project, the message names the project apart - turn that provider on, or require another one there, first.
- For a project, the same is asked of that project, and of the provider it requires when it requires one.
- A save that sends **Require SSO to Sign In** on while it is on already - with other settings, or from the API - is checked the same way, for the instance or for a project, and so is one that names the provider a project requires already.
- For a new project, which has no provider of its own yet: while the instance requires SSO, creating a project needs a global provider that is on and signs people in to every project, or nobody, its creator included, could open it. Without one, creating a project is refused, and the message asks a server admin to turn one on. Master admins can still create projects. A project created with **Require SSO to Sign In** already on needs the same, whoever creates it.

Turning it off is never refused.

## Turning a provider off or deleting it

Turning a global provider off, deleting it, or restricting it to its attached projects ends the sign-ins it gave where it no longer signs people in. Where SSO is required, people who signed in with it have to sign in with SSO again at their next request, the pages they have open stop receiving live updates at once, and an MCP client someone connected after signing in with it stops working in the project.

Turning the provider on again does not bring those sign-ins back: people sign in with it again. A provider that was already off when you upgraded counts as turned off at the upgrade.

A new certificate or client secret, other URLs or a new name keep everyone signed in.

### Every project that requires SSO keeps a way in

A project that requires SSO, itself or because the whole instance does, always keeps a provider people can sign in to it with. So these changes are refused while they would leave such a project with no provider at all, or take away the provider it requires:

- turning a global provider off, deleting it, or restricting it to its attached projects;
- for a provider restricted to its attached projects: attaching its first project (until then it signs people in to every project), turning an attachment off, moving it to another project or provider, or removing it.

The message names the projects, or the first few and how many there are. Turn on another provider for them first, one of their own or a global one, or turn off **Require SSO to Sign In** there. A project that requires this very provider is named apart: require another provider there, or turn off **Require SSO to Sign In**, first.

Changes that let a provider sign more people in - turning it or an attachment on, lifting the restriction - are never refused. They reach every app server at once, as turning **Require SSO to Sign In** off does: people can sign in with the provider straight away. Only when another change to the same provider is saved at that very moment can an app server take up to a minute to follow.

Two changes to who can sign in are checked one after the other. If another one is being saved at the same moment and takes longer than usual - turning on **Require SSO to Sign In** for the whole instance reads every project - a change is refused with "Another change to who can sign in with SSO is being saved. Try again in a moment.": save it again. A project created at that moment waits for the change too, and if it waits too long it is refused with "The server's SSO settings are being changed. Create the project again in a moment."

## Troubleshooting

:::details "You must be invited to a project on this OneUptime instance before you can sign in with SSO"
The person has no OneUptime account yet, and the provider does not create one: either no project with teams is attached to it, or **People without an account** is set to **Must be invited first**. Invite them to a project, or attach a project, with the teams they join, to the provider. The server's log says which, without naming the person.
:::

:::details "This SSO provider does not grant access to any project you are a member of"
**Where this sign-in counts as SSO** is set to **Attached projects only**, and the person is not a member of any project attached to the provider. Attach one of their projects, or add them to an attached project.
:::

:::details "You are not a member of any project on this OneUptime instance"
The person has an account but belongs to no project, and the provider has nothing to add them to. Invite them to a project, or attach a project with default teams to the provider.
:::

:::details "Issuer URL does not match"
For a SAML provider, the issuer in your identity provider's response is not the **Issuer** saved on the provider. Copy it again from your identity provider; the two must match exactly.
:::

:::details "SAML Audience does not match"
For a SAML provider, the response was made for another application: its audience is not the provider's **Issuer (Entity ID)**. In your identity provider, set the application's entity ID to the **Issuer (Entity ID)** on the provider's page. "SAML Recipient does not match" and "SAML Destination does not match" are the same for its reply URL: set it to the **ACS URL (Assertion Consumer Service / Reply URL)**.
:::

:::details "SAML response was already used"
Each response from your identity provider signs someone in once, and only within minutes of being issued: after that it is refused with "SAML response has expired". Sign in again. If responses keep expiring, check the clocks of this server and of your identity provider.
:::

:::details "Your identity provider did not confirm your email address."
The OpenID Connect provider sent `email_verified` as `false`, or as something that is neither true nor false, so OneUptime signed nobody in, a master admin included. Have the address verified at your identity provider, or mark it verified there, and sign in again. See [Email addresses your identity provider has not verified](#email-addresses-your-identity-provider-has-not-verified).
:::

:::details "This server requires single sign-on (SSO). Sign in with SSO instead."
The whole instance requires SSO, and this was a sign-in with a password, a passkey, an emailed link, Google or Microsoft, or a sign-up. Sign in with one of the SSO buttons on the sign-in page instead. A master admin signs in with their password at `/accounts/admin-login`; to let everyone sign in with a password again, they turn off **Require SSO to Sign In** on **Single Sign-On**.
:::

## Next steps

:::cards
- [SSO](/docs/identity/sso): Set up a project's own SAML or OIDC provider.
- [SCIM](/docs/identity/scim): Let your identity provider add and remove people automatically.
- [Users, Teams & Permissions](/docs/permissions/index): What the teams newcomers join let them do.
- [Help and Support](/docs/self-hosted/help-and-support): Tell people who need an invitation whom to ask.
:::
