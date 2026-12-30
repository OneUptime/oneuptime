import {
  createTranslator,
  DEFAULT_LANGUAGE,
  getTemplatePlaceholders,
  Translator,
} from "../../../Types/Translator";
import {
  DISCOVERY_SCAN_SENTENCES,
  ScanSentence,
  wordDiscoveryScanMessage,
} from "../../../Utils/NetworkDiscovery/DiscoveryScanMessage";
import {
  DASHBOARD_LANGUAGES,
  dashboardTranslator,
  isWordedInDashboardLocale,
} from "../../Helpers/DashboardLocales";
import { describe, expect, test } from "@jest/globals";

/*
 * THE LINE UNDER A DISCOVERY SCAN, IN THE READER'S LANGUAGE (issue #22199).
 *
 * The probe and the server write it in English, and the page reads it back.
 * The lines below are the ones the probe's own tests expect
 * (rust/crates/ou-probe/src/discovery/status_message_tests.rs).
 */

const ENGLISH: Translator = createTranslator(undefined, DEFAULT_LANGUAGE);

// Says each sentence as <its key>, with German numbers: what was not read stands bare.
const MARKED: Translator = createTranslator((key: string): string => {
  return `<${key}>`;
}, "de");

function marked(line: string): string {
  return wordDiscoveryScanMessage(line, MARKED);
}

const SWEPT: string =
  "Swept 15,360 hosts: 4,000 answered ICMP ping, 1,200 answered SNMP.";
const SWEPT_SAID: string =
  "<Hosts swept: 15.360.> <Answered ICMP ping: 4.000.> <Answered SNMP: 1.200.>";

describe("the line under a discovery scan (#22199)", () => {
  test("in English it is the line as it was written", () => {
    const line: string = `${SWEPT} Reverse DNS hit its 20m limit; 2 of 12 hosts not looked up. …`;

    expect(wordDiscoveryScanMessage(line, ENGLISH)).toBe(line);
    expect(wordDiscoveryScanMessage(` ${line} `, ENGLISH)).toBe(` ${line} `);
  });

  test("an empty line stays empty", () => {
    expect(marked("")).toBe("");
    expect(marked("  ")).toBe("");
  });

  test.each([
    ["what answered", SWEPT, SWEPT_SAID],
    [
      "one host",
      "Swept 1 host: 1 answered ICMP ping, 1 answered SNMP.",
      "<Hosts swept: 1.> <Answered ICMP ping: 1.> <Answered SNMP: 1.>",
    ],
    [
      "a probe that cannot ping first",
      "Swept 254 hosts via SNMP (ICMP pre-sweep unavailable on this probe): 3 answered SNMP.",
      "<Hosts swept: 254.> <The ICMP pre-sweep is unavailable on this probe, so every address is probed over SNMP.> <Answered SNMP: 3.>",
    ],
    [
      "a ping sweep",
      "Swept 254 hosts with ICMP ping only (Scan method is ICMP, so no SNMP): 12 answered ping.",
      "<Hosts swept: 254.> <The scan method is ICMP, so SNMP was not asked.> <Answered ICMP ping: 12.>",
    ],
    [
      "a network that filters ICMP",
      "No host answered SNMP among those that replied to ICMP, so all 4,094 ICMP-silent hosts were probed over SNMP as well (ICMP is likely filtered on this network).",
      "<No host answered SNMP among those that replied to ICMP, so all 4.094 ICMP-silent hosts were probed over SNMP as well (ICMP is likely filtered on this network).>",
    ],
    [
      "an SNMP error",
      "3 hosts replied with an SNMP error rather than silence; most common: Authentication failure.",
      "<Hosts that replied with an SNMP error rather than silence: 3. Most common error: Authentication failure.>",
    ],
    [
      "the same from an older probe",
      "Swept 15360 hosts: 2906 answered ICMP ping, 2888 answered SNMP. 12 host(s) replied with an SNMP error rather than silence; most common: Authentication failure (incorrect password, community or key).",
      "<Hosts swept: 15.360.> <Answered ICMP ping: 2.906.> <Answered SNMP: 2.888.> <Hosts that replied with an SNMP error rather than silence: 12. Most common error: Authentication failure (incorrect password, community or key).>",
    ],
    [
      "credentials, some of them left out",
      "Answered by credentials: Core, west on 1,200, Branch on 3 and 2 more. No host answered: Access, Printers.",
      "<Answered by credentials: <Core, west (1.200), Branch (3) and 2 more>.> <Credentials no host answered: Access, Printers.>",
    ],
    [
      "ports, in the digits of a firewall's rule",
      "Nothing answered SNMP on ports 161, 1161. Check that this probe can reach the range, that UDP/161, 1161 is permitted to it, and that the devices' SNMP ACL allows the probe's IP address.",
      "<Nothing answered SNMP on port 161, 1161.> <Check that this probe can reach the range, that UDP is permitted to it on the SNMP port, and that the devices' SNMP ACL allows the probe's IP address.>",
    ],
  ])("a finished sweep: %s", (_what: string, line: string, said: string) => {
    expect(marked(line)).toBe(said);
  });

  test.each([
    [
      "the time ran out",
      "Reverse DNS named 900 of 4,000 hosts before its 4m 35s time limit; 2,100 were never looked up (raise PROBE_DISCOVERY_REVERSE_DNS_BUDGET_IN_MS on the probe to allow longer).",
      "<Reverse DNS named 900 of 4.000 hosts before its time limit (<4m 35s>).> <Hosts it did not look up: 2.100 of 4.000.> <To allow longer, raise PROBE_DISCOVERY_REVERSE_DNS_BUDGET_IN_MS on the probe.>",
    ],
    [
      "the time ran out with the last host, and cannot be raised",
      "Reverse DNS named 9 of 12 hosts before its 20m time limit.",
      "<Reverse DNS named 9 of 12 hosts before its time limit (<20m>).>",
    ],
    [
      "the same in short",
      "Reverse DNS hit its 20m limit; 2 of 12 hosts not looked up.",
      "<Reverse DNS reached its time limit (<20m>).> <Hosts it did not look up: 2 of 12.>",
    ],
    [
      "no answers, with the reason",
      "Reverse DNS lookups from this probe got no answers (Connection refused), so none of the 4,096 hosts got a reverse DNS name - check the probe's DNS resolver and the reverse DNS zone for this range.",
      "<Reverse DNS lookups from this probe got no answers.> <Reason: Connection refused.> <No host got a reverse DNS name.> <Check the probe's DNS resolver and the reverse DNS zone for this range.>",
    ],
    [
      "no answers, and no reason given",
      "Reverse DNS lookups from this probe got no answers, so the one host got no reverse DNS name - check the probe's DNS resolver and the reverse DNS zone for this range.",
      "<Reverse DNS lookups from this probe got no answers.> <No host got a reverse DNS name.> <Check the probe's DNS resolver and the reverse DNS zone for this range.>",
    ],
    [
      "names from the hosts file alone",
      "Reverse DNS lookups from this probe got no answers (It did not answer in time), so only the 3 of 12 hosts listed in the probe's hosts file got a reverse DNS name - check the probe's DNS resolver and the reverse DNS zone for this range.",
      "<Reverse DNS lookups from this probe got no answers.> <Reason: It did not answer in time.> <Hosts that got a name from the probe's hosts file: 3 of 12.> <Check the probe's DNS resolver and the reverse DNS zone for this range.>",
    ],
    [
      "failed lookups",
      "Reverse DNS lookups failed for all 2 hosts; hover the (i) beside an unnamed host for the reason, and rescan to try again.",
      "<Reverse DNS lookups failed for every host.> <Hover the (i) beside an unnamed host for the reason, and rescan to try again.>",
    ],
    [
      "a probe that asks fewer hosts than answered",
      "NetBIOS lookups are capped at 2,000 hosts per scan, so 1 host was not asked (raise PROBE_DISCOVERY_NETBIOS_MAX_HOSTS on the probe to ask more).",
      "<NetBIOS lookups are capped at 2.000 hosts per scan.> <Hosts it did not ask: 1.> <To ask more, raise PROBE_DISCOVERY_NETBIOS_MAX_HOSTS on the probe.>",
    ],
    [
      "the same in short",
      "NetBIOS skipped 1,500 hosts over its 2,000-host cap.",
      "<NetBIOS lookups are capped at 2.000 hosts per scan.> <Hosts it did not ask: 1.500.>",
    ],
    [
      "a socket that failed on the way",
      "NetBIOS lookups stopped because the probe's UDP socket failed (The UDP socket did not bind in time) after naming 12 hosts.",
      "<NetBIOS lookups stopped because the probe's UDP socket failed.> <Reason: The UDP socket did not bind in time.> <Hosts named before that: 12.>",
    ],
    [
      "a global probe",
      "NetBIOS skipped: this is a global probe.",
      "<NetBIOS names were not looked up: this is a global probe, and global probes never send NetBIOS queries.>",
    ],
  ])(
    "why hosts have no name: %s",
    (_what: string, line: string, said: string) => {
      expect(marked(line)).toBe(said);
    },
  );

  test.each([
    [
      "Checking ping reachability (12 of 15,360). 12 answered ICMP ping (Scan method is ICMP, so no SNMP).",
      "<Checking ping reachability (12 of 15.360).> <Answered ICMP ping: 12.> <The scan method is ICMP, so SNMP was not asked.>",
    ],
    [
      "Checking SNMP credentials (12 of 15,360). the ICMP pre-sweep is unavailable on this probe, so every address is being probed over SNMP, 3 answered SNMP.",
      "<Checking SNMP credentials (12 of 15.360).> <The ICMP pre-sweep is unavailable on this probe, so every address is probed over SNMP.> <Answered SNMP: 3.>",
    ],
    [
      "Scan started. Waiting for the first progress update.",
      "<Scan started. Waiting for the first progress update.>",
    ],
  ])("a sweep under way: %s", (line: string, said: string) => {
    expect(marked(line)).toBe(said);
  });

  test("a scan no probe has taken, with the probe's name and when it was last seen", () => {
    expect(
      marked(
        'Not started yet: Probe "Branch. Probe 2" is not connected to OneUptime, so it has not picked this scan up. It was last seen 6 hours ago. The scan will run on its own as soon as the probe reconnects.',
      ),
    ).toBe(
      '<Not started yet: Probe "Branch. Probe 2" is not connected to OneUptime, so it has not picked this scan up.> <The probe was last seen vor 6\u00A0Stunden.> <The scan will run on its own as soon as the probe reconnects.>',
    );
  });

  describe("a line that was too long, which the probe cut with …", () => {
    test("a cut value is read as far as it goes", () => {
      expect(marked(`${SWEPT} Answered by credentials: Core on 12, Bra…`)).toBe(
        `${SWEPT_SAID} <Answered by credentials: Core (12), Bra…>`,
      );
      expect(marked(`${SWEPT} No host answered: Access, Pri…`)).toBe(
        `${SWEPT_SAID} <Credentials no host answered: Access, Pri…>`,
      );
    });

    test("an error that was cut ends its own sentence, and not the next one", () => {
      expect(
        marked(
          "3 hosts replied with an SNMP error rather than silence; most common: Not in time window… NetBIOS skipped: this is a global probe.",
        ),
      ).toBe(
        "<Hosts that replied with an SNMP error rather than silence: 3. Most common error: Not in time window…> <NetBIOS names were not looked up: this is a global probe, and global probes never send NetBIOS queries.>",
      );
    });

    test("advice that was cut is said whole", () => {
      expect(
        marked(
          "Check that this probe can reach the range, that UDP/161, 1161 is per…",
        ),
      ).toBe(
        "<Check that this probe can reach the range, that UDP is permitted to it on the SNMP port, and that the devices' SNMP ACL allows the probe's IP address.>",
      );
      expect(marked("Nothing answered ICMP ping. Check that this pr…")).toBe(
        "<Nothing answered ICMP ping. Check that this probe can reach the range and that ICMP echo is permitted to it. Hosts that drop ping - Windows hosts do by default, and management VLANs often do - cannot be found by an ICMP-only scan; switch the scan to SNMP if you expect managed devices.>",
      );
    });

    test("… for the sentences that had no room stays", () => {
      expect(
        marked(`${SWEPT} NetBIOS skipped 1 host over its 2,000-host cap. …`),
      ).toBe(
        `${SWEPT_SAID} <NetBIOS lookups are capped at 2.000 hosts per scan.> <Hosts it did not ask: 1.> …`,
      );
    });

    test("too little of a sentence is shown as it is", () => {
      expect(marked("Check that this…")).toBe("Check that this…");
    });
  });

  test("a sentence the page does not know stays as it was written, and those around it are read", () => {
    expect(
      marked(`Something new, at 10.0.0.1. ${SWEPT} Older probes said this.`),
    ).toBe(`Something new, at 10.0.0.1. ${SWEPT_SAID} Older probes said this.`);
  });
});

/*
 * THE TABLE.
 */

// A value as the probe writes it. Every other one is a count.
const SAMPLES: Readonly<Record<string, string>> = {
  credentials: "Core on 12, Branch on 3",
  error: "Authentication failure.",
  limit: "4m 35s",
  names: "Access, Printers",
  output: "ping: socket: Operation not permitted",
  ports: "161, 1161",
  probe: "Branch",
  reason: "Connection refused",
  setting: "PROBE_DISCOVERY_NETBIOS_MAX_HOSTS",
  target: "10.0.0.0/20",
  time: "6 hours ago",
};

function filled(sentence: string): string {
  return sentence.replace(
    /\{\{(\w+)\}\}/g,
    (_placeholder: string, name: string): string => {
      return SAMPLES[name] || "1,024 hosts";
    },
  );
}

const WRITTEN: Array<[string, ScanSentence]> = DISCOVERY_SCAN_SENTENCES.map(
  (sentence: ScanSentence): [string, ScanSentence] => {
    return [sentence.written, sentence];
  },
);

function keysSaid(line: string): Array<string> {
  const keys: Array<string> = [];

  wordDiscoveryScanMessage(
    line,
    createTranslator((key: string): string => {
      keys.push(key);

      return key;
    }, "de"),
  );

  return keys;
}

describe("the sentences the page reads (#22199)", () => {
  test.each(WRITTEN)(
    "is read as itself, and not as an earlier one: %s",
    (written: string, sentence: ScanSentence) => {
      const whole: string = filled(written.replace(/[[\]]/g, ""));

      expect(keysSaid(whole)).toEqual(
        expect.arrayContaining([...sentence.says]),
      );
      expect(marked(whole)).toMatch(/^<.*>$/);
    },
  );

  test.each(WRITTEN)(
    "is read without what may be missing, and says nothing about it: %s",
    (written: string, sentence: ScanSentence) => {
      const short: string = written.replace(/\[[^\]]*\]/g, "");
      const said: Array<string> = keysSaid(filled(short));
      const values: Array<string> = getTemplatePlaceholders(short);

      for (const key of sentence.says) {
        expect({ key: key, isSaid: said.includes(key) }).toEqual({
          key: key,
          isSaid: getTemplatePlaceholders(key).every((name: string) => {
            return values.includes(name);
          }),
        });
      }
    },
  );

  test("every sentence said is worded in every language", () => {
    const english: Array<string> = [];

    for (const language of DASHBOARD_LANGUAGES) {
      for (const sentence of DISCOVERY_SCAN_SENTENCES) {
        for (const key of sentence.says) {
          if (!isWordedInDashboardLocale(key, language)) {
            english.push(`${language}: ${key}`);
          }
        }
      }
    }

    expect(english).toEqual([]);
  });
});

/*
 * THE LINE IN REAL LANGUAGES.
 */

describe("the line as it is read (#22199)", () => {
  const NO_ANSWERS: string =
    "Swept 4,096 hosts: 12 answered ICMP ping, 0 answered SNMP. Reverse DNS lookups from this probe got no answers (Connection refused), so none of the 12 hosts got a reverse DNS name - check the probe's DNS resolver and the reverse DNS zone for this range.";

  test.each([
    [
      "de",
      "Durchsuchte Hosts: 4.096. Antworten auf ICMP-Ping: 12. Antworten auf SNMP: 0. Reverse-DNS-Abfragen dieser Sonde blieben ohne Antwort. Grund: Connection refused. Kein Host hat einen Reverse-DNS-Namen erhalten. Prüfen Sie den DNS-Resolver der Sonde und die Reverse-DNS-Zone für diesen Bereich.",
    ],
    // No space between two Chinese sentences.
    [
      "zh-CN",
      "已扫描的主机：4,096 台。响应 ICMP ping：12 台。响应 SNMP：0 台。此探测器的反向 DNS 查询没有得到响应。原因：Connection refused。没有主机获得反向 DNS 名称。请检查探测器的 DNS 解析器以及此范围的反向 DNS 区域。",
    ],
    // Persian digits, and each value set apart from the words around it.
    [
      "fa",
      "میزبان‌های بررسی‌شده: \u2068۴٬۰۹۶\u2069. پاسخ به پینگ ICMP: \u2068۱۲\u2069. پاسخ به SNMP: \u2068۰\u2069. جستجوهای DNS معکوس این پراب پاسخی نگرفت. دلیل: \u2068Connection refused\u2069. هیچ میزبانی از DNS معکوس نام نگرفت. حل‌کننده DNS پراب و ناحیه DNS معکوس این بازه را بررسی کنید.",
    ],
  ])("why no host has a name, in %s", (language: string, said: string) => {
    expect(
      wordDiscoveryScanMessage(NO_ANSWERS, dashboardTranslator(language)),
    ).toBe(said);
  });

  test("a scan that waits for its probe, and how long ago the probe was seen, in French", () => {
    expect(
      wordDiscoveryScanMessage(
        'Not started yet: Probe "Branch" is not connected to OneUptime, so it has not picked this scan up. It was last seen 6 hours ago.',
        dashboardTranslator("fr"),
      ).replace(/\s/g, " "),
    ).toBe(
      "Pas encore démarrée : la sonde « Branch » n'est pas connectée à OneUptime et n'a donc pas pris cette analyse. La sonde a été vue pour la dernière fois il y a 6 heures.",
    );
  });
});
