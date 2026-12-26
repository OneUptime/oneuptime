# Data Security Checks and Issues

Data Security runs 35 checks on every store, in nine groups. A check reads what is known about one store - how it is configured, what was found in it, who can reach it, where it lives - and passes, fails or cannot tell. A failing check opens one issue on that store, and the issue closes by itself once the check passes. This page lists every check, how an issue's severity and risk score are worked out, and what happens to an issue over its life. Security Events, Network Flows and Security Address Vault are OneUptime's own, kept for your security: declared, never scanned or checked (see [Stores OneUptime keeps for your security](/docs/data-security/compliance#stores-oneuptime-keeps-for-your-security)).

:::cards
- [How a check decides](#how-a-check-decides): Pass, fail or cannot tell, and how bad a failure is.
- [Every check](#every-check): All 35, with what each one checks and how to fix it.
- [Risk score](#risk-score): How issues are ordered inside a severity.
- [What happens to an issue](#what-happens-to-an-issue): Open, resolved, accepted, not an issue, how each was resolved, and fixes followed to production.
- [OneUptime AI's analysis](#oneuptime-ais-analysis): Whether an issue is real, what it puts at risk, what the fix would break and the shortest path to fixed.
- [Fix it from here](#fix-it-from-here): Close an exposure, or turn on a missing protection, in one click.
- [Issues with one cause](#issues-with-one-cause): The issues one mistake made, grouped, and their cause fixed once.
:::

## How a check decides

Each check reads facts about a store and answers one of four ways:

| Answer | What it means | What happens to the issue |
| --- | --- | --- |
| Pass | The check finds nothing wrong. | An open or accepted issue is resolved. |
| Fail | The check finds the problem, and says what it saw in one sentence: the issue's evidence. | An issue opens, or the open one is brought up to date. |
| Cannot tell | A fact could not be read: a permission the role does not have, a call that failed. | Nothing changes: an open issue stays open, because nobody may conclude a problem is fixed when OneUptime could not look. |
| Does not apply | The store's kind has no such setting. | An open issue is resolved. |

A fact that cannot be known from where it was read is not guessed either: whether the internet reaches a store asked from inside your network, or whether a cluster's anonymous user may write, which only a write would tell. Its check cannot tell, and that line of the store's **Configuration** says **Can't be checked**.

### Severity follows the data

The same problem matters more on more sensitive data. Every check gives a severity for each level of sensitivity, and an issue takes the one for its store: a public bucket of card numbers is Critical, a public bucket of website images only Low. A dash means no issue at all. A store's sensitivity comes from its findings (see [Sensitive Data Types](/docs/data-security/data-types#sensitivity)), so content samples make severities right.

A few checks set the severity from what they saw instead. **Secrets are stored in it** is High on any store, and Critical on a store that is public or shared with other accounts.

## Every check

Severity is given for Restricted, Confidential, Internal and Public data, in that order. Each issue's page shows the full fix for its own store - the console steps, the CLI command and, where one fits, the Terraform - with the store's name and region filled in.

### Exposure

| Check | Runs on | What it checks | Severity | How to fix |
| --- | --- | --- | --- | --- |
| Anyone on the internet can read it (`public-read`) | Object storage, Warehouse, Search | The store's policy, ACL or IAM bindings let anyone read its data without signing in. | Critical / Critical / High / Low | Remove every grant to anonymous or all-authenticated principals. Files that must be public belong in a store marked **Public By Design** that holds nothing else. |
| Anyone on the internet can change it (`public-write`) | Object storage, Warehouse, Search | The store's policy, ACL or IAM bindings let anyone write or delete its data. | Critical / Critical / Critical / High | Remove every write or delete grant to anonymous or all-authenticated principals. |
| Public access is not blocked (`public-access-not-blocked`) | AWS S3 Bucket | S3 Block Public Access is not fully on for the bucket or its account, so one policy change can make it public. | High / Medium / Low / — | Turn on all four Block Public Access settings for the bucket. |
| The database accepts connections from the internet (`internet-reachable`) | Database, Warehouse, Search, Cache | The database has a public endpoint or public network access turned on. | High / High / Medium / Low | Turn off the public endpoint, and reach the database through a private network or a bastion. |
| Its firewall lets in every address (`open-to-all-addresses`) | Database, Warehouse, Search, Cache | A firewall rule or authorized network allows 0.0.0.0/0 or the whole address range. | Critical / Critical / High / Medium | Replace the allow-everything rule with the addresses or networks that need access. |
| A snapshot of it can be restored by anyone (`snapshot-public`) | Database, Snapshot | A database snapshot is shared publicly, so any cloud account can restore a full copy. | Critical / Critical / Critical / High | Make the snapshot private. |
| A snapshot of it is shared with other accounts (`snapshot-shared-externally`) | Database, Snapshot | A database snapshot is shared with accounts outside your connected ones. | High / High / Medium / Low | Stop sharing the snapshot with the accounts that should not have it. |
| Accounts outside your organization can reach it (`shared-with-external-accounts`) | Every store but telemetry | The store's policy grants access to accounts, tenants or projects that are not connected to OneUptime. | High / High / Medium / Low | Review each outside principal, and remove the ones that do not need access. |
| Anyone who reaches it can read it without credentials (`readable-without-credentials`) | Search | It answered OneUptime without credentials: whoever can reach its address can read its data, and change it when it has no access control at all. | Critical / High / Medium / Low | Turn on the cluster's security, take every role from its anonymous user, and give each application its own read-only user. A cluster that takes writes without credentials is Critical on Restricted and Confidential data, and High on any other. |

### Encryption

| Check | Runs on | What it checks | Severity | How to fix |
| --- | --- | --- | --- | --- |
| Its data is not encrypted at rest (`not-encrypted-at-rest`) | Every store but telemetry | Storage encryption is turned off. | High / Medium / Low / — | Turn on encryption at rest. An RDS instance cannot be encrypted in place: restore an encrypted copy of its snapshot. |
| Restricted data is not under your own key (`no-customer-managed-key`) | Every store but telemetry | The store holds Restricted data but is encrypted with the provider's default key, not a customer-managed one. | Medium / — / — / — | Encrypt the store with a key you manage in your key service. |
| Unencrypted connections are allowed (`encryption-in-transit-not-enforced`) | Every store but telemetry | The store accepts connections that do not use TLS. | High / Medium / Low / — | Require TLS for every connection. On S3, deny every request where `aws:SecureTransport` is false. |
| It accepts TLS older than 1.2 (`weak-tls`) | Every store but telemetry | The minimum TLS version is 1.0 or 1.1. | Medium / Medium / Low / — | Set the minimum TLS version to 1.2 or later. |

### Recovery

| Check | Runs on | What it checks | Severity | How to fix |
| --- | --- | --- | --- | --- |
| It has no backups, or keeps them under 7 days (`no-backups`) | Database, Warehouse | Automated backups are off, or kept for fewer than 7 days. | High / Medium / Low / — | Turn on automated backups, and keep them for at least 7 days. |
| Point-in-time recovery is off (`no-point-in-time-recovery`) | AWS DynamoDB Table, Azure Cosmos DB Account | The table or database cannot be restored to a moment before a mistake. | Medium / Low / — / — | Turn on point-in-time recovery. |
| It can be deleted in one step (`deletion-protection-off`) | Database, Warehouse | Deletion protection is off. | Medium / Low / — / — | Turn on deletion protection. |
| Deleted or overwritten files cannot be recovered (`deleted-data-not-recoverable`) | Object storage | Versioning and soft delete are both off. | Medium / Low / — / — | Turn on versioning or soft delete. |

### Visibility

| Check | Runs on | What it checks | Severity | How to fix |
| --- | --- | --- | --- | --- |
| Nobody would know who read it (`access-not-logged`) | Every store but telemetry | Reads of the store are not logged: no access logs, no data-access audit logs. | High / Medium / Low / — | Turn on access or audit logging for reads: S3 server access logs or CloudTrail data events, Azure StorageRead diagnostic logs, Cloud Storage Data Access audit logs. |

### Access

| Check | Runs on | What it checks | Severity | How to fix |
| --- | --- | --- | --- | --- |
| Anyone with the account key can read everything (`shared-key-access`) | Azure Storage Account | The storage account allows shared key access, which bypasses Microsoft Entra ID and leaves no per-person audit trail. | Medium / Low / — / — | Move applications to Microsoft Entra ID, then turn off storage account key access. |
| Objects can carry their own access rules (`object-acls-enabled`) | AWS S3 Bucket, Google Cloud Storage Bucket | Object ACLs are on, so one object can be made public while the bucket looks private. | Low / Low / — / — | On S3, set Object Ownership to Bucket owner enforced. On Cloud Storage, turn on uniform bucket-level access. |
| More than 25 identities can read Restricted data (`many-readers`) | Every store but telemetry | More identities than most teams can review hold read access to the store. | Medium / — / — / — | Open the store's **Who Can Reach It** page, and remove the access that is unused or broader than needed. |
| Identities unused for 90 days can still reach it (`unused-access`) | Every store but telemetry | Roles and users that have not been used in 90 days still hold access to the store's sensitive data. | Medium / Low / — / — | Open the store's **Who Can Reach It** page, where they are marked **Not used in 90 days**, and remove the access each one no longer needs. |

### Data hygiene

| Check | Runs on | What it checks | Severity | How to fix |
| --- | --- | --- | --- | --- |
| Secrets are stored in it (`secrets-stored`) | Every store but telemetry | Passwords, API keys, tokens or private keys were found in the store's data. | High / High / High / High | Rotate every secret found, as leaked. Move secrets to a secret manager and delete them from the store. |
| Card security codes are stored (`card-security-codes-stored`) | Every store but telemetry | CVV or CVC codes were found. PCI DSS forbids keeping them after a payment is authorised, encrypted or not. | Critical / Critical / Critical / Critical | Stop the code that writes them, delete the stored codes, and check that none remain in backups. |
| Card numbers are stored readable (`card-numbers-readable`) | Every store but telemetry | Full card numbers were found in readable form. PCI DSS requires them to be unreadable wherever they are stored. | High / High / High / High | Tokenize card numbers with your payment provider, or encrypt them at the field level, and delete the readable copies. |
| Passwords are stored in plain text (`plaintext-passwords`) | Every store but telemetry | A password field holds values that are not password hashes (bcrypt, argon2, scrypt or PBKDF2). | Critical / Critical / Critical / Critical | Hash passwords with bcrypt, scrypt or argon2, migrate the stored ones, and make every account reset its password. |
| Production data was copied into a non-production store (`production-data-in-non-production`) | Every store but telemetry | Values found in a production store were also found here, in a development, test or staging store. | High / Medium / — / — | Replace the copy with masked or synthetic data, and delete the real data from the non-production store. |
| Sensitive data nobody has used in 90 days (`stale-sensitive-data`) | Every store but telemetry | The store holds sensitive data, and no service has been seen using it for 90 days. | Medium / Low / — / — | Confirm the data is no longer needed, then archive it with a retention date, or delete it. |
| A new column holds personal data (`new-personal-data-column`) | Every store but telemetry | A column added in the last 14 days has a name that says it holds personal data. | High / High / Medium / Medium | Confirm the column should hold this data, and record why. If it should not, drop it or stop writing to it. |
| Nobody owns this sensitive store (`no-owner`) | Every store | The store holds sensitive data and has no owner. | Medium / Low / — / — | Add an owner on the store's **Owners** page, or an owner rule that matches its tags. |

Whether a store is still used comes from your services' traces: the last call to it that they show is the **Last Activity** on the store's **Overview**. `stale-sensitive-data` cannot tell for a store that no service was ever seen calling, nor for any store once your traces have shown no call to a database or an outside host for a week.

### Telemetry

| Check | Runs on | What it checks | Severity | How to fix |
| --- | --- | --- | --- | --- |
| Sensitive data is reaching your telemetry (`sensitive-data-in-telemetry`) | Telemetry | Logs, traces, metrics, exceptions, replays or AI conversations carry sensitive data that no rule masks at ingest. | High / Medium / Low / — | Press **Scrub It** on each finding to mask the data at ingest, then fix the code that writes it. |
| Secrets are reaching your telemetry (`secrets-in-telemetry`) | Telemetry | Passwords, API keys or tokens appear in logs, traces, metrics, exceptions or AI conversations. | Critical / Critical / Critical / Critical | Rotate the secret first, then press **Scrub It** and fix the code that writes it. |

### Residency

| Check | Runs on | What it checks | Severity | How to fix |
| --- | --- | --- | --- | --- |
| Data is stored outside the regions it may live in (`residency-violation`) | Every store but telemetry | The store's region, or a region its data is replicated to, breaks a residency rule. | High / High / Medium / — | Move the data to an allowed region, or stop copying it to the other one. If the transfer is lawful, accept the issue and record why. |

### AI

| Check | Runs on | What it checks | Severity | How to fix |
| --- | --- | --- | --- | --- |
| Sensitive data is being sent to an AI provider (`sensitive-data-to-ai`) | AI Conversations | AI conversations recorded in OneUptime carry sensitive data to a model provider. | Critical / High / Low / — | Redact sensitive values before prompts are sent, or send these calls to a model you host. |
| Restricted data is in a store used for AI (`sensitive-data-in-ai-store`) | Every store but telemetry | A store tagged as AI training or retrieval data holds Restricted data. | High / Medium / — / — | Remove or mask the Restricted data before it is used to train or ground a model. |

## Risk score

Severity says how bad an issue is. The risk score, from 0 to 100, orders the issues of one severity, from what makes the same problem worse:

```text
risk = severity + 10 × exposure + 6 × volume + 5 × activity + 4 × production, at most 100
```

| Factor | Points |
| --- | --- |
| Severity | 75 for Critical, 50 for High, 25 for Medium, 0 for Low |
| Exposure | 10 for Public, 8 for Other accounts, 6 for Internet reachable, 3 for Unknown, Not checked yet or Can't be checked, 0 for Private |
| Volume | Up to 6, by the store's estimated sensitive records on a log scale: 1 for 10 records, 3 for 1,000, 5 for a million, 6 for ten million or more |
| Activity | 5 when Security Operations saw detections on the store in the last week |
| Production | 4 for a store in production |

The extras add at most 25 points, so an issue never scores below an issue of a lower severity. A public production bucket with a million records of Restricted data scores 75 + 10 + 5 + 4 = 94 for a Critical issue. Each issue lists the factors that added to its score, with their points, and the store shows the score of its worst open issue.

A store's environment - Production, Staging, Development, Test or Unknown - comes from its tags (`env`, `environment`, `stage`, `tier` and the like) or, without one, from the words in its name, such as `prod`, `staging`, `dev` or `qa`. Set it on the store when neither says.

## What happens to an issue

```mermaid title="An issue's life"
stateDiagram-v2
    state "Open" as Open
    state "Accepted" as Accepted
    state "Resolved" as Resolved
    state "Not an issue" as NotAnIssue
    [*] --> Open: A check fails
    Open --> Resolved: The check passes
    Open --> Accepted: Someone accepts<br/>the risk
    Open --> NotAnIssue: Someone says it<br/>is not an issue
    Accepted --> Open: The acceptance<br/>expires
    Accepted --> Resolved: The check passes
    Resolved --> Open: The check<br/>fails again
```

OneUptime opens, updates and resolves issues as the checks run. What a person does to an issue is decide what happens next:

| Status | How it gets there | What follows |
| --- | --- | --- |
| **Open** | Its check fails on the store now. | It counts on the Overview, in the store's summary and in compliance, until the check passes. |
| **Resolved** | Its check passed on a later run, no longer applies or was turned off, or its store was archived. A person may choose **Mark Resolved** too: the store is checked again at once. | It says how it was resolved (below). It opens again if the check fails again, and the issue counts how often it reopened. |
| **Accepted** | A person chose **Accept Risk**, with a **Reason** and a date in **Accepted Until**, at most a year away. | It stays closed until that date, then opens again if the check still fails. Accept it again then if the reason still holds. |
| **Not an issue** | A person chose **Not an Issue** and said why in **Reason**: the finding was wrong. | It stays closed, even while the check fails, and keeps the reason. **Reopen** puts it back to Open. |

Security Members, Security Admins, Project Admins and Project Owners can change an issue's status, and **Assign** it to a person or a team. Every change is written to the issue's **Timeline**: when it opened, each change of severity, each status change and who made it, the re-checks asked for, and what the integrations did.

An issue that opens again keeps its history. Accepted risks are looked at again every day, so one expires on time even when nothing was scanned.

### How it was resolved

A resolved issue says how, at the top of its page and in the Issues list, which can filter by it under **Resolution**:

| Resolution | What it means |
| --- | --- |
| **Fixed in code** | A code fix's pull request shipped, and the service's new version no longer writes the data. The issue says which: "Fixed in pull request #482, deployed in version 2.4.1, verified" and when. |
| **Fixed in infrastructure code** | A pull request to the Terraform, CloudFormation or Bicep that declares the store merged, and the store passed its check once the change was applied. |
| **Fixed from here** | A response action ([Fix it from here](#fix-it-from-here)) changed the store, and its check passed after. |
| **Contained at ingest** | Every finding of a telemetry issue is hidden by a scrub rule before it is stored. This is not a fix: the code still writes the data, to stdout and to every other place the service sends its telemetry. The issue says so in amber, with what the rule changed in the last week, and offers **Fix the Code**. |
| **Check passed** | Its check passes, for no change OneUptime made. |
| **Resolved by a person** | Someone chose **Mark Resolved**. The store is checked again at once, and the issue opens again if its check still fails. |
| **No longer checked** | Its check was turned off, or no longer applies to the store. |
| **Store archived** | Its store is gone from its source. |

The Overview counts the issues fixed where they start apart from the leaks only contained at ingest, and **In Your Telemetry** keeps a contained finding in view, marked **Scrubbed**, until the code stops writing it.

### Fixes followed to production

A pull request OneUptime AI opened for an issue (**Fix with AI**, or one pull request for a [group of issues](#issues-with-one-cause)) has fixed nothing when it merges. OneUptime follows it until production proves it:

- **A leak in code.** OneUptime waits for a recorded deploy of the service that contains the merge, then watches its new version. Where a scrub rule hides the data, the rule must change no value in that version; where no rule does, none of that version's records may hold the data at the places it was found. The new version must also run a day and send at least as many logs or spans as the old one did in the hour the leak was last seen. Then the issue is **Fixed in code**. One value changed, or one record that still holds the data, means the fix did not stop it, and a version that sends too little in a week cannot be told. Deploys are matched by their commit: record them with `oneuptime deploy`, or send `vcs.ref.head.revision` (see [Change Events](/docs/telemetry/change-events)).
- **A leak in metrics or session replays.** It is proven the same way, by the version that wrote each record: a metric's data points name it among their attributes, a RUM application's browser logs and spans by the release its source maps were uploaded for, and its sessions by the app version the session recorder sends. A metric's data that a pipeline rule removes, or whose points it drops, leaves nothing to read, so that leak cannot be told; a **Redact Attribute** rule leaves its replacement to read.
- **A store's configuration.** When the pull request merges, its stores are read again at once. Each issue whose check passes after that is **Fixed in infrastructure code**. When a store still fails its check when read again a day after the merge, the fix was **merged, not applied**: the store's owners and the person who asked for the pull request are emailed, once, and the issue's and the store's timelines say so. An apply is usually what is missing.
- **The scrub rule is kept.** After a verified code fix, the scrub rule that contained the leak stays, so a regression is hidden as soon as it arrives. The issue says the rule has changed nothing since the fix, and offers **Remove Rule**.
- **A regression.** A verified fix is watched after: when a kept rule changes values again, or the scan finds the data again, the issue opens again and says which version brought it back. It stays open until it is fixed again, even while a rule hides the data.

Each step is on the issue's **Timeline** and the store's, and AI Results counts the fixes verified by kind (see [How well OneUptime AI is doing](/docs/ai/ai-sre#how-well-oneuptime-ai-is-doing)).

### Link your own pull request

A fix you wrote yourself is followed the same way. On the issue's page, **Link Pull Request** takes the address of a pull request in a repository connected under **Code** - on GitHub, GitLab, Forgejo or Gitea - and the issue lists it under **Linked pull requests**, with whether it merged. OneUptime follows it to its merge, the deploy that ships it and production's proof, as above, and the issue resolves naming it. Each step is on the issue's **Timeline**. A pull request closed without merging is followed no further, and taking it off the issue stops following it. Everyone with the issue open sees a pull request linked or taken off, its merge, its deploy and production's proof as they happen, without reloading, if they may read the issue's linked pull requests.

Whoever may change the issue may link one, in a repository they may read under **Code**. An issue holds up to 10. An address that is no pull request's, a repository that is not connected or that they may not read, a pull request closed without merging or linked already, and an issue whose risk was accepted or that is not an issue are refused, each saying why.

## OneUptime AI's analysis

While **Work on new issues** is on under **Data Security → AI**, OneUptime AI analyzes each new or reopened Critical or High issue by itself, before anyone opens it; your Data Security AI rules can choose other issues. Any issue can be analyzed from its page with **Analyze Issue**. The analysis opens the issue's **Overview**, under **OneUptime AI Analysis**, and answers from what Data Security knows:

- whether it is real: **Real**, **Likely by design**, **Likely a wrong finding** or **Cannot tell**, and why;
- what it puts at risk: the data and about how many records, who can reach it, copies of it in other stores, and the security cases on it;
- what the fix would break: the services seen using the store, the identities that used their access in the last 90 days, and the grants the fix removes that something still uses;
- the shortest path to fixed: what contains it now, the code that declares the store, and who should do it.

Each line names the facts it rests on, listed under it by a button such as **Show the 3 facts it rests on**. A line that rests on no fact is dropped, a verdict whose reason rests on none is **Cannot tell**, and a store of Restricted data is never **Likely by design** on OneUptime AI's word. A line that rests on something you may not read, such as who can reach the store, is hidden from you, and says so.

OneUptime AI never changes the issue: its status and severity stay with its check and with you. For **Likely by design** it offers **Accept Risk** with the reason drafted, and **Public By Design** for a public store; for **Likely a wrong finding**, **Not an Issue** with the reason drafted. Nothing changes until you choose.

The analysis is kept on the issue, with an entry on its **Timeline** each time it is written, in the language most of your project's members chose (**Analyze Again** writes it in yours). It is written again only when what it rests on changed, so opening the issue asks OneUptime AI nothing; **Analyze Again** asks anyway. **Issues** filters and shows issues by **OneUptime AI Verdict**. What it sends, and never sends, is on [OneUptime AI in Data Security](/docs/data-security/ai). With AI off, there is no analysis.

## Fix it from here

An open issue that one change to a store's settings fixes - a public bucket, a shared snapshot, a bucket whose deleted files cannot be recovered - can be fixed from its page. Above the console steps, **Fix it from here** offers the change that fixes it:

| The issue | Its store | The button | What it changes |
| --- | --- | --- | --- |
| `public-read`, `public-write` or `public-access-not-blocked` | An S3 bucket, an Azure storage account or a Cloud Storage bucket | **Block Public Access** | Turns on the bucket's four Block Public Access settings, turns off the storage account's anonymous blob access, or enforces the bucket's public access prevention |
| `snapshot-public` or `snapshot-shared-externally` | An RDS snapshot, an RDS database, or an Aurora or DocumentDB cluster | **Revoke Sharing** | Stops sharing the snapshot, or each shared manual snapshot of the database, with everyone and with accounts outside the ones you connected |
| `deleted-data-not-recoverable` | An S3 bucket or a Cloud Storage bucket | **Turn On Versioning** | Keeps the earlier version of each object that is overwritten or deleted, until a lifecycle rule removes it |
| `deleted-data-not-recoverable` | An Azure storage account | **Turn On Soft Delete** | Keeps deleted blobs and containers for 14 days, so they can be restored |
| `object-acls-enabled` | An S3 bucket | **Turn Off Object ACLs** | Sets Object Ownership to Bucket owner enforced, so the bucket's policy alone decides who reads it |
| `object-acls-enabled` | A Cloud Storage bucket | **Turn On Uniform Access** | Turns on uniform bucket-level access, so the bucket's IAM policy alone decides who reads it |
| `encryption-in-transit-not-enforced` or `weak-tls` | An Azure storage account | **Require Secure Transfer** | Turns on secure transfer and sets the minimum TLS version to 1.2, so the account takes HTTPS with TLS 1.2 or later only |
| `no-point-in-time-recovery` | A DynamoDB table | **Turn On Point-in-Time Recovery** | Lets the table be restored to any second of the last 35 days |

It asks first, saying what changes, what stops working and what it costs. It changes the store's settings, never its data, and changes nothing that is already as it should be. A store marked **Public By Design** is never blocked.

It acts through the store's cloud connection, so the connection needs **Data security response** turned on and its setup command run again (see [Set Up Data Security](/docs/data-security/setup#let-data-security-close-an-exposure)). Until then the panel says what to turn on. The store is checked again right after, and the issue resolves on its own once its check passes. The issue's **Timeline** and the store's **Timeline** say what was done, and who did it.

## Issues with one cause

One Terraform module that turns off access logs makes forty buckets with forty issues. Data Security puts the issues one mistake made together, so their cause is fixed once.

**Group by cause** on **Issues** shows each group above the list: "40 issues, one cause: the static-site module", what its check finds, how many are fixed and how many are left. Its stores fold under it, each linking to its issue, and the list's filters narrow them as they narrow the rows. The issues in no group are listed under the groups. It starts on once a group holds five issues, and your browser keeps your choice.

Facts make a group, never OneUptime AI. Issues of one check, on stores of one cloud, are a group when their stores share one of these, the strongest first:

| Fact | Where it is read |
| --- | --- |
| The code that declares them | A file in a connected repository named after the module or stack their tags name |
| Their stack | The CloudFormation stack's own tag, or a tag that names a stack |
| A tag | A tag that names the module, the stack or the component that made them, such as `module` or `component` |
| Who created them | The identity the cloud's change log says created them, for stores whose tags name nothing that made them |
| A name pattern | A part of their names few other stores have, such as `static-site-*` |

A group holds at least two issues, an issue is in one group at most, and an issue stays in its group while its store shares the group's fact. A part of their names that many of your stores on the same cloud have, such as your company's name, makes no group. While **Work on new issues** is on under **Data Security → AI**, OneUptime AI names each group from its facts, such as "the static-site module turns off access logs", and a name that says anything its facts do not is not kept. Otherwise a group is named by its fact.

**Fix the Cause** on a group says what it changes, what it leaves out and why, before anything changes:

- **One Pull Request**, for the stores declared as code: OneUptime AI changes the module or file that declares them, in the repository you confirm, rather than each store. The pull request lists every store and issue it fixes, and shows under **Code** and on each issue's **Timeline**. It takes what **Fix with AI** takes: permission to change Data Security issues, and a repository OneUptime AI may work in.
- **One Approval**, for the stores made in the console: on each, the change [Fix it from here](#fix-it-from-here) makes for its kind of store, through its cloud connection. The changes are listed kind by kind, each with what it changes, what stops working and what it costs, as Fix it from here says it - a shared snapshot stops being shared, where a database stops sharing every manual snapshot of it - and one approval makes them all. It takes permission to edit data stores.
- **Left Out**: a store marked **Public By Design** is never blocked. A store whose analysis says the fix would take away access something still uses waits for you to tick **Fix it anyway**. A store no cloud connection lets Data Security change is left to its console, with why.

When a group has both kinds of store, one press makes both parts, and either can be left out. Each issue resolves on its own once its check passes, and the group says how many are left until none is. A group whose issues are all fixed stays on the list for seven days.

A fix OneUptime AI made for a group is proven once every issue it fixed was closed by that fix: for a pull request, each issue it lists resolved as **Fixed in infrastructure code** by it; for the one approval, each issue whose store it changed resolved as **Fixed from here**, by the change it made. An issue accepted, marked not an issue, resolved by a person or deleted proves nothing, and a store the approval left out, or found as it should be, is not waited for. [AI Results](/docs/ai/ai-sre#how-well-oneuptime-ai-is-doing) counts a proven fix among the changes that worked.

OneUptime AI proposes each group's fix as your Data Security AI rules say: out of the box, the pull request waits for you in **Data Security → AI**, and a rule whose **Fix** is **Without asking** opens it on its own. A change through the cloud connections always waits for you. Each open issue a proposal is for says so on its **Timeline** when OneUptime AI proposes the group's fix, and again when someone dismisses it or it expires. A newer proposal that replaces one still waiting tells only the issues the earlier one did not, and a group of more than 200 open issues stays quiet. On a Data Security case, a playbook's **Fix the code with AI** step asks for the pull request of the case's group, and a pull request of its own for each of the case's issues in no group. An issue in a group says so under **OneUptime AI Analysis**, with **Fix the Cause**.

Someone whose read of Data Security issues is held to labels sees each group cut down to the stores they may read: its counts are those stores' issues alone, and it goes by its fact as their stores make it, never by OneUptime AI's name, which may speak of stores they cannot read. A group of which they may read a single issue is not shown, and that issue stays in their list. **Fix the Cause** changes every store the cause made, so it takes a read of Data Security issues across the whole project: they see what it would do, and why they cannot make it.

## Where a telemetry issue's data was found

A telemetry issue - **Sensitive data is reaching your telemetry** or **Secrets are reaching your telemetry** - names in its evidence each kind of data no scrub rule masks, such as "2 kinds of sensitive data are not scrubbed: IP address, Ireland PPS number." Its page shows where each one is, under **Where It Was Found**:

- **What and where.** Each data type with its sensitivity, and the place in the telemetry it sits: an attribute such as `attributes.user.pps`, a log's body, an exception's message, a prompt. Under it, how many of the sampled values matched, when a scan last saw it, and its masked samples. The service, or the RUM application, links to its logs, traces, metrics, exceptions or session replays.
- **The records it was found in.** **Show the records it was seen in** shows the very records the last scan found it in - each scan keeps up to 10 of them with the finding - or, for a finding from before scans kept them, the records written in the hour that scan read. Each shows its line - a log line, a span's attribute, an exception's message, a prompt - cut around the data, which is highlighted, with every sensitive value in it masked as a finding's samples are, and says what the record is (a log line and its severity, a span and its name, an exception and its type, an AI call, a session, a metric's data point and its metric), when it was written and which service sent it. Each opens where OneUptime already shows it: **Open trace** focuses the trace view on the span, **Open in Logs** opens that very line in the logs explorer, above its span's lines in the minutes around it, **Open exception** shows the exception's group, **Open session replay** plays the session, and **Open in Metrics** opens the metrics explorer on the point's metric, grouped by the attribute the data is under. The first three records show, the rest a click away, and the first finding shows its records when the page opens. Once the telemetry's retention no longer keeps them, the finding says so and shows its masked samples instead.
- **Scrub It.** Beside each finding not yet masked, **Scrub It** makes the rule that masks it at ingest (see [Scrub It](/docs/data-security/telemetry#scrub-it)). Where no rule can, as for a metric's name or a session's user, traits and attributes, it says why instead, and on a metric's name **Drop This Metric** can stop storing those metrics until the code is fixed (see [Drop This Metric](/docs/data-security/telemetry#drop-this-metric)). A finding already scrubbed stays on the list, marked **Scrubbed**, or **Dropped** for a metric's name, so you see what is left. The issue resolves on its own once every finding behind it is scrubbed and the store is checked again.

**Data Security > In Your Telemetry** lists the findings of every service's telemetry, the ones no rule masks first. Each row's **Show Records** opens the same records beside the list, with **Scrub It** under them, for someone who may read masked samples.

The list holds the findings the check counts: those at least Medium sure that a value matched, or a person confirmed, seen in the last 30 days and not marked not sensitive. A value is never shown in full here: open the record to see it, which takes the same permission as reading that telemetry anywhere else. So the records are shown to someone who may read masked samples - Security Members and above - and who may read that service's logs, traces, metrics, exceptions or sessions; Security Viewers see what was found and where, without samples or records. A value that is only a test value, a value the project allows, or one a scrub rule already masked at ingest is not a match.

## Check settings

**Data Security → Settings → Checks** lists every check by group, with what it looks for and the severity a failure gets for each sensitivity. Each check can be tuned for the project, and each change saves at once:

- **Its switch** turns the check off, when it does not fit how you work. Its open and accepted issues are resolved, and say that the check no longer runs.
- **Its severity** is **By sensitivity** as it ships, or one severity that every failure of the check gets, whatever its store holds. It counts for the check's open issues too, and one that becomes Critical by it starts its case and its alert then (see [Data Security Integrations](/docs/data-security/integrations)).

To silence a check on one store only, accept the risk on that store's issue, or mark the issue as not an issue. For a finding that is wrong rather than a problem that does not matter, mark the finding as not sensitive instead (see [Sensitive Data Types](/docs/data-security/data-types#not-sensitive-and-never-sensitive)).

**Check Now** on a store reads its configuration again and runs its checks. **Scan Now** samples its content, and its checks run when the scan ends.

## Next steps

:::cards
- [Data Security Integrations](/docs/data-security/integrations): Security cases, alerts and owner emails when an issue opens.
- [Data Flows, Access and Residency](/docs/data-security/flows-access-residency): The access, copies and regions several checks read.
- [Data Security Compliance](/docs/data-security/compliance): The framework requirements each check is evidence for.
:::
