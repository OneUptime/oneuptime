import {
  formatRelativeAmount,
  RelativeDateUnit,
} from "../../Types/DateLanguage";
import {
  getReadingDirection,
  setApartInSentence,
} from "../../Types/ReadingDirection";
import {
  composedValue,
  DEFAULT_LANGUAGE,
  formatList,
  getTemplatePlaceholders,
  TemplateValues,
  translationKey,
  Translator,
} from "../../Types/Translator";
import { joinSentences } from "../../UI/Utils/SentenceSeparator";
import { formatCompactDuration, formatMilliseconds } from "../Milliseconds";
import escapeRegExp from "../RegExpEscape";
import { DISCOVERY_SCAN_HOSTED_PROBE_REFUSAL } from "./DiscoveryScanRun";
import { DISCOVERY_SCAN_STARTED_MESSAGE } from "./DiscoveryScanStatus";

/*
 * THE LINE UNDER A DISCOVERY SCAN, IN THE READER'S LANGUAGE (issue #22199).
 *
 * What a scan did, and why its hosts have no name, is one line of text on the
 * scan (statusMessage): "Swept 254 hosts: 12 answered ICMP ping, 3 answered
 * SNMP. Reverse DNS named 9 of 12 hosts before its 2m time limit.". The probe
 * writes it (rust/crates/ou-probe/src/discovery/status_message.rs and
 * scanner.rs), or the server while no probe has reported
 * (rust/crates/ou-domain-core/src/infra_jobs/discovery_scans.rs and
 * network_sites/discovery_scan_hooks.rs). Neither knows who will read it, so
 * it is in English, and was drawn so in every language.
 *
 * So the page reads it back, as a monitor's failure cause is read
 * (Utils/Monitor/ProbeFailureCauses.ts): a table of the sentences the probe
 * and the server write, and for each what the page says instead. The scans
 * that already ran, and those of a probe that is never updated, read right
 * too. A sentence that is not in the table is shown as it was written.
 *
 * DiscoveryScanLineOfTheProbe.test.ts holds the table against the Rust code:
 * a sentence added or reworded there fails it until the table has it.
 */

export interface ScanSentence {
  /*
   * The sentence as the probe or the server writes it. A {{name}} is a value
   * (VALUES), and what stands in [brackets] may be left out.
   */
  written: string;
  /*
   * What the page says for it: whole sentences, each with a translation of
   * its own. One that names a value the line does not have is left out.
   *
   * Each reads right for any number ("Hosts swept: 1."), so a translation
   * needs no form for one.
   */
  says: ReadonlyArray<string>;
}

// A sentence the page says as it is written.
function asWritten(sentence: string): ScanSentence {
  return { written: sentence, says: [sentence] };
}

const HOSTS_SWEPT: string = translationKey("Hosts swept: {{swept}}.");
const ANSWERED_PING: string = translationKey("Answered ICMP ping: {{alive}}.");
const ANSWERED_SNMP: string = translationKey("Answered SNMP: {{snmp}}.");
const PING_ONLY: string = translationKey(
  "The scan method is ICMP, so SNMP was not asked.",
);
const NO_PING_SWEEP: string = translationKey(
  "The ICMP pre-sweep is unavailable on this probe, so every address is probed over SNMP.",
);

const NO_DNS_ANSWERS: string = translationKey(
  "Reverse DNS lookups from this probe got no answers.",
);
const NO_DNS_NAMES: string = translationKey("No host got a reverse DNS name.");
const CHECK_DNS: string = translationKey(
  "Check the probe's DNS resolver and the reverse DNS zone for this range.",
);
const DNS_NAMED: string = translationKey(
  "Reverse DNS named {{named}} of {{total}} hosts before its time limit ({{limit}}).",
);
const DNS_LIMIT: string = translationKey(
  "Reverse DNS reached its time limit ({{limit}}).",
);
const DNS_NOT_LOOKED_UP: string = translationKey(
  "Hosts it did not look up: {{left}} of {{total}}.",
);
const DNS_ALLOW_LONGER: string = translationKey(
  "To allow longer, raise {{setting}} on the probe.",
);
const DNS_FAILED: string = translationKey(
  "Reverse DNS lookups failed for {{failed}} of {{total}} hosts.",
);
const DNS_FAILED_FOR_EVERY_HOST: string = translationKey(
  "Reverse DNS lookups failed for every host.",
);
const HOVER_FOR_REASON: string = translationKey(
  "Hover the (i) beside an unnamed host for the reason, and rescan to try again.",
);

const NETBIOS_ON_GLOBAL_PROBE: string = translationKey(
  "NetBIOS names were not looked up: this is a global probe, and global probes never send NetBIOS queries.",
);
const NETBIOS_CAP: string = translationKey(
  "NetBIOS lookups are capped at {{max}} hosts per scan.",
);
const NETBIOS_NOT_ASKED: string = translationKey(
  "Hosts it did not ask: {{left}}.",
);
const NETBIOS_ASK_MORE: string = translationKey(
  "To ask more, raise {{setting}} on the probe.",
);
const NETBIOS_NAMED: string = translationKey(
  "NetBIOS named {{named}} of {{total}} hosts before its time limit ({{limit}}).",
);
const NETBIOS_LIMIT: string = translationKey(
  "NetBIOS reached its time limit ({{limit}}).",
);
const NETBIOS_NOT_QUERIED: string = translationKey(
  "Hosts it did not ask: {{left}} of {{total}}.",
);
const NAMED_BEFORE: string = translationKey(
  "Hosts named before that: {{named}}.",
);

const REASON: string = translationKey("Reason: {{reason}}.");

const NOT_CONNECTED: string = translationKey(
  'Not started yet: Probe "{{probe}}" is not connected to OneUptime, so it has not picked this scan up.',
);
const NOT_CLAIMED: string = translationKey(
  'Not started yet: Probe "{{probe}}" is connected but has not picked this scan up for over {{minutes}} minutes.',
);

const NO_NAMES_FOLLOWED_BY: string =
  "Reverse DNS lookups from this probe got no answers[ ({{reason}})], so";
const CHECK_DNS_WRITTEN: string =
  "check the probe's DNS resolver and the reverse DNS zone for this range.";

export const DISCOVERY_SCAN_SENTENCES: ReadonlyArray<ScanSentence> = [
  // A sweep under way.
  asWritten(DISCOVERY_SCAN_STARTED_MESSAGE),
  asWritten(
    translationKey(
      "Scan in progress: {{swept}} of {{total}} addresses swept so far.",
    ),
  ),
  asWritten(
    translationKey("Checking ping reachability ({{done}} of {{total}})."),
  ),
  asWritten(
    translationKey("Checking SNMP credentials ({{done}} of {{total}})."),
  ),
  asWritten(
    translationKey(
      "Checking SNMP on addresses that did not answer ping ({{done}} of {{total}}).",
    ),
  ),
  {
    written: "{{alive}} answered ICMP ping (Scan method is ICMP, so no SNMP).",
    says: [ANSWERED_PING, PING_ONLY],
  },
  {
    written: "{{alive}} answered ICMP ping, {{snmp}} answered SNMP.",
    says: [ANSWERED_PING, ANSWERED_SNMP],
  },
  {
    written:
      "the ICMP pre-sweep is unavailable on this probe, so every address is being probed over SNMP, {{snmp}} answered SNMP.",
    says: [NO_PING_SWEEP, ANSWERED_SNMP],
  },
  asWritten(translationKey("These results update as the sweep continues.")),

  // A sweep that ended.
  {
    written:
      "Swept {{swept}}: {{alive}} answered ICMP ping, {{snmp}} answered SNMP.",
    says: [HOSTS_SWEPT, ANSWERED_PING, ANSWERED_SNMP],
  },
  {
    written:
      "Swept {{swept}} via SNMP (ICMP pre-sweep unavailable on this probe): {{snmp}} answered SNMP.",
    says: [HOSTS_SWEPT, NO_PING_SWEEP, ANSWERED_SNMP],
  },
  {
    written:
      "Swept {{swept}} with ICMP ping only (Scan method is ICMP, so no SNMP): {{alive}} answered ping.",
    says: [HOSTS_SWEPT, PING_ONLY, ANSWERED_PING],
  },
  asWritten(
    translationKey(
      "This ping sweep stopped early - the probe could not keep sending ICMP echo requests, so an unknown part of the range was never checked. The hosts reported are the ones confirmed before it stopped.",
    ),
  ),
  asWritten(
    translationKey(
      "Nothing answered ICMP ping. Check that this probe can reach the range and that ICMP echo is permitted to it. Hosts that drop ping - Windows hosts do by default, and management VLANs often do - cannot be found by an ICMP-only scan; switch the scan to SNMP if you expect managed devices.",
    ),
  ),
  asWritten(
    translationKey(
      "No host answered SNMP among those that replied to ICMP, so all {{count}} ICMP-silent hosts were probed over SNMP as well (ICMP is likely filtered on this network).",
    ),
  ),
  {
    written:
      "{{count}} replied with an SNMP error rather than silence; most common: {{error}}",
    says: [
      translationKey(
        "Hosts that replied with an SNMP error rather than silence: {{count}}. Most common error: {{error}}.",
      ),
    ],
  },
  asWritten(translationKey("Answered by credentials: {{credentials}}.")),
  {
    written: "No host answered: {{names}}.",
    says: [translationKey("Credentials no host answered: {{names}}.")],
  },
  {
    written: "Nothing answered SNMP on port[s] {{ports}}.",
    says: [translationKey("Nothing answered SNMP on port {{ports}}.")],
  },
  {
    written:
      "Check that this probe can reach the range, that UDP/{{ports}} is permitted to it, and that the devices' SNMP ACL allows the probe's IP address.",
    says: [
      translationKey(
        "Check that this probe can reach the range, that UDP is permitted to it on the SNMP port, and that the devices' SNMP ACL allows the probe's IP address.",
      ),
    ],
  },

  // What the lookups of the hosts' names left out: in full, or as short as the line needs it.
  {
    written: "Reverse DNS got no answers[ ({{reason}})].",
    says: [NO_DNS_ANSWERS, REASON],
  },
  {
    written: `${NO_NAMES_FOLLOWED_BY} the one host got no reverse DNS name - ${CHECK_DNS_WRITTEN}`,
    says: [NO_DNS_ANSWERS, REASON, NO_DNS_NAMES, CHECK_DNS],
  },
  {
    written: `${NO_NAMES_FOLLOWED_BY} none of the {{total}} got a reverse DNS name - ${CHECK_DNS_WRITTEN}`,
    says: [NO_DNS_ANSWERS, REASON, NO_DNS_NAMES, CHECK_DNS],
  },
  {
    written: `${NO_NAMES_FOLLOWED_BY} only the {{named}} of {{total}} listed in the probe's hosts file got a reverse DNS name - ${CHECK_DNS_WRITTEN}`,
    says: [
      NO_DNS_ANSWERS,
      REASON,
      translationKey(
        "Hosts that got a name from the probe's hosts file: {{named}} of {{total}}.",
      ),
      CHECK_DNS,
    ],
  },
  {
    written:
      "Reverse DNS named {{named}} of {{total}} before its {{limit}} time limit[; {{left}} never looked up][ (raise {{setting}} on the probe to allow longer)].",
    says: [DNS_NAMED, DNS_NOT_LOOKED_UP, DNS_ALLOW_LONGER],
  },
  {
    written:
      "Reverse DNS hit its {{limit}} limit after naming {{named}} of {{total}}.",
    says: [DNS_NAMED],
  },
  {
    written:
      "Reverse DNS hit its {{limit}} limit; {{left}} of {{total}} not looked up.",
    says: [DNS_LIMIT, DNS_NOT_LOOKED_UP],
  },
  {
    written:
      "Reverse DNS lookups failed for {{failed}} of {{total}}; hover the (i) beside an unnamed host for the reason, and rescan to try again.",
    says: [DNS_FAILED, HOVER_FOR_REASON],
  },
  {
    written:
      "Reverse DNS lookups failed for all {{total}}; hover the (i) beside an unnamed host for the reason, and rescan to try again.",
    says: [DNS_FAILED_FOR_EVERY_HOST, HOVER_FOR_REASON],
  },
  {
    written:
      "Reverse DNS lookups failed for the one host; hover the (i) beside an unnamed host for the reason, and rescan to try again.",
    says: [DNS_FAILED_FOR_EVERY_HOST, HOVER_FOR_REASON],
  },
  {
    written: "Reverse DNS failed for {{failed}} of {{total}}; rescan to retry.",
    says: [DNS_FAILED, HOVER_FOR_REASON],
  },
  {
    written: "Reverse DNS failed for all {{total}}; rescan to retry.",
    says: [DNS_FAILED_FOR_EVERY_HOST, HOVER_FOR_REASON],
  },
  {
    written: "Reverse DNS failed for the one host; rescan to retry.",
    says: [DNS_FAILED_FOR_EVERY_HOST, HOVER_FOR_REASON],
  },
  asWritten(NETBIOS_ON_GLOBAL_PROBE),
  {
    written: "NetBIOS skipped: this is a global probe.",
    says: [NETBIOS_ON_GLOBAL_PROBE],
  },
  {
    written:
      "NetBIOS lookups are capped at {{max}} per scan, so {{left}} not asked[ (raise {{setting}} on the probe to ask more)].",
    says: [NETBIOS_CAP, NETBIOS_NOT_ASKED, NETBIOS_ASK_MORE],
  },
  {
    written: "NetBIOS skipped {{left}} over its {{max}}-host cap.",
    says: [NETBIOS_CAP, NETBIOS_NOT_ASKED],
  },
  {
    written:
      "NetBIOS lookups did not run because the probe's UDP socket failed ({{reason}}).",
    says: [
      translationKey(
        "NetBIOS lookups did not run because the probe's UDP socket failed.",
      ),
      REASON,
    ],
  },
  {
    written:
      "NetBIOS lookups stopped because the probe's UDP socket failed ({{reason}})[ after naming {{named}}].",
    says: [
      translationKey(
        "NetBIOS lookups stopped because the probe's UDP socket failed.",
      ),
      REASON,
      NAMED_BEFORE,
    ],
  },
  {
    written: "NetBIOS socket failed ({{reason}}).",
    says: [
      translationKey("The probe's UDP socket for NetBIOS lookups failed."),
      REASON,
    ],
  },
  {
    written:
      "NetBIOS named {{named}} of {{total}} before its {{limit}} time limit[; {{left}} never queried].",
    says: [NETBIOS_NAMED, NETBIOS_NOT_QUERIED],
  },
  {
    written:
      "NetBIOS hit its {{limit}} limit after naming {{named}} of {{total}}.",
    says: [NETBIOS_NAMED],
  },
  {
    written:
      "NetBIOS hit its {{limit}} limit; {{left}} of {{total}} not queried.",
    says: [NETBIOS_LIMIT, NETBIOS_NOT_QUERIED],
  },

  // A scan that failed, in the probe's words.
  asWritten(
    translationKey(
      "This scan has no SNMP credentials to try. Edit the scan and add at least one set, or choose ICMP to run it as a ping sweep.",
    ),
  ),
  asWritten(
    translationKey(
      "This scan checks ICMP only, but this probe could not send ICMP echo requests at all, so it has no way to find anything. The probe needs the ping program, and either the NET_RAW capability or a net.ipv4.ping_group_range that includes its user. OneUptime's own compose file and Helm chart see to that, so this usually means a hardened runtime took it away, or a custom probe image left iputils-ping out. Edit the scan and pick SNMP if this probe cannot be given ICMP at all.",
    ),
  ),
  asWritten(translationKey("Ping reported: {{output}}")),
  asWritten(
    translationKey(
      "The sweep of {{target}} did not finish within {{minutes}} minutes and was abandoned. Narrow the scan target, or raise PROBE_DISCOVERY_SCAN_TIMEOUT_IN_MS on the probe if this range legitimately needs longer.",
    ),
  ),
  asWritten(
    translationKey(
      "The probe could not finish this scan. The probe's log says why.",
    ),
  ),

  // The probe's refusal, and the server's.
  {
    written:
      "Network discovery scans are not allowed on multi-tenant global probes. Select a private probe deployed on the target network instead.",
    says: [DISCOVERY_SCAN_HOSTED_PROBE_REFUSAL],
  },
  asWritten(DISCOVERY_SCAN_HOSTED_PROBE_REFUSAL),

  // A scan no probe has reported on, in the server's words.
  asWritten(
    translationKey(
      "Settings changed, so this scan is queued to run again. The hosts the previous run found have been cleared - they described settings this scan no longer has.",
    ),
  ),
  asWritten(
    translationKey(
      "The probe reported nothing about this scan for {{hours}} hours - not even progress - so it may have gone offline mid-scan. Any hosts below are the ones it had already found and sent.",
    ),
  ),
  asWritten(NOT_CONNECTED),
  asWritten(
    translationKey(
      "Not started yet: The assigned probe is not connected to OneUptime, so it has not picked this scan up.",
    ),
  ),
  {
    written: "It was last seen {{time}}.",
    says: [translationKey("The probe was last seen {{time}}.")],
  },
  {
    written: "It has never connected.",
    says: [translationKey("The probe has never connected.")],
  },
  asWritten(
    translationKey(
      "The scan will run on its own as soon as the probe reconnects.",
    ),
  ),
  asWritten(NOT_CLAIMED),
  asWritten(
    translationKey(
      "Check that the probe is running a version that supports network discovery, and that it can reach the probe-ingest endpoint. The scan will run on its own once the probe starts claiming scans again.",
    ),
  ),
];

/*
 * THE VALUES.
 */

interface ScanValue {
  // What it looks like in the line.
  pattern: string;
  word: (text: string, translator: Translator) => string;
}

const NOT_A_DIGIT: RegExp = /\D/g;

function toNumber(text: string): number {
  return Number(text.replace(NOT_A_DIGIT, ""));
}

/*
 * "254", "1,024 hosts", "1 was": a count, with the noun and the verb that
 * agree with it. A probe before 19.0.0 wrote "12 host(s)".
 */
const COUNT: ScanValue = {
  pattern: "\\d[\\d,]*(?: host(?:s|\\(s\\))?)?(?: (?:was|were))?",
  word: (text: string, translator: Translator): string => {
    return translator.formatNumber(toNumber(text));
  },
};

// A name or an error, as it is.
const TEXT: ScanValue = {
  pattern: ".+?",
  word: (text: string): string => {
    return text;
  },
};

const FULL_STOP_AT_END: RegExp = /\.$/;

const MINUTES: RegExp = /(\d+)m/;
const SECONDS: RegExp = /(\d+)s/;

// "250ms", "54s", "4m 35s", "10m".
function wordDuration(text: string, translator: Translator): string {
  if (text.endsWith("ms")) {
    return formatMilliseconds(translator, toNumber(text));
  }

  const minutes: string | undefined = MINUTES.exec(text)?.[1];
  const seconds: string | undefined = SECONDS.exec(text)?.[1];

  return formatCompactDuration(translator, {
    ...(minutes ? { minutes: Number(minutes) } : {}),
    ...(seconds ? { seconds: Number(seconds) } : {}),
  });
}

const TIME_UNIT: RegExp = /minute|hour|day|month|year/;

// "6 hours ago", "a day ago".
function wordTimeAgo(text: string, translator: Translator): string {
  return (
    formatRelativeAmount({
      count: toNumber(text) || 1,
      unit: TIME_UNIT.exec(text)?.[0] as RelativeDateUnit,
      isFuture: false,
      locale: translator.language,
    }) || text
  );
}

const NAMES_LEFT_OUT: RegExp = / and (\d+) more$/;

// "Core, Branch and 8 more": the names, and how many the line had no room for.
function wordNames(text: string, translator: Translator): string {
  const leftOut: RegExpExecArray | null = NAMES_LEFT_OUT.exec(text);

  if (!leftOut) {
    return text;
  }

  return translator.translatePlural(
    {
      one: "{{names}} and {{count}} more",
      other: "{{names}} and {{count}} more",
    },
    Number(leftOut[1]),
    { names: text.slice(0, leftOut.index) },
  );
}

const ON_HOSTS: RegExp = / on (\d[\d,]*)(?=, | and \d+ more$|$)/g;

// "Core on 1,200, Branch on 3": each name, and how many hosts answered it.
function wordCredentials(text: string, translator: Translator): string {
  return wordNames(
    text.replace(ON_HOSTS, (_match: string, count: string): string => {
      return ` (${translator.formatNumber(toNumber(count))})`;
    }),
    translator,
  );
}

// Every other value is a COUNT.
const VALUES: Readonly<Record<string, ScanValue>> = {
  credentials: { pattern: TEXT.pattern, word: wordCredentials },
  // With its own end mark: a full stop is the sentence's.
  error: {
    pattern: ".+?[.!?\\u2026]",
    word: (text: string): string => {
      return text.replace(FULL_STOP_AT_END, "");
    },
  },
  limit: { pattern: "\\d+(?:ms|s|m(?: \\d+s)?)", word: wordDuration },
  names: { pattern: TEXT.pattern, word: wordNames },
  // To the end of the line.
  output: { pattern: ".+", word: TEXT.word },
  // A port is an identifier: in the digits a firewall's rule has.
  ports: {
    pattern: "\\d+(?:, \\d+)*",
    word: (text: string, translator: Translator): string => {
      return formatList(text.split(", "), translator);
    },
  },
  probe: TEXT,
  reason: TEXT,
  setting: { pattern: "PROBE_[A-Z_]+", word: TEXT.word },
  target: TEXT,
  time: {
    pattern: "(?:an?|\\d+)\\s(?:minute|hour|day|month|year)s? ago",
    word: wordTimeAgo,
  },
};

/*
 * THE READING: sentence by sentence, from the start of the line.
 */

interface ReadableSentence extends ScanSentence {
  // The sentence where the reading stands, up to a space or the line's end.
  pattern: RegExp;
  // Its values' names, in the order of the pattern's groups.
  names: ReadonlyArray<string>;
  // The text before its first value.
  opening: string;
}

const PARTS: RegExp = /(\{\{\w+\}\}|\[|\])/;

function readable(sentence: ScanSentence): ReadableSentence {
  const names: ReadonlyArray<string> = getTemplatePlaceholders(
    sentence.written,
  );
  const pattern: string = sentence.written
    .split(PARTS)
    .map((part: string): string => {
      if (part === "[") {
        return "(?:";
      }

      if (part === "]") {
        return ")?";
      }

      const name: string | undefined = getTemplatePlaceholders(part)[0];

      return name ? `(${(VALUES[name] || COUNT).pattern})` : escapeRegExp(part);
    })
    .join("");

  return {
    ...sentence,
    pattern: new RegExp(`${pattern}(?= |$)`, "y"),
    names: names,
    opening: sentence.written.split("{{", 1)[0] || "",
  };
}

const READABLE_SENTENCES: ReadonlyArray<ReadableSentence> =
  DISCOVERY_SCAN_SENTENCES.map(readable);

interface ScanReading {
  says: ReadonlyArray<string>;
  values: Record<string, string>;
  // Where the line goes on.
  end: number;
}

// The known sentence at `start`, or null.
function readKnownSentence(line: string, start: number): ScanReading | null {
  for (const sentence of READABLE_SENTENCES) {
    sentence.pattern.lastIndex = start;

    const match: RegExpExecArray | null = sentence.pattern.exec(line);

    if (!match) {
      continue;
    }

    const values: Record<string, string> = {};

    sentence.names.forEach((name: string, index: number): void => {
      const value: string | undefined = match[index + 1];

      if (value !== undefined) {
        values[name] = value;
      }
    });

    return {
      says: sentence.says.filter((key: string): boolean => {
        return getTemplatePlaceholders(key).every((name: string): boolean => {
          return values[name] !== undefined;
        });
      }),
      values: values,
      end: start + match[0].length,
    };
  }

  return null;
}

const CUT: string = "\u2026";

// The probe leaves a sentence it cuts at least 19 characters (MIN_CUT_SENTENCE_LEN).
const SHORTEST_CUT: number = 19;

/*
 * The sentence at `start` that the probe cut off with "…", for the 500
 * characters of the line, or null. Its last value is read as far as it goes
 * ("Answered by credentials: Core on 12, Bra…"). A sentence without a value,
 * such as what to check when nothing answered, is known by how it starts.
 */
function readCutSentence(line: string, start: number): ScanReading | null {
  const cutAt: number = line.indexOf(CUT, start);

  if (cutAt === -1) {
    return null;
  }

  const end: number = cutAt + CUT.length;
  const whole: string = `${line.slice(start, end)}.`;
  const reading: ScanReading | null = readKnownSentence(whole, 0);

  if (reading && reading.end === whole.length) {
    return { ...reading, end: end };
  }

  const cut: string = line.slice(start, cutAt);

  if (cut.length < SHORTEST_CUT) {
    return null;
  }

  const sentence: ReadableSentence | undefined = READABLE_SENTENCES.find(
    (candidate: ReadableSentence): boolean => {
      return (
        (candidate.opening.startsWith(cut) ||
          (candidate.opening.length >= SHORTEST_CUT &&
            cut.startsWith(candidate.opening))) &&
        candidate.says.every((key: string): boolean => {
          return getTemplatePlaceholders(key).length === 0;
        })
      );
    },
  );

  return sentence ? { says: sentence.says, values: {}, end: end } : null;
}

const SENTENCE_END: RegExp = /[.!?\u2026](?= )/g;

// Where the sentence at `start` ends, for one that is not in the table.
function endOfSentence(line: string, start: number): number {
  SENTENCE_END.lastIndex = start;

  const match: RegExpExecArray | null = SENTENCE_END.exec(line);

  return match ? match.index + 1 : line.length;
}

// A value that ends in an end mark of its own ("Bra…") has no full stop after it.
const STOP_AFTER_END_MARK: RegExp = /([!?\u2026]\u2069?)[.。।]/g;

function wordReading(reading: ScanReading, translator: Translator): string {
  const values: TemplateValues = {};

  for (const name of Object.keys(reading.values)) {
    const text: string = reading.values[name] as string;

    values[name] = composedValue((sentence: Translator): string => {
      return (VALUES[name] || COUNT).word(text, sentence);
    });
  }

  return joinSentences(
    reading.says.map((key: string): string => {
      return translator
        .translateTemplate(key, values, { setsValuesApart: true })
        .replace(STOP_AFTER_END_MARK, "$1");
    }),
  );
}

/**
 * A discovery scan's `statusMessage` in the reader's words, for the page
 * alone: a value is set apart from its sentence where it could move the words
 * around it. In English it is the line as it was written.
 */
export function wordDiscoveryScanMessage(
  message: string,
  translator: Translator,
): string {
  if (translator.language === DEFAULT_LANGUAGE) {
    return message;
  }

  const line: string = message.trim();
  const sentences: Array<string> = [];
  let at: number = 0;

  while (at < line.length) {
    const reading: ScanReading | null =
      readKnownSentence(line, at) || readCutSentence(line, at);

    if (reading) {
      sentences.push(wordReading(reading, translator));
      at = reading.end;
    } else {
      const end: number = endOfSentence(line, at);

      sentences.push(
        setApartInSentence(
          line.slice(at, end),
          getReadingDirection(translator.language),
        ),
      );
      at = end;
    }

    while (line[at] === " ") {
      at += 1;
    }
  }

  return joinSentences(sentences);
}
