# Data Flows, Access and Residency

Knowing what a store holds is half of it. Data Security also works out where that data goes - which services use the store, which AI providers and outside hosts the data reaches, and where it was copied - who can reach each store, and whether it lives in the regions it may. All of it comes from evidence OneUptime already has: your traces, your cloud's own access settings, and fingerprints of what the scans found.

:::cards
- [Data flows](#data-flows): Services, AI providers, outside hosts and copies.
- [Who can reach a store](#who-can-reach-a-store): Every identity and grant, what each identity reaches, and how exposed the store is.
- [Residency rules](#residency-rules): The regions each kind of data may live in.
:::

## Data flows

```mermaid title="The four kinds of flow"
flowchart LR
    service["A service"] -->|"Uses"| db["A database"]
    service -->|"AI Provider"| ai["An AI provider"]
    service -->|"External Host"| host["An outside host"]
    prod["A production store"] -->|"Copy"| test["A test store"]
```

| Flow | What it means | Where it comes from |
| --- | --- | --- |
| **Uses** | A service talks to a store. | The service map, which OneUptime works out from your services' client spans every ten minutes. Each database on it is tied to its store by name, address or endpoint, so a database no other source lists becomes a store of its own. |
| **AI Provider** | A service sends data to an AI provider. | The AI calls in the service's traces of the last 7 days, which name the provider they reach. |
| **External Host** | A service calls a host outside your systems. | The service map's remote services, by the address they are called at. |
| **Copy** | One store holds values of another. | Fingerprints of the values each scan found: two stores share data when their fingerprints of one data type overlap by half or more. |

A flow carries the data types its source holds, and their sensitivity. A flow is confirmed when a scan proved the data is there, not only that there is a path to it: a copy always is, and an AI provider flow is when the service's AI conversations hold Confidential or Restricted data. A flow not seen again for 30 days is dropped. A call is seen when the service makes it, and a copy when the scans find the shared values in both stores. So a copy ends 30 days after the data is gone from one of them, and the issue about it resolves on its own.

Three checks read the flows. [Production data was copied into a non-production store](/docs/data-security/checks-and-issues#data-hygiene) fails on the destination of a copy. A copy runs from the production store when only one of the two is in production, and otherwise from the store OneUptime found first. [Sensitive data is being sent to an AI provider](/docs/data-security/checks-and-issues#ai) fails on a service's AI conversations when they hold sensitive data, and names the providers they reached. [Sensitive data nobody has used in 90 days](/docs/data-security/checks-and-issues#data-hygiene) fails on a store of sensitive data that no service has been seen using for 90 days.

### How fingerprints stay private

A copy is found without either store's values. For each data type a scan finds with High confidence, it sketches the values it read as a MinHash: 128 slots, each the smallest of one hash function over the values, of which only the low 16 bits are kept. Two sketches agree on about as many slots as their two sets of values overlap, so comparing sketches estimates how much of one store is in the other.

- **The values are hashed with a key of the project's own** (HMAC-SHA256), so nobody without the key can test a known value against a sketch, and two projects' sketches can never be compared.
- **Only 16 bits of each minimum leave the scan.** No value, and no hash of one, can be read back from a sketch.
- **A sketch is about a data type, not a field.** A store has one for each data type found in it with High confidence, and nothing more. It goes when no scan has found the type there for 30 days.

## Who can reach a store

The configuration read turns each cloud's own access settings - bucket policies and ACLs, Azure role assignments, Google Cloud IAM bindings, snapshot shares, and on AWS each role's and user's own IAM policies - into one list of who can reach the store, on its **Who Can Reach It** page. The services the service map shows calling the store are on it too:

| Column | What it says |
| --- | --- |
| **Who** | Who or what has access, as the cloud names it: `*`, an account id, an ARN, an email, a service account, a service. An identity not used in 90 days is marked so. |
| **Type** | Public, Account, Role, User, Group, Service Principal, Service Account or Service. |
| **Access Level** | Read, Write or Admin. |
| **Granted Via** | What grants it: a bucket policy, an ACL, an IAM policy, a role it may assume, a role assignment, an IAM binding or a snapshot share - or, for a service, that traces saw it use the store. |
| **Reach** | Anyone on the internet, outside your accounts - the accounts, subscriptions and projects connected to OneUptime - or your accounts. |
| **Last Used** | When the identity last used its access, as the cloud says it, or as the service map last saw the service call the store. |

The list is read again with every configuration read, and a grant the cloud no longer reports is removed. [More than 25 identities can read Restricted data](/docs/data-security/checks-and-issues#access) counts the readers on it, and [Identities unused for 90 days can still reach it](/docs/data-security/checks-and-issues#access) fails while one not used in 90 days can reach its sensitive data. The services that use a store are its **Uses** flows.

From what it reads, every store gets an exposure:

| Exposure | What it means |
| --- | --- |
| **Public** | Anyone on the internet can read it. |
| **Other accounts** | Accounts outside your connected ones can reach it. |
| **Internet reachable** | Its network endpoint accepts connections from the internet. |
| **Private** | Only your own accounts and networks reach it. |
| **Unknown** | OneUptime checked it, but could not tell from what it could read. |
| **Not checked yet** | OneUptime has not checked how it can be reached yet. |
| **Can't be checked** | OneUptime has no way to check how this kind of store can be reached. |

Public beats shared, and shared beats reachable: a public bucket that is also shared with another account is Public. Exposure adds to an issue's [risk score](/docs/data-security/checks-and-issues#risk-score).

### Every identity, and what it can reach

On AWS, the read lists the account's users and roles once, and decides as IAM does which of them reach each bucket and DynamoDB table, and how: what their policies allow minus what they deny, permissions boundaries, and a grant that holds only under conditions says so. An account outside your connected ones that may assume a role reaches what the role reaches. Each identity's last use comes from IAM, for roles, and from the account's credential report, for users.

**Data Security → Access** lists every identity that can reach your stores, the riskiest first: what it reaches and how sensitive that is, the most it may do and when it was last used, with filters for **Outside Your Accounts**, **Not Used in 90 Days** and **Can Change Sensitive Data**. Each opens its own page: every store it can reach, the most sensitive first, and its risk score part by part. Below them, Access lists every grant from outside your accounts.

| What adds to an identity's risk | Points |
| --- | --- |
| The most sensitive data it reaches | 50 for Restricted, 30 for Confidential, 10 for Internal |
| It can write to or administer a Confidential or Restricted store | 15 |
| It is anyone on the internet, or outside your accounts | 20 for anyone, 15 for outside |
| It has not been used in 90 days, and reaches Internal, Confidential or Restricted data | 10 |
| How many sensitive stores it reaches | 1 for each, up to 5 |

The score is at most 100. A role of an account outside that can change one store of card numbers scores 50 + 15 + 15 + 1 = 81.

## See a store's paths on one map

A store's **Overview** draws who can reach it and where its data can go on one map, so a path that runs through several steps reads at a glance. Who can reach the store is on the left, one card for each identity however many grants it holds, with an arrow into the store worded with the most it may do: red from anyone on the internet, orange from outside your accounts. The services that use the store come next, and on the right is where its data can go from them: the AI providers and outside hosts those services call, and the stores that hold copies of it.

An arrow that carries data is coloured by how sensitive that data is, and dashed until a scan found the data at the other end. A service's AI and outside calls say where the store's data can go, not that it went, so their arrows stay dashed until a scan confirms them. Each column shows its riskiest cards first and folds the rest into one card that opens **Who Can Reach It** or **Data Flows**, where every one of them is listed. Click a card to open its identity, service or store.

## Residency rules

A residency rule says where a kind of data may live. Add one in **Data Security → Settings → Residency Rules**:

| Field | What it does |
| --- | --- |
| **Name** | What the rule is, such as EU personal data stays in the EU. |
| **Allowed Regions** | The regions that data may be stored and copied in, written the way your cloud names them. A rule with none checks nothing. |
| **Data Categories** | The categories of data it covers. Empty covers every kind of personal data. |
| **Data About People In** | Only data about people in these countries, as ISO 3166-1 codes such as `DE` or `IN`. Empty covers data about people anywhere. |
| **Description** | What the rule is for, such as our EU customers' data is stored in the EU only. |
| **Enabled** | Whether stores are checked against the rule. |

A store breaks a rule when it holds data the rule covers, and its own region, or a region its data is copied to, matches none of the allowed regions. Copies are the regions a store's data is replicated to: S3 replication, a storage account's geo-redundant copy, a database's replicas. The store then fails [Data is stored outside the regions it may live in](/docs/data-security/checks-and-issues#residency), with the region and the rule it broke.

### Regions and wildcards

A `*` in an allowed region stands for any characters, upper and lower case are the same, and the pattern must match the whole region:

| Allowed region | Matches | Does not match |
| --- | --- | --- |
| `eu-*` (AWS) | `eu-west-1`, `eu-central-1` | `us-east-1`, `us-eu-1` |
| `europe-*` (Google Cloud) | `europe-west1`, `europe-north1` | `us-central1` |
| `westeurope` (Azure) | `westeurope` | `northeurope` |

List one pattern for each cloud you use: `eu-*`, `europe-*`, `westeurope` and `northeurope` together keep data in Europe on all three.

### Whose data a store holds

OneUptime reads whose data a store holds from the data itself. A data type that belongs to one country says its people are in that country: a German tax ID says `DE`, an Indian Aadhaar number `IN`, a UK NHS number `GB`. The store lists those countries as its data subject countries, and a rule limited to people in some countries covers only the stores that hold their data. [Sensitive Data Types](/docs/data-security/data-types#built-in-data-types) names the country of every data type that has one.

## Next steps

:::cards
- [Data Security Checks and Issues](/docs/data-security/checks-and-issues): Every check these flows, grants and rules feed.
- [Data Security Compliance](/docs/data-security/compliance): How residency and access count toward GDPR, LGPD and DPDP.
- [Topology](/docs/telemetry/topology): The service map the flows come from.
:::
