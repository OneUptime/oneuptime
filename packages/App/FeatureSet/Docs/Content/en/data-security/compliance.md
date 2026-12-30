# Data Security Compliance

Data Security scores nine frameworks from what its scans found. Each framework covers the stores its rules are about - GDPR the stores holding personal data, PCI DSS the stores where card data was found, SOC 2 every store - and each of its requirements is met or failed by the checks that are evidence for it. **Data Security → Compliance** shows each framework's score, how many stores it covers, and every requirement with how many open issues fail it. Each resource that holds data stores - a Kubernetes cluster, a Docker or Podman host, a database, a service or a cloud resource - has the same page of its own, where what does not apply to it can be turned off. A score is evidence for an audit, not a certificate: it says what OneUptime can see of the stores it reads.

:::cards
- [The frameworks](#the-frameworks): The nine, and which stores each one covers.
- [How a framework is scored](#how-a-framework-is-scored): Passing, failing and not evaluated requirements.
- [On a resource's page](#on-a-resources-page): One cluster's, host's, database's, service's or cloud resource's compliance, and what is turned off for it.
- [Requirements and their checks](#requirements-and-their-checks): Every requirement, and the checks that are evidence for it.
- [Record of processing](#record-of-processing): GDPR Article 30, written from your stores, with OneUptime AI's drafts for you to confirm.
- [Impact assessments](#impact-assessments): A data protection impact assessment for each store that needs one.
- [Audit evidence](#audit-evidence): What an auditor reads under each requirement, exported with your record and issue history.
:::

## The frameworks

| Framework | Full name | Stores in scope |
| --- | --- | --- |
| GDPR | EU General Data Protection Regulation | Stores that hold personal data. |
| CCPA | California Consumer Privacy Act, as amended by the CPRA | Stores that hold personal information. |
| HIPAA | HIPAA Security Rule | Stores that hold health data. |
| PCI DSS | PCI DSS v4.0 | Stores where card numbers were found. |
| SOC 2 | SOC 2 Trust Services Criteria | Every data store. |
| ISO 27001 | ISO/IEC 27001:2022 | Every data store. |
| NIST CSF | NIST Cybersecurity Framework 2.0 | Every data store. |
| LGPD | Brazil's General Data Protection Law | Stores that hold personal data of people in Brazil. |
| DPDP | India's Digital Personal Data Protection Act, 2023 | Stores that hold personal data of people in India. |

## Which stores a framework covers

A store's scope comes from the data found in it, so it changes as the scans find more:

- **SOC 2, ISO 27001 and NIST CSF** are security frameworks: they cover every store, whatever it holds.
- **GDPR, CCPA, HIPAA and PCI DSS** cover the stores that hold a data type they protect. Personal data brings in GDPR and CCPA, health data HIPAA too, and card numbers, card security codes and card expiry dates PCI DSS. A store holding only secrets or business documents is in none of them.
- **LGPD and DPDP** are countries' own laws: they cover the stores holding personal data of people in Brazil or in India, read from data types that belong to that country, such as a Brazilian CPF or an Indian Aadhaar number.

[Sensitive Data Types](/docs/data-security/data-types#built-in-data-types) lists every data type, with its country.

## How a framework is scored

```mermaid title="How one requirement is decided"
flowchart TB
    start["A requirement of<br/>the framework"] --> evaluated{"Can its checks judge<br/>any store in scope?"}
    evaluated -->|"No"| none["Not evaluated"]
    evaluated -->|"Yes"| open{"Does an open issue of<br/>its checks sit on a<br/>store in scope?"}
    open -->|"Yes"| failing["Failing"]
    open -->|"No"| passing["Passing"]
```

- **A requirement passes** when no open issue of the checks mapped to it sits on a store in the framework's scope, and **fails** when one does.
- **It is not evaluated** while no store in scope has had its configuration read or its content scanned, or while none of its checks can tell for the stores that have. GDPR Article 5(1)(e), storage limitation, is not evaluated until one of your services has been seen using a store in scope.
- **Two requirements are met by Data Security itself**: GDPR Article 30, records of processing activities, and ISO 27001 A.5.12, classification of information. They pass once every store in scope has been read or scanned, and fail while one has not.
- **It is turned off** when every store in scope belongs to a resource that turned the requirement off (see [On a resource's page](#on-a-resources-page)).
- **The score** is the share of a framework's evaluated requirements that pass, as a whole percentage: one turned off counts neither way. A framework with nothing evaluated has no score.

Only open issues count. An issue whose risk is accepted, or that is not an issue, does not fail its requirements, so an accepted risk is a decision your audit can see on the issue: who accepted it, why, and until when.

## On a resource's page

A resource's menu has a **Security** section, folded until you open it, once it holds a data store Data Security knows, in a project that uses Data Security and for someone who may read data stores:

| Resource | Its data stores |
| --- | --- |
| Kubernetes cluster | The databases running on it |
| Docker or Podman host | The databases running on it |
| Database | The database itself |
| Service | Its telemetry: the logs, traces and exceptions it sends |
| Cloud resource | The bucket, database or warehouse it is |

- **Data Security** lists those stores, the riskiest first, and the open issues on them. Each opens in Data Security, where it is worked.
- **Compliance** scores the frameworks for those stores alone. The frameworks their data brings into scope come first; the ones turned off, and the ones none of the stores holds data for, are folded below.

Each framework has a switch, **Applies Here**, and so does each of its requirements. Turning one off leaves the resource's stores out of that framework, or out of that requirement, on the resource's page and on **Data Security → Compliance**, which says how many stores were turned off on their resources. Turning it on again puts them back. Every switch is saved at once, and each change is kept in the project's [Audit Logs](/docs/configuration/audit-logs).

Turning one off then asks, under it, **Why does this not apply here?** A reason is optional: write a short one and choose **Save Reason**, or **Not Now** to leave it. From then on it says who turned it off and when, and the reason, with **Add Reason** or **Edit Reason** to write or change it later. Like the switch, the reason is kept in the audit log.

**Data Security → Compliance** says the same for every resource. A framework picked lists, under **Turned Off for the Whole Framework**, the resources that turned all of it off, and each requirement names, under its status, the resources that turned that requirement off: each linked to its own Compliance page, with who turned it off, when and why. Its **Export CSV** has them in a `Turned Off On` column, and **Export JSON** in a `turnedOff` list.

A store follows one resource's switches. A database running on a Kubernetes cluster, or on a Docker or Podman host, follows that cluster's or host's: turn a framework off for the cluster, and it is off for every database on it. The database's own Compliance page says so and links there, its switches locked.

Security Members, Security Admins, Project Admins and Project Owners can turn frameworks and requirements on and off, as they can tune a check. Security Viewers see what is turned off, and why.

## Requirements and their checks

### GDPR

| Requirement | What it asks | Checks |
| --- | --- | --- |
| Art. 5(1)(c) | Data minimisation | `production-data-in-non-production`, `stale-sensitive-data`, `new-personal-data-column`, `sensitive-data-in-telemetry`, `sensitive-data-to-ai`, `sensitive-data-in-ai-store` |
| Art. 5(1)(e) | Storage limitation | `stale-sensitive-data` |
| Art. 25 | Data protection by design and by default | `production-data-in-non-production`, `stale-sensitive-data`, `new-personal-data-column`, `sensitive-data-in-telemetry`, `sensitive-data-to-ai`, `sensitive-data-in-ai-store` |
| Art. 28 | Processors | `sensitive-data-to-ai` |
| Art. 30 | Records of processing activities | Met by Data Security itself |
| Art. 32 | Security of processing | `public-read`, `public-write`, `public-access-not-blocked`, `internet-reachable`, `open-to-all-addresses`, `snapshot-public`, `snapshot-shared-externally`, `shared-with-external-accounts`, `readable-without-credentials`, `not-encrypted-at-rest`, `no-customer-managed-key`, `encryption-in-transit-not-enforced`, `weak-tls`, `no-backups`, `no-point-in-time-recovery`, `deletion-protection-off`, `deleted-data-not-recoverable`, `access-not-logged`, `shared-key-access`, `object-acls-enabled`, `many-readers`, `unused-access`, `secrets-stored`, `plaintext-passwords`, `secrets-in-telemetry` |
| Arts. 44-49 | Transfers to third countries | `residency-violation` |

### CCPA

| Requirement | What it asks | Checks |
| --- | --- | --- |
| 1798.100(c) | Collection limited to what is necessary | `production-data-in-non-production`, `stale-sensitive-data`, `new-personal-data-column`, `sensitive-data-in-telemetry`, `sensitive-data-to-ai`, `sensitive-data-in-ai-store` |
| 1798.150 | Reasonable security procedures | `public-read`, `public-write`, `public-access-not-blocked`, `internet-reachable`, `open-to-all-addresses`, `snapshot-public`, `snapshot-shared-externally`, `shared-with-external-accounts`, `readable-without-credentials`, `shared-key-access`, `object-acls-enabled`, `many-readers` |

### HIPAA

| Requirement | What it asks | Checks |
| --- | --- | --- |
| 164.308(a)(4) | Information access management | `unused-access` |
| 164.308(a)(7) | Contingency plan | `no-backups`, `no-point-in-time-recovery`, `deletion-protection-off`, `deleted-data-not-recoverable` |
| 164.312(a)(1) | Access control | `public-read`, `public-write`, `public-access-not-blocked`, `internet-reachable`, `open-to-all-addresses`, `snapshot-public`, `snapshot-shared-externally`, `shared-with-external-accounts`, `readable-without-credentials`, `shared-key-access`, `object-acls-enabled`, `many-readers` |
| 164.312(a)(2)(iv) | Encryption and decryption | `not-encrypted-at-rest`, `no-customer-managed-key` |
| 164.312(b) | Audit controls | `access-not-logged` |
| 164.312(e)(1) | Transmission security | `encryption-in-transit-not-enforced`, `weak-tls` |

### PCI DSS

| Requirement | What it asks | Checks |
| --- | --- | --- |
| 3.3.1 | Sensitive authentication data is not kept after authorisation | `card-security-codes-stored` |
| 3.4.1 | Card numbers are masked when displayed | `card-numbers-readable`, `sensitive-data-in-telemetry` |
| 3.5.1 | Card numbers are unreadable wherever they are stored | `not-encrypted-at-rest`, `no-customer-managed-key`, `card-numbers-readable` |
| 4.2.1 | Strong cryptography protects card data in transit | `encryption-in-transit-not-enforced`, `weak-tls` |
| 7.2 | Access is defined and assigned by need | `public-read`, `public-write`, `public-access-not-blocked`, `internet-reachable`, `open-to-all-addresses`, `snapshot-public`, `snapshot-shared-externally`, `shared-with-external-accounts`, `readable-without-credentials`, `shared-key-access`, `object-acls-enabled`, `many-readers` |
| 7.2.4 | Accounts and their access are reviewed | `unused-access` |
| 8.3.2 | Authentication factors are unreadable when stored | `plaintext-passwords` |
| 10.2 | Audit logs record access to card data | `access-not-logged` |

### SOC 2

| Requirement | What it asks | Checks |
| --- | --- | --- |
| A1.2 | Backup and recovery | `no-backups`, `no-point-in-time-recovery`, `deletion-protection-off`, `deleted-data-not-recoverable` |
| CC6.1 | Logical access security | `public-read`, `public-write`, `public-access-not-blocked`, `internet-reachable`, `open-to-all-addresses`, `snapshot-public`, `snapshot-shared-externally`, `shared-with-external-accounts`, `readable-without-credentials`, `not-encrypted-at-rest`, `no-customer-managed-key`, `shared-key-access`, `object-acls-enabled`, `many-readers`, `secrets-stored`, `plaintext-passwords`, `secrets-in-telemetry` |
| CC6.2 | Access is removed when no longer needed | `unused-access` |
| CC6.7 | Transmission of information | `encryption-in-transit-not-enforced`, `weak-tls` |
| CC7.2 | Monitoring of system components | `access-not-logged` |

### ISO 27001

| Requirement | What it asks | Checks |
| --- | --- | --- |
| A.5.9 | Inventory of information and other associated assets | `no-owner` |
| A.5.12 | Classification of information | Met by Data Security itself |
| A.5.15 | Access control | `public-read`, `public-write`, `public-access-not-blocked`, `internet-reachable`, `open-to-all-addresses`, `snapshot-public`, `snapshot-shared-externally`, `shared-with-external-accounts`, `readable-without-credentials`, `shared-key-access`, `object-acls-enabled`, `many-readers` |
| A.5.18 | Access rights | `unused-access` |
| A.5.34 | Privacy and protection of PII | `production-data-in-non-production`, `stale-sensitive-data`, `new-personal-data-column`, `sensitive-data-in-telemetry`, `sensitive-data-to-ai`, `sensitive-data-in-ai-store` |
| A.8.11 | Data masking | `production-data-in-non-production`, `stale-sensitive-data`, `new-personal-data-column`, `sensitive-data-in-telemetry`, `sensitive-data-to-ai`, `sensitive-data-in-ai-store` |
| A.8.12 | Data leakage prevention | `secrets-stored`, `secrets-in-telemetry` |
| A.8.13 | Information backup | `no-backups`, `no-point-in-time-recovery`, `deletion-protection-off`, `deleted-data-not-recoverable` |
| A.8.15 | Logging | `access-not-logged` |
| A.8.24 | Use of cryptography | `not-encrypted-at-rest`, `no-customer-managed-key`, `encryption-in-transit-not-enforced`, `weak-tls`, `plaintext-passwords` |

### NIST CSF

| Requirement | What it asks | Checks |
| --- | --- | --- |
| ID.AM-07 | Inventories of data and metadata are maintained | `no-owner` |
| PR.AA-05 | Access permissions are managed | `public-read`, `public-write`, `public-access-not-blocked`, `internet-reachable`, `open-to-all-addresses`, `snapshot-public`, `snapshot-shared-externally`, `shared-with-external-accounts`, `readable-without-credentials`, `shared-key-access`, `object-acls-enabled`, `many-readers`, `unused-access` |
| PR.DS-01 | Data at rest is protected | `not-encrypted-at-rest`, `no-customer-managed-key`, `secrets-stored`, `secrets-in-telemetry` |
| PR.DS-02 | Data in transit is protected | `encryption-in-transit-not-enforced`, `weak-tls` |
| PR.DS-11 | Backups of data are kept and tested | `no-backups`, `no-point-in-time-recovery`, `deletion-protection-off`, `deleted-data-not-recoverable` |
| DE.CM-09 | Data and its use are monitored | `access-not-logged` |

### LGPD

| Requirement | What it asks | Checks |
| --- | --- | --- |
| Art. 6 | Necessity and purpose limitation | `production-data-in-non-production`, `stale-sensitive-data`, `new-personal-data-column`, `sensitive-data-in-telemetry`, `sensitive-data-to-ai`, `sensitive-data-in-ai-store` |
| Art. 33 | International transfer of data | `residency-violation` |
| Art. 46 | Security measures | `public-read`, `public-write`, `public-access-not-blocked`, `internet-reachable`, `open-to-all-addresses`, `snapshot-public`, `snapshot-shared-externally`, `shared-with-external-accounts`, `readable-without-credentials`, `not-encrypted-at-rest`, `no-customer-managed-key`, `shared-key-access`, `object-acls-enabled`, `many-readers` |

### DPDP

| Requirement | What it asks | Checks |
| --- | --- | --- |
| Sec. 8(5) | Reasonable security safeguards | `public-read`, `public-write`, `public-access-not-blocked`, `internet-reachable`, `open-to-all-addresses`, `snapshot-public`, `snapshot-shared-externally`, `shared-with-external-accounts`, `readable-without-credentials`, `not-encrypted-at-rest`, `no-customer-managed-key`, `shared-key-access`, `object-acls-enabled`, `many-readers` |
| Sec. 8(7) | Erasure when the purpose is served | `production-data-in-non-production`, `stale-sensitive-data`, `new-personal-data-column`, `sensitive-data-in-telemetry`, `sensitive-data-to-ai`, `sensitive-data-in-ai-store` |
| Sec. 16 | Transfer outside India | `residency-violation` |

## Record of processing

GDPR Article 30 asks you to keep a record of your processing activities. Data Security writes the part of it that is about where personal data is kept: one row for each store that holds personal data. It is the **Record of Processing** card at the end of **Data Security → Compliance**, with **Export CSV** and **Export JSON**.

| Column | Where it comes from |
| --- | --- |
| Store, kind, provider and region | Discovery |
| Environment | The store's tags or name, or what you set |
| Sensitivity, categories and data types | What the scans found, or the sensitivity you set |
| Owners | The store's owners, people and the members of its teams |
| Purpose | What you write or confirm in the store's **Purpose**: why it holds personal data. OneUptime fills it in for the stores it keeps for your security |
| Retention | What you write or confirm in the store's **Retention**: how long data is kept in it. OneUptime fills it in for the stores it keeps for your security, and for a service's telemetry from your project's telemetry retention |
| Who can read | Who can read a store OneUptime keeps for your security |
| Frameworks | The frameworks its data types bring into scope |
| Declared by | OneUptime, for the stores it keeps for your security |
| Legal basis | What you write or confirm: the store's lawful basis under GDPR Article 6, one of consent, contract, legal obligation, vital interests, public task and legitimate interests. Legitimate interests for the stores OneUptime keeps for your security |
| People it is about | What you write or confirm: who the store's data is about, such as customers, users, employees or patients |
| Recipients | Worked out from the store's data flows: the external hosts and AI providers its data is sent to, and the stores holding a copy of it |
| Transfers | Worked out from the store's region, the regions its cloud copies it to and its copies' regions, against the countries its people are in: each transfer out of those countries, or why it is not known |
| Impact assessment | Whether the store needs a data protection impact assessment, and where it stands: not needed, needed, drafted or edited |
| Waiting for review | The fields whose draft waits for a person. A draft is never in the record, nor in its exports, until someone confirms it |

For a store Data Security found, no scan can know why it holds personal data, for how long, on what basis or about whom: write them in its **Settings**, or confirm OneUptime AI's drafts. The record and the scores are also answered by Data Security's API, at `/data-security/record-of-processing`, `/data-security/compliance` and, for one resource, `/data-security/resource-compliance`, for anyone who may read data stores (see [Data Security Integrations](/docs/data-security/integrations#api-terraform-and-mcp)).

### OneUptime AI's drafts

OneUptime AI drafts a store's **Purpose**, **Retention**, **Legal Basis** and **People It Is About** from what Data Security knows of it: the data types found, its name, tags and description, the services that use it and what their teams wrote they are for, where its data goes and where it is kept. It never sees a value of your data (see [OneUptime AI in Data Security](/docs/data-security/ai)).

- **A draft is marked Draft** and says why, with the facts it rests on a click away. It is not in the record until you press **Confirm**, or **Edit** it into your own words.
- **Your words are never drafted over.** A field you wrote is never drafted again. A draft you confirmed is drafted again only when a fact it rests on changes, and then it is proposed, not applied: marked **Change proposed**, with what changed, **Use New Draft** and **Keep Current**.
- **Review Drafts**, on the **Record of Processing** card, walks through the stores whose drafts wait for you, one at a time. A store's **Settings** has the same fields, with **Draft with OneUptime AI** for its empty ones.
- **On its own**, OneUptime AI drafts the empty fields of the riskiest stores once a day, while **Work on new issues** is on under **Data Security → AI**, as your AI rules allow.

The retention of a service's telemetry, the recipients and the transfers are worked out by plain code, never drafted. The drafts are a starting point, not legal advice: have them checked by whoever answers for your compliance.

### Stores OneUptime keeps for your security

Four stores hold IP addresses and user names on purpose, to protect your network: **Security Events**, **Network Flows**, **Security Address Vault** and **Security User Vault**. The record lists each one your project has. OneUptime declares them rather than finding them: what they hold is known by design, so no scan reads them, no check applies to them, and holding these addresses and names never raises an issue, since it is what they are for. On **Data Stores** they are marked **Declared by OneUptime**, and the **Overview** and the framework scores leave them out.

| Store | What it holds | Retention | Who can read it |
| --- | --- | --- | --- |
| Security Events | The IP addresses, user names and email addresses of who acted and what it touched | Your project's [telemetry retention](/docs/telemetry/data-retention), read whenever the record is, so a change shows at once | Project Owners, Project Admins, Security Admins, Security Members, Security Viewers and anyone with Read Security Event |
| Network Flows | The IP addresses of who talked to whom | 30 days after a flow arrives | Whoever may read network devices |
| Security Address Vault | The IP address behind each token an IP Address rule that hashes left in the logs and traces [Security Events](/docs/telemetry/security-events) reads | 30 days after an address was last seen | Only Security Events' scans, inside OneUptime: no person, page, export, API or AI tool |
| Security User Vault | The user behind each token a rule that hashes left where [Security Events](/docs/telemetry/security-events) reads a user in your logs and traces | 30 days after a user was last seen | Only Security Events' scans, inside OneUptime: no person, page, export, API or AI tool |

Each one's purpose is "Network and information security (GDPR Recital 49)". To write your own purpose or retention, use **Edit Record** in the store's **Settings**: a field left empty keeps OneUptime's.

A store is listed while your project keeps its data: the address vault while an enabled IP Address rule hashes logs or traces Security Events reads, the user vault while an enabled rule of any other pattern does, each for 31 days after (see [Scrub sensitive data](/docs/telemetry/drop-filters-and-scrub-rules#scrub-sensitive-data)). Once its data is gone the store is archived, and it comes back with your purpose and retention if the data does.

To erase one person from the Security User Vault, and from the events and cases that name them through it, file an erasure request: see [Erase a person](/docs/telemetry/security-events#erase-a-person).

## Impact assessments

GDPR Article 35 asks for a data protection impact assessment before processing that is likely to be high risk. Data Security says which stores need one: a store that holds special category data, such as health data, data about many people (about 100,000 records or more), or data that leaves its people's countries.

A store's **Impact Assessment**, in its menu under **Settings**, says why the store needs one, or that it does not. **Draft the Assessment** asks OneUptime AI for the four parts Article 35(7) asks for, from the store's record, its open issues and the ones fixed lately, how exposed it is, how many can reach it and its encryption:

| Part | Article |
| --- | --- |
| The processing and its purposes | Art. 35(7)(a) |
| Necessity and proportionality | Art. 35(7)(b) |
| Risks to the people it is about | Art. 35(7)(c) |
| Measures that address the risks | Art. 35(7)(d) |

Each part says who wrote it and when, with the facts a drafted part rests on. **Edit** makes a part yours, and it is never drafted again; **Draft Again** drafts only the parts nobody edited. A part written over facts that changed since says so. **Export PDF** and **Export Markdown** download the assessment.

## Audit evidence

**Audit Evidence**, on the framework you pick on **Data Security → Compliance**, is what an auditor reads under each of its requirements, over the last 30, 90, 180 or 365 days:

- the stores in its scope, and how its checks stand;
- the issues of its checks opened and fixed in the period, and how fast they were fixed;
- the risks accepted under it, with their reasons and expiry;
- the resources that turned it off, and why.

**Draft the Evidence** asks OneUptime AI for a paragraph under each requirement, held to those facts; **Edit** makes a paragraph yours, and it is never drafted again. A requirement with no paragraph shows its evidence as it is. **Export PDF** and **Export Markdown** download the evidence with two appendices: the record of processing of the stores in scope, and the issue history it cites.

## Next steps

:::cards
- [Data Security Checks and Issues](/docs/data-security/checks-and-issues): The checks behind every requirement, and how to fix them.
- [Data Flows, Access and Residency](/docs/data-security/flows-access-residency): Residency rules, for GDPR, LGPD and DPDP transfers.
- [Sensitive Data Types](/docs/data-security/data-types): The data types that bring a store into a framework's scope.
:::
