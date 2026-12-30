import IconProp from "Common/Types/Icon/IconProp";
import OcsfSeverity from "Common/Types/SecurityEvent/OcsfSeverity";
import {
  DETECTION_FINDING_CLASS_NAME,
  DETECTION_FINDING_CLASS_UID,
} from "Common/Types/SecurityEvent/DetectionFindingConstants";
import {
  ENRICHMENT_CONFIDENCE_ATTRIBUTE,
  ENRICHMENT_FEED_ATTRIBUTE,
  ENRICHMENT_FEED_ID_ATTRIBUTE,
  ENRICHMENT_INDICATOR_ID_ATTRIBUTE,
  ENRICHMENT_INDICATOR_TYPE_ATTRIBUTE,
  ENRICHMENT_INDICATOR_VALUE_ATTRIBUTE,
  ENRICHMENT_MATCHED_ATTRIBUTE,
  ENRICHMENT_MATCHED_VALUE,
  ENRICHMENT_MATCH_COUNT_ATTRIBUTE,
  THREAT_CONFIDENCE_ATTRIBUTE,
  THREAT_FEED_ID_ATTRIBUTE,
  THREAT_FEED_NAME_ATTRIBUTE,
  THREAT_INDICATOR_ID_ATTRIBUTE,
  THREAT_INDICATOR_TYPE_ATTRIBUTE,
  THREAT_INDICATOR_VALUE_ATTRIBUTE,
  THREAT_INTEL_DEFAULT_POLL_INTERVAL_IN_MINUTES,
  THREAT_INTEL_DEFAULT_VALID_DAYS,
  THREAT_INTEL_FIRST_MATCH_WINDOW_IN_MINUTES,
  THREAT_INTEL_IPV4_RANGE_MIN_PREFIX_LENGTH,
  THREAT_INTEL_IPV6_RANGE_MIN_PREFIX_LENGTH,
  THREAT_INTEL_MATCH_MAX_LOOKBACK_IN_MINUTES,
  THREAT_INTEL_MAX_INDICATORS_PER_EVALUATION,
  THREAT_INTEL_MINIMUM_CONFIDENCE_MAX,
  THREAT_INTEL_MINIMUM_CONFIDENCE_MIN,
  THREAT_INTEL_POLL_INTERVAL_MAX_IN_MINUTES,
  THREAT_INTEL_POLL_INTERVAL_MIN_IN_MINUTES,
  THREAT_INTEL_PRODUCT_NAME,
  THREAT_MATCH_COUNT_ATTRIBUTE,
  ThreatIntelIndicatorType,
  ocsfSeverityForConfidence,
} from "Common/Types/SecurityEvent/ThreatIntelConstants";
import {
  RECOMMENDED_THREAT_INTEL_LISTS,
  RecommendedThreatIntelList,
  THREAT_INTEL_CROWDSEC_ADD_BOUNCER_COMMAND,
  THREAT_INTEL_CROWDSEC_DEFAULT_POLL_INTERVAL_IN_MINUTES,
  THREAT_INTEL_CROWDSEC_FULL_READ_INTERVAL_IN_HOURS,
  THREAT_INTEL_GOOGLE_SECOPS_MAX_WINDOW_IN_DAYS,
  THREAT_INTEL_GOOGLE_SECOPS_VALID_DAYS,
  THREAT_INTEL_LIST_MAX_INDICATORS,
  THREAT_INTEL_LIST_MIN_POLL_INTERVAL_IN_MINUTES,
  THREAT_INTEL_LIST_VALID_DAYS,
} from "Common/Types/SecurityEvent/ThreatIntelFeedType";
import {
  SecurityEventsGuide,
  SecurityEventsGuideLevel,
  SecurityEventsGuideTemplate,
  fillGuideTemplate,
  markdownTable,
} from "./SecurityEventsGuide";
import { NO_BREAK_SPACE } from "Common/Types/NoBreakSpaces";

/*
 * What a customer needs to know to trust a threat intel feed: where its
 * indicators come from (a list, a TAXII collection, Google SecOps or
 * CrowdSec's decisions), which are kept, how they reach events - an address
 * range by every address inside it - what a match opens, and how an
 * indicator's confidence becomes a threat level. Every claim mirrors
 * ThreatIntelFeedPoller, ThreatIntelListSource, GoogleSecOpsIndicatorSource,
 * CrowdSecDecisionSource, StixPatternParser, IndicatorRange,
 * ThreatIntelEnricher and ThreatIntelMatcher; numbers
 * come from the constants those files run on, and the example patterns,
 * confidence bands and Sigma rule are exported so tests can check them
 * against the real parser and severity mapping.
 */

const LOOKBACK_IN_HOURS: number =
  THREAT_INTEL_MATCH_MAX_LOOKBACK_IN_MINUTES / 60;

export interface ThreatLevelBand {
  minimumConfidence: number;
  maximumConfidence: number;
}

/*
 * The confidence ranges the guide tabulates. The threat level of each is
 * NOT written here — it is read from ocsfSeverityForConfidence, the
 * function the matcher uses — and a test walks every confidence 0–100 to
 * prove each band maps to exactly one level.
 */
export const THREAT_LEVEL_BANDS: Array<ThreatLevelBand> = [
  { minimumConfidence: 90, maximumConfidence: 100 },
  { minimumConfidence: 70, maximumConfidence: 89 },
  { minimumConfidence: 40, maximumConfidence: 69 },
  { minimumConfidence: 1, maximumConfidence: 39 },
];

// STIX says 0 means "not specified"; the matcher reads it the same way.
export const UNSCORED_CONFIDENCE: number = 0;

export function threatLevelForBand(band: ThreatLevelBand): OcsfSeverity {
  return ocsfSeverityForConfidence(band.minimumConfidence);
}

export function formatBand(band: ThreatLevelBand): string {
  return `${band.minimumConfidence}–${band.maximumConfidence}`;
}

const UNSCORED_THREAT_LEVEL: OcsfSeverity =
  ocsfSeverityForConfidence(UNSCORED_CONFIDENCE);

export interface IndicatorTypeDoc {
  label: string;
  // A STIX pattern that produces exactly this indicator type.
  examplePattern: string;
}

/*
 * Keyed by the enum so a new indicator type fails to compile until it is
 * documented; a test runs every example through StixPatternParser.
 */
export const INDICATOR_TYPE_DOCS: Record<
  ThreatIntelIndicatorType,
  IndicatorTypeDoc
> = {
  [ThreatIntelIndicatorType.Ipv4Address]: {
    label: "IPv4 address",
    examplePattern: "[ipv4-addr:value = '198.51.100.7']",
  },
  [ThreatIntelIndicatorType.Ipv6Address]: {
    label: "IPv6 address",
    examplePattern: "[ipv6-addr:value = '2001:db8::7']",
  },
  [ThreatIntelIndicatorType.DomainName]: {
    label: "Domain name",
    examplePattern: "[domain-name:value = 'evil.example']",
  },
  [ThreatIntelIndicatorType.Url]: {
    label: "URL",
    examplePattern: "[url:value = 'http://evil.example/payload']",
  },
  [ThreatIntelIndicatorType.EmailAddress]: {
    label: "Email address",
    examplePattern: "[email-addr:value = 'billing@evil.example']",
  },
  [ThreatIntelIndicatorType.FileHashSha256]: {
    label: "File hash (SHA-256)",
    examplePattern:
      "[file:hashes.'SHA-256' = 'e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855']",
  },
  [ThreatIntelIndicatorType.FileHashSha1]: {
    label: "File hash (SHA-1)",
    examplePattern:
      "[file:hashes.'SHA-1' = 'da39a3ee5e6b4b0d3255bfef95601890afd80709']",
  },
  [ThreatIntelIndicatorType.FileHashMd5]: {
    label: "File hash (MD5)",
    examplePattern: "[file:hashes.MD5 = 'd41d8cd98f00b204e9800998ecf8427e']",
  },
};

// OR-combined patterns the guide says are supported.
export const SUPPORTED_COMBINED_PATTERN_EXAMPLES: Array<string> = [
  "[domain-name:value = 'evil.example' OR domain-name:value = 'evil2.example']",
  "[ipv4-addr:value = '198.51.100.7'] OR [url:value = 'http://evil.example/x']",
];

/*
 * The two ways a STIX pattern names an address range (#11518), each read as
 * one range indicator that every address inside it matches.
 */
export const RANGE_PATTERN_EXAMPLES: Array<string> = [
  "[ipv4-addr:value ISSUBSET '198.51.100.0/24']",
  "[ipv6-addr:value = '2001:db8::/32']",
];

// Patterns the guide says are skipped whole.
export const UNSUPPORTED_PATTERN_EXAMPLES: Array<string> = [
  "[ipv4-addr:value = '198.51.100.7' AND domain-name:value = 'evil.example']",
  "[ipv4-addr:value = '198.51.100.7'] FOLLOWEDBY [domain-name:value = 'evil.example']",
  "[domain-name:value LIKE '%.evil.example']",
  "[ipv4-addr:value ISSUPERSET '198.51.100.0/24']",
  "[ipv4-addr:value = '198.51.100.7'] WITHIN 300 SECONDS",
  "[process:name = 'mimikatz.exe']",
];

/*
 * A detection rule that builds on ingest-time enrichment. Exported so a
 * test can prove it parses, compiles, and reads the threat.* keys as
 * attributes.
 */
export const THREAT_INTEL_SIGMA_EXAMPLE_YAML: string = `title: High-confidence indicator in a successful logon
level: critical
detection:
  selection:
    ${ENRICHMENT_MATCHED_ATTRIBUTE}: '${ENRICHMENT_MATCHED_VALUE}'
    ${ENRICHMENT_CONFIDENCE_ATTRIBUTE}|gte: 80
    className: Authentication
    statusName: Success
  condition: selection`;

const indicatorTypeRows: Array<Array<string>> = (
  Object.keys(INDICATOR_TYPE_DOCS) as Array<ThreatIntelIndicatorType>
).map((type: ThreatIntelIndicatorType): Array<string> => {
  const doc: IndicatorTypeDoc = INDICATOR_TYPE_DOCS[type];
  return [`${doc.label} (\`${type}\`)`, `\`${doc.examplePattern}\``];
});

const overviewMarkdown: string = `
A threat intel feed reads one source of known-bad IP addresses, domains, URLs, email addresses and file hashes, and turns them into matches against your security events. Its **Source** is one of:

- **List of indicators**: a list at an https address, one value a line. **Free Lists**, above the feeds, add the free blocklists most teams start with in one click.
- **TAXII collection**: the **STIX 2.1** indicators of a **TAXII 2.1** collection — your own MISP or OpenCTI instance, an ISAC, or a commercial provider.
- **Google SecOps**: the indicators Google SecOps's threat intelligence found in your events there, read through a Google SecOps connection.
- **CrowdSec decisions**: the addresses and ranges a CrowdSec Local API bans, its community blocklist included, read as one of its bouncers reads them.

#### From indicator to alert

1. **Read the source.** Every *Poll Interval* minutes (default ${THREAT_INTEL_DEFAULT_POLL_INTERVAL_IN_MINUTES}, ${THREAT_INTEL_CROWDSEC_DEFAULT_POLL_INTERVAL_IN_MINUTES} for CrowdSec), OneUptime downloads the list, fetches the objects added to the collection since the last poll, reads the matches Google SecOps recorded since then, or reads the decisions CrowdSec made or ended.
2. **Keep the indicators.** Each value becomes an indicator with its confidence and an expiry date. Indicators below the feed's *Minimum Confidence* are skipped.
3. **Check events.** New events that mention an active indicator are tagged with \`threat.*\` attributes as they arrive, and every minute a matcher checks recent events against the feed.
4. **Act on matches.** A match records a **Threat Intel finding** in the event stream, opens a **case** about the indicator (or joins the open one), and opens one alert per indicator value (deduplicated while it stays open), optionally an incident.

#### Reading the table

| Column | What it tells you |
| --- | --- |
| **Source** | Where the feed's indicators come from: a list, a TAXII collection, Google SecOps or CrowdSec's decisions. |
| **Status** | Whether the feed works: **Enabled** when its last poll and check came back clean, **Poll failed** or **Matching failed** when one of them failed, **Needs attention** when a check left a note, **Waiting for first poll** while a new feed waits for its first poll, and **Disabled**. |
| **Last Polled** | When the source was last read. |
| **Last Match** | The last check that found at least one match. |
| **Last Poll Summary** | What that poll did: the indicators read and stored, and how many were skipped as unsupported, below minimum confidence, or already inactive. It says so when more pages remain. |

When there is something to read, **View Error** in the feed's row shows it in full: **Last Error** for the polling side (the failing step and the start of the server's response) and **Last Match Error** for the matching side, so a source that cannot be read and a broken match are easy to tell apart. Each clears on the next successful poll or check.

**Interval (Minutes)**, **Last Error**, **Last Evaluated** (when the indicators were last matched against events) and **Last Match Error** start hidden: turn them on under the table's **Columns**.

The **Indicators** table below the feeds lists every indicator that has been ingested — see **Indicators**.
`;

// How often a free list is read, as its tile says it: every day, every hour.
export function describeListSchedule(minutes: number): string {
  const MINUTES_IN_DAY: number = 24 * 60;

  if (minutes % MINUTES_IN_DAY === 0) {
    const days: number = minutes / MINUTES_IN_DAY;
    return days === 1 ? "Every day" : `Every ${days}${NO_BREAK_SPACE}days`;
  }

  if (minutes % 60 === 0) {
    const hours: number = minutes / 60;
    return hours === 1 ? "Every hour" : `Every ${hours}${NO_BREAK_SPACE}hours`;
  }

  return minutes === 1
    ? "Every minute"
    : `Every ${minutes}${NO_BREAK_SPACE}minutes`;
}

const recommendedListRows: Array<Array<string>> =
  RECOMMENDED_THREAT_INTEL_LISTS.map(
    (list: RecommendedThreatIntelList): Array<string> => {
      return [
        list.title,
        list.provider,
        describeListSchedule(list.pollIntervalInMinutes),
        String(list.indicatorConfidence),
        list.raisesAlerts ? "A case and an alert" : "A case",
      ];
    },
  );

const feedsAndPollingMarkdown: string = `
#### Adding a free list

**Free Lists**, above the feeds, adds a free blocklist in one click: **Add List** creates a list feed that downloads it on the list's schedule. A list the project reads already says **Added**.

${markdownTable(["List", "Published by", "Read", "Confidence", "A match opens"], recommendedListRows)}

#### Subscribing a list

| Field | What to enter |
| --- | --- |
| **List URL** | An \`https\` address that downloads a text file with one IP address or range, domain, URL or file hash a line. |
| **Confidence** | How sure the list is, 1–100. Every indicator on the list gets it, and it sets their threat level; empty is Medium. |

Each poll downloads the whole list and reads it a line at a time: the first value on a line, up to a space, tab, comma or semicolon. Comment lines (\`#\`, \`;\`, \`//\`) are skipped. An address range such as \`198.51.100.0/24\` is one indicator that every address inside it matches (see **Indicators**). A list holds at most ${THREAT_INTEL_LIST_MAX_INDICATORS.toLocaleString("en-US")} indicators, and it is read every ${THREAT_INTEL_LIST_MIN_POLL_INTERVAL_IN_MINUTES}${NO_BREAK_SPACE}minutes at most. A value stays active for ${THREAT_INTEL_LIST_VALID_DAYS}${NO_BREAK_SPACE}days after the poll that last read it, and a value the list drops stops matching at the next poll.

#### Reading Google SecOps

| Field | What to enter |
| --- | --- |
| **Google SecOps Connection** | The Google SecOps connection whose key reads the indicators. Its service account needs the Chronicle API Viewer role. |

Each poll reads the indicator matches Google SecOps recorded since the previous poll; the first poll reads the last ${THREAT_INTEL_GOOGLE_SECOPS_MAX_WINDOW_IN_DAYS}${NO_BREAK_SPACE}days. An indicator stays active for ${THREAT_INTEL_GOOGLE_SECOPS_VALID_DAYS}${NO_BREAK_SPACE}days after Google SecOps last saw it, and one an analyst muted there stops matching here too.

#### Reading CrowdSec's decisions

| Field | What to enter |
| --- | --- |
| **Local API URL** | Where OneUptime reaches CrowdSec's Local API, as a bouncer's \`api_url\`, such as \`http://127.0.0.1:8080\`. |
| **Bouncer API Key** | The key \`${THREAT_INTEL_CROWDSEC_ADD_BOUNCER_COMMAND}\` prints on the CrowdSec host: a bouncer of OneUptime's own, never another bouncer's. |
| **Confidence** | How sure CrowdSec's decisions are, 1–100. Every decision gets it; empty is Medium. |

The feed reads CrowdSec's decision stream as a bouncer does: every decision in force on its first poll and once every ${THREAT_INTEL_CROWDSEC_FULL_READ_INTERVAL_IN_HOURS}${NO_BREAK_SPACE}hours, and what changed in between. Each decision is an indicator until the decision ends, and one deleted in CrowdSec stops matching at the next poll. OneUptime's own bans in CrowdSec are never read back as indicators. A poll that fails, or a new key, makes the next poll read every decision again.

The decisions are CrowdSec's: a feed's indicators are matched against its own project's events, and never shared with another project.

#### Subscribing a collection

| Field | What to enter |
| --- | --- |
| **TAXII API Root URL** | The collection server's TAXII 2.1 API root, e.g. \`https://taxii.example.com/api1/\`. |
| **Collection ID** | The collection that publishes indicators. |
| **Sign-in** | **No sign-in** for a public collection; **Bearer token** or **Username and password** when the collection requires one. |
| **Poll Interval (Minutes)** | How often to fetch new objects: ${THREAT_INTEL_POLL_INTERVAL_MIN_IN_MINUTES}–${THREAT_INTEL_POLL_INTERVAL_MAX_IN_MINUTES}, default ${THREAT_INTEL_DEFAULT_POLL_INTERVAL_IN_MINUTES}. |
| **Minimum Confidence** | ${THREAT_INTEL_MINIMUM_CONFIDENCE_MIN}–${THREAT_INTEL_MINIMUM_CONFIDENCE_MAX}. See **Indicators**. |

Any TAXII 2.1 server that publishes STIX 2.1 \`indicator\` objects works — MISP, OpenCTI, OpenTAXII, or a commercial provider's collection. Servers that require a TLS client certificate (mutual TLS) are not supported. MITRE's public ATT&CK TAXII server publishes techniques and groups rather than indicators, so a feed pointed at it stays empty.

#### Credentials

A TAXII feed and a list behind a sign-in have a sign-in of their own, a CrowdSec feed reads with its bouncer's key, and Google SecOps signs in with its connection's key. Tokens, keys and passwords are encrypted and are never shown again after you save them. To change them, use the row's **Update Credentials** action, which asks the feed's **Sign-in** again. Choosing a method there replaces the feed's sign-in: saving a token clears a stored basic-auth password and vice versa, and **No sign-in** clears both. A CrowdSec feed's **Update Credentials** asks for a new **Bouncer API Key** alone, and its next poll reads every decision again.

#### Polling a collection

Each poll picks up where the last one stopped, so only new objects are fetched. A large collection syncs over several polls — **Last Poll Summary** says when more pages remain. To finish a big first sync sooner, shorten the poll interval (down to ${THREAT_INTEL_POLL_INTERVAL_MIN_IN_MINUTES}${NO_BREAK_SPACE}minute) until it catches up.

Polls identify themselves with the user agent \`OneUptime/<version> (+https://oneuptime.com)\`. If your provider's firewall answers \`403\`, ask them to allow it.

#### Disabling a feed

A disabled feed is neither polled nor matched on a schedule. Indicators it already ingested keep tagging new events at ingest until they expire. The indicators of a deleted feed stop tagging events.
`;

const indicatorsMarkdown: string = `
#### What gets ingested

STIX \`indicator\` objects whose pattern is plain equality on one of these types:

${markdownTable(["Type", "Example pattern"], indicatorTypeRows)}

Several comparisons joined with \`OR\` — inside one \`[...]\` or across several — are fine:

\`\`\`
${SUPPORTED_COMBINED_PATTERN_EXAMPLES.join("\n")}
\`\`\`

Anything else — \`AND\`, \`FOLLOWEDBY\`, \`NOT\`, \`LIKE\`, \`MATCHES\`, \`ISSUPERSET\`, time qualifiers such as \`WITHIN\`, or other object types — is **skipped whole** and counted as unsupported in **Last Poll Summary**. Translating only part of an \`AND\` pattern would match far more than the feed's author intended.

#### Address ranges

An indicator can name a range of addresses, IPv4 or IPv6: a list's \`198.51.100.0/24\`, a CrowdSec decision of a range, or a STIX pattern written either way:

\`\`\`
${RANGE_PATTERN_EXAMPLES.join("\n")}
\`\`\`

- Every address inside the range matches it, with the range's confidence, for exactly as long as the range is active: from its \`valid_from\` until its \`valid_until\`, or until it is revoked or the list drops it.
- An address also listed on its own, or inside a narrower range, is a match of each indicator. Where one indicator has to be chosen, the tag an event gets as it arrives, the most confident wins, and of two as confident the narrower: the address itself before a range, a \`/24\` before the \`/16\` around it.
- An IPv4 address written as IPv6 (\`::ffff:198.51.100.9\`) is the IPv4 address.
- A range wider than \`/${THREAT_INTEL_IPV4_RANGE_MIN_PREFIX_LENGTH}\` (IPv4) or \`/${THREAT_INTEL_IPV6_RANGE_MIN_PREFIX_LENGTH}\` (IPv6) would match a great part of the internet: it is skipped, counted in **Last Poll Summary**, and never matched.
- A range's alert and case are about the addresses inside it your events named, which they list.

#### Minimum Confidence

Indicators whose STIX \`confidence\` is below the feed's Minimum Confidence are skipped when they are fetched. \`${THREAT_INTEL_MINIMUM_CONFIDENCE_MIN}\` keeps everything. Indicators that carry no confidence always pass, so an unscored feed does not go quiet when you set a minimum. When you change it, the feed's next poll reads the source from the start: an indicator that is now below the minimum stops matching, and one that now passes is added.

#### How long an indicator stays active

- An indicator matches from its \`valid_from\` until its \`valid_until\`. With no \`valid_until\`, it stays active for ${THREAT_INTEL_DEFAULT_VALID_DAYS}${NO_BREAK_SPACE}days from \`valid_from\` — polling it again does not extend that.
- A revoked indicator, or one updated with a \`valid_until\` in the past, stops matching as soon as the update is polled. So does a value the provider removes from an updated pattern.
- Values are stored in lowercase and matched regardless of case.

#### The Indicators table

It lists the indicator rows as stored. A re-polled indicator can briefly appear twice, and expired or revoked rows stay listed for a while until storage cleanup removes them. That is cosmetic: matching always checks validity and revocation, so a stale row is never matched. The **Status** column shows whether each row is Active, Expired or Revoked.
`;

const enrichmentAndMatchingMarkdown: string = `
Indicators reach your events in two ways.

#### 1. Tagging at ingest

Every incoming event — from the ingest API or a connection — is checked against your active indicators before it is stored. When any of its **observables** (the IPs, hosts, domains, hashes and users extracted from the event) equals an indicator value, or is an address inside an indicator's range, the event is stamped with these attributes:

${markdownTable(
  ["Attribute", "Value"],
  [
    [
      `\`${ENRICHMENT_MATCHED_ATTRIBUTE}\``,
      `Always \`"${ENRICHMENT_MATCHED_VALUE}"\` on a tagged event.`,
    ],
    [`\`${ENRICHMENT_INDICATOR_ID_ATTRIBUTE}\``, "The STIX indicator id."],
    [
      `\`${ENRICHMENT_INDICATOR_TYPE_ATTRIBUTE}\``,
      "The indicator type, e.g. `ipv4-addr` or `file-hash-sha256`.",
    ],
    [
      `\`${ENRICHMENT_INDICATOR_VALUE_ATTRIBUTE}\``,
      "The matched value, in lowercase.",
    ],
    [
      `\`${ENRICHMENT_FEED_ATTRIBUTE}\` / \`${ENRICHMENT_FEED_ID_ATTRIBUTE}\``,
      "The feed the indicator came from.",
    ],
    [
      `\`${ENRICHMENT_CONFIDENCE_ATTRIBUTE}\``,
      "The indicator's STIX confidence.",
    ],
    [
      `\`${ENRICHMENT_MATCH_COUNT_ATTRIBUTE}\``,
      "How many of the event's observables matched an indicator.",
    ],
  ],
)}

When several indicators match one event, the one with the highest confidence fills in these values, and of two as confident the narrower: the address itself before a range around it.

They are ordinary attributes, so you can filter on them in **Events**, in Security Events monitors, and in detection rules:

\`\`\`yaml
${THREAT_INTEL_SIGMA_EXAMPLE_YAML}
\`\`\`

Tagging only knows the indicators that exist when an event arrives — events are never re-tagged later.

#### 2. Matching every minute

Every minute, each enabled feed's active indicators are matched against the events whose **event time** falls since the feed's previous check. This catches intel that arrived after an event was tagged but before its window closed.

- The first check covers the last ${THREAT_INTEL_FIRST_MATCH_WINDOW_IN_MINUTES}${NO_BREAK_SPACE}minutes. After an outage, the next check catches up on at most the last ${LOOKBACK_IN_HOURS}${NO_BREAK_SPACE}hours.
- Each window is checked once. Intel that arrives after a window has been checked only applies to future events.
- An event that arrives late, with a timestamp from before the previous check, is still tagged at ingest but is not matched.
- Each check matches at most ${THREAT_INTEL_MAX_INDICATORS_PER_EVALUATION} indicator values per feed — the ones seen in the most events.

#### What a match does

- **An alert**, titled \`[Threat Intel] <feed name> — <indicator value>\`: one per feed and indicator value while it stays open. Once it is resolved, the next match opens a new one. Alerts are not resolved automatically.
- **An incident**, only with **Declare an incident** or **Both** under **Alerts and Incidents** (an alert alone by default). Deduplicated the same way.
- **A Threat Intel finding**, with **Write Detection Finding on Match** (the default, under **More fields**): a \`${DETECTION_FINDING_CLASS_NAME}\` event (OCSF ${DETECTION_FINDING_CLASS_UID}) from product \`${THREAT_INTEL_PRODUCT_NAME}\`, with the indicator's threat level as its severity and these attributes:

${markdownTable(
  ["Attribute", "Value"],
  [
    [
      `\`${THREAT_FEED_ID_ATTRIBUTE}\` / \`${THREAT_FEED_NAME_ATTRIBUTE}\``,
      "The feed.",
    ],
    [`\`${THREAT_INDICATOR_ID_ATTRIBUTE}\``, "The STIX indicator id."],
    [
      `\`${THREAT_INDICATOR_TYPE_ATTRIBUTE}\` / \`${THREAT_INDICATOR_VALUE_ATTRIBUTE}\``,
      "What matched.",
    ],
    [`\`${THREAT_CONFIDENCE_ATTRIBUTE}\``, "The indicator's confidence."],
    [
      `\`${THREAT_MATCH_COUNT_ATTRIBUTE}\``,
      "How many events are behind this finding.",
    ],
  ],
)}

Findings are never matched themselves, so one match cannot set off another. Use the **Create Monitor** row action to watch a feed's findings over time — a sudden burst of matches, or a normally busy feed going quiet.
`;

const threatLevelsMarkdown: string = `
Indicators have no Sigma level. Their STIX \`confidence\` (${THREAT_INTEL_MINIMUM_CONFIDENCE_MIN}–${THREAT_INTEL_MINIMUM_CONFIDENCE_MAX}) sets the **threat level** instead:

${markdownTable(
  ["Indicator confidence", "Threat level"],
  [
    ...THREAT_LEVEL_BANDS.map((band: ThreatLevelBand): Array<string> => {
      return [formatBand(band), threatLevelForBand(band)];
    }),
    [`Not scored (${UNSCORED_CONFIDENCE} or missing)`, UNSCORED_THREAT_LEVEL],
  ],
)}

An unscored indicator reads as ${UNSCORED_THREAT_LEVEL}: somebody still chose to put it in a feed.

#### What the threat level decides

1. **The severity of the Threat Intel finding**, shown in **Events**.
2. **The severity of the alert and incident**, picked from *your* project's severities in this order:
   1. The feed's **Alert Severity** (or **Incident Severity**), if set — it applies to every match from the feed.
   2. Your severity named after the threat level, e.g. *High* (case-insensitive).
   3. By rank: Critical and High use your **most severe** severity; Medium and Low your **least severe**.

The threat level belongs to each indicator, not to the feed, so one feed can open a Critical alert and a Low alert in the same minute.

#### Combining it with Minimum Confidence

Minimum Confidence filters on the same number. For example, a minimum of 70 keeps only High and Critical indicators — plus unscored ones, which always pass.
`;

const troubleshootingMarkdown: string = `
#### A list feed fails

- The address must start with \`https://\`. On OneUptime Cloud it must also be a public address.
- *The list URL answered with a web page*: the address opens a page (a sign-in or error page) rather than downloading the list.
- *No IP address, address range, domain, URL or file hash OneUptime can match*: the file is not one indicator a line, or its ranges are wider than \`/${THREAT_INTEL_IPV4_RANGE_MIN_PREFIX_LENGTH}\` (IPv4) or \`/${THREAT_INTEL_IPV6_RANGE_MIN_PREFIX_LENGTH}\` (IPv6).

#### A Google SecOps feed fails

- The connection was deleted, or is not a Google SecOps connection: edit the feed and choose one.
- \`Google SecOps IOC matches search failed (HTTP 403)\`: the connection's service account cannot read indicator matches. Grant it the Chronicle API Viewer role. **View Error** quotes the rest of Google's answer.

#### A CrowdSec feed fails

- *The CrowdSec Local API refused the bouncer API key*: the Local API knows no bouncer with that key. Add one with \`${THREAT_INTEL_CROWDSEC_ADD_BOUNCER_COMMAND}\` and save its key with **Update Credentials**.
- *The CrowdSec Local API could not be reached*: it listens on \`127.0.0.1\` unless told otherwise. Set \`api.server.listen_uri\` in CrowdSec's \`config.yaml\`, and let OneUptime's addresses through your firewall.
- *The CrowdSec Local API has no decision stream at this address*: the **Local API URL** is the address in a bouncer's \`api_url\`, without \`/v1\`.

#### The Status reads Poll failed

**View Error** in the feed's row shows the poll's message:

- \`401\` or \`403\`: the credentials are wrong or missing — replace them with **Update Credentials**. A \`403\` can also be the provider's firewall blocking the user agent (see **Feeds & Polling**).
- \`404\`: check the API Root URL — it usually ends in a path such as \`/api1/\` — and the Collection ID.
- The error clears on the next successful poll.

#### The feed polls, but no indicators appear

Read **Last Poll Summary**:

- *Fetched 0 STIX objects*: the collection is empty, or it publishes no \`indicator\` objects.
- *Skipped N unsupported patterns*: the provider uses pattern features listed as unsupported under **Indicators**.
- *N below minimum confidence*: lower the feed's Minimum Confidence.
- *N already inactive*: the provider sent indicators that were already revoked or expired.

#### Indicators exist, but nothing matches

- Matching compares indicator values with an event's **observables**, not with every field. Open an event you expected to match in **Events** and check its observables contain the value.
- Only **Active** indicators match — check the Status column in the Indicators table.
- If the feed's **Status** reads **Matching failed**, **View Error** in its row shows why.
- Events whose timestamps fall before the feed's previous check are not matched on schedule.

#### A match did not open an alert

- **Alerts and Incidents** is set to **Declare an incident** or **Neither**.
- An alert for the same feed and indicator value is still open — further matches are deduplicated into it.
- The project has no alert severities. Feeds need at least one to open alerts.
`;

const threatLevels: Array<SecurityEventsGuideLevel> = [
  ...THREAT_LEVEL_BANDS.map(
    (band: ThreatLevelBand): SecurityEventsGuideLevel => {
      const labelTemplate: SecurityEventsGuideTemplate = {
        sentence: "Confidence {{from}}–{{to}}",
        values: {
          from: band.minimumConfidence,
          to: band.maximumConfidence,
        },
      };

      return {
        label: fillGuideTemplate(labelTemplate),
        labelTemplate,
        severity: threatLevelForBand(band),
      };
    },
  ),
  { label: "Not scored", severity: UNSCORED_THREAT_LEVEL },
];

// The first step's sentence, as the card looks it up in the reader's language.
const READ_THE_SOURCE: SecurityEventsGuideTemplate = {
  sentence:
    "Every {{min}}–{{max}} minutes (default {{default}}), OneUptime downloads the list, polls the TAXII 2.1 collection, or reads what Google SecOps found or CrowdSec decided.",
  values: {
    min: THREAT_INTEL_POLL_INTERVAL_MIN_IN_MINUTES,
    max: THREAT_INTEL_POLL_INTERVAL_MAX_IN_MINUTES,
    default: THREAT_INTEL_DEFAULT_POLL_INTERVAL_IN_MINUTES,
  },
};

const ThreatIntelGuide: SecurityEventsGuide = {
  id: "threat-intel",
  title: "How threat intel works",
  summary:
    "Threat intel feeds bring in known-bad IPs, domains, URLs, email addresses and file hashes from lists, TAXII collections, Google SecOps and CrowdSec, and alert when your security events mention them.",
  steps: [
    {
      title: "Read the source",
      icon: IconProp.CloudArrowDown,
      description: fillGuideTemplate(READ_THE_SOURCE),
      descriptionTemplate: READ_THE_SOURCE,
    },
    {
      title: "Keep the indicators",
      icon: IconProp.Fingerprint,
      description:
        "Each IP, domain, URL, email address or file hash becomes an indicator with a confidence score and an expiry date.",
    },
    {
      title: "Check your events",
      icon: IconProp.MagnifyingGlass,
      description:
        "New events that mention an active indicator are tagged with threat.* attributes, and every minute recent events are matched against the feed.",
    },
    {
      title: "Alert on matches",
      icon: IconProp.BellAlert,
      description:
        "Each matched indicator opens or joins a case, opens one alert (deduplicated while it is open), optionally an incident, and records a Threat Intel finding.",
    },
  ],
  levels: {
    title: "Threat levels",
    description:
      "An indicator's confidence sets its threat level: the severity of its findings, and the alert severity when the feed does not set one.",
    linkText: "How threat levels are chosen",
    items: threatLevels,
    sectionId: "threat-levels",
  },
  // Keys in SecurityEventsGuideCopy, which the card looks up when it opens.
  guideTitle: "Threat Intel Guide",
  guideDescription:
    "Where feeds come from, how indicators reach your events, and how confidence becomes a threat level.",
  sections: [
    { id: "overview", title: "Overview", markdown: overviewMarkdown },
    {
      id: "feeds-and-polling",
      title: "Feeds & Polling",
      markdown: feedsAndPollingMarkdown,
    },
    { id: "indicators", title: "Indicators", markdown: indicatorsMarkdown },
    {
      id: "enrichment-and-matching",
      title: "Enrichment & Matching",
      markdown: enrichmentAndMatchingMarkdown,
    },
    {
      id: "threat-levels",
      title: "Threat Levels",
      markdown: threatLevelsMarkdown,
    },
    {
      id: "troubleshooting",
      title: "Troubleshooting",
      markdown: troubleshootingMarkdown,
    },
  ],
  documentationPath: "/telemetry/threat-intelligence",
};

export default ThreatIntelGuide;
