import { CROWDSEC } from "./IntegrationsDocsPages";
import { DocsFence, scanMarkdown } from "./DocsContentSupport";
import {
  bold,
  englishPage,
  englishSection,
  readRepoFile,
  tableWithHeader,
} from "./InventoryAndApiDocsSupport";
import {
  FakePeer,
  definitionOf,
  fakePeer,
  fieldsOf,
  firstCellNames,
  json,
} from "./SecurityConnectionsDocsSupport";
import SecurityEventConnection from "Common/Models/DatabaseModels/SecurityEventConnection";
import {
  DataSourceHttpRequest,
  DataSourceHttpResponse,
} from "Common/Server/Utils/DataSource/HttpFetch";
import {
  CROWDSEC_RENEW_WHEN_LEFT_IN_MS,
  CROWDSEC_UNTIL_LIFTED_IN_MS,
} from "Common/Server/Utils/SecurityBlocklist/Destinations/CrowdSecBlockDestination";
import {
  SECURITY_BLOCKLIST_FIRST_RETRY_IN_MS,
  SECURITY_BLOCKLIST_LONGEST_RETRY_IN_MS,
  SECURITY_BLOCKLIST_READ_BACK_INTERVAL_IN_MS,
} from "Common/Server/Utils/SecurityBlocklist/SecurityBlocklistReconciler";
import CrowdSecConnector, {
  CrowdSecLapiSettings,
  doesCrowdSecSignInWithCertificate,
} from "Common/Server/Utils/SecurityEvent/Connectors/CrowdSec/CrowdSecConnector";
import CrowdSecOwnAddressBans, {
  getCrowdSecOwnAddressTitle,
} from "Common/Server/Utils/SecurityEvent/Connectors/CrowdSec/CrowdSecOwnAddressBans";
import { SecurityDetectionSignal } from "Common/Server/Utils/SecurityCase/SecurityCaseIngest";
import { SecurityConnectorSettings } from "Common/Server/Utils/SecurityEvent/Connectors/Types";
import SecurityEventConnectionTester from "Common/Server/Utils/SecurityEvent/Connectors/SecurityEventConnectionTester";
import { CROWDSEC_LOGIN_HINTS } from "Common/Server/Utils/SecurityEvent/Response/CrowdSecLapiClient";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import { SecurityConnectorCheck } from "Common/Types/SecurityEvent/Connectors/ConnectorDiagnostics";
import { SECURITY_EVENTS_INGEST_PATH } from "Common/Types/SecurityEvent/Connectors/PushedConnectionAddress";
import {
  BLOCK_INDICATORS_KEY,
  ConnectorField,
} from "Common/Types/SecurityEvent/Connectors/SecurityEventConnectorCatalog";
import SecurityEventConnectorProvider from "Common/Types/SecurityEvent/Connectors/SecurityEventConnectorProvider";
import {
  CROWDSEC_BEHAVIOR_SEVERITY,
  CrowdSecBehavior,
} from "Common/Types/SecurityEvent/CrowdSec/CrowdSecBehavior";
import {
  CROWDSEC_DECISION_BAN,
  CROWDSEC_DECISION_CAPTCHA,
  CROWDSEC_ONEUPTIME_ORIGIN,
  CROWDSEC_ONEUPTIME_SCENARIO,
  CrowdSecScope,
  toCrowdSecAsValue,
} from "Common/Types/SecurityEvent/CrowdSec/CrowdSecDecisions";
import {
  CROWDSEC_OWN_ADDRESS_ATTRIBUTE,
  getCrowdSecAllowlistAddCommand,
  getCrowdSecAllowlistCreateCommand,
  getCrowdSecLiftCommand,
} from "Common/Types/SecurityEvent/CrowdSec/CrowdSecOwnAddress";
import {
  CROWDSEC_HELD_AS_TOOLTIPS,
  CROWDSEC_NOT_HELD_SENTENCES,
  CrowdSecHeldAs,
} from "Common/Types/SecurityBlocklist/CrowdSecBlocking";
import { SecurityProtectedAddressSource } from "Common/Types/SecurityBlocklist/SecurityProtectedAddress";
import { ACTION_LIFT_CROWDSEC_BAN } from "Common/Utils/SecurityCase/ResponsePlan/ResponsePlanWords";
import {
  CROWDSEC_NOTIFICATION_FILE,
  CROWDSEC_PROFILES_FILE,
  CROWDSEC_PROFILE_NOTIFICATIONS,
  CROWDSEC_RELOAD_COMMAND,
  CROWDSEC_TEST_COMMAND,
  getCrowdSecAlertsAddress,
  getCrowdSecNotificationYaml,
} from "Common/Types/SecurityEvent/CrowdSec/CrowdSecNotification";
import NormalizedSecurityEvent from "Common/Types/SecurityEvent/NormalizedSecurityEvent";
import OcsfSeverity from "Common/Types/SecurityEvent/OcsfSeverity";
import { THREAT_INTEL_POLL_INTERVAL_MAX_IN_MINUTES } from "Common/Types/SecurityEvent/ThreatIntelConstants";
import CrowdSecNormalizer, {
  CROWDSEC_EVENTS_KEPT_WHOLE,
} from "Common/Utils/SecurityEvent/Connectors/CrowdSecNormalizer";
import CrowdSecDecisionStream, {
  CROWDSEC_BOUNCER_KEY_HINT,
  CROWDSEC_DECISION_STREAM_PATH,
  getCrowdSecDecisionStreamUrl,
} from "Common/Server/Utils/SecurityEvent/ThreatIntel/CrowdSecDecisionStream";
import ThreatIntelFeedType, {
  THREAT_INTEL_CROWDSEC_ADD_BOUNCER_COMMAND,
  THREAT_INTEL_CROWDSEC_DEFAULT_POLL_INTERVAL_IN_MINUTES,
  THREAT_INTEL_CROWDSEC_FULL_READ_INTERVAL_IN_HOURS,
  getThreatIntelFeedTypeDefinition,
} from "Common/Types/SecurityEvent/ThreatIntelFeedType";
import IndicatorListParser from "Common/Utils/SecurityEvent/ThreatIntel/IndicatorListParser";
import { afterAll, beforeAll, describe, expect, it } from "@jest/globals";
import { execFileSync } from "child_process";
import { X509Certificate } from "crypto";
import fs from "fs";
import os from "os";
import path from "path";

/*
 * The CrowdSec page (#11158), held to the product: the connection's
 * settings, the notification Send alerts hands out, the checks a test
 * runs, how an alert is read, how a ban is made and ends, and how a
 * threat intel feed reads CrowdSec's decisions (#11521) and its blocklists.
 * CrowdSec sends its alerts, so the facts every polled connection page
 * shares (SecurityConnectionsDocsFacts' CONNECTION_PAGES) are not this
 * page's.
 */

const DAY_IN_MS: number = 24 * 60 * 60 * 1000;
const DASHBOARD: string = "App/FeatureSet/Dashboard/src";

function page(): string {
  return englishPage(CROWDSEC);
}

function fences(): Array<DocsFence> {
  return scanMarkdown(page()).fences;
}

function fenceWithInfo(info: string): DocsFence {
  const fence: DocsFence | undefined = fences().find(
    (candidate: DocsFence): boolean => {
      return candidate.info === info;
    },
  );

  if (!fence) {
    throw new Error(`The CrowdSec page has no \`\`\`${info} block`);
  }

  return fence;
}

function bashCommands(): Array<string> {
  return fences()
    .filter((fence: DocsFence): boolean => {
      return fence.lang === "bash";
    })
    .map((fence: DocsFence): string => {
      return fence.code.trim();
    });
}

/*
 * A Local API that answers every call a test makes: up, signing the
 * machine in, holding no allowlist and no ban of OneUptime's.
 */
function answeringLapi(request: DataSourceHttpRequest): DataSourceHttpResponse {
  const url: string = String(request.url);

  if (url.endsWith("/health")) {
    return json(200, { status: "up" });
  }

  if (url.endsWith("/v1/watchers/login")) {
    return json(200, {
      code: 200,
      expire: "2026-11-28T11:00:00Z",
      token: "lapi-session-token",
    });
  }

  return json(200, []);
}

describe("the CrowdSec page's connection", () => {
  it("names every setting of the connection, as the catalog titles it, in its settings table", () => {
    const rows: Array<Array<string>> = tableWithHeader(page(), "Setting");

    expect(
      rows.map((row: Array<string>): string => {
        return row[0] as string;
      }),
    ).toEqual(
      fieldsOf(SecurityEventConnectorProvider.CrowdSec).map(
        (field: ConnectorField): string => {
          return bold(field.title);
        },
      ),
    );
  });

  it("opens Connections from the Products menu, picks CrowdSec by its title and tests the settings before saving", () => {
    expect(page()).toContain(
      `${bold("Products → Security Events → Connections")} (\`/dashboard/{projectId}/security-events/connections\`)`,
    );
    expect(page()).toContain(
      `click ${bold("Add connection")}, choose ${bold(definitionOf(SecurityEventConnectorProvider.CrowdSec).title)}`,
    );
    expect(page()).toContain(
      `Click ${bold("Test these settings")} under ${bold("Test before saving")}.`,
    );
  });

  it("names the form's last step, and the row's actions, as the Dashboard draws them", () => {
    const form: string = readRepoFile(
      `${DASHBOARD}/Components/SecurityEvents/SecurityEventConnectionFormModal.tsx`,
    );
    const table: string = readRepoFile(
      `${DASHBOARD}/Components/SecurityEvents/SecurityEventConnectionsTable.tsx`,
    );

    expect(form).toContain(
      'title: lastStep.isForPushedAlerts ? "Alerts" : "Polling",',
    );
    expect(page()).toContain(
      `give the connection a ${bold("Name")} on the ${bold("Alerts")} step`,
    );
    expect(table).toContain('title: "Send alerts",');
    expect(table).toContain('title: "View alerts",');
    expect(page()).toContain(
      `${bold("Send alerts")} says when it arrives, and ${bold("View alerts")} opens it in Security Events.`,
    );
  });

  it("prints the notification Send alerts hands out, for the placeholders it names", () => {
    const notification: DocsFence = fenceWithInfo(
      `yaml title="${CROWDSEC_NOTIFICATION_FILE}"`,
    );

    expect(notification.code).toBe(
      getCrowdSecNotificationYaml({
        address: getCrowdSecAlertsAddress({
          ingestUrl: `https://oneuptime.com${SECURITY_EVENTS_INGEST_PATH}`,
          connectionId: "YOUR_CONNECTION_ID",
        }),
        token: "YOUR_INGESTION_TOKEN",
      }).trimEnd(),
    );
  });

  it("prints the profiles' line, the reload and the test alert as Send alerts does", () => {
    expect(fenceWithInfo(`yaml title="${CROWDSEC_PROFILES_FILE}"`).code).toBe(
      CROWDSEC_PROFILE_NOTIFICATIONS,
    );
    expect(bashCommands()).toEqual(
      expect.arrayContaining([CROWDSEC_RELOAD_COMMAND, CROWDSEC_TEST_COMMAND]),
    );
  });

  it("adds the machine with the command the form and the sign-in's hint give", () => {
    const command: string = "sudo cscli machines add oneuptime --auto -f -";
    const machineId: ConnectorField | undefined = fieldsOf(
      SecurityEventConnectorProvider.CrowdSec,
    ).find((field: ConnectorField): boolean => {
      return field.key === "machineId";
    });

    expect(machineId?.description).toContain(command);
    expect(CROWDSEC_LOGIN_HINTS.missing).toContain(`\`${command}\``);
    expect(bashCommands()).toContain(command);
  });

  it("lists the checks a test reports, in their order, for a saved connection that blocks", async () => {
    const peer: FakePeer = fakePeer(answeringLapi);
    const settings: SecurityConnectorSettings = {
      provider: SecurityEventConnectorProvider.CrowdSec,
      config: {
        lapiUrl: "https://crowdsec.example.com:8080",
        machineId: "oneuptime",
        [BLOCK_INDICATORS_KEY]: true,
      },
      secrets: { password: "machine-password-synthetic" },
      alertingOnly: true,
    };
    const connection: SecurityEventConnection = new SecurityEventConnection();
    connection._id = "cccccccc-cccc-4ccc-8ccc-000000000001";
    connection.projectId = new ObjectID("11111111-1111-4111-8111-111111111111");
    connection.provider = SecurityEventConnectorProvider.CrowdSec;
    connection.isEnabled = true;

    const report: { checks: Array<SecurityConnectorCheck> } =
      await SecurityEventConnectionTester.test({
        settings,
        connection,
        connectorOverride: new CrowdSecConnector(peer.transport),
        platformOverride: {
          workerConsumers: 1,
          schedulerRegistered: true,
          queueWaiting: 0,
          queueFailed: 0,
          storageReachable: true,
        },
        recordRun: false,
      });

    const documented: Array<string> = firstCellNames(
      tableWithHeader(englishSection(CROWDSEC, "## Test connection"), "Check"),
    );

    expect(
      report.checks.map((check: SecurityConnectorCheck): string => {
        return `${check.name}:${check.status}`;
      }),
    ).toEqual(
      documented.map((name: string): string => {
        return `${name}:${name === "Alerts received" ? "warn" : "pass"}`;
      }),
    );
    // Nothing a test sends bans or removes anything.
    expect(
      peer.requests.map((request: DataSourceHttpRequest): string => {
        return String(request.method);
      }),
    ).not.toContain("DELETE");
  });
});

describe("what the CrowdSec page says is received", () => {
  const alert: JSONObject = JSON.parse(
    readRepoFile(
      "Common/Tests/Fixtures/CrowdSec/docs-ssh-bf-notification.json",
    ),
  )[0] as JSONObject;

  it("reads an alert as its table maps it", () => {
    const uuid: string = "5d6c1f7a-2b3e-4c8d-9e0f-1a2b3c4d5e6f";
    const event: NormalizedSecurityEvent = CrowdSecNormalizer.normalize({
      ...alert,
      uuid,
    });
    const source: JSONObject = alert["source"] as JSONObject;

    expect(event.classUid).toBe(2004);
    expect(event.vendorName).toBe("CrowdSec");
    expect(event.productName).toBe("CrowdSec");
    expect(event.eventUid).toBe(`crowdsec:${uuid}`);
    // The docs' own alert has none: its UID is a hash of it, the same each time.
    expect(CrowdSecNormalizer.normalize(alert).eventUid).toBe(
      CrowdSecNormalizer.normalize(alert).eventUid,
    );
    expect(CrowdSecNormalizer.normalize(alert).eventUid).not.toContain(
      "crowdsec:",
    );
    expect(event.time.toISOString()).toBe(
      new Date(String(alert["stop_at"])).toISOString(),
    );
    expect(event.ruleId).toBe(alert["scenario"]);
    expect(event.principalIp).toBe(source["ip"]);
    expect(event.statusName).toBe("Blocked");
    expect(event.attributes["crowdsec.scenario"]).toBe(alert["scenario"]);

    const rows: Array<Array<string>> = tableWithHeader(
      page(),
      "CrowdSec field",
    );
    expect(
      rows.map((row: Array<string>): string => {
        return row[1] as string;
      }),
    ).toEqual(
      expect.arrayContaining([
        "Event UID, which is also what duplicates are dropped by",
        "Event time",
        "Principal IP",
        "Status: `Blocked` for a ban, `Challenge` for a captcha, `Logged` without a decision or in simulation mode",
      ]),
    );
    expect(CROWDSEC_EVENTS_KEPT_WHOLE).toBe(10);
    expect(page()).toContain("its first 10 events whole");
  });

  it("gives each behavior the severity its table names", () => {
    const rows: Array<Array<string>> = tableWithHeader(page(), "Behavior");
    const severities: Array<string> = rows.map((row: Array<string>): string => {
      return row[1] as string;
    });

    expect(severities).toEqual([
      OcsfSeverity.High,
      OcsfSeverity.Medium,
      OcsfSeverity.Low,
      OcsfSeverity.Informational,
    ]);
    expect(CROWDSEC_BEHAVIOR_SEVERITY[CrowdSecBehavior.Exploit]).toBe(
      OcsfSeverity.High,
    );
    expect(CROWDSEC_BEHAVIOR_SEVERITY[CrowdSecBehavior.PostExploitation]).toBe(
      OcsfSeverity.High,
    );

    for (const behavior of [
      CrowdSecBehavior.BruteForce,
      CrowdSecBehavior.DenialOfService,
      CrowdSecBehavior.Fraud,
      CrowdSecBehavior.UnusualActivity,
      CrowdSecBehavior.Unknown,
    ]) {
      expect(CROWDSEC_BEHAVIOR_SEVERITY[behavior]).toBe(OcsfSeverity.Medium);
    }

    for (const behavior of [
      CrowdSecBehavior.Audit,
      CrowdSecBehavior.Scan,
      CrowdSecBehavior.Crawl,
      CrowdSecBehavior.Bot,
      CrowdSecBehavior.Spam,
    ]) {
      expect(CROWDSEC_BEHAVIOR_SEVERITY[behavior]).toBe(OcsfSeverity.Low);
    }

    expect(CROWDSEC_BEHAVIOR_SEVERITY[CrowdSecBehavior.Test]).toBe(
      OcsfSeverity.Informational,
    );
  });

  it("opens cases from CrowdSec's own detections alone", () => {
    const manual: JSONObject = {
      ...alert,
      uuid: "6a1f0e2c-3b4d-4e5f-8a9b-0c1d2e3f4a5b",
      kind: "cscli",
    };

    expect(
      CrowdSecNormalizer.isDetection(CrowdSecNormalizer.normalize(alert)),
    ).toBe(true);
    expect(
      CrowdSecNormalizer.isDetection(CrowdSecNormalizer.normalize(manual)),
    ).toBe(false);
    expect(CrowdSecNormalizer.normalize(manual).severityName).toBe(
      OcsfSeverity.Informational,
    );
    expect(page()).toContain("Only CrowdSec's own detections open cases.");
  });
});

describe("how the CrowdSec page says a ban is made and ends", () => {
  it("is a manual decision, under OneUptime's own scenario", () => {
    expect(CROWDSEC_ONEUPTIME_SCENARIO).toBe("oneuptime/blocklist");
    expect(CROWDSEC_ONEUPTIME_ORIGIN).toBe("cscli");
    expect(page()).toContain(
      "made as `cscli decisions add` makes one, under the scenario `oneuptime/blocklist`. CrowdSec keeps it as a manual decision",
    );
  });

  it("lasts until the block's end, or a week renewed with 3 days left", () => {
    expect(CROWDSEC_UNTIL_LIFTED_IN_MS).toBe(7 * DAY_IN_MS);
    expect(CROWDSEC_RENEW_WHEN_LEFT_IN_MS).toBe(3 * DAY_IN_MS);
    expect(page()).toContain(
      "A block until it is lifted is a ban of 7 days, renewed once 3 days or less are left",
    );
  });

  /*
   * A lift queues the project's pass at once; a ban someone removed is
   * found when CrowdSec is next read back, every few minutes while nothing
   * changes (#12162), not every minute.
   */
  it("is removed within a minute of a lift, and made again within a few minutes when CrowdSec loses it", () => {
    const lift: string = readRepoFile(
      "Common/Server/Services/SecurityBlockService.ts",
    );

    expect(lift).toContain("await SecurityBlocklistJobs.queueReconcile(");
    expect(SECURITY_BLOCKLIST_READ_BACK_INTERVAL_IN_MS).toBe(5 * 60 * 1000);
    expect(page()).toContain(
      "- **Lift** removes the ban within a minute. A ban removed in CrowdSec, by `cscli decisions delete` or a flush, is made again within a few minutes while the block lasts.",
    );
  });

  it("is tried again after a minute, then twice as long each time, up to 30 minutes", () => {
    const job: string = readRepoFile(
      "App/FeatureSet/Workers/Jobs/SecurityBlocklist/ReconcileSecurityBlocklist.ts",
    );

    expect(job).toContain("schedule: EVERY_MINUTE,");
    expect(SECURITY_BLOCKLIST_FIRST_RETRY_IN_MS).toBe(60 * 1000);
    expect(SECURITY_BLOCKLIST_LONGEST_RETRY_IN_MS).toBe(30 * 60 * 1000);
    expect(page()).toContain(
      "OneUptime tries again after 1 minute, then waits twice as long each time, up to 30 minutes.",
    );
  });
});

describe("how the CrowdSec page reads CrowdSec's decisions", () => {
  function decisions(): string {
    return englishSection(CROWDSEC, "## Read CrowdSec's decisions");
  }

  it("adds a bouncer of OneUptime's own, with the command the feed's errors name", () => {
    expect(THREAT_INTEL_CROWDSEC_ADD_BOUNCER_COMMAND).toBe(
      "sudo cscli bouncers add oneuptime-threat-intel",
    );
    expect(bashCommands()).toContain(THREAT_INTEL_CROWDSEC_ADD_BOUNCER_COMMAND);
    expect(CROWDSEC_BOUNCER_KEY_HINT).toContain(
      THREAT_INTEL_CROWDSEC_ADD_BOUNCER_COMMAND,
    );
    expect(decisions()).toContain("Never reuse another bouncer's key");
  });

  it("creates the feed with the source and the fields the feed form draws", () => {
    const form: string = readRepoFile(
      `${DASHBOARD}/Pages/SecurityEvents/ThreatIntel.tsx`,
    );

    expect(
      getThreatIntelFeedTypeDefinition(ThreatIntelFeedType.CrowdSec).title,
    ).toBe("CrowdSec decisions");
    expect(decisions()).toContain(
      `pick ${bold("CrowdSec decisions")}, and fill in its ${bold("Local API URL")}, as a bouncer's \`api_url\`, and the ${bold("Bouncer API Key")}.`,
    );

    for (const title of ["Local API URL", "Bouncer API Key"]) {
      expect(form).toContain(`title: "${title}",`);
    }

    expect(decisions()).toContain(
      `A new CrowdSec feed is read every ${THREAT_INTEL_CROWDSEC_DEFAULT_POLL_INTERVAL_IN_MINUTES} minutes.`,
    );
  });

  it("reads the decision stream with what the feed asks for", () => {
    const full: URL = new URL(
      getCrowdSecDecisionStreamUrl({
        lapiUrl: "http://127.0.0.1:8080",
        startup: true,
      }),
    );

    expect(full.pathname).toBe(CROWDSEC_DECISION_STREAM_PATH);
    expect(decisions()).toContain(`\`GET ${CROWDSEC_DECISION_STREAM_PATH}\``);

    // Every parameter the page names is one the feed sends, as it names it.
    for (const name of ["startup", "dedup", "scenarios_not_containing"]) {
      const parameter: string = `${name}=${full.searchParams.get(name)}`;

      expect({
        parameter,
        named: decisions().includes(`\`${parameter}\``),
      }).toEqual({ parameter, named: true });
    }

    // Of addresses and ranges.
    expect(full.searchParams.get("scopes")).toBe("ip,range");
    expect(decisions()).toContain("of addresses and ranges");
    // Every decision in force once a day.
    expect(THREAT_INTEL_CROWDSEC_FULL_READ_INTERVAL_IN_HOURS).toBe(24);
    expect(decisions()).toContain("once a day (`startup=true`)");
  });

  it("never reads OneUptime's own bans back, by the scenario they are made under", () => {
    expect(decisions()).toContain(
      `OneUptime's own bans, made under the scenario \`${CROWDSEC_ONEUPTIME_SCENARIO}\``,
    );
    expect(CROWDSEC_ONEUPTIME_SCENARIO.startsWith("oneuptime/")).toBe(true);
  });

  it("says what a refused key answers, in the words the feed's error quotes", async () => {
    const peer: FakePeer = fakePeer(() => {
      return json(403, { message: "access forbidden" });
    });
    const stream: CrowdSecDecisionStream = new CrowdSecDecisionStream({
      lapiUrl: "http://127.0.0.1:8080",
      apiKey: "a-key-the-lapi-never-made",
      fetchImplementation: peer.transport,
    });
    const failure: unknown = await stream
      .read({ startup: true })
      .catch((error: unknown): unknown => {
        return error;
      });
    const quoted: string = 'HTTP 403: {"message":"access forbidden"}';

    expect((failure as Error).message).toContain(quoted);
    expect(page()).toContain(
      `\`${quoted}\`: the Local API knows no bouncer with that key.`,
    );
    // The key goes in its header, never in the address.
    expect(peer.requests[0]?.headers?.["X-Api-Key"]).toBe(
      "a-key-the-lapi-never-made",
    );
    expect(String(peer.requests[0]?.url)).not.toContain(
      "a-key-the-lapi-never-made",
    );
  });
});

describe("how the CrowdSec page reads CrowdSec's blocklists", () => {
  // #11518: a Raw IP List's ranges are matched, so aggregation may stay on.
  it("keeps IP aggregation on: a range it makes is matched by every address inside it", () => {
    const blocklists: string = englishSection(
      CROWDSEC,
      "## Read CrowdSec's blocklists",
    );

    expect(
      IndicatorListParser.parse("198.51.100.0/24\n203.0.113.7\n", {
        maxValues: 10,
      }),
    ).toMatchObject({ ranges: 1, unsupported: 0, broadRanges: 0 });
    expect(blocklists).toContain(
      "IP aggregation may stay on: a range it makes, such as `198.51.100.0/24`, is matched by every address inside it.",
    );
    expect(page()).not.toContain("IP aggregation off");
  });

  it("pulls a day apart at most on the Community plan, which the poll interval reaches", () => {
    expect(THREAT_INTEL_POLL_INTERVAL_MAX_IN_MINUTES).toBe(1440);
    expect(page()).toContain(
      `set ${bold("Poll Interval (Minutes)")} to \`1440\``,
    );
  });

  it("signs in with the list's username and password, as the feed form offers it", () => {
    const raises: string = readRepoFile(
      `${DASHBOARD}/Components/SecurityEvents/SecurityMatchRaises.ts`,
    );

    expect(raises).toContain("export const LIST_SIGN_IN_ANSWERS");
    expect(page()).toContain(
      `pick ${bold("Username and password")} under ${bold("Sign-in")}`,
    );
  });
});

describe("how the CrowdSec page says a challenge and a network are held (#11516, #11520)", () => {
  it("is a captcha decision, once the connection's switch says its bouncers can show one", () => {
    expect(CROWDSEC_DECISION_CAPTCHA).toBe("captcha");
    expect(page()).toContain(
      `is a \`${CROWDSEC_DECISION_CAPTCHA}\` decision in CrowdSec once you turn on ${bold("Challenge with a captcha")} on the connection.`,
    );
    // What a block CrowdSec does not hold says, is what the page says it says.
    expect(CROWDSEC_NOT_HELD_SENTENCES.cannotChallenge).toContain(
      "Challenge with a captcha",
    );
  });

  it("names the bouncers that show a captcha as the block's Enforced At does", () => {
    expect(
      tableWithHeader(page(), "Bouncer").map((row: Array<string>): string => {
        return row[0] as string;
      }),
    ).toEqual(["nginx, OpenResty", "Traefik", "Cloudflare Worker", "Firewall"]);
    expect(CROWDSEC_HELD_AS_TOOLTIPS[CrowdSecHeldAs.Captcha]).toContain(
      "Its nginx, OpenResty, Traefik and Cloudflare Worker bouncers show a captcha; its firewall bouncer cannot, and lets the address through.",
    );
    expect(page()).toContain("and lets the address through. |");
  });

  it("holds a network by its AS as a decision of scope AS, its value the number alone", () => {
    expect(CrowdSecScope.As).toBe("AS");
    expect(toCrowdSecAsValue("AS64500")).toBe("64500");
    expect(page()).toContain(
      `is a decision of scope \`${CrowdSecScope.As}\` in CrowdSec, its value the number alone (\`${toCrowdSecAsValue("AS64500")}\` for \`AS64500\`)`,
    );
    expect(CROWDSEC_HELD_AS_TOOLTIPS[CrowdSecHeldAs.NetworkBan]).toContain(
      "Only a bouncer that reads AS decisions enforces it, such as the Cloudflare Worker bouncer; the firewall, nginx, OpenResty and Traefik bouncers do not.",
    );
    expect(page()).toContain(
      "The firewall, nginx, OpenResty and Traefik bouncers read addresses and ranges alone",
    );
  });
});

describe("how the CrowdSec page says a certificate is used (#11517)", () => {
  let workDir: string = "";

  beforeAll(() => {
    workDir = fs.mkdtempSync(path.join(os.tmpdir(), "crowdsec-docs-tls-"));
    // A CA of the reader's own, as the page's commands take it: ca.crt and ca.key.
    execFileSync(
      "openssl",
      [
        "req",
        "-x509",
        "-newkey",
        "ec",
        "-pkeyopt",
        "ec_paramgen_curve:prime256v1",
        "-nodes",
        "-keyout",
        "ca.key",
        "-out",
        "ca.crt",
        "-subj",
        "/CN=Docs Test CA",
        "-days",
        "2",
      ],
      { cwd: workDir, stdio: "pipe" },
    );
  });

  afterAll(() => {
    if (workDir) {
      fs.rmSync(workDir, { recursive: true, force: true });
    }
  });

  function settingsWith(secrets: JSONObject): SecurityConnectorSettings {
    return {
      provider: SecurityEventConnectorProvider.CrowdSec,
      config: {
        lapiUrl: "https://crowdsec.example.com:8080",
        [BLOCK_INDICATORS_KEY]: true,
      },
      secrets,
      alertingOnly: true,
    };
  }

  it("makes, with the page's own commands, a machine's certificate the connection signs in with", () => {
    const commands: string | undefined = bashCommands().find(
      (code: string): boolean => {
        return code.includes("openssl req");
      },
    );

    expect(commands).toBeDefined();
    execFileSync("bash", ["-e", "-c", commands!], {
      cwd: workDir,
      stdio: "pipe",
    });

    const certificate: string = fs.readFileSync(
      path.join(workDir, "oneuptime.crt"),
      "utf8",
    );
    const key: string = fs.readFileSync(
      path.join(workDir, "oneuptime.key"),
      "utf8",
    );
    const read: X509Certificate = new X509Certificate(certificate);
    const ca: X509Certificate = new X509Certificate(
      fs.readFileSync(path.join(workDir, "ca.crt"), "utf8"),
    );

    // Signed by the reader's CA, for TLS client authentication, from the OU LAPI lets in by default.
    expect(read.verify(ca.publicKey)).toBe(true);
    expect(read.keyUsage).toContain("1.3.6.1.5.5.7.3.2");
    expect(read.subject.split("\n")).toEqual(
      expect.arrayContaining(["OU=agent-ou", "CN=oneuptime"]),
    );
    expect(CROWDSEC_LOGIN_HINTS.certificateOu).toContain(
      "agent-ou unless you changed it",
    );
    expect(page()).toContain("`agent-ou` unless you changed it");

    const lapi: CrowdSecLapiSettings | null =
      CrowdSecConnector.readLapiSettings(
        settingsWith({ clientCertificate: certificate, clientKey: key }),
      );

    expect(lapi && doesCrowdSecSignInWithCertificate(lapi)).toBe(true);
  });

  it("refuses a key behind a passphrase with the command the page gives", () => {
    const certificate: string = fs.readFileSync(
      path.join(workDir, "oneuptime.crt"),
      "utf8",
    );
    const command: string =
      "openssl pkey -in oneuptime.key -out oneuptime-plain.key";

    execFileSync(
      "openssl",
      [
        "pkey",
        "-in",
        "oneuptime.key",
        "-aes256",
        "-passout",
        "pass:docs-synthetic-passphrase",
        "-out",
        "encrypted.key",
      ],
      { cwd: workDir, stdio: "pipe" },
    );

    expect((): void => {
      CrowdSecConnector.readLapiSettings(
        settingsWith({
          clientCertificate: certificate,
          clientKey: fs.readFileSync(
            path.join(workDir, "encrypted.key"),
            "utf8",
          ),
        }),
      );
    }).toThrow(command);
    expect(page()).toContain(`\`${command}\``);
  });

  it("uses the certificates over https alone", () => {
    expect((): void => {
      CrowdSecConnector.readLapiSettings({
        ...settingsWith({
          caCertificate: fs.readFileSync(path.join(workDir, "ca.crt"), "utf8"),
        }),
        config: {
          lapiUrl: "http://crowdsec.example.com:8080",
          machineId: "oneuptime",
        },
      });
    }).toThrow("is used only over https");
    expect(page()).toContain(
      `with a ${bold("Local API URL")} that starts with \`https\``,
    );
  });
});

describe("what the CrowdSec page says of a ban of your own address (#11519)", () => {
  const PROXY: string = "203.0.113.10";

  it("prints the commands the case's Response Plan gives, to lift the ban and allowlist the address", () => {
    // Each line of each block, as a reader copies it out of the numbered list it is indented under.
    const lines: Array<string> = bashCommands().flatMap(
      (code: string): Array<string> => {
        return code.split("\n").map((line: string): string => {
          return line.trim();
        });
      },
    );

    expect(lines).toEqual(
      expect.arrayContaining([
        getCrowdSecLiftCommand(PROXY),
        getCrowdSecAllowlistCreateCommand(),
        getCrowdSecAllowlistAddCommand(PROXY),
      ]),
    );
    // The allowlist is made before the address is put on it.
    expect(lines.indexOf(getCrowdSecAllowlistCreateCommand())).toBe(
      lines.indexOf(getCrowdSecAllowlistAddCommand(PROXY)!) - 1,
    );
    expect(page()).toContain(`${bold(ACTION_LIFT_CROWDSEC_BAN)} ends every`);
  });

  it("quotes the finding's first words and its attribute as the alert is marked", () => {
    expect(
      getCrowdSecOwnAddressTitle({
        decision: { type: CROWDSEC_DECISION_BAN },
        value: PROXY,
      }),
    ).toBe(`CrowdSec banned your own address ${PROXY}`);
    expect(page()).toContain(
      `\`${getCrowdSecOwnAddressTitle({ decision: { type: CROWDSEC_DECISION_BAN }, value: PROXY })}.\``,
    );
    expect(page()).toContain(`\`${CROWDSEC_OWN_ADDRESS_ATTRIBUTE}\``);
  });

  it("opens a High case whatever the connection's Open Cases From", () => {
    const connection: SecurityEventConnection = new SecurityEventConnection();
    connection._id = "cccccccc-cccc-4ccc-8ccc-000000000001";
    connection.name = "Edge CrowdSec";
    const signal: SecurityDetectionSignal = CrowdSecOwnAddressBans.toSignal({
      projectId: new ObjectID("11111111-1111-4111-8111-111111111111"),
      connection,
      canLift: true,
      ban: {
        event: CrowdSecNormalizer.normalize({
          uuid: "7b2e1f0a-4c3d-4e5f-9a8b-1c2d3e4f5a6b",
          scenario: "crowdsecurity/http-probing",
          source: { scope: "Ip", value: PROXY, ip: PROXY },
          decisions: [
            {
              type: CROWDSEC_DECISION_BAN,
              scope: "Ip",
              value: PROXY,
              origin: "crowdsec",
              scenario: "crowdsecurity/http-probing",
              duration: "4h",
            },
          ],
          stop_at: "2026-11-28T10:00:00Z",
        }),
        decision: {
          type: CROWDSEC_DECISION_BAN,
          scope: "Ip",
          value: PROXY,
          origin: "crowdsec",
          scenario: "crowdsecurity/http-probing",
          duration: "4h",
        },
        value: PROXY,
        scope: CrowdSecScope.Ip,
        protection: {
          source: SecurityProtectedAddressSource.TrustedProxy,
          protectedValue: PROXY,
        },
        reason: `${PROXY} is on your Trusted Proxies.`,
      },
    });

    expect(signal.severity).toBe(OcsfSeverity.High);
    expect(page()).toContain(
      `a case of its own opens, High, whatever the connection's ${bold("Open Cases From")}`,
    );
  });

  it("names who may lift the ban through the connection as the route's refusal does", () => {
    const api: string = readRepoFile(
      "Common/Server/API/SecurityEventConnectionAPI.ts",
    );

    expect(api).toContain(
      "\"Project Owners, Project Admins and Security Admins can lift CrowdSec's bans through a connection.",
    );
    expect(page()).toContain(
      "for Project Owners, Project Admins and Security Admins",
    );
  });
});
