# Sensitive Data Types

Data Security knows 143 kinds of sensitive data: card numbers, bank accounts, national IDs of 43 countries, health identifiers, API keys and tokens, and the special categories of personal data. Each has a category, a sensitivity and, when it belongs to one country, that country. This page says how a value is found, and lists every data type, so you can tell why something was found and decide what to do about it.

:::cards
- [How a value is found](#how-a-value-is-found): Shape, validator, context, test values, confidence.
- [Fields and columns](#fields-and-columns): How a whole column or attribute is judged.
- [Names and street addresses in free text](#names-and-street-addresses-in-free-text): The small model inside the scanner, and its scores.
- [Every data type](#built-in-data-types): All 143, by category.
- [Your own data types](#your-own-data-types): Employee IDs, policy numbers, Describe It and the Test It box.
- [Data types OneUptime AI finds](#data-types-oneuptime-ai-finds): Your own data types, found in the fields no detector could place.
- [OneUptime AI's verdicts](#oneuptime-ais-verdicts): A verdict on every finding that waits for you, with your team's decisions as precedent.
:::

## How a value is found

```mermaid title="From a candidate to a finding"
flowchart TB
    shape["Shape: a pattern<br/>finds a candidate"] --> valid{"Does it pass<br/>its validator?"}
    valid -->|"No"| none["No finding"]
    valid -->|"Yes"| context["Context: words near it,<br/>or the field's name"]
    context --> test{"A known<br/>test value?"}
    test -->|"Yes"| apart["Counted apart,<br/>never a finding"]
    test -->|"No"| finding["Finding, with<br/>its confidence"]
```

Every scan - a log line, a CSV cell, a database row, the first bytes of an object - runs the same steps:

1. **Shape.** Each data type has patterns that find candidates: sixteen digits, `AKIA` and sixteen letters, a word, an `@` and a domain. A pattern never matches inside a longer token, so a card number is not found inside a longer run of digits.
2. **Validator.** A candidate must pass its type's own rules: a checksum (Luhn for cards, mod 97 for IBANs, Verhoeff for Aadhaar numbers, the check digit of most national IDs), a real date, a known prefix, enough randomness for a secret. A candidate that fails is no finding at all. Placeholders such as `000000000` and `123456789` fail every numeric type.
3. **Context.** Words near a candidate - by default up to 64 characters before it and 32 after it - that say what it is raise its confidence one level, and so does a field whose name points at the type. Words that say it is something else, such as an order or tracking number, lower it one level. A number with no checksum and a common shape, such as a passport number or a bank account, counts only next to words that name it. A national phone number does too, in one run or in the groups its country writes, such as `tel 03-1234-5678` or `phone 020 3123 4567`. Call, cell and contact name one only in a phrase such as call me on, cell number or contact number, or before a number with its trunk prefix, so a Unix time after call, such as `call 1732752000`, is not one.
4. **Known test values.** Published test card numbers (such as Stripe's `4242 4242 4242 4242`), example IBANs, addresses at `example.com` and other reserved domains, documentation IP addresses, the sample IDs government documentation prints, test-mode keys such as `sk_test_` and placeholder keys are counted apart. They never make a finding, so a store full of them reads as a test environment, not a breach.
5. **Confidence.** What is left is a finding, as sure as its evidence allows.

| Confidence | What it means |
| --- | --- |
| **High** | The value passed its validator, and words around it or the field it sits in say what it is - or, for a field, most of its values are that type. |
| **Medium** | The value passed its validator with nothing around it to confirm it, or the field's name says what it holds and some values agree. |
| **Low** | The shape matches, but nothing confirms it. |

Only High and Medium findings count: they make a store sensitive and can open an issue. Low findings are listed on the store, folded away, for a person to judge: **Confirm** on one that is right makes it High, and it stays High in later scans.

When two data types claim the same characters, the surer finding wins: the higher confidence, then the detector whose own rules prove more, then the longer match.

A value is also read as people write it. A URL's percent-escapes are read, a character's UTF-8 bytes too, so an IP address, an email address such as `jane%40example.com` or `jos%C3%A9%40example.com`, or a token or a key in a query string is found. A URL's query string is also read as a form writes it, with a plus sign for each space, so a number written in groups is found with an escaped space or a plus sign between them, such as `4111+1111+1111+1111` or `DE44%205001%200517%205407%203249%2031`, and so are a postcode, a street address and a date of birth, such as `SW1A+2AA`, `10+Downing+Street` or `dob=12%2F03%2F1985`. A query string written inside another's, such as a `next` or `redirect` parameter, is read as its form wrote it too, each escaped plus sign the space it stands for, so `next=%2Fpay%3Fcard%3D4111%2B1111%2B1111%2B1111` holds a card number. A number's digits are read in any script, such as fullwidth digits (`４１１１ １１１１ １１１１ １１１１`) or Arabic-Indic digits, each script on its own first and then together: a card number, a card's security code or expiry date, a phone number, a US Social Security number, an IBAN, a routing number, a bank account number, a sort code, a BSB, a BIC, an IFSC, a national ID number, a health ID number such as an NHS number, a postcode or a date of birth. Such a number typed wholly in fullwidth, as Japanese and Chinese text writes one, is read with its plus sign, hyphens, parentheses, full stops, slashes and ideographic spaces as ASCII ones too, such as `＋８１ ３－１２３４－５６７８` or `５３６－２２－８７３１`, and so is a number whose groups are set apart by another dash, read as a hyphen between two digits only: the prolonged sound mark Japanese text types for one, such as `＋８１ ３ー１２３４ー５６７８`, or a typeset hyphen, figure dash, en dash or minus sign, such as `536–22–8731`. A value typed in fullwidth letters is read with its letters, digits and signs as ASCII ones, such as an email address `ｊａｎｅ＠ｅｘａｍｐｌｅ．ｃｏｍ`, an IBAN `ＤＥ８９　３７０４　００４４　０５３２　０１３０　００` or a UK postcode `ＳＷ１Ａ　２ＡＡ`, and so are the words that name a number, such as `ＴＥＬ`. Text with no value typed in fullwidth letters, such as Japanese or Chinese prose, is read as it is. Every data type Data Security finds by its value is read each of these ways, such as a MAC address in a URL, `00%3A1A%3A2B%3A3C%3A4D%3A5E`, or typed in fullwidth, `００：１Ａ：２Ｂ：３Ｃ：４Ｄ：５Ｅ`, and a pair of coordinates in a URL, `51.50722%2C%20-0.12750`. An email address is found in any script, such as `张伟@example.com` or `почта@пример.рф`, and an IPv6 address right after a key's colon, such as `ip:2001:db8::1`. Each finding is the value as it is written, so a scrub rule hides it there.

A long value is read in windows of 64 KB that overlap by 4 KB, so a value is found whole wherever it sits, and at most 4 MB of one value is read.

## Fields and columns

A column, a JSON field or a log attribute is judged as a whole. Its name hints at a data type, and its sampled values prove one. The share of its values that hold the type decides how sure the finding is:

| Values that hold the type | Confidence |
| --- | --- |
| 60% or more | High |
| 25% or more | High when the field's name points at the type, Medium otherwise |
| Fewer | Medium when the field's name points at the type, Low otherwise: a few emails in a column of something else |

A field whose values average more than 80 characters is free text - notes, messages, descriptions - and is not expected to hold one type. Its findings keep the confidence each match earned on its own, and say they were found in free text. Up to 1,000 values of a field are classified, and up to 16 KB of each.

A field's name is split into words - `customerEmail`, `customer_email` and `customer-email` are all "customer email" - and a type's name hint matches when its words appear in that order, next to each other: "date of birth" matches `customer_date_of_birth`, not `birth_city`. Only the last part of a dotted path is the field's own name, with the part before it when the last is a generic word such as `number`, `id` or `value`: `customer.address.city` is not a street address, and `card.number` is still a card number.

Some data types cannot be told by their values: no pattern tells a person's name from a street, or a religion from any other word. These are found from the field's name alone, when the field has values: Person name, Username, Gender, Nationality, Health information, Racial or ethnic origin, Religious belief, Sexual orientation, Political opinion, Trade union membership, Biometric data, Genetic data and Criminal record. A name, a username, a gender or a nationality is then High when 60% or more of the values look like one, and Medium otherwise. In free text, people's names and street addresses are also found by a small model: see [Names and street addresses in free text](#names-and-street-addresses-in-free-text). A person's name is also found in a URL's query string, under a parameter named as such a field would be, such as `full_name` in `/contacts?full_name=Jos%C3%A9%20Garc%C3%ADa`: its value read as a URL writes it, it is High when it looks like a name, and it is found where it is written, escapes and all. A parameter named only `name` is left to the model.

A field whose name says it holds a password - `password`, `passwordHash`, `pwd`, not `password_changed_at` - should hold a hash: bcrypt, argon2, scrypt, PBKDF2 or another scheme a store is likely to use. Empty values, placeholders such as `********` and encrypted values are set aside. When more of the rest are not hashes than are, the field holds the passwords themselves, which no pattern can see, and the store fails [Passwords are stored in plain text](/docs/data-security/checks-and-issues#data-hygiene). The check fails until a scan finds no more passwords in that file, table or index, or until it is gone from the store or left out by its **Scan Exclusions**. A scan that does not get to it changes nothing.

### Fields no detector could place

A column or a field whose name points at no data type, and whose values match no detector, is not known to be safe: it can be your own customer number, or a column named in another language. With the project's **Enable AI** on, a content scan keeps such fields, at most 200 a scan, and OneUptime AI is asked which of the project's data types each holds, at most 40 fields of a store at a time. It is told the field's name, the names of the fields beside it, and the shapes of its values - every letter written as `a` or `A` and every digit as `9`, so `AB-1234` is `AA-9999` - never a value. Free text, fields with fewer than 5 values, small whole numbers and fields named as an id, a time or a status are not asked about.

A telemetry scan keeps the attributes no detector placed in the same way, from a service's logs, spans, metrics and the rest of its telemetry, at most 50 a service each scan. It never keeps OneUptime's own attributes, the ones OpenTelemetry's conventions write on every record to say where it came from, such as the service, the host or the pod, or free text, such as a log's body.

Each type OneUptime AI names is a Low finding, marked **Suggested by OneUptime AI** with its reason, written in your project's language and shown across the finding's row. Like any Low finding it counts toward nothing until a person chooses **Confirm** on the store's **What's Inside** page; **Mark as Not Sensitive** turns it down. A field that was answered is not asked about again for 30 days, and a field a person judged is not asked about again.

## Names and street addresses in free text

No pattern tells a person's name from any other word. So free text - a support note, a log line, an exception message, a prompt - is also read by a small language model that finds people's names and street addresses. The model runs inside the scanner, on OneUptime's workers and on your probes: the text never leaves the scanner, nothing is downloaded while it runs, and no prompt is written. It is not OneUptime AI, and OneUptime AI's switches do not turn it on or off: **Find Names And Street Addresses** does.

- **What it reads.** A field whose values average more than 80 characters; a field whose name says a person wrote free text in it, however short its values, such as `delivery_note`, `comentario`, `Lieferhinweis` or `opmerking` (see [Short values](#short-values)); and in telemetry every log body, exception message, stack trace and AI conversation, however short. It reads up to 100 different values of a field, 32 KB of text in all, and up to 16 KB of one value. A URL in what it reads is read as a URL: its percent-escapes read, and a `+` between two letters as a space, so the name in `/profile?name=Jos%C3%A9%20Garc%C3%ADa` is found, and hidden as it is written.
- **What it finds.** A **Person name** (`person-name`), and a **Street address** (`postal-address`): a place the model reads beside a house number, such as `14 Calle Mayor`, with the postal code and the city that follow it. A city or a country on its own is not a street address.
- **How sure it is.** A name or an address the model finds is Medium on its own. It is High when the field's name says the field holds names or addresses, or when words near it do, such as "customer", "Kunde" or "dirección". It is Low when the model is unsure of it, with a score under 0.6. Each keeps the confidence it earned on its own, so one name among a thousand log lines is still Medium.
- **Test values.** Placeholders such as `Jane Doe`, `John Smith`, `Max Mustermann` and `123 Main Street` are counted apart, as every type's test values are.
- **What it keeps.** Its samples are masked as a name found from a field's name is: the first character and four stars, `M****`. They are never fingerprinted. On the store's **What's Inside** page, such a finding says **Found in free text by the scanner's model**.
- **Its records, and its rules.** A finding it made lists the records it was found in, with each line cut around the name or the address and every name and address in it masked, and **Scrub It** proves a rule on those records, as for any finding: they are read again with the model, up to 20 seconds of its time each time. A record it had no time for is not listed, and the list says how many values it had no time for. Where the model cannot run, the list says so, and no rule for the finding is proven.

| Model | Licence | Size | Revision | Languages measured |
| --- | --- | --- | --- | --- |
| [openmasq/ner-multilingual](https://huggingface.co/openmasq/ner-multilingual): six layers of multilingual BERT, int8 ONNX | Apache 2.0 | 98 MB | `8cf7273` | English, Spanish, German, French, Italian, Portuguese, Dutch |

### How well it finds them

It was measured through the scanner's own code on a test set written for it: 392 made-up sentences in seven languages - log lines, support notes, emails, prompts - of which 168 hold neither a name nor an address. A finding is right when it overlaps a name or an address of its type. The bar was written before any model was measured: a precision of at least 0.90 for each type over all languages and 0.85 in each language, a recall of at least 0.70, and at most 20 false findings per 1,000 values that hold neither. Of the four models measured, two cleared it, and the smaller one was chosen. A test holds these scores: a change to the model or to the scanner that lowers one fails.

| Language | Names: precision | Names: recall | Addresses: precision | Addresses: recall |
| --- | --- | --- | --- | --- |
| English | 0.96 | 0.96 | 1.00 | 1.00 |
| Spanish | 0.96 | 0.96 | 1.00 | 1.00 |
| German | 1.00 | 0.93 | 1.00 | 1.00 |
| French | 0.96 | 0.96 | 1.00 | 1.00 |
| Italian | 0.96 | 0.96 | 1.00 | 1.00 |
| Portuguese | 0.93 | 0.89 | 1.00 | 1.00 |
| Dutch | 0.96 | 0.89 | 1.00 | 1.00 |
| All seven | 0.96 | 0.94 | 1.00 | 1.00 |

Over the test set's 168 sentences that hold neither, it makes 18 false findings per 1,000. On a slice of a public benchmark, [gretelai/synthetic_pii_finance_multilingual](https://huggingface.co/datasets/gretelai/synthetic_pii_finance_multilingual) (Apache 2.0): 15 financial documents in each of seven languages, its labels made by machine and not complete, so read it next to the table above rather than alone:

| Language | Names: precision | Names: recall | Addresses: precision | Addresses: recall |
| --- | --- | --- | --- | --- |
| English | 0.91 | 0.90 | 0.83 | 1.00 |
| Spanish | 0.89 | 0.37 | 0.58 | 0.70 |
| German | 0.93 | 0.58 | 0.75 | 0.70 |
| French | 0.84 | 0.50 | 0.42 | 0.83 |
| Italian | 0.73 | 0.61 | 0.79 | 0.69 |
| Dutch | 0.91 | 0.49 | 1.00 | 0.89 |
| Swedish | 1.00 | 0.61 | 1.00 | 0.93 |
| All seven | 0.89 | 0.54 | 0.77 | 0.82 |

The four models measured, on the written test set, one after another on the same machine, each timed on one core with onnxruntime's native code. OneUptime runs the chosen one with onnxruntime's WebAssembly, which runs in every image, about five to eight times slower:

| Model | Licence | Size | Names: precision / recall | Addresses: precision / recall | False findings per 1,000 | Time per 1,000 values of 75 / 1,181 characters |
| --- | --- | --- | --- | --- | --- | --- |
| openmasq/ner-multilingual (chosen) | Apache 2.0 | 98 MB | 0.963 / 0.939 | 1.000 / 1.000 | 18 | 5.9 s / 82 s |
| Wismut/nym-pii-multilingual-small | MIT | 121 MB | 0.995 / 0.974 | 0.985 / 1.000 | 12 | 7.4 s / 103 s |
| jkomyno/minilmv2-l6-h384-ner-en-it-q8 | MIT | 34 MB | 0.704 / 0.929 | 0.839 / 1.000 | 369 | 3.7 s / 68 s |
| balticml/mmbert-small-pii-redaction | Apache 2.0 | 38 MB | 0.712 / 0.995 | 0.762 / 0.992 | 589 | 7.8 s / 159 s |

### Short values

A short field is read only when its name says a person wrote free text in it. The rule was measured before it was chosen, on 49 columns of a database in the seven languages, 588 values in all: product names, titles, labels, job titles and store names, where a brand's, a character's or a street's name is no finding, and short delivery notes, support comments and customer remarks holding 91 names and 28 street addresses. Reading every field of four or more words, the first rule considered, read 108 of the catalog's values and made 53 false names of them, such as `Ralph Lauren` in a polo shirt's name and `Tom Sawyer` in a book's title:

| Rule | Catalog values read | Names: precision | Names: recall | Addresses: precision | False findings per 1,000 |
| --- | --- | --- | --- | --- | --- |
| Fields of four or more words (not chosen) | 108 | 0.62 | 0.99 | 1.00 | 222 |
| Fields named for free text (chosen) | 0 | 0.98 | 0.99 | 1.00 | 14 |

The rule chosen, by language. A test holds these scores, and the bar the model was chosen by:

| Language | Names: precision | Names: recall | Addresses: precision | Addresses: recall |
| --- | --- | --- | --- | --- |
| English | 1.00 | 1.00 | 1.00 | 1.00 |
| Spanish | 1.00 | 1.00 | 1.00 | 1.00 |
| German | 1.00 | 1.00 | 1.00 | 1.00 |
| French | 1.00 | 1.00 | 1.00 | 1.00 |
| Italian | 1.00 | 1.00 | 1.00 | 1.00 |
| Portuguese | 0.86 | 0.92 | 1.00 | 1.00 |
| Dutch | 1.00 | 1.00 | 1.00 | 1.00 |
| All seven | 0.98 | 0.99 | 1.00 | 1.00 |

A field's own name counts: `orders.delivery_note` is read, `notes.author` is not, and neither is a name that ends with an id, a count, a type, a status or a time, such as `message_id`. A description is not read for its name: a product's is a catalog's text.

### Where it runs, and what it costs

- **In every image.** The App image, which runs the workers, and the Probe image carry the model, its vocabulary and the runtime, air-gapped and Iron Bank images included: about 114 MB on disk. They are fetched when the image is built, from a pinned revision, and checked against their SHA-256. Nothing is downloaded while a scan runs.
- **Memory.** It is loaded the first time a scan needs it, once per process: about 550 MB, given back after 10 minutes without a scan.
- **Time.** On one core, between 30 seconds and a minute per 1,000 values the length of a log line, and about 9 minutes per 1,000 values of 1,200 characters. A content scan of a store gives it up to 2 minutes. The hourly telemetry scan gives it up to 1 minute in all and 6 seconds a store, to a different set of stores each hour.
- **Turns.** Each content scan's model starts where the last one's stopped: at the first table or index whose free text it did not read, and with the objects of a bucket or container it had no time for, which are read again before any other. One it started on and could not finish is not taken first again, so none holds its time scan after scan, and every table and object takes its turn, however much free text the store holds.
- **When its time runs out**, the scan finishes with what the model read, and its warnings say how many of the free-text values it read, never what. A worker or a probe that has no model scans as before and says why:

```text
Names and street addresses were looked for in 120 of 500 free-text values: this store's 6 seconds of model time ran out.
Names and street addresses in free text were not looked for: the model's model_quantized.onnx is not installed on this probe.
```

A scan's details show these, and every other warning of a content or telemetry scan, in the reader's language.

**Find Names And Street Addresses** is on for every project: content scans of buckets, databases and BigQuery datasets read free text with the model, on workers and on probes. **Find Names And Street Addresses In Telemetry**, under it, is off: reading every log body, exception and conversation of a busy project of 200 services once takes about 48 minutes of one core, and the scan's minute an hour reads about 4% of it. Turn it on to have each hourly scan read some of them. Both are on **Data Security → Settings → Scan Settings**, under **What Data Security Reads**. **Test It** runs in your browser, without the model: what the model would find is not shown there. The model would add about 113 MB to download, 67 MB compressed, and about 440 MB to the tab's memory, so it runs only in the scanner.

## Sensitivity

| Sensitivity | What it means |
| --- | --- |
| **Restricted** | Harm follows if it leaks: secrets, card numbers, health records, government IDs. |
| **Confidential** | Personal data, and documents marked confidential. |
| **Internal** | The business's own data, not meant for outsiders. |
| **Public** | Nothing sensitive was found. |

A store is as sensitive as the most sensitive data type found in it with at least Medium confidence. Test values and findings marked as not sensitive count for nothing, and a store where nothing was found is Public. To treat a store as more or less sensitive than its findings say, set its sensitivity yourself in the store's **Settings**: the checks then use that.

## Categories

| Category | What it covers | Personal data |
| --- | --- | --- |
| Secrets and credentials | Passwords, API keys, tokens and private keys that unlock other systems. | No |
| Financial | Card numbers, bank accounts, IBANs and crypto wallets. | Yes |
| Health | Medical record numbers, health identifiers, diagnoses and prescriptions. | Yes |
| Government ID | National identity, tax, passport and social security numbers. | Yes |
| Special category | What GDPR Article 9 protects most: ethnicity, religion, sexual orientation, politics, union membership, biometric and genetic data. | Yes |
| Contact and identity | Who someone is and how to reach them: email, phone, address, date of birth, IP address. | Yes |
| Business confidential | Documents marked confidential, internal only or privileged. | No |

Personal data is data about a person, as GDPR, CCPA, LGPD and DPDP mean it. A store that holds only secrets and business documents is out of a privacy framework's scope, never out of a security one's (see [Data Security Compliance](/docs/data-security/compliance)).

## Built-in data types

A data type that belongs to one country names it, as an ISO 3166-1 code: residency rules and the country-bound frameworks read it (see [Residency](/docs/data-security/flows-access-residency#residency-rules)). The ID is what the API and findings name the type by.

### Contact and identity

| Data type | ID | What it is | Sensitivity | Country |
| --- | --- | --- | --- | --- |
| Email address | `email-address` | A person's email address. | Confidential | — |
| Phone number | `phone-number` | A phone number in international or national format. | Confidential | — |
| Person name | `person-name` | A person's first, last or full name, found from the field's name, or by the scanner's model in free text. | Confidential | — |
| Street address | `postal-address` | A street address: a number, a street name and a street type. | Confidential | — |
| Postal code | `postal-code` | A postal code. On its own it narrows where someone lives. | Internal | — |
| Date of birth | `date-of-birth` | A date next to words that say it is someone's birth date. | Confidential | — |
| IP address | `ip-address` | A public IPv4 or IPv6 address, which GDPR treats as personal data. | Confidential | — |
| MAC address | `mac-address` | A network card's hardware address, which identifies a device. | Confidential | — |
| Advertising ID | `advertising-id` | A mobile advertising ID (IDFA, GAID, AAID) that tracks one device. | Confidential | — |
| Precise location | `geolocation` | A latitude and longitude precise enough to find a building. | Confidential | — |
| Username | `username` | A person's sign-in or account name, found from the field's name. | Confidential | — |
| Gender | `gender` | A person's gender or sex, found from the field's name. | Confidential | — |
| Nationality | `nationality` | A person's nationality or citizenship, found from the field's name. | Confidential | — |
| Vehicle identification number | `vehicle-identification-number` | A 17-character VIN with a valid check digit. | Confidential | — |

### Government ID

| Data type | ID | What it is | Sensitivity | Country |
| --- | --- | --- | --- | --- |
| US Social Security number | `us-ssn` | A US Social Security number. | Restricted | US |
| US taxpayer ID (ITIN) | `us-itin` | A US Individual Taxpayer Identification Number. | Restricted | US |
| US employer ID (EIN) | `us-ein` | A US Employer Identification Number, next to words that say so. | Confidential | US |
| US passport number | `us-passport` | A US passport number, next to words that say so. | Restricted | US |
| US driver's license number | `us-drivers-license` | A US driver's license number, next to words that say so. | Restricted | US |
| UK National Insurance number | `uk-nino` | A UK National Insurance number. | Restricted | GB |
| UK passport number | `uk-passport` | A UK passport number, next to words that say so. | Restricted | GB |
| UK driving licence number | `uk-driving-licence` | A 16-character UK driving licence number. | Restricted | GB |
| Canada Social Insurance number | `ca-sin` | A Canadian Social Insurance Number with a valid check digit. | Restricted | CA |
| Mexico CURP | `mx-curp` | A Mexican Clave Única de Registro de Población. | Restricted | MX |
| Mexico RFC | `mx-rfc` | A Mexican Registro Federal de Contribuyentes tax ID. | Restricted | MX |
| Brazil CPF | `br-cpf` | A Brazilian Cadastro de Pessoas Físicas number. | Restricted | BR |
| Brazil CNPJ | `br-cnpj` | A Brazilian company registration number (CNPJ). | Confidential | BR |
| Argentina CUIT / CUIL | `ar-cuit` | An Argentine tax or labour identification code. | Restricted | AR |
| Chile RUT | `cl-rut` | A Chilean Rol Único Tributario with a valid check digit. | Restricted | CL |
| Spain DNI | `es-dni` | A Spanish national identity document number with its check letter. | Restricted | ES |
| Spain NIE | `es-nie` | A Spanish foreigner identity number with its check letter. | Restricted | ES |
| Portugal NIF | `pt-nif` | A Portuguese tax identification number. | Restricted | PT |
| France social security number (NIR) | `fr-nir` | A French INSEE number with its two-digit key. | Restricted | FR |
| Germany tax ID | `de-tax-id` | A German Steuerliche Identifikationsnummer. | Restricted | DE |
| Italy codice fiscale | `it-codice-fiscale` | An Italian fiscal code with a valid check character. | Restricted | IT |
| Netherlands BSN | `nl-bsn` | A Dutch citizen service number that passes the eleven test. | Restricted | NL |
| Belgium national number | `be-national-number` | A Belgian national register number. | Restricted | BE |
| Poland PESEL | `pl-pesel` | A Polish national identification number. | Restricted | PL |
| Sweden personal identity number | `se-personnummer` | A Swedish personnummer with a valid check digit. | Restricted | SE |
| Norway national identity number | `no-fodselsnummer` | A Norwegian fødselsnummer with both check digits. | Restricted | NO |
| Denmark CPR number | `dk-cpr` | A Danish civil registration number, next to words that say so. | Restricted | DK |
| Finland personal identity code | `fi-hetu` | A Finnish henkilötunnus with its check character. | Restricted | FI |
| Ireland PPS number | `ie-ppsn` | An Irish Personal Public Service Number. | Restricted | IE |
| Switzerland AHV number | `ch-ahv` | A Swiss social security number (AHV / AVS). | Restricted | CH |
| Romania CNP | `ro-cnp` | A Romanian personal numeric code. | Restricted | RO |
| Bulgaria EGN | `bg-egn` | A Bulgarian uniform civil number. | Restricted | BG |
| Croatia OIB | `hr-oib` | A Croatian personal identification number. | Restricted | HR |
| Greece AMKA | `gr-amka` | A Greek social security number. | Restricted | GR |
| Turkey identity number | `tr-tckn` | A Turkish T.C. Kimlik number. | Restricted | TR |
| Israel identity number | `il-teudat-zehut` | An Israeli Teudat Zehut number. | Restricted | IL |
| South Africa ID number | `za-id` | A South African identity number with a valid date and check digit. | Restricted | ZA |
| UAE Emirates ID | `ae-emirates-id` | A United Arab Emirates identity card number. | Restricted | AE |
| Saudi Arabia national ID | `sa-national-id` | A Saudi national ID or iqama number. | Restricted | SA |
| India Aadhaar number | `in-aadhaar` | A 12-digit Aadhaar number that passes the Verhoeff check. | Restricted | IN |
| India PAN | `in-pan` | An Indian Permanent Account Number. | Restricted | IN |
| China resident identity number | `cn-resident-id` | An 18-character Chinese resident identity card number. | Restricted | CN |
| Japan My Number | `jp-my-number` | A Japanese individual number with a valid check digit. | Restricted | JP |
| South Korea resident registration number | `kr-rrn` | A Korean resident registration number. | Restricted | KR |
| Singapore NRIC / FIN | `sg-nric` | A Singapore identity card or foreign identification number. | Restricted | SG |
| Hong Kong identity card number | `hk-hkid` | A Hong Kong identity card number with its check digit. | Restricted | HK |
| Taiwan national ID | `tw-national-id` | A Taiwanese national identification number. | Restricted | TW |
| Thailand national ID | `th-national-id` | A Thai citizen identification number. | Restricted | TH |
| Malaysia MyKad number | `my-mykad` | A Malaysian identity card number. | Restricted | MY |
| Indonesia NIK | `id-nik` | An Indonesian population identity number. | Restricted | ID |
| Australia tax file number | `au-tfn` | An Australian tax file number with a valid check. | Restricted | AU |
| New Zealand IRD number | `nz-ird` | A New Zealand Inland Revenue number with a valid check digit. | Restricted | NZ |
| Russia SNILS | `ru-snils` | A Russian insurance account number with its check number. | Restricted | RU |
| Russia INN | `ru-inn` | A Russian taxpayer identification number. | Restricted | RU |
| Passport number | `passport-number` | A passport number from any country, next to words that say so. | Restricted | — |

### Financial

| Data type | ID | What it is | Sensitivity | Country |
| --- | --- | --- | --- | --- |
| Card number | `credit-card-number` | A payment card number that passes the Luhn check and belongs to a card brand. | Restricted | — |
| Card security code | `card-verification-code` | A CVV or CVC, which PCI DSS forbids keeping after a payment is authorised. | Restricted | — |
| Card expiry date | `card-expiration-date` | A card's expiry date, next to words that say so. | Confidential | — |
| IBAN | `iban` | An international bank account number that passes the mod-97 check. | Restricted | — |
| Bank account number | `bank-account-number` | A bank account number, next to words that say so. | Restricted | — |
| SWIFT / BIC code | `swift-bic` | A bank's SWIFT or BIC code, next to words that say so. | Internal | — |
| US bank routing number | `us-bank-routing-number` | An ABA routing number with a valid checksum, next to words that say so. | Internal | US |
| UK sort code | `uk-sort-code` | A UK bank sort code, next to words that say so. | Internal | GB |
| India IFSC | `in-ifsc` | An Indian Financial System Code that names a bank branch. | Internal | IN |
| Australia BSB | `au-bsb` | An Australian bank-state-branch number, next to words that say so. | Internal | AU |
| Bitcoin address | `bitcoin-address` | A Bitcoin address with a valid checksum. | Confidential | — |
| Ethereum address | `ethereum-address` | An Ethereum address, next to words that say so. | Confidential | — |

### Health

| Data type | ID | What it is | Sensitivity | Country |
| --- | --- | --- | --- | --- |
| UK NHS number | `uk-nhs-number` | A UK National Health Service number with a valid check digit. | Restricted | GB |
| US Medicare beneficiary ID | `us-medicare-mbi` | A US Medicare Beneficiary Identifier. | Restricted | US |
| Australia Medicare number | `au-medicare-number` | An Australian Medicare card number with a valid check digit. | Restricted | AU |
| Germany health insurance number | `de-health-insurance-number` | A German Krankenversichertennummer with a valid check digit. | Restricted | DE |
| Medical record number | `medical-record-number` | A patient's medical record number, next to words that say so. | Restricted | — |
| Health plan member ID | `health-plan-id` | A health insurance member or policy number, next to words that say so. | Restricted | — |
| Diagnosis code (ICD-10) | `diagnosis-code` | An ICD-10 diagnosis code, next to words that say so. | Restricted | — |
| Drug code (NDC) | `drug-code` | A US National Drug Code, next to words that say so. | Confidential | — |
| US DEA number | `us-dea-number` | A prescriber's Drug Enforcement Administration number with a valid check digit. | Confidential | US |
| US provider ID (NPI) | `us-npi` | A National Provider Identifier. It names a care provider, not a patient. | Internal | US |
| Health information | `health-information` | Diagnoses, conditions, medications and other health details, found from the field's name. | Restricted | — |

### Secrets and credentials

| Data type | ID | What it is | Sensitivity | Country |
| --- | --- | --- | --- | --- |
| AWS access key ID | `aws-access-key-id` | The public half of an AWS access key. With its secret it signs AWS requests. | Restricted | — |
| AWS secret access key | `aws-secret-access-key` | The secret half of an AWS access key, next to words that say so. | Restricted | — |
| Google API key | `google-api-key` | A Google Cloud or Maps API key. | Restricted | — |
| Google service account key | `google-service-account-key` | A Google Cloud service account key file with its private key. | Restricted | — |
| Google OAuth client secret | `google-oauth-client-secret` | A Google OAuth client secret. | Restricted | — |
| Azure storage account key | `azure-storage-account-key` | An Azure storage account key or a connection string carrying one. | Restricted | — |
| Azure SAS token | `azure-sas-token` | An Azure shared access signature, which grants access without a sign-in. | Restricted | — |
| Azure client secret | `azure-client-secret` | A Microsoft Entra ID application client secret. | Restricted | — |
| GitHub token | `github-token` | A GitHub personal access, OAuth, app or fine-grained token. | Restricted | — |
| GitLab token | `gitlab-token` | A GitLab personal access token. | Restricted | — |
| Slack token | `slack-token` | A Slack bot, user or app token. | Restricted | — |
| Slack webhook URL | `slack-webhook-url` | A Slack incoming webhook, which lets anyone post to a channel. | Restricted | — |
| Stripe secret key | `stripe-secret-key` | A Stripe live secret or restricted key, which can move money. | Restricted | — |
| Twilio API key | `twilio-api-key` | A Twilio API key SID with secret. | Restricted | — |
| SendGrid API key | `sendgrid-api-key` | A SendGrid API key. | Restricted | — |
| Mailgun API key | `mailgun-api-key` | A Mailgun API key. | Restricted | — |
| Mailchimp API key | `mailchimp-api-key` | A Mailchimp API key. | Restricted | — |
| OpenAI API key | `openai-api-key` | An OpenAI API key, which spends the account's credit. | Restricted | — |
| Anthropic API key | `anthropic-api-key` | An Anthropic API key. | Restricted | — |
| Hugging Face token | `huggingface-token` | A Hugging Face token. | Restricted | — |
| npm token | `npm-token` | An npm access token, which can publish packages. | Restricted | — |
| PyPI token | `pypi-token` | A PyPI upload token. | Restricted | — |
| Docker Hub token | `docker-hub-token` | A Docker Hub personal access token. | Restricted | — |
| Shopify token | `shopify-token` | A Shopify access or app token. | Restricted | — |
| Square token | `square-token` | A Square access token or secret. | Restricted | — |
| Braintree access token | `braintree-access-token` | A Braintree production access token. | Restricted | — |
| DigitalOcean token | `digitalocean-token` | A DigitalOcean personal access token. | Restricted | — |
| New Relic API key | `new-relic-api-key` | A New Relic user API key. | Restricted | — |
| Datadog API key | `datadog-api-key` | A Datadog API or application key, next to words that say so. | Restricted | — |
| HashiCorp Vault token | `vault-token` | A HashiCorp Vault service token. | Restricted | — |
| Terraform Cloud token | `terraform-cloud-token` | A Terraform Cloud or Enterprise API token. | Restricted | — |
| Atlassian API token | `atlassian-api-token` | An Atlassian API token. | Restricted | — |
| Linear API key | `linear-api-key` | A Linear API key. | Restricted | — |
| JSON web token | `json-web-token` | A signed JWT, often a session or access token. | Restricted | — |
| Private key | `private-key` | A PEM, OpenSSH or PGP private key block. | Restricted | — |
| Password in a URL | `password-in-url` | A URL that carries a user name and password, such as a database connection string. | Restricted | — |
| Password in a connection string | `connection-string-password` | A Password= or Pwd= value in a connection string. | Restricted | — |
| Authorization header | `authorization-header` | A Basic or Bearer credential copied from an HTTP Authorization header. | Restricted | — |
| Password or secret | `generic-secret` | A value assigned to a password, secret, API key or token, that looks random enough to be real. | Restricted | — |
| Bitcoin private key | `bitcoin-private-key` | A Bitcoin private key in wallet import format, with a valid checksum. | Restricted | — |

### Special category

| Data type | ID | What it is | Sensitivity | Country |
| --- | --- | --- | --- | --- |
| Racial or ethnic origin | `racial-or-ethnic-origin` | Race or ethnicity, found from the field's name. | Restricted | — |
| Religious belief | `religious-belief` | Religion or belief, found from the field's name. | Restricted | — |
| Sexual orientation | `sexual-orientation` | Sexual orientation, found from the field's name. | Restricted | — |
| Political opinion | `political-opinion` | Political opinions or party membership, found from the field's name. | Restricted | — |
| Trade union membership | `trade-union-membership` | Trade union membership, found from the field's name. | Restricted | — |
| Biometric data | `biometric-data` | Fingerprints, face templates, voice prints and other biometrics, found from the field's name. | Restricted | — |
| Genetic data | `genetic-data` | DNA and genome data, found from the field's name. | Restricted | — |
| Criminal record | `criminal-record` | Criminal convictions and offences (GDPR Article 10), found from the field's name. | Restricted | — |

### Business confidential

| Data type | ID | What it is | Sensitivity | Country |
| --- | --- | --- | --- | --- |
| Legally privileged document | `privileged-document` | A document marked attorney-client privileged or legally privileged. | Restricted | — |
| Document marked confidential | `confidential-document` | A document marked confidential, strictly confidential or a trade secret. | Confidential | — |
| Document marked internal | `internal-document` | A document marked internal use only or not for distribution. | Internal | — |

## Your own data types

Add a data type for what only your company has: an employee ID, a policy number, a project code. Go to **Data Security → Settings → Data Types** and add it under **Your Data Types**. It is scanned exactly like the built-in ones, in buckets, databases and telemetry, from the next scan on.

:::steps
### Say what it is

Give it a **Name**, such as Employee ID, a **Category** and a **Sensitivity**: how sensitive a store that holds it is. A **Description** says what it is, for whoever reads a finding of it.

### Say how it is found

Enter a **Pattern**: a JavaScript regular expression for one value, such as `EMP-\d{6}`. Add the **Field Names** that hold it, such as `employee id`, and the **Keywords** that, near a value, confirm it is this type. Leave the pattern empty to find the type from field names alone.

### Test it

Paste sample text into **Test It** to see what your data type finds in it. It runs the scanner's own code on the text, in your browser: the text is never sent to OneUptime, and only its first 64 KB is tested.
:::

Under **More fields**, **Ignore Case** matches the pattern whatever the case of its letters, **Requires A Keyword** counts a value only when a keyword is near it or the field's name says it is this type, and **Checksum** asks a value to pass a check: **None**, **Luhn** (the check digit card numbers carry), **Mod97** (the check digits of an IBAN) or **Verhoeff** (the check digit of an Aadhaar number).

A pattern is checked when you save it: it must compile, match no empty text and run in time in line with the text. It is run by a matcher that never backtracks, so no pattern can hold a scan, however it is written. A type takes at most 50 keywords and 50 field names.

A value of your type is Medium on its own and High with a keyword near it when it passes a checksum, and Low on its own and Medium with a keyword when it has none. In a column, the share of values that match decides, as for every type.

### Describe it

At the top of a new data type's form, **Describe It** fills the form in for you. Write what the data looks like, such as "our employee IDs look like EMP-123456, sometimes without the dash", add a few examples if you like, one per line, and choose **Fill In the Form**. OneUptime AI is sent your sentence and the shapes of your examples, never the examples: they stay in your browser, where **Test It** shows how many of them its pattern finds. Read what it filled in, change what you like, and save: nothing is saved until you do, and the pattern is checked as one you wrote yourself. Describe It needs the project's **Enable AI** on.

## Data types OneUptime AI finds

The fields no detector could place often hold a data type of your company's own, kept in many places under names that say the same thing: an insurer's policy numbers in columns named `policy_no`, `policyNumber` and `police_nr`, across all its databases. With the project's **Enable AI** on, OneUptime AI finds such a data type in the fields your scans kept, and asks you about it only once your own scans have proven it.

:::steps
### It finds a group of fields

Three or more fields in two or more stores make a group when most of their values have one shape, with or without the separators between its parts, and their names share a word that says what they hold. A shape with no digit, a date, a time or a decimal number never makes a group, and a word such as `id`, `no` or `number` says nothing by itself.

### It drafts a data type

OneUptime AI drafts a data type for each new group, at most 3 at a time, from the fields' names and the shapes of their values, never a value. The draft is held to what a saved type is held to, and must find the shapes it was drafted from. A draft that does not is asked for once more, with the reason.

### Your next scans prove it

The draft runs in the next scan of each store of its group, for up to 48 hours or one scan interval, whichever is longer. It makes no finding: each scan counts how many values it would find, in the group's fields and in every other field of the same stores. It is offered when it finds at least 80% of its fields' values and at most 1% of the other values. A field elsewhere where it finds nearly every value holds the same data under another name: it is named, not counted against it.
:::

Each draft is also counted narrowed, at the same time: outside its group's fields, a narrowed draft finds a value only beside one of its keywords or under a field name that names it. A draft that finds too much elsewhere is offered narrowed when that is enough. A draft that is not enough either way is dropped, and its group is not drafted again for 30 days.

Each data type it offers waits under **Data Types to Review**, at the top of **Data Security → Settings → Data Types** and on **Data Security → AI**, with what your scans counted, such as "Matches 98% of the values in these 11 fields, and 0.1% of values elsewhere in the same stores." **Add Data Type** opens the data type form filled in with it, to change and test; saving it adds the type, which scans find from their next run on. **Not a Data Type** turns it down: it is never offered again for those fields. Adding one takes a role that can create data types.

## Not sensitive, and never sensitive

A scan can find something that is not what it looks like: a column of order numbers that pass the Luhn check, your own support address in every log line. Tell OneUptime so, and it stops counting:

- **Mark the finding as not sensitive.** On the store's **What's Inside** page, choose **Mark as Not Sensitive** on the finding and say why. It no longer counts toward the store's sensitivity or its checks, and the store is checked again at once. The finding stays on the store, marked, with your reason, so the next person sees what was decided.
- **Add the value to Never Sensitive**, in Data Security's settings, for a value that is never a finding anywhere, such as `support@yourcompany.com`. Values are compared after the scanner has normalized them, ignoring case.
- **Turn a built-in data type off.** Under **Built-in Data Types**, on **Data Security → Settings → Data Types**, every data type has a switch, which saves the moment it is flipped. No scan of the project looks for a type that is off.

## OneUptime AI's verdicts

With the project's **Enable AI** on and **Work on new issues** on under **Data Security → AI**, OneUptime AI gives its verdict on every finding that waits for a person, after each scan of its store. A finding waits when the scan was not sure of it - a Low finding, or one of OneUptime AI's suggestions - or when a Medium or High finding shows a sign of a wrong match:

- most of what matched were known test values;
- the field's name points at another data type, and not at this one;
- an id field, such as `order_number`, `invoice_no` or `ref_id`, holds a type checked by the Luhn algorithm, which one in ten of any digits passes, and its name does not point at that type.

The verdict is **Confirm it**, **Not sensitive** or **Cannot tell**, with a reason in your project's language. It is shown across the finding's row on the store's **What's Inside** page and on **In Your Telemetry**, with the decisions of your team it rests on, such as "Your team marked `order_number` not sensitive on 4 stores". **Show the decisions** lists each one: its store, its field and the reason your team gave.

### Your team's decisions as precedent

OneUptime AI is told your team's earlier decisions on findings of the same data type, at most ten. First come those in a field of the same name, on any store: `order_number`, `orderNumber` and `public.orders.order_number` are all "order number". The same place comes first, then the newest decision. Then come fields whose names, or the reasons given for them, say the same thing, such as `order_ref` with the reason "Shopify order numbers". It is told where each finding was, what was decided and the reason given, with any value in a reason left out. It is never told a value, a masked sample or a record.

A finding in free text, such as a log body or a message, has no field name to match by. Its precedent is the same place on another store, such as another service's log body.

### What OneUptime AI decides on its own

- **It never marks a finding as not sensitive**, under any rule. A person does, with their own reason. Where the verdict is **Not sensitive**, **Mark as Not Sensitive** starts from the reason OneUptime AI drafted, which you can change.
- **It confirms a finding on its own only where an AI rule says so**: a Data Security AI rule whose **Judge** is **Automatically**, for the store and the data type. It also needs your team's own confirmation of a finding like it, or a field named for the type. The confirmation is on the store's **Timeline** and in **Done by AI** on **Data Security → AI**, and **Undo** takes it back.

Otherwise the verdict waits on the finding's row. Where the project has AI rules, a finding gets a verdict only when a rule for its store and data type has **Judge** on; a rule limited to some checks or severities is about issues, and judges no finding. OneUptime AI judges at most 40 of a store's findings after a scan, those it never judged first, and the rest after the next scan. After a later scan, a finding is asked about again only when what its verdict rests on changed, such as a new decision on a finding like it.

## Similar findings

After you confirm a finding or mark it as not sensitive, **Apply to Similar Findings** lists the findings like it that nobody decided yet: the same data type, in a field of the same name, on this store and on every other store you may read. Each one is ticked. Untick any you want to judge on its own, and the rest get the same decision, with your reason, as your own change; a finding you may not change is left as it was. **Not Now** leaves them all as they are. A finding in free text never has similar findings: what one text holds says nothing about another.

## What your decisions say of the scans

When your team marks findings as not sensitive, OneUptime AI proposes changes to the scans under **Waiting for you** on **Data Security → AI**:

- **Turn off a built-in data type** when every one of its findings was marked not sensitive: at least 3 findings, on at least 2 stores. A finding OneUptime AI only suggested does not count.
- **Leave a location out of a store's scans** when every finding there was marked not sensitive, at least 2 of them. It is proposed for a database column or a telemetry attribute, which a scan can leave out on its own.

Each always waits for a person to approve it: a scan that stops looking misses the real data that comes later. **Never Sensitive** is never proposed, because it holds values, and OneUptime AI never sees one.

## Next steps

:::cards
- [Data Security Checks and Issues](/docs/data-security/checks-and-issues): What a store's sensitivity changes about its issues.
- [Sensitive Data in Telemetry](/docs/data-security/telemetry): The data types found in your logs, traces and prompts.
- [Data Security Compliance](/docs/data-security/compliance): The frameworks each data type brings into scope.
:::
