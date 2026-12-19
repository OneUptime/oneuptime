# Status Page Branding & Domains

Your status page is the one OneUptime screen your customers look at, so it should look like yours and live on your own domain, such as `status.yourcompany.com`. This page walks the **Branding** page card by card, then puts the page on your domain: add the domain, add its DNS records, and the free SSL certificate follows on its own.

> [!TIP]
> New here? Follow the guide first: [Publish a Status Page](/docs/guides/status-page).

:::cards
- [The Branding page](#the-branding-page): Logo, theme, title, favicon, links, footer, colors and languages.
- [Custom HTML, CSS and JavaScript](#custom-html-css-and-javascript): Anything the built-in controls do not cover.
- [Custom domains](#custom-domains): Your own hostname, with a free certificate.
- [The Status column](#reading-the-domain-status-column): Where each domain is on its way to HTTPS.
:::

## Where each branding control lives

Open a status page, and the side menu's **Branding** section has three items:

| Page | What you set there |
| ---- | ------------------ |
| **Branding** | Logo and cover image, the theme (light, dark, or as each visitor's device is set), header links, the intro text, the copyright line and footer links. Folded under **More settings**: the page title and search engine description, the favicon, history chart colors, languages and search engine indexing. |
| **Custom Domains** | Your own domain, its DNS record, and its free SSL certificate. |
| **HTML, CSS & JavaScript** | Header HTML, footer HTML, custom CSS, custom JavaScript. |

Three things that look like branding are on **Status Pages → your page → Advanced → Settings** (`{id}/settings`) instead, because they decide what the page shows rather than how it looks: the overall uptime percent, which monitor statuses count against uptime, and the "Powered by OneUptime" line. The first two are rows of the **What your status page shows** card there, and the line has a card of its own, folded under **More settings** just under it.

Branding used to be split across separate **Essential Branding**, **Header**, **Footer**, **Overview Page** and **Languages** screens. Their old addresses (`{id}/header-style`, `{id}/footer-style`, `{id}/overview-page-branding` and `{id}/languages`) now open the **Branding** page, so old bookmarks and links still work.

## The Branding page

**Status Pages → your page → Branding → Branding** (`{id}/branding`). Each card saves on its own. After the logo and the theme, the cards follow your status page from top to bottom: the header's links, the intro text at the top of the overview, then the footer. What few people change is folded under **More settings**, at the bottom: the title and search engine description, the favicon, the history chart's colors, the languages and search engine indexing.

### Logo and cover image

The first card, **Logo and Cover Image**, has an **Edit Images** button that opens two steps:

| Step | Fields |
| ---- | ------ |
| **Logo** | The logo upload (placeholder `Upload logo`), **Dark Theme Logo** (placeholder `Upload logo for the dark theme`), an optional logo made for a dark background, and **Logo Alt Text** (placeholder `Logo of My Company`). Leave the alt text blank and the status page title is used instead. |
| **Cover Image** | **Cover**, an upload (placeholder `Upload cover image`) for the wide banner behind the header, and **Cover Image Alt Text**. Leave the alt text blank if the cover is purely decorative. |

The logo, the dark theme logo, the cover image and the favicon are files uploaded in the status page's own project, and that is checked whenever one is saved — from the dashboard, the API, Terraform or a workflow. A file uploaded in another project is refused with the words a file that no longer exists gets: "The logo's file could not be found. Upload the logo again.", "The dark theme logo's file could not be found. Upload the dark theme logo again.", "The cover image's file could not be found. Upload the cover image again." or "The favicon's file could not be found. Upload the favicon again." Uploading the image again from the page fixes it.

Your status page shows only images of its own project; an image it cannot show is left out, as if the page had none. The dashboard, the API and Terraform read the page's images the same way: an image of another project comes back as no image at all. The emails the page sends — to subscribers, and to private users about their sign-in — show its logo the same way: a logo the page cannot show is left out of them too, rather than shown as a broken image.

Those emails carry the logo inside them, so it shows even where a mail client loads no images from the internet or cannot reach OneUptime: a PNG, JPEG, GIF, WebP or SVG logo goes in as an image sized for the email's header. An SVG logo whose words are text, rather than shapes, is shown from its address instead, because the server has no font to draw the words with: turn the text into outlines in your design tool, or upload a PNG.

### Theme

The **Theme** card, right under the logo, sets how the page looks to its visitors. Pick one of its three choices and it is saved at once; there is no **Edit** button.

| Choice | What visitors see |
| ------ | ----------------- |
| **Light** | The light page, whatever their device is set to. Status pages made before the setting existed are **Light**, so they look as they always have. |
| **Dark** | The dark page, whatever their device is set to. |
| **Match each visitor's device** | Light or dark, as their device is set, changing with it while the page is open. A sun or moon button in the page's footer lets a visitor switch, and their browser remembers the choice. |

On the dark page the logo sits on a light backdrop, so a logo made for a white page still reads. A page with a **Dark Theme Logo** shows that one on the dark page instead, as it is, with no backdrop, in its header and on its sign-in pages. The emails the page sends always show the logo.

At the page's address on OneUptime, `/status-page/:id`, a **Light** or **Dark** page has the sun or moon button in its footer too, so you can see it in the other theme, with its **Dark Theme Logo**, before you pick one. A pick there lasts until the page is reloaded and is not remembered, so the page always opens in its own theme, for you and for anyone else who opens that address. On the page's custom domains, a **Light** or **Dark** page has no button.

A status page made from now on starts with **Match each visitor's device**. Through the API and Terraform the field is `theme`, one of `Light`, `Dark` or `System` (**Match each visitor's device**), written exactly so; any other value is refused. A Terraform configuration that sets no `theme` gets `Light`, so a configuration written before the setting never plans a change on a page it manages.

The theme is in the page's HTML, so the page is drawn in it from the start: a dark page does not flash white while it loads, and the browser draws its scrollbars, its form fields and, on phones, its address bar to match. Every surface follows it, the sign-in page of a private status page included. The uptime bars keep the colors you picked. On the dark page, text in a status color takes a lighter shade of that color where the color itself would be hard to read, and a bar too dark to see gets a lighter edge.

Your custom CSS and HTML apply in both themes; [Custom HTML, CSS and JavaScript](#custom-html-css-and-javascript) says how to style the dark one.

### Header links

The **Header Links** table holds the links in the status page's header, such as your website, your docs or a support portal. Each link has a **Title** and a **Link** (a URL, placeholder `https://link.com`), and you reorder them by dragging. With none, the table says what they are for, with **Add Header Link** under it.

To add a tab in the page itself, enter a **Title**, leave **Link** empty, and open **More fields** to enter a **Navigation Path**: `/incidents`, `/announcements`, or `/scheduled-events`. An incident path can select a category, such as `/incidents?category=security` (or `category=uncategorized`). A tab appears only while its destination is published.

The built-in tabs keep working, and selecting the built-in Incidents tab clears the category filter. External links still open in a new tab.

You can add up to three custom tabs and external links in total. Drag them to set their order, or turn on **Hidden** under **More fields** to keep a row without showing it to visitors. Check the live preview after saving.

### Intro text

**Intro Text** is the first thing visitors read on the status page's overview, above the announcements, the overall status and your resources. **Edit Intro Text** opens a markdown field. It was called **Overview Page Description**. Use it for a sentence of context: what this page covers, and where to go for support. An image you put in it is shown to every visitor of the page.

### Three descriptions, three readers

A status page has three descriptions, each named for who reads it:

| Field | Where it is set | Who reads it |
| --- | --- | --- |
| **Internal Description** | The **Status Page Details** card on the page's **Overview** | Your team only. Visitors never see it. |
| **Search Engine Description** | **Title and Search Engine Description**, under **More settings** on **Branding** | Search engines and link previews. |
| **Intro Text** | **Intro Text** on **Branding** | Visitors, at the top of the status page. |

To change what visitors read on the page, edit the **Intro Text**.

### Footer

- **Copyright Info** — **Edit Copyright** opens one field, **Copyright Info**, with the placeholder `Acme, Inc.`.
- **Footer Links** — the same **Title** and **Link** pair as the header links, ordered by dragging, and added with **Add Footer Link**.

Header links are for navigation; footer links are for the fine print, such as legal, privacy and terms.

### More settings

The last section of the page is folded under **More settings**, because few people ever change what is in it. Folded, its header names its first four sections — **Title and Search Engine Description**, **Favicon**, **Default Bar Color** and **Bar Color Rules** — then how many more there are (**Languages** and **Search Engine Indexing**), and shows each one that differs from what a new status page starts with: a page title or search engine description, a favicon, a default bar color other than the green every page starts with, bar color rules other than the recommended ones, a default language other than English, a shorter list of languages, or search engine indexing turned off. Click it to open it: it is one card, its sections one under the other, each with its own title, separated by dividers.

**Title and search engine description, and favicon.** Set once, if ever, and neither is what visitors read on the page, which is the **Intro Text**.

- **Title and Search Engine Description** — the page's name in the browser tab and in subscriber emails, and the description search engines show. **Edit** opens **Page Title** (placeholder `e.g., Acme Status`) and **Search Engine Description**. Search engines and link previews show these, so write them for a customer, not for your team.
- **Favicon** — **Edit Favicon** opens the **Favicon** upload: the small icon in the browser tab.

**History chart colors.** Besides the **Theme**, these are the only built-in color controls on a status page. Each bar of the uptime history is one day.

- **Default Bar Color** — **Edit Default Bar Color** opens the **Default Bar Color** picker. It is the color of a day no bar color rule matches. Every new status page starts with green.
- **Bar Color Rules** — an ordered table of rules you sort by dragging. Each rule has **When uptime % is greater than or equal to** and **Then, use this bar color**; the table's columns read `When Uptime Percent >=` and `Then, Bar Color is`. Rules are checked from the top, and the first one a day's uptime reaches sets its color, so keep higher percentages above lower ones: a rule below one with the same or a lower percentage never colors a day. A new rule's color is already picked, one the other rules do not use yet; pick the one you want instead.
- **Bar Color Preview** — every color a day can take, as most people see it (**Full color vision**) and as people with red-green color blindness see it (**Deuteranopia (red-green)**, **Protanopia (red-green)**). It warns when two colors look alike to them, and when a rule never colors a day.

A day the page has no data for is always drawn gray with diagonal stripes, whatever the rules say. Without rules, a day takes the color of the most severe monitor status it had, however briefly: two minutes Offline turn the whole day the Offline color. So a status page created in the dashboard starts with the recommended rules, which color a day by how long it was down:

| When uptime % is at least | Bar color | On a full day |
| ------------------------- | --------- | ------------- |
| 100 | `#22c55e` green | No downtime |
| 99 | `#fde047` pale yellow | Up to 14 minutes 24 seconds down |
| 95 | `#c2410c` dark orange | Up to 72 minutes down |
| 0 | `#7f1d1d` very dark red | More than 72 minutes down |

A day's uptime is measured over the part of the day that has data, counting the statuses chosen in **Counts as downtime**. The recommended colors differ in lightness as well as in hue, so people with red-green color blindness, about one man in twelve, can tell them apart; the Operational green and Offline red that monitor statuses start with look almost the same to them. A page created before these rules, or through the API or Terraform, has no rules until you add some: an empty **Bar Color Rules** table and **Bar Color Preview** both offer **Use Recommended Rules**. Through the API, send `"miscDataProps": {"addRecommendedBarColorRules": true}` with the request that creates the status page.

How many days the chart covers is not set here. That is **Uptime History** in the **What your status page shows** card on **Advanced → Settings**, from 1 to 90 days. Which monitor statuses count as down is **Counts as downtime**, in the same row of that card.

**Languages.** The **Languages** section sets the language switcher visitors get in the page footer. **Edit Languages** opens two fields:

| Field | What it does |
| ----- | ------------ |
| **Default Language** | The language first-time visitors see, picked from a list that names each language natively and in English (`Deutsch (German)`). It defaults to English, and visitors can always switch from the footer. Subscribers are written to in it too, unless they subscribed while reading the page in another language. |
| **Enabled Languages** | A multi-select, placeholder `All languages`. Leave it empty and every supported language is offered; choose a few and the footer lists only those. |

Eighteen languages ship with OneUptime: English, German, French, Spanish, Italian, Portuguese, Dutch, Danish, Norwegian, Swedish, Russian, Japanese, Korean, Chinese (Simplified), Chinese (Traditional), Hindi, Persian and Arabic. Persian and Arabic read right to left, so a page shown in either is laid out from the right, from its first moment when that language is its default. Its uptime bars still run from the oldest day on the left.

**Search Engine Indexing.** One switch, **Allow Search Engines to Index this Status Page**, decides whether Google, Bing and other search engines may list the page. It is on by default. There is no **Edit** button: the switch saves the moment you flip it. Switch it off and the page is served with `noindex, nofollow` (a robots meta tag and an `X-Robots-Tag` header); anyone with the link can still open it. Search engines can take a few weeks to drop a page they have already indexed. The switch covers the page on its custom domains only. Its preview URL is always served with `noindex, nofollow`, so a status page shows up in search results only once it has a custom domain.

> [!TIP]
> Turn **Allow Search Engines to Index this Status Page** off while a page is internal-only or still being set up, so a half-finished page does not start ranking for your brand name.

## Uptime percent and downtime statuses

Both are in the **Uptime History** row of the **What your status page shows** card on **Status Pages → your page → Advanced → Settings** (`{id}/settings`). There is no **Edit** button: each saves the moment you change it.

- **Show Overall Uptime Percent** — a switch, off by default. While it is on, **Precision** beside it picks how many decimals the percentage shows: `99%`, `99.9%`, `99.99%` (the default) or `99.999%`. On OneUptime Cloud, turning the percentage on needs the **Scale** plan; its precision can be changed on every plan.
- **Counts as downtime** — the monitor statuses, as colored chips, whose time counts against uptime on this page. This is where you decide whether, say, a degraded status counts against uptime. At least one status stays picked.

They used to be two cards of their own, **Overall Uptime Percent** and **Downtime Monitor Statuses**, each behind an **Edit** button. See [Choosing what shows on the page](/docs/status-pages/index#choosing-what-shows-on-the-page) for the rest of the card.

## Custom HTML, CSS and JavaScript

**Status Pages → your page → Branding → HTML, CSS & JavaScript** (`{id}/custom-code`) has four cards, each edited on its own and stored in a column of the status page:

| Card | Column | What it holds |
| ---- | ------ | ------------- |
| **Header HTML** | `headerHTML` | HTML shown in place of the page header, its logo and header links (placeholder `Insert Custom HTML here.`). |
| **Footer HTML** | `footerHTML` | HTML shown in place of the page footer, with its links and its language and theme switches. |
| **Custom CSS** | `customCSS` | Styles for the whole page (placeholder `Insert Custom CSS here.`). |
| **Custom JavaScript** | `customJavaScript` | A script the page runs (placeholder `Insert Custom JavaScript here.`). |

> [!IMPORTANT]
> Custom HTML, CSS and JavaScript are served only on a verified custom domain. They are turned off on the default `/status-page/:id` address, because that address shares OneUptime's signed-in origin.

On OneUptime Cloud, adding or changing any of them needs the **Growth** plan. Emptying one works on every plan, so custom code a trial added can always be removed.

**There is no brand-color picker.** Besides the **Theme**, which makes the page light or dark, the only built-in color controls anywhere are **Default Bar Color** and the history chart bar color rules, under **More settings** on the **Branding** page. Fonts, background colors, accent colors and layout tweaks all go through **Custom CSS**. If you have been looking for a "brand color" field, this is the answer: there isn't one, and this box is the way to do it.

**Custom code in the dark theme.** Your custom CSS and HTML apply in both themes. While the page is dark, its `<html>` element has the class `dark`, so a CSS rule that starts with `html.dark` styles only the dark theme: `html.dark .my-banner { background: #1e293b; }`. A rule without it applies in both, so a background or text color you set for the light page is kept on the dark one too: check your custom CSS in both themes. With custom CSS or header or footer HTML on the page, the **Theme** card says so under its choices.

> [!WARNING]
> Custom JavaScript runs in your visitors' browsers, on a page people open precisely when they think something is broken. Keep it small, host what it loads yourself where you can, and test it before you rely on it.

## Custom domains

By default a status page is reachable at the preview URL on its **Overview** screen. To put it on your own hostname, go to **Status Pages → your page → Branding → Custom Domains** (`{id}/domains`).

The **Custom Domains** card says what to do: point each domain's CNAME record to your installation's status page CNAME record, and OneUptime issues the domain's SSL certificate and renews it for you. With nothing set up, the table says **No custom domains yet**, with **Add Custom Domain** under it. The table has two columns, **Domain** and **Status**, and filters for **Domain**, **CNAME Valid** and **SSL Provisioned**.

Putting the page on your domain takes three steps, all on this page, and only the first two are yours:

1. **Add the domain**: type the address people will open, such as `status.yourcompany.com`.
2. **Add its DNS records** at your DNS provider. The **DNS Setup** dialog shows them: a CNAME record for the address and, the first time the project uses a domain, a TXT record that shows the project owns it.
3. **The free SSL certificate is issued automatically** once the records are found. There is no button to press.

```mermaid title="From a new custom domain to HTTPS"
flowchart TB
    A["Type the address"] --> B["DNS Setup shows the records"]
    B --> C["Add them at your DNS provider"]
    C --> D{"Records found?"}
    D -->|"Not yet"| E["Check now says what it found"]
    E --> D
    D -->|"Yes"| F["Domain verified"]
    F --> G["Free certificate ordered from Let's Encrypt"]
    G --> H["Served over HTTPS, usually within 15 minutes"]
```

### Before you start

- **Your installation needs a status page CNAME record.** OneUptime Cloud has one. On a self-hosted installation, set it to a hostname that points at your OneUptime server (an A record), and make sure the server answers on ports 80 and 443: visitors and Let's Encrypt reach every custom domain there. Without it, the card and the **DNS Setup** dialog say "Custom Domains not enabled for this OneUptime installation" instead of showing a record.
- **A self-hosted server is checked first.** **Add Custom Domain** and **DNS Setup** say what the server still needs before any custom domain can work, under "This server is not ready for custom domains yet": whether the CNAME record setting is set, whether its hostname resolves, whether it reaches this OneUptime on port 80 and accepts connections on port 443, and whether the server issues free certificates. Each line says what to change and where. The checks run from the server itself, so people outside your network must reach the hostname on the same ports.

:::tabs
@tab Docker Compose
```ini title="config.env"
STATUS_PAGE_CNAME_RECORD=oneuptime.yourcompany.com
```
@tab Kubernetes
```yaml title="values.yaml"
statusPage:
  cnameRecord: oneuptime.yourcompany.com
```
:::

### Adding the domain

:::steps
#### Open Add Custom Domain

On **Custom Domains**, click **Add Custom Domain**. The dialog asks for one thing.

#### Type the address

In **Domain** (placeholder `status.example.com`), type the whole address people will open, such as `status.yourcompany.com`. A pasted link works too: only its hostname is kept. To use the root of a domain, type the domain itself.

#### Keep the free certificate, or upload your own

**More fields** is folded, and its header says which certificate the domain will use: "We issue a free SSL certificate for this domain and renew it automatically." Open it only to use a certificate of your own: switch **Upload Custom Certificate** on, then paste the **Certificate** and the **Certificate Private Key** in PEM format. Both are then required. The key is stored encrypted and never shown again. A certificate and key that do not belong together are refused, with the reason under the field that is wrong. So is a certificate that has expired or is not valid yet, and one whose names do not cover the domain: a wildcard certificate covers the names one level below its own.

#### Continue

Click **Continue**. If the project has verified the domain the address is on, the domain is added and its **DNS Setup** opens, with the CNAME record to add. If it has not, OneUptime adds that domain to **Project Settings → Advanced → Domains**, and **DNS Setup** opens with both records, so you verify the domain right there, without leaving the page.
:::

A domain's full name is fixed when you add it, so **Edit** changes only its certificate. On a domain that serves your own certificate, **Certificate Private Key** is empty in the **Edit** dialog: leave it blank to keep the stored key, which is all a certificate renewed with the same key needs, or paste a new key. On a domain on the free certificate, switching **Upload Custom Certificate** on asks for the key. To use a different address, add that one and delete the old one. A name a dashboard or a form already uses, in any project, is refused: one domain shows one status page, dashboard or form.

Adding a domain to the project takes permission to create project domains (**Create Domain**, or Project Owner or Project Admin), and verifying it takes **Edit Domain**. Without them, the dialog says who can do it.

### DNS Setup and verification

The **DNS Setup** dialog shows each record still needed at your DNS provider, one field per row, each with a copy button:

| Record | **Type** | **Name** | **Value** |
| ------ | -------- | -------- | --------- |
| Shows the project owns the domain, until it is verified | `TXT` | The domain, for example `yourcompany.com` | Its verification text, `oneuptime-verification-…` |
| Points the address to OneUptime | `CNAME` | The full address, for example `status.yourcompany.com` | Your installation's status page CNAME record |

You add the TXT record once per domain: every later address on it needs only its CNAME record. For an address under the domain the two sit on different names, because a name with a CNAME record can have no other record; for the root of the domain, the ALIAS or flattened CNAME record sits beside the TXT record.

> [!NOTE]
> For a root domain, one with no subdomain, the dialog adds a note: many DNS providers do not allow a CNAME record there. Use your provider's ALIAS, ANAME or CNAME flattening record with the same value instead.

Click **Check now** to look the records up at once. It checks the TXT record first, and as soon as that is found, adds the domain to the status page and checks its CNAME record. Each record then shows its own status, **Found**, **Wrong value**, **Not found yet** or **Could not check**, and under it what OneUptime looked up and what came back, with what to change:

- "We looked up the CNAME record of status.yourcompany.com and got nothing." The record is not there yet, or not yet visible: a new record can take a while to show up.
- "We looked up the CNAME record of status.yourcompany.com and got other.example.net, but expected oneuptime.yourcompany.com." The record points somewhere else: change its value.
- "We looked up the CNAME record of status.yourcompany.com and got nothing, but the name answers with the address 203.0.113.10." The name has an A record, or its DNS provider proxies or flattens it (Cloudflare's orange cloud does), which hides the CNAME record from everyone: replace the A record, or set the name to DNS only.

OneUptime follows the whole CNAME chain, so a record that points at a name of your own, which points at your installation's record, counts. So does a name whose requests reach OneUptime, even when its DNS provider hides the CNAME record.

Once the CNAME record is found, the dialog says "Your CNAME record is verified." and what happens to the certificate next. The free certificate is ordered at that moment. If requests to the address still do not reach OneUptime, for example because a proxy in front of a self-hosted server does not pass the address on, the dialog says so: the certificate cannot be issued until they do.

OneUptime checks the CNAME record of every unverified domain and verifies yours as soon as it is live, whether or not you come back: every 15 minutes for the first hour after the domain is added, hourly for the first day, daily for the first 30 days and weekly after that. Editing the domain, or a **Check now** that finds no record, starts this over. Until a domain is verified and its certificate is in place, its row has a **DNS Setup** action that opens the same dialog. On a verified domain whose certificate order keeps failing, or whose certificate has expired, **Check now** there orders again and shows why the last order failed. It orders at most once per domain every 15 minutes; in between, OneUptime keeps retrying on its own.

### SSL certificates

Every custom domain gets a free certificate from Let's Encrypt, issued and renewed automatically. There is nothing to click:

- **Check now** orders the certificate the moment the record is found. The dialog then says the certificate is usually live within 15 minutes.
- When a scheduled check verifies a domain, it orders the domain's certificate in the same check.
- Renewal is automatic, well before the certificate expires. If your DNS does not answer for a moment while a certificate is being renewed, the certificate keeps serving and is renewed on a later attempt. A failed DNS check never removes a certificate that is still valid.

A new certificate is served within 15 minutes of being issued, because that is how often certificates are written out to the servers that answer for your domain. The Status column says _usually_ within 15 minutes: when many domains are waiting at once, they are worked through a few at a time.

Every OneUptime certificate is ordered from one shared Let's Encrypt account, and Let's Encrypt limits how many new orders one account may place in a short time, and how often an order for the same domain may fail. OneUptime keeps all of its orders - new domains, **Check now**, reissues and renewals - within those limits together, and renewals always come first, so a burst of new domains never holds up the renewals that keep existing domains online.

If an order fails, the domain's Status column says so, with the reason on the line below, and **Check now** in **DNS Setup** shows it too. OneUptime keeps trying on its own, waiting a little longer after each failure in a row, so a domain whose order keeps failing does not use up the orders every other domain needs. The usual causes are a CAA record on your domain that does not allow `letsencrypt.org` and, on a self-hosted install, a server that Let's Encrypt cannot reach on port 80; on a self-hosted install the worker logs have the details. Once you have fixed the cause, click **Check now** to order again straight away. It places at most one order per domain every 15 minutes; a click in between shows how the last order went.

If you uploaded your own certificate under **More fields**, OneUptime serves that one instead, within 15 minutes of saving. Upload its replacement before it expires by editing the domain.

When a domain is about to stop opening over HTTPS for a cause only your project can fix, the Project Owners get an email naming the domain, why, the date it stops working and its **Custom Domains** page, and the project's Setup Health says so at the top. That is a free certificate that has failed to renew for a day with under three weeks left, a CNAME record that no longer points to OneUptime while the certificate still serves, or a certificate you uploaded that expires within 30 days, and again within 7. Each is told once, in one email a day at most. A self-hosted server sends no such email with `CUSTOM_DOMAIN_CERTIFICATE_EMAILS=false` (`letsEncrypt.customDomainCertificateEmails: false` in the Helm chart).

A self-hosted installation issues free certificates when it has a Let's Encrypt account key. With `PROVISION_SSL=true` (`ssl.provision` in the Helm chart), OneUptime makes one and keeps it. Behind a proxy of your own, `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt` (`letsEncrypt.enabled: true` in the Helm chart) does the same: custom domains must then reach the server itself on ports 80 and 443. `LETS_ENCRYPT_ACCOUNT_KEY` (`letsEncrypt.accountKey` in the Helm chart) sets a key of your own instead. With none of these, it issues no free certificates. There, a domain is live as soon as its CNAME record is verified, and its Status column says so: serve its HTTPS at your own proxy or load balancer, or upload a certificate under **More fields**.

### Reissuing a certificate

Automatic renewal covers the ordinary case, but sometimes you want a brand new certificate right now: a private key you would rather not keep, a certificate your own scanner is unhappy with, or a domain that changed upstream. Once a free certificate has been ordered for a domain, its row shows a **Reissue SSL** action.

Its dialog, **Reissue SSL Certificate for this Status Page**, asks Let's Encrypt for a fresh certificate for the domain and replaces the one being served with it. Your status page stays online on the existing certificate meanwhile, and the new certificate is served within 15 minutes. Click **Reissue SSL Certificate** to order it.

> [!NOTE]
> A domain can be reissued only once every 24 hours. Let's Encrypt limits how often the same domain can be issued, and every OneUptime certificate is ordered against one shared account, including the automatic renewals that keep everybody else's pages online. Inside that window the dialog tells you how long is left instead of ordering. If a certificate for the domain is being ordered at that moment, or the installation's Let's Encrypt orders are used up for the moment, the dialog says so, nothing is ordered, and the press does not count as your reissue.

The action does not appear on a domain using a certificate you uploaded: there is no Let's Encrypt certificate to reissue, so upload a new one by editing the domain instead. It also does not appear before the domain's first certificate is ordered, which happens on its own once its CNAME record is verified.

The same button, with the same 24 hour limit, is on dashboard custom domains under **Dashboards → your dashboard → Public Link → Custom Domains**, which work the same way as status page custom domains: see [Sharing & Public Dashboards](/docs/dashboards/sharing#custom-domains).

### Reading the domain Status column

The **Status** column says where each domain is on its way to HTTPS, in one of ten states. When an order failed, the reason is on the line below.

| What the Status column says | What it means |
| --------------------------- | ------------- |
| Waiting for DNS: add the CNAME record. | The CNAME record is not found yet. Open **DNS Setup** for the record, add it at your DNS provider, then click **Check now** or wait for the next scheduled check. |
| Issuing a free certificate, usually within 15 minutes. | The record is verified, and the certificate is being ordered or written out. Nothing to do. |
| Could not issue a free certificate yet. We keep trying. | The record is verified, but ordering its certificate failed, for the reason on the line below. Fix the cause, then open **DNS Setup** and click **Check now** to order again now. |
| Certificate expired. We keep trying to renew it. | The domain's certificate has expired because its renewals failed. Open **DNS Setup** and click **Check now** to renew it now and see why. |
| Certificate issued, renews automatically. | Done. The domain serves its certificate over HTTPS, and OneUptime renews it. |
| Certificate issued, but renewing it failed. We keep trying. | The domain still serves a valid certificate, but its last renewal failed, for the reason on the line below. OneUptime tries again well before the certificate expires. |
| Uses your uploaded certificate. | The record is verified, and the domain is served with the certificate you uploaded. |
| Uploaded certificate expires soon. Upload a renewed one. | The certificate you uploaded expires within 30 days, on the date on the line below. Edit the domain and paste its renewed certificate before then. The project's Setup health says so too. |
| Uploaded certificate expired. Upload a renewed one. | The certificate you uploaded expired on the date on the line below, so browsers refuse the domain. Edit the domain and paste its renewed certificate. |
| Verified. Uses your own proxy's HTTPS. | On a self-hosted installation without a Let's Encrypt account key, the record is verified and the domain is live. Its HTTPS is up to your own proxy, unless you upload a certificate. |

:::details A domain stays on "Waiting for DNS" long after I added the record
Open **DNS Setup** and click **Check now**: under the record, it says what OneUptime looked up and what came back. Check that the record's name is the full domain, such as `status.yourcompany.com`, and that its value matches your installation's CNAME record. If it says the name answers with an address, the name has an A record or is proxied by its DNS provider: replace the A record, or set the name to DNS only. On a root domain, use an ALIAS, ANAME or flattened CNAME record.
:::

:::details The Status column says it could not issue a free certificate
The Status column gives Let's Encrypt's own reason and what to do about it: often a CAA record on your domain that leaves out `letsencrypt.org`, or, on a self-hosted install, a server that does not answer on port 80. Fix the cause, then click **Check now** in **DNS Setup** to order again.
:::

### Who can check and reissue

**Check now**, ordering a domain's certificate and **Reissue SSL** change the domain, so they need permission to edit it: **Edit Status Page Domain**, or a role that includes it (Project Owner, Project Admin, Project Member, Status Page Admin or Status Page Member).

Someone who can only read the domain, such as a Viewer or a Status Page Viewer, still sees the **Status** column and the record to add in **DNS Setup**. For them **Check now** and **Reissue SSL** are locked, and say which permission they need. OneUptime keeps checking every domain and ordering its certificate on its own either way.

The same goes for API keys. A key that can only read status page domains can't call `verify-cname`, `check-dns`, `order-ssl` or `reissue-ssl` on `/status-page-domain`. Give it **Read Status Page Domain** and **Edit Status Page Domain** if it needs to. When the record is not found, `verify-cname` refuses with what it looked up and what came back, in the words **DNS Setup** shows; `check-dns` answers every record it looked up either way.

## Powered by OneUptime

The "Powered by OneUptime" line is not a branding setting. It has a card of its own, **Powered by OneUptime**, folded under **More settings** below the **What your status page shows** card on **Status Pages → your page → Advanced → Settings** (`{id}/settings`): **Show Powered By OneUptime Branding**, on by default. Turn it off to hide the line; it saves at once. On OneUptime Cloud, hiding it needs the **Scale** plan. Self-hosted, hiding it is part of the Enterprise Edition: on the Community Edition, every status page shows the line.

## Next steps

:::cards
- [Status Pages Overview](/docs/status-pages/index): What the page shows, and who can see it.
- [Status Page Resources & Groups](/docs/status-pages/resources-and-groups): Choose what visitors actually see on the page.
- [Subscribers & Announcements](/docs/status-pages/subscribers): The emails that carry your logo and link to your domain.
- [Public API](/docs/status-pages/public-api): Read the page as JSON, on your own domain too.
:::
