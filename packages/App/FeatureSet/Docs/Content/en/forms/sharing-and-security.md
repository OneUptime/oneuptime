# Sharing & Security

A form is open to anyone who has its link, and each submission can page your on-call team or put a maintenance window on your calendar. This page covers the form's **Share** page — the link, turning the form off, the message after submitting and the IP allowlist — and every other check a request passes on the way. It also covers serving the form on your own domain.

:::cards
- [Sharing the link](#sharing-the-link): Copy it, open it, and reset it when it spreads too far.
- [A link for each template](#a-link-for-each-template): One bookmark per case, one form behind them all.
- [Only people who sign in](#only-people-who-sign-in): Invite the people who may open the form, or let your single sign-on sign them in.
- [Custom domains](#custom-domains): Serve the form on your own domain, with a free certificate.
- [What protects a form](#what-protects-a-form): Every check a request passes, in order.
- [Troubleshooting](#troubleshooting): What each message on the form's page means, and what to do.
:::

## The Share page

| Card | What it holds |
| --- | --- |
| **Status** | **Accepting Submissions** — whether the form's link works. |
| **Share Link** | Every address the form answers at, each with **Copy link**, and **Reset Link**. |
| **Who Can Open This Form** | **Only people who sign in** — whether only the people you choose can open the form, once they sign in. |
| **After Submitting** | The **Thank-You Message** people see once they submit, under the number of what the form created. |
| **More settings** | The **IP Allowlist**, folded until you open it. |

## Sharing the link

The **Share Link** card lists every address the form answers at: its [custom domains](#custom-domains) first, then its link on OneUptime, such as `https://oneuptime.com/accounts/form/<share-key>`:

- Each address opens the form in a new tab, the way people see it, and **Copy link** beside it copies it.
- A custom domain that is not live yet is marked **Not live yet**, with why. With no custom domain, a line under the link offers **Add a custom domain**.
- **Reset Link** gives the form a new link, after you confirm. The old link stops working at once and shows the not-available message, so everybody you shared it with needs the new one. Use it when a link has spread further than it should. The form's custom domains name no key, and keep working.

Anyone with the link can open the form and submit it, without a OneUptime account and without signing in. Being signed in changes nothing: OneUptime knows who submitted only from the name and email typed into the form. So treat the link like a phone number for your on-call team. Share it where the people who should use it will find it — an intranet page, a support runbook, a pinned chat message — and not on a public website, unless you want submissions from anyone.

To let only the people you choose open and submit the form, turn on **Only people who sign in** — see [Only people who sign in](#only-people-who-sign-in).

The link carries a random key of its own, not the form's ID. On a self-hosted installation it is served from your own OneUptime host, and works only at the address `HTTP_PROTOCOL` and `HOST` configure: opened at another name for the server, or at its IP address, the form's requests are refused as coming from another website.

Links to the old incident forms, `/accounts/incident-form/<share-key>`, open the same form at its new address.

### A link for each template

Each of the form's [templates](/docs/forms/building#templates) has a link of its own: the form's link with `?template=` and the template's id, such as `https://oneuptime.com/accounts/form/<share-key>?template=<template-id>`. **Copy Link** on the form's **Templates** page copies it. It opens the form with that template filled in, so a team can bookmark one link per case while you keep a single form. When the submitter picks another template, the address in their browser follows, so the link they copy is the form as they see it. On a [custom domain](#custom-domains), a template's link is the domain with the same `?template=`, such as `https://report.acme.com/?template=<template-id>`, and **Reset Link** leaves it working.

A template's link is the form's link: it works while the form is **Accepting Submissions**, and **Reset Link** retires it with the rest. A link naming a template you deleted opens the form as if it named none — with the default template, if there is one.

### Turning a form off

To stop taking submissions without deleting the form, turn **Accepting Submissions** off. The link then shows "This form is not available. It may have been turned off, or the link may be out of date.", and the **Share Link** card reminds you that the form is turned off. Turn it back on and the same link works again. The form's custom domains show the same message while it is off. The requests it already took stay open to [the people following them](/docs/forms/follow-ups).

### The thank-you message

After a submission, the page says "Thank you — your response was submitted." and gives the number of what was created, then your **Thank-You Message**, in Markdown. Use it to say what happens next, and where to go when something is urgent. Without one, the page shows only the standard message.

An image in the form's description or thank-you message is shown to everyone who opens the link while the form is **Accepting Submissions**. Turn the form off, or take the image out, and the image is private again, unless something else everyone sees still has it in it.

## Only people who sign in

Turn on **Only people who sign in**, under **Who Can Open This Form** on the form's **Share** page, to let only the people you choose open and submit the form. Turning it on asks you to confirm. From then on, every visitor meets a sign-in page first, on the form's link and on every custom domain. It shows the form's name and nothing else: not its questions, its templates or its logo, and not who may sign in. Once signed in, the form says who is signed in, with **Sign Out** beside it.

Open **Private Users** in the form's side menu to add the people who may sign in, by email. Each is emailed an invitation whose link lets them choose a password. The link works for 24 hours, and **Forgot password?** on the sign-in page sends a new one. The table shows who has **Signed up**, whose invitation is **Invite Sent**, and when each **Last Signed In**. Removing someone, or a new password, signs them out everywhere at their next request.

Open **Single Sign-On** to let your identity provider sign people in, with SAML or OpenID Connect. Each provider shows the values to paste into your identity provider. Anyone your identity provider lets in becomes a private user the first time they sign in. Turning a provider off, or deleting it, signs out everyone it signed in. **Require SSO to Sign In** turns password sign-in off: everyone then signs in with single sign-on, and anyone signed in with a password is signed out at their next request.

A sign-in lasts until it goes unused for 30 days. Its cookies are sent only with the form's own requests, so no other site can open or submit the form with them, or sign anyone out. Sign-in attempts are limited for each address and each account, and the sign-in and forgotten password pages answer the same whether or not an address may sign in.

A submission names only the name and email typed into the form, as on any other form, not the private user who sent it. An image in the form's description or thank-you message is still public by its unguessable address while the form accepts submissions, as on a status page that asks its visitors to sign in: that is how the private users' browsers load it.

On OneUptime Cloud, single sign-on and **Require SSO to Sign In** need the **Scale** plan. Through the API, private users and single sign-on providers are records of their own: `/form-private-user`, `/form-sso` and `/form-oidc`, each with permissions named after it.

## Custom domains

Out of the box, a form is served at its link, on OneUptime's own address. To serve it on a domain of your own, such as `report.acme.com`, open the form's **Custom Domains** page, right after **Share** in its side menu. It works like a [status page's custom domains](/docs/status-pages/branding-and-domains#custom-domains).

Putting the form on your own domain takes three steps, and only the first two are yours:

1. **Add the domain**: type the address people will open, such as `report.acme.com`.
2. **Add its DNS records** at your DNS provider. The **DNS Setup** dialog shows them: a CNAME record for the address and, the first time the project uses a domain, a TXT record that shows the project owns it.
3. **The free SSL certificate is issued automatically** once the record is found. There is no button to press.

Once the domain is live, the **Share Link** card lists it above the form's link. Both open the same form.

### Adding the domain

Click **Add Custom Domain**. The dialog asks for one thing:

- **Domain**: the whole address people will open, placeholder `report.example.com`. A pasted link works too: only its hostname is kept. To use the root of a domain, type the domain itself.
- **More fields**: folded. Open it only to use a certificate of your own: switch on **Upload Custom Certificate**, and paste the **Certificate** and its **Certificate Private Key**. The key is stored encrypted and never shown again. A certificate and key that do not belong together are refused, with the reason under the field that is wrong. So is a certificate that has expired or is not valid yet, and one whose names do not cover the domain: a wildcard certificate covers the names one level below its own.

Click **Continue**. If the project has verified the domain the address is on, under **Project Settings** > **Advanced** > **Domains**, the domain is added and its **DNS Setup** opens. If it has not, OneUptime adds that domain to the project and **DNS Setup** opens with its TXT record too, so you verify it right there. A domain's name and its form are fixed once it is added, so **Edit** changes only its certificate: to change either, add the new domain and delete the old one. On a domain that serves your own certificate, **Certificate Private Key** is empty in the **Edit** dialog: leave it blank to keep the stored key, which is all a certificate renewed with the same key needs, or paste a new key. On a domain on the free certificate, switching **Upload Custom Certificate** on asks for the key.

One domain shows one status page, dashboard or form, so a name that any of them already has, in any project, is refused: "report.acme.com is already in use: a domain can show only one status page, dashboard or form. Choose another subdomain, or remove report.acme.com where it is used first."

### DNS Setup and Check now

The **DNS Setup** dialog shows each record to add at your DNS provider, each field with a copy button: **Type** `CNAME`, **Name** the full domain you added, and **Value** your installation's CNAME record, after the domain's TXT record while the project has not verified it. Under each record, **Check now** says what OneUptime looked up and what came back. For a root domain, many DNS providers do not allow a CNAME record: use your provider's ALIAS, ANAME or CNAME flattening record with the same value instead.

OneUptime checks every unverified domain, and when it finds the record it orders the domain's free Let's Encrypt certificate in the same check. It checks every 15 minutes for the first hour after the domain is added, hourly for the first day, daily for the first 30 days and weekly after that. Editing the domain, or a **Check now** that finds no record, starts this over. To check right away, click **Check now**. Until a domain is live, its row has a **DNS Setup** action that opens the same dialog, where **Check now** also orders again a certificate that failed or expired, at most once per domain every 15 minutes. Renewal is automatic, well before the certificate expires.

The **Status** column says where each domain is on its way to HTTPS, in the same ten states as a status page's domains: see [Reading the domain Status column](/docs/status-pages/branding-and-domains#reading-the-domain-status-column). When an order failed, the reason is on the line below: usually a CAA record on your domain that does not allow `letsencrypt.org` or, on a self-hosted install, a server that Let's Encrypt cannot reach on port 80. Before a domain stops opening over HTTPS for a cause only your project can fix, the Project Owners get an email about it, as they do for a status page's domains.

Once a free certificate has been ordered for a domain, its row shows **Reissue SSL**, which asks Let's Encrypt for a brand new certificate before the automatic renewal, once every 24 hours per domain. The form stays online on the current certificate meanwhile. A certificate you uploaded is yours to renew: edit the domain and paste the new one.

### What the domain shows

A domain shows its form at its root, such as `https://report.acme.com`, and nothing else of OneUptime's: no sign-in page, and no other form. Every other address on the domain opens the form at its root, keeping its query, so a template's link works there too. The page is the form's own: its logo or none, never OneUptime's, its name as the tab's title, in the light theme, and without OneUptime's analytics. The captcha, files and the thank-you message work there as on the link, and every check in [What protects a form](#what-protects-a-form) applies, with the domain as the form's own page.

- **Reset Link** changes only the form's link on OneUptime: its domains name no key, so they keep working.
- Turning **Accepting Submissions** off closes the form on its domains too, with the not-available message.
- Deleting the form deletes its domains, and **Duplicate Form** copies none of them. A deleted domain stops showing the form at once.

### On a self-hosted installation

Forms use the status page CNAME record: `STATUS_PAGE_CNAME_RECORD` in `config.env`, or `statusPage.cnameRecord` in the Helm chart. To give form domains a target of their own, set `FORM_CNAME_RECORD`: in `config.env` for Docker Compose, or with the chart-wide `extraEnv` in the Helm chart. Without either, the **Custom Domains** page says custom domains are not enabled instead of showing a record, and OneUptime verifies no form domains and orders no certificates for them.

The server must answer on port 80, where Let's Encrypt checks each domain. Free certificates are on with `PROVISION_SSL=true` (`ssl.provision` in the Helm chart), or behind a proxy of your own with `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt` (`letsEncrypt.enabled: true`): OneUptime makes its Let's Encrypt account key and keeps it, unless you set one of your own in `LETS_ENCRYPT_ACCOUNT_KEY` (`letsEncrypt.accountKey` in the Helm chart). An installation with none of these orders no certificates: a form's domain is live as soon as its record is verified, served with your own proxy's HTTPS or a certificate you upload. With captcha on, a site key that lists the hostnames it works on must list the form's domains too.

### Who can manage domains

Project Owners and Project Admins, and anyone with **Edit Form**, can add a form's domains, check them, reissue their certificates and delete them. So can the permissions for a form's domains alone, such as **Edit Form Domain**: the [Forms Overview](/docs/forms/index#permissions) lists them. Everyone who can read a form sees its domains, their **Status** and the record in **DNS Setup**; for them **Check now** and **Reissue SSL** are locked, and say which permission they need. An API key works the same way on `/form-domain`: `verify-cname`, `order-ssl` and `reissue-ssl` need **Edit Form Domain** or **Edit Form**.

## What protects a form

```mermaid title="Opening a form and submitting it"
sequenceDiagram
    participant V as Visitor's browser
    participant O as OneUptime
    V->>O: Open the form, from its own page
    O-->>V: Questions, templates and branding
    V->>O: Submit the answers
    O->>O: Every check below, in order
    O-->>V: The number of what was created
```

Every request passes these checks, in this order:

1. The request must come from the form's own page, not from another website — see [Requests from other websites](#requests-from-other-websites).
2. It must be within the rate limits.
3. The form must exist, be **Accepting Submissions**, and belong to a project on a plan that includes forms.
4. It must come from an address on the **IP Allowlist**, when the form has one.
5. It must come from one of the form's private users, signed in, when the form is set to **Only people who sign in** — see [Only people who sign in](#only-people-who-sign-in).
6. A submission must pass the captcha, when the instance has captcha turned on.
7. Every answer must be within the size limits and fit its question — see [Building a Form](/docs/forms/building#size-limits).
8. What the answers and the settings make must be creatable: an incident or an alert needs a severity, an event an end after its start.
9. A submission must fit within the form's hourly allowance — see [Rate limits](#rate-limits).
10. Its files must fit within the form's hourly allowance of files, right before they are stored.

A form's logo and favicon are part of the form: they are sent inside the answer that opens it, base64, only once it has passed the first five checks, and never from an address of their own. Nobody can fetch them without the form, and no file can be fetched by its id through a form; the files themselves stay private. A form shows only images uploaded in its own project: a file of another project is refused when the form is saved, and never sent to its page.

### IP allowlist

To limit a form to your own networks:

:::steps
1. Open the form's **Share** page.
2. Open **More settings**, then click **Edit IP Allowlist**.
3. Enter one network per line, and save. The card then lists them under **IP Allowlist**.
:::

Each line is one of these:

| Entry | Example | Note |
| --- | --- | --- |
| An IPv4 address | `203.0.113.7` | |
| An IPv6 address | `2001:db8::7` | Matches however it is written, in capitals or with its zeros spelled out. |
| An IPv4 or IPv6 range, in CIDR notation | `10.0.0.0/8`, `2001:db8::/32` | `/0` ranges are refused — leave the list empty to allow every network. |

An IPv4 address must be written as one: written the IPv6 way, such as `::ffff:203.0.113.7`, it is refused. The list is checked whenever it is saved — from the dashboard, the API, Terraform or a workflow — and a line that could never match is refused with a message that names it. Leave the list empty to allow every network. Once it has an entry, a request whose address cannot be established is refused.

On OneUptime Cloud, setting the IP allowlist needs the **Scale** plan - when a form is created with one through the API as when it is edited - like the IP allowlist of a [public dashboard](/docs/dashboards/sharing). Emptying it works on every plan. Self-hosted, changing it is part of the Enterprise Edition: on the Community Edition, a list already set keeps applying and can only be removed.

### Requests from other websites

A browser tells a server which page sent a request. When another website's page makes a visitor's browser open or submit a form, the request is refused with "This form can only be used from its own page." — before any rate limit counts it, and whatever the link, so the answer says nothing about which forms exist.

A request is refused when its `Sec-Fetch-Site` header is there and says anything but `same-origin` or `none`, or when its `Origin` header is there and is not your OneUptime address — `HTTP_PROTOCOL` and `HOST`, with the port when `HOST` has one. A submission must also be sent as JSON (`application/json`); one sent as a web page's form fields, or as plain text, is refused with "The request must be a JSON object holding the form's answers in "data".". Reading a form also needs the header the form's page adds to every request it makes, `X-OneUptime-Form: 1`: a page cannot have a browser add a header without a script, and another website's script that adds one gives itself away with its `Origin`.

### Rate limits

Opening a form and submitting it are limited per network address, and submitting is limited per form as well:

- **Opening a form** — per form from one address, and per address across every form, with room for a whole office opening the link at once. Past either, the page shows "Too many requests. Please try again later." If the rate limiter cannot be reached, forms still open.
- **Submitting, per address** — per form from one address, and per address across every form. Past either, the submitter sees "Too many submissions from your network. Please wait a few minutes and try again." Everybody behind one address — an office network, a VPN gateway — shares these limits, and every submission counts, even one that is then refused for a wrong answer.
- **Submitting, per form** — how many records one form may create in an hour, from every address together, so even submissions from many addresses at once can only page you a limited number of times an hour. Only a submission that passed every other check counts, right before its record is created. Past it, everybody sees "This form is receiving too many submissions right now. Please try again later." until the window is over. **Reset Link** starts the new link with a fresh allowance.
- **Files, per form** — how many megabytes of files one form may take in an hour, from every address together. Only the files of a submission that passed every other check count, right before they are stored. Past it, a submission with files is refused with "This form is receiving too many files right now. Please try again later." until the window is over; one without files still goes through.

Every limit answers `429` with a `Retry-After` header, in seconds, and the page tells the submitter when to try again. The windows are fixed, not rolling. Each per-address limit also counts the addresses of one IPv6 /64 together, at ten times its number. If the rate limiter cannot be reached, submissions are refused rather than let through uncounted: the API answers `503`, and the submitter sees "Submissions cannot be accepted right now. Please try again in a few minutes."

On a self-hosted installation, these environment variables of the OneUptime app change the limits:

| Variable | Default | What it sets |
| --- | --- | --- |
| `FORM_RATE_LIMIT_WINDOW_SECONDS` | `60` | The window for opening forms, in seconds. |
| `FORM_RATE_LIMIT_PER_FORM_AND_IP_PER_WINDOW` | `120` | How often one address may open one form per window. |
| `FORM_RATE_LIMIT_PER_IP_PER_WINDOW` | `600` | How often one address may open forms per window, across every form. |
| `FORM_SUBMIT_RATE_LIMIT_WINDOW_SECONDS` | `900` | The window for the per-address submission limits, in seconds. |
| `FORM_SUBMIT_RATE_LIMIT_PER_FORM_AND_IP_PER_WINDOW` | `10` | Submissions to one form from one address per window. |
| `FORM_SUBMIT_RATE_LIMIT_PER_IP_PER_WINDOW` | `30` | Submissions from one address per window, across every form. |
| `FORM_SUBMIT_RATE_LIMIT_PER_FORM_WINDOW_SECONDS` | `3600` | The window for the per-form limit, in seconds. |
| `FORM_SUBMIT_RATE_LIMIT_PER_FORM_PER_WINDOW` | `60` | Records one form may create per window, from every address together. |
| `FORM_SUBMIT_FILE_RATE_LIMIT_WINDOW_SECONDS` | `3600` | The window for the per-form files limit, in seconds. |
| `FORM_SUBMIT_FILE_RATE_LIMIT_MEGABYTES_PER_FORM_PER_WINDOW` | `200` | Megabytes of files one form may take in per window, from every address together. |

Each variable also reads its old name, with `INCIDENT_FORM_` in front instead of `FORM_` — such as `INCIDENT_FORM_SUBMIT_RATE_LIMIT_PER_FORM_PER_WINDOW` — so an installation that tuned incident forms keeps its limits; the new name wins when both are set. On Docker Compose, set them in `config.env` and run `npm start` again. The Helm chart's values do not pass them on: add them to the environment of the `app` container yourself, with `app.extraEnv` or the chart-wide `extraEnv`. `TRUSTED_PROXY_HOPS` decides which address the per-address limits count.

### Captcha

When your OneUptime instance has hCaptcha turned on, the form shows a captcha, and a submission that has not passed it is refused. There is no per-form setting. A self-hosted installation turns captcha on with `CAPTCHA_ENABLED`, `CAPTCHA_SITE_KEY` and `CAPTCHA_SECRET_KEY` — the same settings that protect sign-up. Without it, the rate limits and the IP allowlist carry the load.

### Malware scanning

A self-hosted installation can have every file people send scanned for malware with ClamAV before it is stored: a form's files, and the files people upload while signed in or with an API key. Set `CLAMAV_HOST` (and `CLAMAV_PORT`, `3310` by default) to a ClamAV daemon. With Docker Compose, `COMPOSE_PROFILES=clamav` and `CLAMAV_HOST=clamav` in `config.env` start the ClamAV bundled with OneUptime; with Helm, set `clamav.enabled`. A file ClamAV flags is refused, saying which, and nothing of the submission is stored. While ClamAV does not answer, every file is refused with "Files cannot be checked for viruses right now, so they were not accepted. Please try again in a few minutes." (503), so no file is stored unchecked. Without `CLAMAV_HOST`, files are not scanned, as before.

The ClamAV bundled with OneUptime downloads its signatures from `database.clamav.net` when it starts, and keeps them up to date: a connection out of your network. On a network without internet access, set `clamav.privateMirror` (`CLAMAV_PRIVATE_MIRROR` on Docker Compose) to pull from an internal CVD signature mirror (with `ssl.trustedCaBundle` or `TRUSTED_CA_CERTIFICATES_FILE` for internal-CA HTTPS mirrors), set `clamav.disableFreshclam: true` (`CLAMAV_DISABLE_FRESHCLAM=true`) with preloaded signatures in `clamav.existingSignaturesPvc`, or point `CLAMAV_HOST` (`clamav.host` in the Helm chart) at a ClamAV daemon of your own: see [Air-Gapped Installation](/docs/installation/air-gapped#what-still-reaches-out).

## Troubleshooting

:::details The link says the form is not available
"This form is not available. It may have been turned off, or the link may be out of date." The page gives the same answer whatever the reason, so it never tells a stranger whether a form exists:

- **Accepting Submissions** is off on the **Share** page.
- The link was replaced with **Reset Link**. Share the new one.
- The form was deleted.
- On OneUptime Cloud, the project is below the **Growth** plan, or its subscription is unpaid.
- The link was cut short when it was copied.
:::

:::details The form's domain does not show the form
Open the form's **Custom Domains** page and read the domain's **Status** column: until its record is verified and its certificate is in place, a browser shows a certificate warning, or nothing at all. A domain that is no longer on the page, because it was deleted or its form was, shows a not-found page, and one whose parent domain is no longer verified shows the not-available message. On a self-hosted installation, check that the record points at your OneUptime server, and that the server answers on ports 80 and 443.
:::

:::details The form can only be opened from an allowed network
"This form can only be opened from an allowed network." The submitter's address is not on the form's **IP Allowlist**: add their network, or empty the list. On a self-hosted installation behind a proxy or load balancer, check `TRUSTED_PROXY_HOPS` — when it is too low, OneUptime sees your proxy's address instead of the submitter's. The page says the same when the form was opened at another address than your OneUptime's own: open the link exactly as the **Share Link** card shows it.
:::

:::details Too many submissions
"Too many submissions from your network. Please wait a few minutes and try again." Everybody behind one address shares the per-address limits, which matters during a large outage, when many people report at once. The page says when to try again. "This form is receiving too many submissions right now. Please try again later." is the per-form allowance instead: it is not about the submitter's network, and reports are taken again when the window is over. If the submissions are not genuine because the link spread further than it should, **Reset Link** stops the old link at once.
:::

:::details Submissions cannot be accepted right now
"Submissions cannot be accepted right now. Please try again in a few minutes." The rate limiter could not be reached, so submissions are refused rather than let through uncounted. Opening the form still works. On a self-hosted installation, check that Valkey, the cache the rate limiter counts in, is up and reachable from the OneUptime app.
:::

:::details This form cannot create an incident because it has no severity
The form does not ask for a severity, its settings name none — or the one they named was deleted — and its incident template sets none either. Choose a severity on the form's **On Submit** page. See [No severity, no incident](/docs/forms/on-submit#how-a-submission-becomes-an-incident).
:::

:::details This form cannot create an alert because it has no severity
The alert form does not ask for a severity, and its settings name none — or the one they named was deleted. Choose a severity on the form's **On Submit** page. See [How a submission becomes an alert](/docs/forms/on-submit#how-a-submission-becomes-an-alert).
:::

:::details A submission is refused
The message says what is wrong: a required answer is missing or only spaces, an answer is too long or does not fit its question, the email address is not one ordinary address, or a maintenance window ends before it starts. "Captcha verification failed. Please try again." means the captcha was not passed, or has expired: solve it again. On a self-hosted installation where every submission fails the captcha, check that `CAPTCHA_SITE_KEY` and `CAPTCHA_SECRET_KEY` are both set.
:::

:::details A question is not on the form
The builder flags questions it leaves off the public form — a custom field that was deleted, for example — and **Preview** says when it leaves one out. See [When the builder flags a question](/docs/forms/building#when-the-builder-flags-a-question). A question with a **Hidden** badge is left off on purpose: only templates answer it. See [Hidden questions](/docs/forms/building#hidden-questions). A question can also be on the form for one template and off it for another: each template can make a question hidden, or ask one the form hides. Open the template's **Edit** and check its **Questions**. See [How a template asks each question](/docs/forms/building#how-a-template-asks-each-question).
:::

:::details A template does not fill in a question
A template's answer is used only while it still fits its question: an option the question still offers, a record the form still offers, text that is not too long. Edit the template, answer the question again, and save it. See [Templates](/docs/forms/building#templates).
:::

:::details The incident or event is not on the status page
That is by design: incidents from a form are declared hidden, and maintenance events stay hidden unless the form's **Publishing** settings say otherwise. See [What a Submission Creates](/docs/forms/on-submit).
:::

:::details Nobody was paged
A form's incident executes the on-call policies its settings name, or its template's when they name none, and whatever your on-call rules add, like any other incident; a form's alert, the policies its settings name and whatever your alert on-call rules add. With none of them, nobody is paged. An alert that starts in a later state, such as **Acknowledged**, pages nobody by design. Add an on-call policy on the form's **On Submit** page, or write an on-call rule that matches its incidents or alerts — by a label the form always adds, for example.
:::

## Next steps

:::cards
- [Forms Overview](/docs/forms/index): What forms are for, permissions and the API.
- [Building a Form](/docs/forms/building): The questions, hidden questions and templates.
- [What a Submission Creates](/docs/forms/on-submit): The incident or event each submission creates.
- [Following Up on a Submission](/docs/forms/follow-ups): Let submitters follow what they sent, write to your team and add others.
:::
