# SSO

Single sign-on (SSO) lets the people in your project sign in to OneUptime with your organization's identity provider (IdP), over SAML 2.0 or OpenID Connect. You manage access, passwords and multi-factor authentication in one place, and you can require SSO for everyone in the project.

> [!NOTE]
> **Edition:** SSO, including "Require SSO to sign in", is part of every OneUptime edition: self-hosted installations get it in the Community Edition, with no license needed. On OneUptime Cloud it is available on the **Scale** plan and above. See [Enterprise Edition](/docs/self-hosted/enterprise) for what each edition includes.

:::cards
- [Set up a SAML provider](#setting-up-sso): Create it in OneUptime and give your IdP two URLs.
- [Identity provider guides](#identity-provider-guides): Keycloak, Microsoft Entra ID and Okta, step by step.
- [OpenID Connect](#openid-connect-oidc): Sign in through an OIDC app instead.
- [Require SSO](#requiring-sso-for-your-project): Make SSO the only way into the project.
:::

## How SAML sign-in works

A SAML provider connects one project to one application in your identity provider. Someone signing in picks the project on OneUptime's **Sign in with SSO** page, signs in at your IdP, and comes back signed in.

```mermaid title="SAML sign-in, step by step"
sequenceDiagram
    actor U as Person
    participant O as OneUptime
    participant I as Identity provider
    U->>O: Sign in with SSO,<br/>pick the project
    O->>I: SAML request, to<br/>the Sign On URL
    I->>U: Sign-in page
    U->>I: Credentials and MFA
    I->>O: Signed assertion,<br/>to the Reply URL
    Note over O: Checks the signature<br/>and Issuer,<br/>reads the email<br/>from the Name ID
    O->>U: Signed in to the project
```

OneUptime reads only a few things from the assertion your IdP sends:

| From the assertion | What OneUptime does with it |
| --- | --- |
| Signature | Checks it against the provider's **Public Certificate**. The response must be signed, and must not be encrypted. |
| Issuer | Must match the provider's **Issuer** exactly. |
| Audience | Must be the provider's **Identifier (Entity ID)**. A response your IdP made for another application is refused. |
| Recipient and Destination | Must be the provider's **Reply URL**, the address the response was sent to. |
| `NotBefore` and `NotOnOrAfter` | The response is accepted only while they allow it, and no later than 10 minutes after it was issued, with 3 minutes of leeway for clocks that disagree. |
| Name ID | The person's email address. It must be a valid email address. |
| Name attributes | The person's name, used when OneUptime creates their account: a display name (`displayName`, or `http://schemas.microsoft.com/identity/claims/displayname`), or a first and last name (`firstName` and `lastName`, or the `givenname` and `surname` claims Microsoft Entra ID sends by default). Optional. |
| `http://schemas.microsoft.com/identity/claims/objectidentifier` | The person's object ID, which Microsoft Entra ID sends by default. The first sign-in through the provider links the account to it, and a later sign-in that names the account's email address with another object ID is refused. Optional. |

Each response signs someone in once. Sent again, for example by going back in the browser after signing in, it is refused: sign in again.

People who sign in for the first time join the provider's **Teams**, which decide what they can do: see [Roles and teams for SSO users](#roles-and-teams-for-sso-users).

> [!NOTE]
> On OneUptime Cloud, the first time someone signs in to the project with one of its SAML or OIDC providers, OneUptime emails them a link instead of signing them in. They open it, confirm that this provider may sign them in, with their second step if they use two-factor authentication, and continue to sign in. The link works once, for 24 hours. This happens once for each provider, and again whenever the provider's issuer, URLs, certificate, client ID or email claim changes, when they reset their password by email or turn on two-factor authentication, and if they leave the project and come back. Someone you invite whose sign-in is managed by SSO gets no such email, whether or not they already have a OneUptime account, unless they use two-factor authentication: picking one of the project's providers on the page their invitation opens signs them in straight away, because their invitation's link has already proved the mailbox is theirs. Self-hosted installations sign people in straight away. Every sign-in that does not go straight through gets this same answer on OneUptime Cloud, whether or not the address has an account: someone with no account yet gets the email too, and their account is made when they confirm, while a blocked account or a OneUptime administrator gets no email. A self-hosted installation refuses those two with one message instead. The one exception on OneUptime Cloud is someone with two-factor authentication who confirmed a provider before OneUptime asked for their second step: they are asked for a code straight away, once, and get no email.

On a self-hosted installation that cannot send email, nobody has confirmed the address of an account that was made with a password, so somebody else could have set it up. Signing in with the project's SSO does not settle whose account it is, so it removes nothing. The first sign-in with the server's own [Global SSO](/docs/identity/global-sso), Google or Microsoft settles it: OneUptime then removes the account's password, passkeys, two-factor authentication and connected MCP clients and signs it out everywhere else. This does not happen while the whole server requires SSO. An account that the project's SSO made is treated the same way on every self-hosted installation, where a sign-in link or password reset link from an email settles it too.

On OneUptime Cloud, someone who joins the project through SSO takes a seat, just like someone you invite. If your plan includes a fixed number of seats and all of them are taken, new people cannot join through SSO until a seat is free.

## Setting Up SSO

You need permission to add SSO providers — **Project Owner**, **Project Admin** or **Create Project SSO** — and, on OneUptime Cloud, the **Scale** plan. For your identity provider's side, see the [identity provider guides](#identity-provider-guides).

:::steps
1. **Navigate to Project Settings**

   - Go to your OneUptime project
   - Navigate to **Project Settings** > **Security** > **SSO**

2. **Create SSO Configuration**

   - Click **Add SAML Provider**
   - Enter a **Name** for the SSO configuration (e.g., "Keycloak SAML" or "Okta SAML")
   - Enter the **Sign On URL** from your identity provider
   - Enter the **Issuer** (Entity ID) from your identity provider
   - Paste the **Public Certificate** from your identity provider
   - On the **Sign-in** step, **Teams** starts on your project's members team: people who sign in for the first time join these teams. Only teams you could invite someone to are accepted: a team that gives more access than you have is named under **Teams**
   - Everything else is filled in under **More fields**: the **Signature Method** (`RSA-SHA256`), the **Digest Method** (`SHA256`) and a description ("Sign in with" and the name). The two methods are only a note for you: each response says how it is signed, and OneUptime checks it with the certificate

3. **Get OneUptime SSO Metadata**
   - Saving opens the **SSO Configuration** dialog. You can open it again with the **View SSO Config** button
   - Copy the **Identifier (Entity ID)**, such as `https://oneuptime.com/<project-id>/<provider-id>` — this is needed in your IdP configuration
   - Copy the **Reply URL (Assertion Consumer Service URL)**, such as `https://oneuptime.com/identity/idp-login/<project-id>/<provider-id>` — this is needed in your IdP configuration
   - A new provider starts switched off. Once your IdP has these two values, edit the provider and turn **Enabled** on

4. **Test the provider**
   - Open the link in the **SSO Sign-in Link** card and pick the provider on the page it opens. You are sent to your identity provider's sign-in page, then back to OneUptime, signed in
   - Once it works, you can [require SSO](#requiring-sso-for-your-project) for the project
:::

## Identity provider guides

Pick your identity provider. Each guide gets the IdP's values, creates the provider in OneUptime, and then gives the IdP OneUptime's **Identifier (Entity ID)** and **Reply URL**.

:::tabs
@tab Keycloak
Keycloak is a popular open-source identity and access management solution. You need a running Keycloak instance with a realm, and admin access to both Keycloak and OneUptime.

:::steps
1. **Collect your realm's values**

   - **Sign On URL**: `https://<your-keycloak-domain>/auth/realms/<your-realm>/protocol/saml`
   - **Issuer**: `https://<your-keycloak-domain>/auth/realms/<your-realm>`
   - **Certificate**: the realm's signing certificate. Open `https://<your-keycloak-domain>/auth/realms/<your-realm>/protocol/saml/descriptor` and copy the `X509Certificate` value, or open **Realm settings** > **Keys** and click **Certificate** on the RS256 key

   Keycloak 17 and later serve these URLs without the `/auth` prefix. Put the certificate between its own lines, like this:

   ```text
   -----BEGIN CERTIFICATE-----
   MIICnzCCAYcCBgFyPZ8QFzANBgkqhkiG.......
   -----END CERTIFICATE-----
   ```

2. **Create the provider in OneUptime**

   Go to **Project Settings** > **Security** > **SSO**, click **Add SAML Provider** and fill in:
   - **Name**: a descriptive name (e.g., `my-project-oneuptime`)
   - **Sign On URL** and **Issuer**: the values above
   - **Public Certificate**: the certificate, between its own `BEGIN CERTIFICATE` and `END CERTIFICATE` lines
   - **Signature Method** and **Digest Method**: already set under **More fields** (`RSA-SHA256` and `SHA256`)

   Save, and copy the **Identifier (Entity ID)** and **Reply URL (Assertion Consumer Service URL)** from the dialog that opens.

3. **Create the Keycloak client**

   In Keycloak, open **Clients** in your realm and create a client, or edit an existing one:
   - **Client Protocol** (client type): `saml`
   - **Client ID**: the **Identifier (Entity ID)** from OneUptime
   - **Root URL** and **Valid Redirect URIs**: your OneUptime URL
   - **Assertion Consumer Service POST Binding URL**: the **Reply URL (Assertion Consumer Service URL)** from OneUptime

4. **Adjust the client settings**

   - Set **Name ID Format** to `email`, and turn on **Force Name ID Format**, so Keycloak always sends the email as the Name ID
   - On the client's **Keys** tab, turn off **Client signature required** (in **Signing keys config**): OneUptime does not sign its sign-in requests

5. **Turn the provider on and test it**

   In OneUptime, edit the provider and turn **Enabled** on, then open the link in the **SSO Sign-in Link** card and pick the provider. You should be sent to your Keycloak sign-in page and back to OneUptime.
:::
@tab Microsoft Entra ID
Microsoft Entra ID (formerly Azure AD / Active Directory) is Microsoft's cloud identity service. You need a tenant that supports enterprise applications with SAML SSO, and admin access to both Entra ID and OneUptime. On OneUptime Cloud, if the Microsoft Entra application gallery lists OneUptime, add it from there: it comes with the claims OneUptime reads, and the patterns of its URLs.

:::steps
1. **Create an enterprise application in Entra ID**

   - Sign in to the [Microsoft Entra admin center](https://entra.microsoft.com)
   - Go to **Identity** > **Applications** > **Enterprise applications** and click **+ New application**
   - From the gallery: search for OneUptime, select it and click **Create**
   - Otherwise: click **+ Create your own application**, enter a name (e.g., "OneUptime"), select **Integrate any other application you don't find in the gallery (Non-gallery)** and click **Create**

2. **Copy Entra ID's SAML values**

   - In the application, go to **Single sign-on** and select **SAML**
   - In **SAML Certificates**, download the **Certificate (Base64)**, open the file in a text editor and copy its contents
   - In **Set up OneUptime**, copy the **Login URL** and the **Microsoft Entra Identifier** (**Azure AD Identifier** in older tenants)

3. **Create the provider in OneUptime**

   Go to **Project Settings** > **Security** > **SSO**, click **Add SAML Provider** and fill in:
   - **Name**: a descriptive name (e.g., `Azure AD SAML`)
   - **Sign On URL**: the **Login URL**
   - **Issuer**: the **Microsoft Entra Identifier**
   - **Public Certificate**: the Base64 certificate, including the `BEGIN CERTIFICATE` and `END CERTIFICATE` lines
   - **Signature Method** and **Digest Method**: already set under **More fields** (`RSA-SHA256` and `SHA256`)

   Save, and copy the **Identifier (Entity ID)** and **Reply URL (Assertion Consumer Service URL)** from the dialog that opens.

4. **Give Entra ID OneUptime's URLs**

   In **Basic SAML Configuration**, click **Edit** and set:
   - **Identifier (Entity ID)**: the **Identifier (Entity ID)** from OneUptime
   - **Reply URL (Assertion Consumer Service URL)**: the **Reply URL** from OneUptime

   Click **Save**.

5. **Send the email as the Name ID**

   In **Attributes & Claims**, click **Edit**. The application from the gallery has these set already: check them.
   - Set **Unique User Identifier (Name ID)** to the user's email address: `user.mail`, or `user.userprincipalname` where that is the email address
   - Set the **Name identifier format** to `Email address`
   - Keep Entra ID's default claims: new accounts get the person's name from `givenname` and `surname`, and the account is linked to the person's object ID, `objectidentifier`. Optionally, add a claim named `http://schemas.microsoft.com/identity/claims/displayname` with the source attribute `user.displayname`, to name new accounts with the display name instead. OneUptime ignores the other claims

6. **Assign users and groups**

   In the application's **Users and groups**, click **+ Add user/group**, select the users and groups to give SSO access, and click **Assign**.

7. **Turn the provider on and test it**

   In OneUptime, edit the provider and turn **Enabled** on, then open the link in the **SSO Sign-in Link** card and pick the provider. You should be sent to the Microsoft sign-in page and back to OneUptime.
:::
@tab Okta
Okta is a widely used identity platform with SAML SSO. You need an Okta organization with admin access, and admin access to OneUptime. On OneUptime Cloud, if the Okta Integration Network lists OneUptime, add it from there: it signs people in from OneUptime's **Sign in with SSO** page and from their Okta dashboard, gives them an account at their first sign-in, and asks for two IDs instead of OneUptime's URLs.

:::steps
1. **Add OneUptime to Okta**

   - In the Okta Admin Console, go to **Applications** > **Applications**
   - From the Okta Integration Network: click **Browse App Catalog**, search for OneUptime and click **Add Integration**. Okta asks for the **OneUptime Project ID** and the **OneUptime SSO Provider ID** before OneUptime can show them: enter `0` in both for now, you replace them in step 4. Click **Done**, and continue with step 2
   - Otherwise, click **Create App Integration**, select **SAML 2.0** and click **Next**, enter "OneUptime" as the **App name** and click **Next**
   - Okta asks for OneUptime's URLs before it shows its own. For now, enter your OneUptime address (for example `https://oneuptime.com`) as the **Single sign-on URL** and the **Audience URI (SP Entity ID)**: you replace both in step 4
   - Set **Name ID format** to `EmailAddress` and **Application username** to `Email`
   - Click **Next**, select **I'm an Okta customer adding an internal app** and click **Finish**

2. **Copy Okta's SAML values**

   On the application's **Sign On** tab, in **SAML Signing Certificates**, find the active certificate:
   - Click **Actions** > **View IdP metadata**, and copy the **Sign On URL** (Identity Provider Single Sign-On URL) and the **Issuer** (Identity Provider Issuer)
   - Click **Actions** > **Download certificate**, open the `.cert` file in a text editor and copy its contents

3. **Create the provider in OneUptime**

   Go to **Project Settings** > **Security** > **SSO**, click **Add SAML Provider** and fill in:
   - **Name**: a descriptive name (e.g., `Okta SAML`)
   - **Sign On URL** and **Issuer**: Okta's values
   - **Public Certificate**: the certificate, including the `BEGIN CERTIFICATE` and `END CERTIFICATE` lines
   - **Signature Method** and **Digest Method**: already set under **More fields** (`RSA-SHA256` and `SHA256`)

   Save, and copy the **Identifier (Entity ID)** and **Reply URL (Assertion Consumer Service URL)** from the dialog that opens.

4. **Give Okta OneUptime's URLs**

   For the application from the Okta Integration Network, on the **General** tab, click **Edit** in **App Settings**, and set:
   - **OneUptime Project ID** and **OneUptime SSO Provider ID**: the two IDs in the **Identifier (Entity ID)** from OneUptime, `https://oneuptime.com/<project-id>/<provider-id>`

   Click **Save**, and check that **Application username format** is `Email` on the **Sign On** tab.

   For your own application, on the **General** tab, click **Edit** in **SAML Settings** and **Next**, then set:
   - **Single sign-on URL**: the **Reply URL (Assertion Consumer Service URL)** from OneUptime
   - **Audience URI (SP Entity ID)**: the **Identifier (Entity ID)** from OneUptime

   Optionally, add the attribute statements `firstName`, with the value `user.firstName`, and `lastName`, with the value `user.lastName`, so new accounts get the person's name. Click **Next**, then **Finish**.

5. **Assign people**

   On the **Assignments** tab, click **Assign** > **Assign to People** or **Assign to Groups**, select who gets SSO access, click **Assign** for each, then **Done**.

6. **Turn the provider on and test it**

   In OneUptime, edit the provider and turn **Enabled** on, then open the link in the **SSO Sign-in Link** card and pick the provider. You should be sent to the Okta sign-in page and back to OneUptime.
:::
@tab Other
OneUptime's SSO uses SAML 2.0 and works with any compliant identity provider:

:::steps
1. Get your identity provider's **Sign On URL** (its SSO endpoint), **Issuer** (its entity ID) and **Public Certificate** (its X.509 signing certificate). If your IdP shows them only once an application exists, create the application with your OneUptime address as temporary URLs.
2. In OneUptime, create the provider with those values, and copy the **Identifier (Entity ID)** and **Reply URL (Assertion Consumer Service URL)** from the **SSO Configuration** dialog (or **View SSO Config**).
3. In your identity provider's SAML application, set the **Assertion Consumer Service URL / Reply URL** and the **Entity ID / Audience URI** to OneUptime's values, and the **Name ID Format** to email address.
4. The **Signature Method** (`RSA-SHA256`) and **Digest Method** (`SHA256`) are already set under **More fields**; they are only a note for you, as each response says how it is signed
5. Turn **Enabled** on for the provider, and test it with the link in the **SSO Sign-in Link** card.
:::
:::

## OpenID Connect (OIDC)

A project can also sign in through an OpenID Connect provider, such as Google Workspace, Okta, Microsoft Entra ID, Auth0 or Keycloak. You need permission to add OIDC providers (**Project Owner**, **Project Admin** or **Create Project OIDC**) and, on OneUptime Cloud, the **Scale** plan.

:::steps
1. Register an app (an OIDC client) with your identity provider that may use the authorization code flow with PKCE, and copy its **Issuer URL**, **Client ID** and **Client Secret**.
2. In OneUptime, go to **Project Settings** > **Security** > **SSO**. Under the SAML providers, click **Add OIDC Provider**.
3. Enter a **Name** (what people see on the sign-in page), the **Issuer URL**, the **Client ID** and the **Client Secret**. You can paste the provider's discovery URL into **Issuer URL** instead.
4. On the **Sign-in** step, **Teams** starts on your project's members team: people who sign in for the first time join these teams. Everything else is filled in under **More fields**: the **Discovery URL** (the issuer followed by `/.well-known/openid-configuration`), the **Scopes** (`openid email profile`), the `email` and `name` claim names, and a description ("Sign in with" and the name). Change them only if your provider needs it. Only teams you could invite someone to are accepted: a team that gives more access than you have is named under **Teams**.
5. Save. The **OIDC Configuration** dialog opens with the **Redirect URI**: add it to your app's allowed redirect URIs. A new provider starts switched off, so then edit it and turn **Enabled** on.
6. Open the link in the **SSO Sign-in Link** card and pick the provider, to sign in through it before you require SSO for the project.
:::

## Email addresses your identity provider has not verified

An OpenID Connect sign-in finds the person's OneUptime account by the email address your identity provider sends, and can create an account with that address. Some providers let people put an address on their own account without proving that it is theirs, and say so in the standard `email_verified` claim. So OneUptime signs nobody in with an address your provider says it has not verified: someone could have put another person's address on their account to sign in as them.

| `email_verified` | The sign-in |
| --- | --- |
| `true`, or `"true"` and `1` | Goes ahead |
| Not sent, as Microsoft Entra ID and AD FS do | Goes ahead |
| `false`, or `"false"` and `0` | Is refused |
| Anything else, such as `"yes"` | Is refused: OneUptime cannot tell |

- The rule holds for every account, on the web and in the mobile app: one that exists, an administrator's included, and one the sign-in would create. A refused sign-in creates no account, adds nobody to a team, accepts no invitation and sends no email.
- OneUptime reads `email_verified` where the address came from, the ID token or the userinfo endpoint, and only when the address is the `email` claim. A provider set up to send the address in another claim, such as `preferred_username` or `upn`, signs people in as before, so use a claim your people cannot change themselves.
- The person sees "Your identity provider did not confirm your email address.", and is asked to verify their address with your identity provider, or to ask you to mark it verified there, then sign in again. The mobile app shows `provider_email_not_verified` with the same advice. When an account has the address, its projects' audit logs record the attempt as a failed sign-in.
- SAML providers do not read `email_verified`, and nor do the OpenID Connect providers of status pages, dashboards and forms, which sign people in as their own private users.

Providers that verify the addresses they send, such as Google and Okta, sign people in as before. authentik and Keycloak may need a change:

:::tabs
@tab authentik
authentik 2025.10 and later sends `email_verified` as `false` for everyone with its default `email` scope mapping, so nobody signs in through it until you replace that mapping, as authentik's guide [Verify email addresses](https://docs.goauthentik.io/add-secure-apps/providers/oauth2/verify-email-address/) describes:

1. In **Customization** > **Property Mappings**, click **New Property Mapping**, select **Scope Mapping** and click **Next**.
2. Name the mapping, set **Scope name** to `email`, enter the **Expression** from the guide that matches how your people's addresses are verified, and click **Finish**.
3. Open your application's provider, replace the default `email` mapping in **Scopes** with yours, and save the provider.

Do not send `true` for every address while people can change their own address in authentik: the mapping would vouch for whatever address someone puts on their account. Releases before 2025.10 send `true` for every address, so do not let people change their own address there.
@tab Keycloak
Keycloak sends `email_verified` as `false` for people whose address it has not verified: people an administrator created with **Email verified** off, and people who registered or changed their address while **Verify email** was off.

- To have them verify it, turn on **Verify email** in **Realm settings** > **Login** > **Email settings**. Keycloak then asks each of them to verify their address with an email the next time they sign in, so the realm needs its email server set up.
- To vouch for one person's address yourself, turn on **Email verified** on their page in Keycloak and click **Save**.
- For people from LDAP or Active Directory, turn on **Trust Email** in the **Advanced settings** of the provider in **User federation**. Keycloak then marks an address verified when it imports the person: turn on **Email verified** for the people it imported before.
:::

## Signing out of the identity provider too

Signing out of OneUptime leaves the person signed in at the identity provider, so on a shared computer, such as a NOC screen or a kiosk, the next person who picks the provider on the sign-in page gets in as the one who left. Turn on **Sign Out of the Identity Provider Too** under **More fields**, on a SAML or an OIDC provider, to end the provider's session as well when someone signs out of OneUptime. It is off by default: on a personal laptop it would also sign the person out of every other app that uses the provider. It applies to people who sign in with a browser after it is turned on; the mobile app signs out of OneUptime alone.

:::tabs
@tab SAML
Enter your identity provider's sign-out URL as the provider's **Sign Out URL**, under **More fields**: the switch cannot be turned on without it. Then give your identity provider the **Single Logout URL** from the **SSO Configuration** dialog, and the certificate OneUptime signs its sign-out requests with, from **Download Signing Certificate** in the same dialog.

| Identity provider | Sign Out URL | Where the Single Logout URL and the certificate go |
| --- | --- | --- |
| Okta | **Identity Provider Single Logout URL**, in **View SAML setup instructions** on the **Sign On** tab | On the **General** tab, edit **SAML Settings**, click **Show Advanced Settings** and select **Allow application to initiate Single Logout**. Set **Single Logout URL** to the Single Logout URL and **SP Issuer** to the Identifier (Entity ID), and upload the certificate as the **Signature Certificate**. |
| Microsoft Entra ID | **Logout URL**, in **Set up OneUptime** | In **Basic SAML Configuration**, set **Logout Url (Optional)** to the Single Logout URL. Entra ID needs no certificate. |
| Keycloak | The realm's SAML endpoint, the same as the Sign On URL | On the client's **Advanced** tab, set **Logout Service Redirect Binding URL** to the Single Logout URL. Keep **Front channel logout** on. Keycloak needs no certificate while **Client signature required** is off, as set up above. |

After a sign-out there, the identity provider sends the browser back to the Single Logout URL, which opens the sign-in page, or says that the identity provider did not confirm the sign-out. When the person signs out at the identity provider, or of another app that uses it, an identity provider that sends sign-out requests to its apps, as Keycloak and Microsoft Entra ID do, signs them out of OneUptime too. OneUptime takes only a request the identity provider signed.
@tab OpenID Connect
The browser goes to the provider's own sign-out once OneUptime has signed it out, and the provider sends it back to the OneUptime sign-in page. Register that page with your provider: the **OIDC Configuration** dialog shows it as the sign-out redirect URI, which providers call a post-logout redirect URI. A provider whose discovery document names no `end_session_endpoint`, such as Google, cannot turn it on.

| Identity provider | Where to register the sign-out redirect URI |
| --- | --- |
| Okta | On the app integration's **General** tab, click **Edit** in **General Settings** and add it to **Sign-out redirect URIs**. |
| Microsoft Entra ID | In the app registration's **Authentication**, add it to the **Redirect URIs** of the **Web** platform. The **Front-channel logout URL** is another setting, which OneUptime does not use. |
| Auth0 | In the application's **Settings**, add it to **Allowed Logout URLs**. A tenant created before 14 November 2023 also needs **RP-Initiated Logout End Session Endpoint Discovery** on, in its **Advanced** settings, for its discovery document to name an `end_session_endpoint`. |
| Keycloak | In the client's settings, add it to **Valid post logout redirect URIs** (Keycloak 19 and later). |

A provider that does not have it registered shows its own error page after someone signs out of OneUptime, instead of sending them back; they are signed out of OneUptime all the same.
:::

## Signing in again to confirm it's you

Before someone changes how they sign in or deletes their account, OneUptime asks them to [confirm it's them](/docs/introduction/your-account#confirm-its-you). Someone who signs in only through your identity provider, with no password or passkey in OneUptime, confirms with **Sign In Again**: OneUptime sends them to the provider and asks it to have them sign in again. It counts only when the provider says they signed in at or after that moment, give or take a minute for the two clocks. A provider that signs them straight back in with a session it already has, or does not say when they signed in, confirms nothing, and they are told to ask you to change it.

:::tabs
@tab SAML
OneUptime sends `ForceAuthn="true"`, and reads when the person signed in from the assertion's `AuthnInstant`.

| Identity provider | What to set |
| --- | --- |
| Okta | On the **General** tab, edit **SAML Settings**, click **Show Advanced Settings** and set **Honor Force Authentication** to **Yes**. Set to **No**, Okta ignores the request. OneUptime reminds you of this beside an Okta provider. |
| Microsoft Entra ID | Nothing: Entra ID honors the request, and its `AuthnInstant` is when the person signed in. |
| Keycloak | Nothing: Keycloak honors the request, though 26.8.2 and earlier can skip it when the sign-in is restarted on Keycloak's sign-in page, which 26.8.3 and 27.0.0 fix. Its `AuthnInstant` is when it answers, not when the person signed in, so OneUptime cannot check that Keycloak asked them again, and says so beside the provider. Connect Keycloak through OpenID Connect for a check OneUptime makes itself. |
| Google Workspace | Nothing to set. Google does not say whether it honors the request. Its `AuthnInstant` is when the person last signed in to Google, so someone still signed in to Google signs out of Google first. |
@tab OpenID Connect
OneUptime sends `prompt=login` and `max_age=0`, or `prompt=login` alone to Microsoft Entra ID, and reads when the person signed in from the ID token's `auth_time`.

| Identity provider | What to set |
| --- | --- |
| Okta | Nothing: Okta honors both, and always sends `auth_time`. |
| Microsoft Entra ID | In the app registration's **Token configuration**, click **Add optional claim**, choose **ID** and add `auth_time`: Entra ID sends it only as an optional claim. It honors `prompt=login`. OneUptime sends it no `max_age`, which Microsoft does not document and which was reported to make Entra ID answer with an ID token that had already expired. |
| Keycloak | Keep the `basic` client scope on the client: it carries `auth_time`. Keycloak 25 and later give every client this scope. |
| Google Workspace | Turn on **Session age claims** for the OAuth client, under **Google Auth Platform** > **Settings** > **Advanced Settings**; the app must be published and verified. Google takes neither request, so OneUptime asks it for `auth_time` instead, and someone still signed in to Google signs out of Google first. |
:::

## Roles and teams for SSO users

OneUptime does not map roles or groups from your identity provider. What someone can do comes from the teams they are in: a provider adds newcomers to its **Teams**, and you manage teams and their permissions in OneUptime, as [Users, Teams & Permissions](/docs/permissions/index) describes. To keep team membership in step with your identity provider, use [SCIM](/docs/identity/scim). Each team someone joins when they sign in is recorded on that team's **Audit Logs** page, as a change made by the person who signed in.

A provider's teams decide what people who sign in with it can do, so a provider is saved only with teams the person saving it could invite someone to. Every save checks them again: a provider whose teams give more access than you have can only be changed by someone whose access covers them, such as a Project Owner. Providers saved before this check keep signing people in to their teams. Anyone who may edit a provider can still switch it off, so it can be stopped at once.

## Domains

**Sign in with SSO** asks for an email address and offers the providers that serve the address's domain. It reads no account: an address with an account in your project and one with no account at all get the same answer, so the page says nothing about who has an account. To be offered there, a provider lists the domains it serves:

1. Add your domain under **Project Settings** > **Advanced** > **Domains**, click **Verify Domain** on its row, and add the TXT record it shows to the domain's DNS. Once the record is found, the domain is verified.
2. Edit the provider, and pick the domain under **Domains** on the **Sign-in** step. Only the project's verified domains are listed.

**Sign in with SSO** then offers the provider to every address on that domain, whoever types it. The domain must match exactly: `acme.com` does not cover `eu.acme.com`, so add each domain people sign in with.

Providers set up before domains existed were given their project's verified domains when OneUptime was upgraded: every domain the project had verified, unless another project had verified it too. Pick such a domain yourself if it is yours. A domain that was added but never verified was given to no provider.

A provider that lists no verified domain is offered to nobody there. Its **Domains** column says **No verified domain**, and a notice above your providers names it and says what to do. While the project has no verified domain, the notice's **Verify a Domain** opens **Domains**.

Someone whose email is on another domain, such as a contractor, finds no provider there either. Share your project's SSO sign-in link with them: copy it from the **SSO Sign-in Link** card under your providers. It lists the project's providers and asks for no email address, so it says nothing about who has an account. Sign-in started from your identity provider works whatever the domain, too.

## Requiring SSO for Your Project

Setting up a provider does not stop anyone signing in with a password. To make SSO the only way into the project, use the **Require SSO to Sign In** switch on **Project Settings** > **Security** > **SSO**, under your providers:

:::steps
1. Test your provider first, with the link in the **SSO Sign-in Link** card.
2. Turn on **Require SSO to Sign In**. OneUptime asks before it saves anything: from then on everyone in the project, you included, has to sign in with SSO to open it, and anyone signed in with a password is locked out of the project until they sign in with SSO.
3. Click **Require SSO** to confirm. The switch saves straight away; there is no separate Save button.
:::

Turning **Require SSO to Sign In** on needs a provider that signs people in to the project: one of its own SAML or OIDC providers that is on, or a global provider that is on and signs people in to it. Without one, OneUptime refuses, and says to turn on a provider for the project and test it first. If you pick a provider the project requires, it has to be one of those, and the same is asked when you require another provider later.

A save that sends **Require SSO to Sign In** on while it is on already, or names the provider the project requires already, is checked the same way - the API, Terraform and other tools often send every setting with each save. So while the project has no provider that signs people in, or the provider it requires was turned off since, such a save is refused in the same words, whatever else it changes: turn a provider on, require another one, or turn **Require SSO to Sign In** off, first.

A new project is held to the same rule. It has no provider of its own yet, so creating one with **Require SSO to Sign In** already on - only a master admin can - needs a global provider that is on and signs people in to every project, and is refused in the same words without one. Create the project, set up and test its provider, then turn the switch on.

While the whole server requires SSO (**Admin** > **Settings** > **Single Sign-On** > **Require SSO to Sign In**), creating any project needs such a global provider too, or nobody, its creator included, could open the project. Without one, creating a project is refused, and the message asks a server admin to turn one on. Master admins can still create projects.

Turning **Require SSO to Sign In** off saves as soon as you flip it and lets members back in with their password straight away - unless someone turns it on again at that very moment, when an app server can take up to a minute to follow. Project Owners, Project Admins and members with the **Edit Project** permission can change it; anyone else sees the switch locked, with the permission they would need.

> [!NOTE]
> On OneUptime Cloud, requiring SSO needs the **Scale** plan, and turning it off works on every plan. Below Scale, **Project Settings** > **Security** > **SSO** shows the plan's upsell; a project a Scale trial left requiring SSO also finds **Require SSO to Sign In** there, under the upsell, so it can be turned off. Turning it on again needs **Scale**.

### Managing your people's sign-in with SSO

Requiring SSO keeps your project's data behind your identity provider, but your people can still set a password, passkeys and two-factor authentication in OneUptime, which your project never asks for. While **Require SSO to Sign In** is on, a second switch under it, **Manage Sign-In with SSO**, stops that. On OneUptime Cloud, two-factor authentication is still asked for once for each provider that signs them in.

Someone's sign-in is managed by SSO when every project they belong to, including any project they are invited to, requires SSO and has **Manage Sign-In with SSO** on. They then cannot set a password, a passkey, a security key, an authenticator app, backup codes or two-factor authentication, **Forgot password?** emails them no link, and their **User Profile** names their identity provider instead of offering those settings. Nothing about signing in changes: a password they already have still signs them in to OneUptime, and your project asks for SSO as before.

The rule is checked every time, so:

- **Someone in a project that does not manage sign-in**: as soon as they are a member of, or invited to, a project that does not require SSO, or does not have **Manage Sign-In with SSO** on, they get their settings back, and their **User Profile** names that project as the reason. Leaving it manages their sign-in again. An account can belong to many organizations, so one organization never decides for another's projects.
- **Projects with different providers**: someone in two projects that both manage sign-in, each with its own identity provider, is managed, and their profile names both providers.
- **Master admins** always keep their own settings, with one exception: on a self-hosted installation that cannot send email, someone who was made a master admin after signing up loses them at their first sign-in with Global SSO, and should then set a new password.
- **What people set up before** is kept, unused by your project, until it is cleared: by the Project Owners (see below), or by a server admin on the person's **Authentication** page in the Admin Dashboard, with **Clear Sign-In Settings**. On a self-hosted installation that cannot send email, the person's first sign-in with Global SSO, Google or Microsoft removes it too. On OneUptime Cloud, the second step is still asked for once for each provider that signs them in: whoever no longer has a code asks a Project Owner to clear their settings, or writes to support@oneuptime.com.

**Manage Sign-In with SSO** saves as soon as you flip it, deletes nothing, and turning it off gives everyone their settings back at once. Whoever can change **Require SSO to Sign In** can change it, on the same plans. With **Require SSO to Sign In** off, it is hidden and changes nothing.

### Clearing what your people saved before

While **Manage Sign-In with SSO** is on, the Project Owners see under it how many of the project's people still have a password or two-factor authentication saved in OneUptime. **Clear Sign-In Settings** deletes their passwords with any reset or sign-in links, passkeys, security keys, authenticator apps and backup codes, turns two-factor authentication off and ends the sessions they signed in to without SSO, after asking. It cannot be undone.

An account can belong to many organizations, so you can clear only the people your organization is responsible for. Your organization is the projects you own: someone is cleared only when every project they belong to, including any project they are invited to, is one you are a **Project Owner** of and has **Manage Sign-In with SSO** on. Everyone else keeps their settings:

- someone in, or invited to, a project you do not own, or one that does not manage sign-in with SSO;
- someone only invited to your project, who has not joined it yet;
- master admins, and you: change your own in your **User Profile**.

To clear one person, open **Users**: the row of each person you may clear says **Sign-In Settings Saved**, and **Clear Sign-In Settings** in its menu clears that person alone, under the same rule, after a question that lists what goes.

Each person cleared is emailed what was removed and that they sign in with SSO now, and your projects' audit logs record the clear as yours. Only a **Project Owner** can clear, signed in to the Dashboard: never with an API key. Clearing asks you to [confirm it's you](/docs/introduction/your-account#confirm-its-you) first.

## Turning a provider off or deleting it

| What you change | People who signed in with the provider |
| --- | --- |
| Turn it off, or delete it | Sign in with SSO again at their next request, where SSO is required |
| A new certificate or client secret, other URLs, a new name or other teams | Stay signed in |
| Turn it on | Can sign in with it straight away |

Turning a SAML or OIDC provider off, or deleting it, ends the sign-ins it gave. In a project that requires SSO, itself or because the whole server does:

- Anyone who signed in with it has to sign in with SSO again at their next request, and the pages they have open stop receiving live updates at once.
- An MCP client someone connected after signing in with it stops working in the project. Connect it again after signing in with SSO.
- Turning the provider on again does not bring those sign-ins back: people sign in with it again.

Changing anything else about a provider keeps everyone signed in: a new certificate or client secret, other URLs, a new name or other teams. Their sign-ins were checked when they were made, and the next sign-in uses the new settings.

While the project requires SSO, OneUptime keeps a way in: you cannot turn off or delete the last provider people can sign in to the project with, counting global providers that sign people in to it, or the provider the project requires. Turn off **Require SSO to Sign In** first.

Turning a provider on lets people sign in with it straight away.

When the whole server requires SSO (**Admin** > **Settings** > **Single Sign-On** > **Require SSO to Sign In**), every project keeps a way in the same way, even one that does not require SSO itself: turn on another provider for it first.

Global providers are held to the same rule: a change to one, or to its attached projects, that would leave a project that requires SSO with no provider is refused, naming the project. See [Global SSO](/docs/identity/global-sso#turning-a-provider-off-or-deleting-it).

Where neither the project nor the server requires SSO, turning a provider off stops new sign-ins with it. People already signed in stay signed in, as people who signed in with a password do.

## Providers left below the Scale plan

A SAML or OIDC provider a project still has keeps signing people in after a Scale trial ends or the plan goes down. So below Scale, the **SSO** page lists the project's providers under the upsell (**SAML providers still set up**, **OIDC providers still set up**):

- **Turn off** stops a provider at once. OneUptime asks first.
- **Delete** removes it.

Adding a provider, changing one or turning it on again needs **Scale**. The people who can do each are the same as on Scale: turning a provider off needs permission to edit it, deleting it permission to delete it.

While the project still requires SSO, its **SSO** page also shows **Require SSO to Sign In**: turn it off before you turn the last provider off. Until then the last provider people can sign in with cannot be turned off or deleted, so nobody is locked out of the project.

A status page's **Single Sign-On** page lists its own providers the same way, on its **SAML** and **OIDC** tabs. While the status page still requires SSO, both tabs also show **Require SSO to Sign In**: turn it off before you turn its providers off, or its private users cannot sign in at all.

## Troubleshooting

:::details "SSO Config not found"
The provider is switched off, or the link is for a provider that no longer exists. A new provider starts switched off: edit it and turn **Enabled** on.
:::

:::details "No teams added."
The person is not in the project yet, and the provider has no **Teams** to add them to. Edit the provider and pick at least one team, such as your project's members team.
:::

:::details "Issuer URL does not match"
The issuer in your IdP's assertion is not the provider's **Issuer**. Copy it again from your IdP — the Keycloak realm URL, the **Microsoft Entra Identifier**, or Okta's Identity Provider Issuer — so the two match exactly.
:::

:::details "SAML Audience does not match"
The response was made for another application: its audience is not this provider's **Identifier (Entity ID)**. In your IdP, set the application's entity ID to the **Identifier (Entity ID)** from **View SSO Config** — the **Client ID** in Keycloak, the **Identifier (Entity ID)** in Entra ID, the **Audience URI (SP Entity ID)** in Okta. An IdP set up with OneUptime's address alone as the entity ID, such as `https://oneuptime.com`, keeps working.
:::

:::details "SAML Recipient does not match"
The response was sent for another address: its recipient is not this provider's **Reply URL**. In your IdP, set the application's reply URL to the **Reply URL (Assertion Consumer Service URL)** from **View SSO Config** — the **Assertion Consumer Service POST Binding URL** in Keycloak, the **Reply URL (Assertion Consumer Service URL)** in Entra ID, the **Single sign-on URL** in Okta. "SAML Destination does not match" has the same cause and the same fix.
:::

:::details "SAML response has expired"
The response reached OneUptime later than your IdP allows, or more than 10 minutes after it was issued: sign in again. If it keeps happening, the clock of your IdP or of the OneUptime server is wrong; OneUptime allows them to be 3 minutes apart. "SAML response is not valid yet" is the same problem the other way round.
:::

:::details "SAML response was already used"
Each response from your IdP signs someone in once. Going back in the browser after signing in, or reloading the page your IdP sent you through, sends the same response again: sign in again, from OneUptime or from your IdP.
:::

:::details "This account is linked to someone else."
Microsoft Entra ID signed someone in with the email address of an account that is linked, through this provider, to another object ID: another person holds the address in Entra ID now, or the person's Entra ID account was created again. OneUptime refuses the sign-in, so whoever holds the address next cannot use the account. If the account is the person's, remove them from the project and add them back: their next sign-in links the account to their new object ID.
:::

:::details "Your identity provider did not confirm your email address."
Your OpenID Connect provider sent `email_verified` as `false`, or as something that is neither true nor false, so OneUptime signed nobody in. Have the address verified at your identity provider, or mark it verified there, and sign in again. [Email addresses your identity provider has not verified](#email-addresses-your-identity-provider-has-not-verified) says what to change in authentik and Keycloak.
:::

:::details Sign-in fails with a signature or certificate error
Paste the IdP's current signing certificate into **Public Certificate**, including the `BEGIN CERTIFICATE` and `END CERTIFICATE` lines. For Entra ID, download the **Base64** certificate, not the raw one; for Okta, the active signing certificate; for Keycloak, the realm's certificate from the right realm.
:::

:::details "Encrypted SAML Responses are not supported"
OneUptime does not decrypt assertions. Turn off assertion encryption for the application in your IdP, so it sends an unencrypted, signed assertion.
:::

:::details "SAML response did not include a valid email address"
OneUptime reads the email address from the Name ID. Set the Name ID to the user's email: **Name ID Format** `email` with **Force Name ID Format** in Keycloak, the **Unique User Identifier (Name ID)** in Entra ID, or **Name ID format** `EmailAddress` and **Application username** `Email` in Okta. The address must match the person's OneUptime account.
:::

:::details Entra ID: AADSTS700016
The **Identifier (Entity ID)** in Entra ID does not match OneUptime's. Copy it again from **View SSO Config**; both values must be identical.
:::

:::details Okta: 404, or an audience mismatch
The **Single sign-on URL** in Okta must be OneUptime's **Reply URL** exactly, and the **Audience URI** OneUptime's **Identifier (Entity ID)** exactly. Check that both replaced the temporary values.
:::

:::details The user is not assigned to the application
Entra ID and Okta sign in only people assigned to the application. Assign the user, or a group they are in.
:::

:::details Keycloak: redirect loop
Check that **Valid Redirect URIs** and **Assertion Consumer Service POST Binding URL** are set as above, on the client in the right realm.
:::

## Next steps

:::cards
- [Global SSO](/docs/identity/global-sso): One identity provider for every project on a self-hosted instance.
- [SCIM](/docs/identity/scim): Let your identity provider add and remove people automatically.
- [Users, Teams & Permissions](/docs/permissions/index): What the teams newcomers join let them do.
:::
