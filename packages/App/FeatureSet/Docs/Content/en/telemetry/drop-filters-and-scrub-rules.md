# Drop Filters & Scrub Rules

Drop filters and scrub rules act on your logs and spans as they arrive, before anything is stored. A drop filter throws away the records you never need, or keeps only a sample of them. A scrub rule masks personal data and secrets, such as email addresses, card numbers and passwords, so they never reach your storage.

:::cards
- [Where they run](#where-they-run): Before pipelines, before storage.
- [Drop or sample records](#drop-or-sample-records): Match records, then drop them or keep a share.
- [What a filter would take](#what-a-filter-would-take): What reads the records, before you save it.
- [Scrub sensitive data](#scrub-sensitive-data): Redact, mask or hash what a pattern finds.
- [Check what a filter dropped](#check-what-a-filter-dropped): Counts on every filter.
:::

## Where they run

Logs have theirs under **Logs → Settings**, and spans under **Traces → Settings**. As a record arrives, OneUptime runs them in this order:

```mermaid title="What happens to a log or span as it arrives"
flowchart TB
    arrive["A log or span<br/>arrives"] --> drop{"Does a drop filter<br/>drop it?"}
    drop -->|"Yes"| gone["Discarded:<br/>never stored"]
    drop -->|"No"| scrub["Scrub rules mask<br/>what they match"]
    scrub --> pipelines["Pipelines change<br/>the record"]
    pipelines --> stored["Stored, ready<br/>to search"]
```

- **They act on new records only.** A rule you create or change applies to records that arrive a few seconds later. Records already stored are not changed.
- **A dropped record is gone.** No search, chart, monitor or recording rule ever sees it, and no exception is made from it. On OneUptime Cloud, it is not billed either.
- **Each list runs in order.** Drag the rows of a list to change the order. Only enabled filters and rules run.
- **A list has room for 10,000 enabled filters or rules, 8 MB in all.** OneUptime refuses to save or turn on more until you turn off or delete some.

Log drop filters and scrub rules apply to logs from OpenTelemetry, syslog, Fluent Bit and Fluentd alike. They apply to the logs OneUptime keeps of [SNMP traps](/docs/monitor/network-device-monitor) too. [Log Pipelines](/docs/telemetry/log-pipelines) explains the step after them.

## Before you begin

- **Logs or spans arriving.** See [OpenTelemetry](/docs/telemetry/open-telemetry).
- **A role that changes telemetry settings.** Project Owner or Project Admin, or a custom role with the permission for what you change, such as Create Log Drop Filter or Create Trace Scrub Rule. The Telemetry roles can see filters and rules, but not change them.

## Drop or sample records

:::steps
### Open Drop Filters

Go to **Logs → Settings → Drop Filters**, or **Traces → Settings → Drop Filters** for spans.

### Match the records

Click **Create Log Drop Filter**, or **Create Trace Drop Filter** for spans. On **Match**, give the filter a **Name**, then build its **Filter Query**: a field, an operator and a value for each condition, and whether **All conditions** or **Any condition** must match. Click **Next**.

### Choose the action

On **Action**, keep **Drop** to discard every matching record, or pick **Sample** and enter the **Sample Percentage** to keep, from 1 to 99. Then create the filter.
:::

The filter starts dropping within a few seconds. To save it without dropping anything yet, turn **Enabled** off under **More fields** before you create it.

> [!WARNING]
> A dropped record cannot be brought back. Keep a filter's query narrow, and watch its **Dropped** count after you create it.

A filter can test these fields, and any attribute with **Custom Attribute...**:

| Records | Fields |
| --- | --- |
| Logs | **Severity**, **Log Body**, **Service ID** |
| Spans | **Span Name**, **Span Kind**, **Status**, **Status Message**, **Service ID**, **Has Exception**, **Is Root Span** |

| Operator | Matches |
| --- | --- |
| **equals** | The exact value, with its upper and lower case: `Debug` matches, `DEBUG` does not. |
| **does not equal** | Anything but the exact value. |
| **contains** | The value anywhere in the field, in any case. A `%` in the value is a wildcard. |
| **is one of** | One of a list of exact values, separated by commas. |

**Preview query** shows the query the conditions make. This one drops a health check's debug lines:

```text
severityText = 'Debug' AND body LIKE 'healthcheck'
```

Sampling decides record by record: at a **Sample Percentage** of 10, about one matching record in ten is kept. Filters run in the order of the list, and the first one that drops a record decides; a record a sample keeps goes on to the next filter.

## What a filter would take

A dropped record is gone for everything that reads it, so as you write a drop filter, its form says what it would take, a moment after you stop typing: under the **Filter Query** on **Match**, and under the action on **Action**. One line says the most important effect, and **Show details** says the rest:

- **How much it matches.** Of the records stored in the last day, how many match: what the filter keeps out of your storage, and off your bill. It is counted from what was stored, after scrub rules and pipelines changed it, and only over the services whose records you can read. A count that takes longer than 10 seconds is stopped, and the form says so.
- **What Security Events would lose.** Where [Security Events](/docs/telemetry/security-events) reads your logs with **Your logs**, or your spans, the form says how many of the matched records it read: the sign-ins, attacks and firewall records it turns into events. A **Sample** filter also names the rules that fire at a count, and what keeping only its share does to them: at 10%, a rule that fires at 10 failed sign-ins in five minutes needs about 100, so it fires far less often, or never.
- **What else reads the same records.** The monitors, SLOs, dashboards with their widgets, recording rules and saved views whose queries can keep a record the filter takes. A query reads them when it reads the same kind of record, from a service the filter can take, and nothing it holds to an exact value rules the filter out: a filter of **Debug** logs leaves a monitor of errors alone, and a filter of one service leaves another service's SLO alone. Anything the form cannot rule out, such as a search of the log body, counts as reading them. Each is a link, and the ones you can't open are counted, never named.

When something reads what a filter takes, creating the filter, turning it on, or changing the query or action of one that is on asks you to confirm. You can still save it: the question is there so you decide knowing. A filter nothing reads saves without a question.

Through the API nothing asks, because a script or Terraform has nobody to answer. A filter it creates or changes is saved, and when it takes what others read, the answer carries an `X-OneUptime-Write-Warning` header that says so in counts, which the Terraform provider shows as a warning. To ask first, send the filter's `filterQuery`, `action` and `samplePercentage` to `POST /api/telemetry/logs/drop-filter-impact`, or `/api/telemetry/traces/drop-filter-impact` for spans: it answers with everything the form shows.

The OpenStack filters OneUptime adds to a project keep every line Security Events reads, as long as they are as OneUptime made them. Change one, and it drops what it matches, like a filter of your own.

## Scrub sensitive data

:::steps
### Open Scrub Rules

Go to **Logs → Settings → Scrub Rules**, or **Traces → Settings → Scrub Rules** for spans.

### Pick what to find

Click **Create Log Scrub Rule**, or **Create Trace Scrub Rule** for spans, and pick a **Pattern Type**. The rule is named after it, such as **Scrub email addresses**, until you type a name of your own. For **Custom Regex**, also enter the **Custom Regex Pattern**, and for **Named Attributes**, the **Attributes to Hide**, one a line.

### Choose how to scrub it

Under **More fields**, pick the **Scrub Action** and the **Fields to Scrub**, or leave them as they are: a new rule replaces every match with `[REDACTED]`, wherever it is in the record. Then create the rule.
:::

| Pattern Type | What it finds |
| --- | --- |
| **Email Address** | Email addresses, such as `jane@example.com`, also in another script, such as `张伟@example.com`, in a percent-encoded URL, and typed in fullwidth, such as `ｊａｎｅ＠ｅｘａｍｐｌｅ．ｃｏｍ` |
| **Credit Card Number** | Card numbers, such as `4111 1111 1111 1111` or an American Express number, also in another script's digits, such as `４１１１ １１１１ １１１１ １１１１`, typed wholly in fullwidth, such as `４１１１－１１１１－１１１１－１１１１`, with another dash between their groups, such as `4111–1111–1111–1111`, in a URL with an escaped space or a plus sign between their groups, and any sixteen digits in groups of four |
| **SSN (Social Security Number)** | US Social Security numbers, such as `123-45-6789`, also set apart by dots, spaces or another dash, in a URL, in another script's digits, such as `１２３-４５-６７８９`, and typed wholly in fullwidth, and nine digits in a row beside a word that names them or alone under a key that names them, such as `customer.ssn` |
| **Phone Number** | Phone numbers, such as `555-123-4567` or `+44 20 7946 0958`, international ones in the groups people write them in, also set apart by another dash, in a percent-encoded URL, as a form writes one, in another script's digits and typed wholly in fullwidth, such as `＋８１ ３－１２３４－５６７８`, and a national number beside a word that names it or alone under a key that names it, such as `user.phone`, but not a decimal, a time zone's offset or a version |
| **IP Address** | Public IPv4 and IPv6 addresses, such as `203.0.113.7`, `2001:db8::1` or `2001::1`, also right after a key's colon and in a percent-encoded URL, but not private, loopback or link-local ones |
| **Postal Code** | UK and Canadian postcodes, such as `SW1A 2AA` or `K1A 0B1`, and a US ZIP code beside a word such as zip or postal, or alone under a key that names it, such as `address.zip` |
| **Coordinates** | Latitude and longitude pairs, such as `51.50722, -0.12750`, and one coordinate beside a word such as lat or lng, or alone under a key that names it, such as `location.lat` |
| **Sensitive Attribute Keys** | The whole value of any attribute whose key looks secret, such as `password`, `token`, `api_key`, `authorization` or `cookie` |
| **Named Attributes** | The whole value of the attributes you name, whatever it holds, such as a person's name under `customer_name`. A key names the attributes nested under it too: `user` hides `user.email` |
| **Custom Regex** | Your own regular expression, written without slashes or flags, and matched with its case, also in a percent-encoded URL, as a form writes one, in another script's digits and typed wholly in fullwidth, letters too |

| Scrub Action | What a match becomes |
| --- | --- |
| **Redact** | `[REDACTED]`, the default |
| **Mask** | Mostly hidden: an email keeps its first letter and the end of its domain, a card, phone or Social Security number its last four digits, and a custom match, a postal code, a coordinate or a secret value its first and last characters. An IP address is hidden completely. |
| **Hash** | A token unique to your project, the same for the same value every time, so repeats can still be counted, but no one can work back to the value |

For example, an **Email Address** rule stores this log body:

```text
Payment failed for jane@example.com
```

as one of these, depending on its **Scrub Action**:

```text
Redact: Payment failed for [REDACTED]
Mask:   Payment failed for j***@***.com
Hash:   Payment failed for [HASHED:5e29db14e508e09a]
```

**Fields to Scrub** is **Both (Body & Attributes)** for a log rule unless you pick **Body Only** or **Attributes Only**, and **All (Name, Attributes & Events)** for a span rule unless you pick **Span Name Only**, **Attributes Only** or **Event Attributes Only**. The attributes of a span's links are scrubbed with the span's own attributes, and **All (Name, Attributes & Events)** also scrubs a span's status message and its events' names. A **Sensitive Attribute Keys** rule reads keys, so it always scrubs the values under them: in attributes, and in a log's JSON body.

- **A rule can be for one service.** Under **More fields**, pick the service in **Only for one service**: the rule scrubs that service's records, and other services' records stay as they are. Left empty, it scrubs every service's records. The list's **Scope** column says which. When the service is deleted, the rule stays: **Scope** says that the service is deleted, and telemetry that still arrives under its name is scrubbed as before. Delete the rule when you no longer need it.
- **A rule can name the attributes it reads.** A **Named Attributes** rule hides the attributes it names. Any other pattern but **Sensitive Attribute Keys** reads only the attributes listed under **More fields**, in **Only in These Attributes**, one a line, or every attribute when it is empty: the log body, or a span's name and status message, is still read as **Fields to Scrub** says. A rule Data Security makes for a finding reads only the attribute the data was found in, and its form shows it there, so you can add another, such as `db.password_old`, or empty it. The list names them under the rule's **Pattern Type**: the attributes a rule hides whole, or the only ones its pattern reads.
- **Name an attribute as it is sent**, also one that the resource sends, such as `deployment.environment`. With `resource.` in front, as in `resource.deployment.environment`, only the resource's is meant.
- **The list says what each rule changed.** **Values Changed** counts the values each rule hid in the last 7 days, and **By Service** opens which services and versions they came from. A version that no longer sends what a rule hides changes nothing more, which is how a leak fixed in the code shows here.
- **A rule Data Security proved says so.** A rule made for a finding was run on the records the data was seen in before it was saved, and shows **Proven** while it is still the rule that was proven (see [Sensitive Data in Telemetry](/docs/data-security/telemetry#proven-on-the-records-it-was-seen-in)). Change what it finds, the attributes it reads, how it scrubs, what it scrubs or its service, and **Proven** goes away. The same attributes in another order or case keep it.
- **The form says what a rule would change for others.** Before you create a rule, and when you turn one on, OneUptime lists what reads the values it would hide: monitors, dashboards, saved views, recording rules and SLOs, each as a link, and what [Security Events](/docs/telemetry/security-events) would lose. A monitor that filters on a hidden value stops matching it. The rule is saved either way.
- **An IP Address rule hides the addresses that are personal data.** Those are public IPv4 and IPv6 addresses, however they are written: shortened, as `2001:db8::1`, or to one group each side of `::`, as `2001::1`, in brackets with a port, as `[2001:db8::1]:443`, which keeps its brackets and port, with a zone, as `2001:db8::2%eth0`, which keeps its zone, or an IPv4 address written as IPv6, as `::ffff:203.0.113.7`, hidden whole. An address right after a key's colon, as log lines in logfmt or syslog write one, such as `peer ip:2001:db8::1` or `remote:2001:db8::1`, is hidden alone, and the key keeps all its letters. An address with one group each side of `::` is one when its first group is four hex digits starting with 2 or 3, as a public address's is, so text such as `10::30` or `ab::cd` is kept. An address percent-encoded in a URL, as `2001%3Adb8%3A%3A1` in `/geo?ip=2001%3Adb8%3A%3A1`, is read decoded and hidden as it is written, escapes and all, and the rest of the URL is kept. It keeps private, loopback and link-local addresses, such as `10.0.0.12`, `127.0.0.1` and `fe80::1`, and the cloud metadata address `169.254.169.254` in a request's URL, where [Security Events](/docs/telemetry/security-events) looks for server-side request forgery. To hide internal addresses too, add a **Custom Regex** rule for them, such as `(?<![\d.])(?:\d{1,3}\.){3}\d{1,3}(?!\.?\d)` for every IPv4 address, which leaves a longer dotted number, such as an SNMP OID, as it is. Unless the rule hashes them, Security Events then names no address for the attacks it finds in the logs or traces the rule scrubs: see [Hidden by a scrub rule](/docs/telemetry/security-events#hidden-by-a-scrub-rule).
- **An Email Address rule hides what Data Security calls an email address.** Besides what its own pattern finds, it hides an address in any script, such as `张伟@example.com`, `josé@example.com` or `user@例え.jp`, and an address percent-encoded in a URL, as `jane%40example.com` in `/signup?email=jane%40example.com`, its letters' UTF-8 bytes too, as `jos%C3%A9%40example.com`, which is read decoded and hidden as it is written, while the rest of the URL is kept. It also hides an address typed in fullwidth, as an input method in fullwidth mode types one, such as `ｊａｎｅ＠ｅｘａｍｐｌｅ．ｃｏｍ`, or with only its `＠` in fullwidth. **Mask** reads such an address decoded and in ASCII, so it keeps its first letter and the end of its domain, as any email address does.
- **A Credit Card Number rule hides what Data Security calls a card number.** Besides any sixteen digits in groups of four, it hides every card Data Security finds, such as an American Express number in groups of four, six and five, and a card in another script's digits: fullwidth digits, as Japanese text writes a card, such as `４１１１ １１１１ １１１１ １１１１`, Arabic-Indic and Persian digits, the digits of the other scripts, or a card typed in two scripts. It also hides a card in a URL, its groups apart by an escaped space or by the plus sign a form writes a space as, such as `4111%201111%201111%201111` or `4111+1111+1111+1111` in `/pay?card=4111+1111+1111+1111`, or by the escaped plus sign of a query string written inside another's, such as `next=%2Fpay%3Fcard%3D4111%2B1111%2B1111%2B1111`, and the rest of the URL is kept, and a card typed wholly in fullwidth, its groups apart by fullwidth hyphens or ideographic spaces, such as `４１１１－１１１１－１１１１－１１１１`, or apart by another dash, read as a hyphen between two digits: the prolonged sound mark `ー` Japanese text types for one, a typeset hyphen, a figure dash, an en dash or a minus sign, such as `4111–1111–1111–1111`. A card sent as a number, as JSON writes one, is hidden under any key, such as `{"payment": {"ref": 4111111111111111}}`, written as the rule's text, while a number that is no card, such as a timestamp or an id that fails a card's check digit, is kept. **Mask** keeps its last four digits, written as ASCII digits.
- **A Phone Number or SSN rule hides what Data Security calls one.** Besides what its own pattern finds, a **Phone Number** rule hides every phone number Data Security finds, and an **SSN (Social Security Number)** rule every US Social Security number, each also typed wholly in fullwidth, as Japanese and Chinese text writes a number, its plus sign, hyphens, parentheses, full stops and ideographic spaces too, such as `＋８１ ３－１２３４－５６７８` or `５３６－２２－８７３１`. Each also hides a number Data Security calls one only beside a word that names it: a national phone number of 9 to 12 digits with a word such as tel, phone, mobile or fax just before or after it, such as `tel 02012345678`, in one run or in the groups its country writes, such as `tel 03-1234-5678`, and nine digits in a row near a word such as SSN or social security number, such as `SSN 536221234`. The word must be as near the number as Data Security looks: `order 02012345678` and `ref 536221234` are kept. Call, cell and contact name a number only in a phrase such as call me on, cell number or contact number, or before a number with its trunk prefix, such as `call 02031234567`, so a size or an id after one of them alone, such as `cell 104857600 bytes`, is kept. An attribute's key is that word when its name names the number, as Data Security reads a field's name: a national number alone under `user.phone` and nine digits under `customer.ssn` are hidden, sent as text or as a number, and so is a whole value of a phone's shape under such a key, such as `020 1234 5678`. A list or a map is read as the JSON text it is stored as, so a number beside a key or a word in it is hidden, such as `[{"system": "phone", "value": "02012345678"}]`, and so is one sent as a number, such as `[{"system": "phone", "value": 2012345678}]`, written as the rule's text. A number under a key that names nothing, such as `order.id`, is kept, unless the rule's own pattern finds it, as it finds any ten digits. Each also hides a number whose groups are set apart by another dash, read as a hyphen between two digits only: the prolonged sound mark Japanese text types for one, such as `＋８１ ３ー１２３４ー５６７８`, or a typeset hyphen, en dash or minus sign, such as `536–22–8731`. A word that names a number counts typed in fullwidth too, such as `ＴＥＬ`. **Mask** keeps the last four digits, written as ASCII digits.
- **A Postal Code or Coordinates rule hides what Data Security calls one.** Besides UK and Canadian postcodes and coordinate pairs, a **Postal Code** rule hides a US ZIP code, five digits or ZIP+4, that Data Security finds only beside a word such as zip, zip code or postal, such as `zip 94107`, or alone under a key that names it, such as `address.zip`, and a **Coordinates** rule one coordinate beside a word such as lat, lng or longitude, such as `lat 37.77493`, or alone under such a key, such as `location.lat`, each sent as text or as a number. A list or a map is read as its JSON text, so `{"zip": 94107}` and a pair sent as two numbers, such as `[51.50722, -0.12750]`, are hidden too. Five digits or a decimal beside no such word and under a key that names nothing, such as `order 94107` or `price.total`, are kept. A postal code typed into a form or in fullwidth, such as `postcode=SW1A+2AA` or `ＳＷ１Ａ ２ＡＡ`, is hidden as it is written.
- **A Custom Regex rule reads a value as Data Security reads it.** It reads the text as it is written, then with its percent-escapes read, a character's UTF-8 bytes too, then as a form writes a URL's query string, a plus sign for each space, then with every script's digits read as ASCII digits, then with a number's fullwidth plus sign, hyphens, parentheses, full stops, slashes and ideographic spaces, and the other dashes between two digits, read as ASCII ones, then with every fullwidth letter, digit and sign read as its ASCII character, and hides what it finds in any of them as it is written, escapes and all: `\+44 \d{2} \d{4} \d{4}` hides `%2B44%2020%207946%200958` and `%2B44+20+7946+0958` in a URL, `+٤٤ ٢٠ ٧٩٤٦ ٠٩٥٨` in Arabic-Indic digits and `＋４４ ２０ ７９４６ ０９５８` typed wholly in fullwidth. The **Custom Regex** rules **Scrub It** makes for other data types, such as a GitHub token or an IBAN, read a value the same ways, so an IBAN typed into a form, such as `DE44+5001+0517+5407+3249+31`, or typed in fullwidth letters, such as `ＤＥ４４　５００１　０５１７　５４０７　３２４９　３１`, is hidden whole. Such a rule also hides a number of its data type sent as a number, under any key, where Data Security finds the type in it, such as a PESEL or a CPF, and one held to the attribute its finding was in, as **Scrub It** makes for a routing number, reads a number there as its text. A **Custom Regex** rule you wrote reads a whole number in an attribute as its digits, and keeps a number with decimals unless the rule names the attribute. **Mask** keeps the first and last characters of a match as it reads. A list or a map is read as the JSON text it is stored as too, as Data Security reads it, and what the pattern finds there is hidden in the value's texts and numbers, never its keys: the pattern **Scrub It** makes for a card security code hides the `123` of `{"cvv": "123"}`.
- **A Hash token is your project's own.** It is made with a key of your project's, derived from the installation's `ENCRYPTION_SECRET`, so the same value has another token in another project, and nobody who reads a token can work back to the value or hash a guess to compare. An IP address has one token however it is written: `::ffff:203.0.113.7` and `203.0.113.7` share one, as do `2001%3Adb8%3A%3A1` and `2001:db8::1`. So does an email address percent-encoded and as written, such as `jane%40example.com` and `jane@example.com`, or `jos%C3%A9%40example.com` and `josé@example.com`, a card in another script's digits and in ASCII digits, a card written in a URL and written plainly, such as `4111+1111+1111+1111` and `4111 1111 1111 1111`, a number typed wholly in fullwidth and in ASCII, such as `＋８１ ３－１２３４－５６７８` and `+81 3-1234-5678`, a number set apart by another dash and by hyphens, such as `536–22–8731` and `536-22-8731`, an email address typed in fullwidth and in ASCII, such as `ｊａｎｅ＠ｅｘａｍｐｌｅ．ｃｏｍ` and `jane@example.com`, and what a **Custom Regex** rule finds, by what it reads. Records stored before tokens had a key hold 8-character ones, such as `[HASHED:8c87b489]`, which differ from today's 16-character ones: until those records reach their retention, search for both. Changing `ENCRYPTION_SECRET` changes every token, and on a self-hosted installation the tokens are only as secret as it is.
- **An IP Address rule that redacts or masks says what it costs Security Events.** Where [Security Events](/docs/telemetry/security-events) reads your logs or traces, such a rule says on its row that it also hides addresses from Security Events, so it can't tell you which address to block, with **Hash Instead**, which switches the rule to **Hash**: people see a token instead of the address, and Security Events still sees the address. The rule form says the same under the rule's actions, and **Scrub It** hashes an IP address there from the start.
- **Security Events can still name a hashed IP address.** When [Security Events](/docs/telemetry/security-events) reads your logs or traces, an IP Address rule that hashes also keeps each address it hides beside its token, in a store only Security Events' scans read: no page, search, export, API or AI tool can. So an attack from an address your logs show only as a token still names the address, and its case says which address to block. Each address is kept until 30 days after it was last seen. A rule that redacts or masks keeps nothing, so Security Events then says a scrub rule hid the address, as it does for a token older than 30 days or made before tokens had a key.
- **Security Events can still name a hashed user.** Where [Security Events](/docs/telemetry/security-events) reads a user in your logs or traces, such as a request's `enduser.id`, an AI call's user or a cloud audit log's principal, a rule that hashes the user also keeps it beside its token, in a store only Security Events' scans read: no page, search, export, API or AI tool can. So a case about an account your logs show only as a token names the account, and a playbook can act on it. Each user is kept until 30 days after it was last seen. A value hashed where Security Events reads no user, such as an email address in an error message, is never kept, and a rule that redacts or masks keeps nothing. To take one person out of it for good, file an erasure request: see [Erase a person](/docs/telemetry/security-events#erase-a-person).
- **Lists and nested values are read too.** A rule reads every text inside a list, a list of lists or a key-value list, such as the values of an HTTP header, and keeps the value's shape: numbers and true or false stay as they are, but for a number a pattern rule finds its data type in, such as a phone number sent as a number beside the key that names it, which is written as the rule's text. A **Sensitive Attribute Keys** rule also reads the keys inside a value, so the `password` inside a key-value list is hidden too, and hides a number under such a key where Data Security finds data in it, such as a card or an SSN sent as a number, `{"card_number": 4111111111111111}`, while a count, a time or an AI call's token counts under one stay numbers. A log body sent as a map or a list is stored as its JSON text, and a **Sensitive Attribute Keys** rule reads the keys inside it, as it does in a body written as JSON. A pattern rule keeps such a body JSON, and an attribute written as JSON too, such as an AI call's messages: it reads the text as your application wrote it, an escape such as `\n` read as the line break it stands for, and replaces what it finds only inside its texts and numbers.
- **JSON held in a string is read too.** A text that is JSON of its own, such as an attribute `http.request.body` holding `{"password":"hunter2"}`, or a Fluentd record's `log` line inside a log body, is read as JSON, up to 4 levels of JSON one inside another, and deeper as text. A **Sensitive Attribute Keys** rule hides the values under the keys in it that look secret, a card or an SSN sent as a number too, and nothing else: its other numbers, spaces and texts stay as your application wrote them. A text that only looks like JSON, such as `{token}`, is left as it is.
- **A value too large to read item by item is read as text.** A value nested more than 32 levels deep, or one that would take a record past 10,000 values inside its lists and maps, is read and stored as its JSON text. A pattern rule scrubs what it finds in that text, and a **Sensitive Attribute Keys** rule hides the whole value when a word such as `password` or `token` appears in it. In a log body, and in JSON held in a string, only the part past these bounds is read as text: the rest is still read key by key.
- **Exceptions come from the scrubbed record.** An exception found in a log is made after scrubbing, and the rules that scrub span events also scrub the exceptions recorded on them. Each exception is still grouped by what it said before scrubbing, so adding a rule never turns an exception you already have into a new one, or sets off **New Exception** for it again. When a rule hides part of what a new exception is grouped by, its fingerprint is keyed to your project, as a Hash token is, so no one can work it back to what was hidden. An exception made before the rule moves to such a fingerprint on its next occurrence the rule changes; its occurrences recorded before keep the old one until their retention ends.
- **A syslog line's raw copies hide what the rules hid in its parts.** Syslog keeps an RFC 5424 line's structured data as it arrived in `syslog.structured.raw`, and syslog sent over HTTP keeps the whole line in `syslog.raw`. Each copy is put together again from what the rules left of the header's fields, each structured-data parameter and the message, and the rules then read it as they read any attribute. So a password a **Sensitive Attribute Keys** rule hides in `syslog.structured.auth_1.password`, or an address a **Body Only** rule hides in the message, is hidden in the copies too, written as RFC 5424 writes a value: `password="[REDACTED\]"`. A line the rules change nothing in keeps its copies as it arrived.
- **A record's session id is kept.** A **Sensitive Attribute Keys** rule hides a login session, such as a `session_id`, a `sessionid` or a cookie, but keeps `session.id` when it holds the session the log or span belongs to: the random id [Session Replay](/docs/telemetry/session-replay) files the record under, which the record keeps as its session either way. An AI call's conversation id is kept the same way. Don't send a login session's secret as `session.id`.
- **Session replays are scrubbed too.** Log scrub rules for every service also run over session replay recordings, behind the masking the recorder does in the browser. A form field's value, and what is typed into it, is read under the field's name, id, autocomplete and type, as a log's value is under its key: a **Phone Number** rule hides a national number typed into `<input name="phone">`, and a **Sensitive Attribute Keys** rule the whole value of a password field. A recording reaches OneUptime in parts, and a field's names are remembered for the session, so what is typed into a field that one part showed is read under them in every part after it. A number a page sends in a custom event under a key that names its type, such as `{"phone": 2012345678}`, is hidden too, and so is a card sent as a number under any key.
- **Rules run in the order of the list.** Each rule sees what the rules before it left.
- **A custom pattern takes time in line with the record.** It keeps JavaScript's syntax and answers, look-aheads and look-behinds included, however it is written. A back-reference, such as `\1`, cannot run that way: a rule with one is refused when you save it, as is a pattern too large to run. If finding every match would read a long value over and over, the rule scrubs the whole value. A project's drop filters, scrub rules and pipelines also share an allowance of work for each batch it sends, in line with the batch's size and enough for dozens of custom patterns to read every value. When their patterns need more, a custom scrub rule scrubs the whole value, and a filter that cannot be answered does not apply to the record.

## Check what a filter dropped

The **Drop Filters** list shows each filter's **Dropped** count and when it **Last Dropped**. **Nothing dropped yet** means it has never matched. A filter's own page has the same under **Activity**, updated within a minute of a drop. Its **Filter Conditions** card shows what it matches, and you can change them there.

## Troubleshooting

:::details A drop filter drops nothing
**equals**, **does not equal** and **is one of** compare exact text, upper and lower case included. Severities are `Information` and `Warning`, not `INFO` or `WARN`. Check that the filter is enabled, and allow a minute after a change.
:::

:::details Logs I expected are missing
Look at the **Dropped** count and **Last Dropped** time of each drop filter. Turn **Enabled** off on the one you suspect, and the next logs arrive again.
:::

:::details A custom scrub rule says Scrubs nothing
Its pattern is empty, so it scrubs nothing. Edit the rule and give it a pattern that matches at least one character.
:::

:::details A custom scrub rule says Hides whole values
Its pattern is not a valid regular expression, or cannot run, such as one with a back-reference like `\1`. The rule then hides every value it reads whole, so that nothing it was made for is stored. Edit the rule and give it a pattern that can run, or delete it. Values it has already hidden can't be brought back.
:::

:::details Old records still show the data a new rule scrubs
Scrub rules act as records arrive. Records stored before the rule keep what they had until their retention ends. See [Data Retention](/docs/telemetry/data-retention).
:::

## Next steps

:::cards
- [Log Pipelines](/docs/telemetry/log-pipelines): Parse and enrich the logs you keep.
- [Logs Explorer](/docs/telemetry/logs-explorer): Search what was stored.
- [Traces Explorer](/docs/telemetry/traces-explorer): Follow the spans you keep.
- [Data Retention](/docs/telemetry/data-retention): Decide how long they are kept.
:::
