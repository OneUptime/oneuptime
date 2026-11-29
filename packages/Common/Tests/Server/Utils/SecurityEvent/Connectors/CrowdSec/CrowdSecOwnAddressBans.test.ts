import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import SecurityCase from "../../../../../../Models/DatabaseModels/SecurityCase";
import SecurityEventConnection from "../../../../../../Models/DatabaseModels/SecurityEventConnection";
import OTelIngestService, {
  TelemetryServiceMetadata,
} from "../../../../../../Server/Services/OpenTelemetryIngestService";
import SecurityCaseFeedService from "../../../../../../Server/Services/SecurityCaseFeedService";
import SecurityCaseService from "../../../../../../Server/Services/SecurityCaseService";
import SecurityDetectionService from "../../../../../../Server/Services/SecurityDetectionService";
import SecurityEventConnectionService from "../../../../../../Server/Services/SecurityEventConnectionService";
import SecurityEventService from "../../../../../../Server/Services/SecurityEventService";
import SecurityAutomaticResponseOwners from "../../../../../../Server/Utils/SecurityAutomaticResponse/SecurityAutomaticResponseOwners";
import SecurityBlocklistFeedProtection from "../../../../../../Server/Utils/SecurityBlocklist/SecurityBlocklistFeedProtection";
import SecurityProtectedAddresses from "../../../../../../Server/Utils/SecurityBlocklist/SecurityProtectedAddresses";
import SecurityCaseIngest, {
  SecurityDetectionSignal,
} from "../../../../../../Server/Utils/SecurityCase/SecurityCaseIngest";
import SecurityConnectionCases from "../../../../../../Server/Utils/SecurityCase/SecurityConnectionCases";
import CrowdSecOwnAddressBans, {
  CrowdSecOwnAddressBan,
  getCrowdSecOwnAddressMarkdown,
  readCrowdSecDecisionsInForce,
  resetCrowdSecOwnAddressTransportForTests,
  setCrowdSecOwnAddressTransportForTests,
} from "../../../../../../Server/Utils/SecurityEvent/Connectors/CrowdSec/CrowdSecOwnAddressBans";
import PushedConnectionAlerts, {
  PushedAlertsResult,
} from "../../../../../../Server/Utils/SecurityEvent/Connectors/PushedConnectionAlerts";
import RealTimeDetections from "../../../../../../Server/Utils/SecurityEvent/RealTime/RealTimeDetections";
import SecurityEventDedupe from "../../../../../../Server/Utils/SecurityEvent/SecurityEventDedupe";
import ThreatIntelEnricher from "../../../../../../Server/Utils/SecurityEvent/ThreatIntel/ThreatIntelEnricher";
import URL from "../../../../../../Types/API/URL";
import { JSONObject } from "../../../../../../Types/JSON";
import ObjectID from "../../../../../../Types/ObjectID";
import SecurityDetectionSource from "../../../../../../Types/SecurityCase/SecurityDetectionSource";
import { SecurityEntityType } from "../../../../../../Types/SecurityCase/SecurityEntity";
import {
  SecurityAddressProtection,
  SecurityProtectedAddressSource,
} from "../../../../../../Types/SecurityBlocklist/SecurityProtectedAddress";
import { BLOCK_INDICATORS_KEY } from "../../../../../../Types/SecurityEvent/Connectors/SecurityEventConnectorCatalog";
import SecurityEventConnectorProvider from "../../../../../../Types/SecurityEvent/Connectors/SecurityEventConnectorProvider";
import {
  CROWDSEC_META_CONNECTION,
  CROWDSEC_ONEUPTIME_ORIGIN,
  CROWDSEC_ONEUPTIME_SCENARIO,
} from "../../../../../../Types/SecurityEvent/CrowdSec/CrowdSecDecisions";
import {
  CROWDSEC_OWN_ADDRESS_ATTRIBUTE,
  CROWDSEC_OWN_ADDRESS_REASON_ATTRIBUTE,
  CROWDSEC_OWN_ADDRESS_RULE_NAME,
  CROWDSEC_OWN_ADDRESS_SOURCE_ATTRIBUTE,
  getCrowdSecAllowlistAddCommand,
  getCrowdSecLiftCommand,
} from "../../../../../../Types/SecurityEvent/CrowdSec/CrowdSecOwnAddress";
import NormalizedSecurityEvent from "../../../../../../Types/SecurityEvent/NormalizedSecurityEvent";
import OcsfSeverity from "../../../../../../Types/SecurityEvent/OcsfSeverity";
import CrowdSecNormalizer from "../../../../../../Utils/SecurityEvent/Connectors/CrowdSecNormalizer";
import {
  CROWDSEC_DOCS_SSH_BF_ALERT,
  CROWDSEC_MANUAL_DECISION_ALERT,
  CROWDSEC_NOTIFICATIONS_TEST_ALERT,
} from "../../../../../Utils/SecurityEvent/Connectors/CrowdSecFixtures";
import FakeCrowdSecLapi, {
  loopbackTransport,
} from "../../Response/FakeCrowdSecLapi";

jest.mock("../../../../../../Server/Utils/Logger");

/*
 * WHEN CROWDSEC BANS ONE OF THE PROJECT'S OWN ADDRESSES (#11519).
 *
 * CrowdSec's alerts arrive through the connection (PushedConnectionAlerts),
 * and a decision that holds an address the project protects - a Trusted
 * Proxy, a load balancer's address - is said on its finding and opened as a
 * case of its own, at once, with its security owners told; an unrelated
 * address is an alert like any other. What the project protects is read as
 * the blocklist's feeds read it (SecurityBlocklistFeedProtection, the real
 * one), its sources stood in for. Lifting the ban ends CrowdSec's decisions
 * on the address through a Local API that answers as v1.8.2 does.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const CONNECTION_ID: ObjectID = new ObjectID(
  "cccccccc-cccc-4ccc-8ccc-000000000001",
);
const CASE_ID: ObjectID = new ObjectID("dddddddd-dddd-4ddd-8ddd-000000000001");

const TRUSTED_PROXY: string = "203.0.113.10";
const LOAD_BALANCER: string = "198.51.100.20";
const UNRELATED: string = "192.0.2.99";
const PRIVATE_UNNAMED: string = "10.20.0.5";
const PRIVATE_PROXY_RANGE: string = "10.0.0.0/24";
const PRIVATE_PROXY: string = "10.0.0.7";

const PROTECTIONS: Array<SecurityAddressProtection> = [
  ...SecurityProtectedAddresses.getLocalRangeProtections(),
  {
    source: SecurityProtectedAddressSource.TrustedProxy,
    protectedValue: TRUSTED_PROXY,
    name: "Edge proxy",
  },
  {
    source: SecurityProtectedAddressSource.TrustedProxy,
    protectedValue: PRIVATE_PROXY_RANGE,
    name: "Load balancers' subnet",
  },
  {
    source: SecurityProtectedAddressSource.CloudResource,
    protectedValue: LOAD_BALANCER,
    name: "prod-alb",
    kind: "AWS::ElasticLoadBalancingV2::LoadBalancer",
    where: "Production",
  },
];

let inserted: Array<JSONObject>;
let signals: Array<SecurityDetectionSignal>;
let told: Array<{ subject: string; messageInMarkdown: string }>;
let regularCases: Array<NormalizedSecurityEvent>;
let isBlocking: boolean;
let isProtectionReadable: boolean;

function connection(
  overrides?: Partial<SecurityEventConnection>,
): SecurityEventConnection {
  const made: SecurityEventConnection = new SecurityEventConnection();
  made._id = CONNECTION_ID.toString();
  made.projectId = PROJECT_ID;
  made.name = "CrowdSec production";
  made.provider = SecurityEventConnectorProvider.CrowdSec;
  made.isEnabled = true;
  Object.assign(made, overrides || {});
  return made;
}

let nextUuid: number = 1;

/*
 * A scenario's alert as CrowdSec's plugin sends it (the documented SSH brute
 * force), its source and decision on `value`.
 */
function alert(data: {
  value: string;
  scope?: "Ip" | "Range" | undefined;
  type?: string | undefined;
  duration?: string | undefined;
  simulated?: boolean | undefined;
}): JSONObject {
  const made: JSONObject = JSON.parse(
    JSON.stringify(CROWDSEC_DOCS_SSH_BF_ALERT),
  ) as JSONObject;
  const scope: string = data.scope || "Ip";

  made["uuid"] =
    `00000000-0000-4000-8000-${String(nextUuid++).padStart(12, "0")}`;
  made["simulated"] = data.simulated === true;
  made["source"] = {
    ...(made["source"] as JSONObject),
    scope,
    value: data.value,
    ip: scope === "Ip" ? data.value : "",
    range: scope === "Range" ? data.value : "",
  };
  made["decisions"] = [
    {
      duration: data.duration || "4h",
      origin: "crowdsec",
      scenario: "crowdsecurity/ssh-bf",
      scope,
      type: data.type || "ban",
      value: data.value,
    },
  ];

  return made;
}

function normalize(payload: JSONObject): NormalizedSecurityEvent {
  return CrowdSecNormalizer.normalize(JSON.parse(JSON.stringify(payload)));
}

async function receive(
  events: Array<NormalizedSecurityEvent>,
  withConnection?: SecurityEventConnection,
): Promise<PushedAlertsResult> {
  return await PushedConnectionAlerts.receive({
    projectId: PROJECT_ID,
    connection: withConnection || connection(),
    events,
  });
}

beforeEach(() => {
  inserted = [];
  signals = [];
  told = [];
  regularCases = [];
  isBlocking = true;
  isProtectionReadable = true;
  nextUuid = 1;
  SecurityBlocklistFeedProtection.clearCache();

  jest
    .spyOn(SecurityProtectedAddresses, "readAllProtections")
    .mockImplementation((async () => {
      return {
        protections: PROTECTIONS,
        unreadSources: isProtectionReadable
          ? []
          : [SecurityProtectedAddressSource.Host],
        incompleteSources: [],
      };
    }) as never);
  jest
    .spyOn(SecurityProtectedAddresses, "readProtectedEntities")
    .mockImplementation((async () => {
      return { protections: [], isComplete: true };
    }) as never);

  jest
    .spyOn(SecurityEventDedupe, "findExistingEventUids")
    .mockImplementation((async () => {
      return new Set();
    }) as never);
  jest
    .spyOn(OTelIngestService, "telemetryServiceFromName")
    .mockImplementation((async () => {
      return {
        serviceName: "CrowdSec",
        primaryEntityId: new ObjectID("aaaaaaaa-aaaa-4aaa-8aaa-000000000001"),
        primaryEntityType: "OpenTelemetry",
        entityKeys: [],
      } as unknown as TelemetryServiceMetadata;
    }) as never);
  jest
    .spyOn(ThreatIntelEnricher, "enrichNormalizedEvents")
    .mockImplementation((async () => {
      return undefined;
    }) as never);
  jest.spyOn(SecurityEventService, "insertJsonRows").mockImplementation((async (
    rows: Array<JSONObject>,
  ) => {
    inserted.push(...rows);
  }) as never);
  jest.spyOn(RealTimeDetections, "screen").mockImplementation((async () => {
    return undefined;
  }) as never);
  jest
    .spyOn(SecurityConnectionCases, "recordImportedAlerts")
    .mockImplementation((async (data: {
      events: Array<NormalizedSecurityEvent>;
    }) => {
      regularCases.push(...data.events);
      return 0;
    }) as never);
  jest
    .spyOn(SecurityEventConnectionService, "updateOneById")
    .mockImplementation((async () => {
      return undefined;
    }) as never);
  jest
    .spyOn(SecurityEventConnectionService, "findOneById")
    .mockImplementation((async () => {
      const read: SecurityEventConnection = connection();
      read.config = isBlocking ? { [BLOCK_INDICATORS_KEY]: true } : {};
      return read;
    }) as never);

  jest.spyOn(SecurityCaseIngest, "recordDetections").mockImplementation((async (
    recorded: Array<SecurityDetectionSignal>,
  ) => {
    // The first of an address opens its case; a repeat joins it.
    const opens: boolean = !signals.some(
      (signal: SecurityDetectionSignal): boolean => {
        return signal.groupValue === recorded[0]?.groupValue;
      },
    );
    signals.push(...recorded);
    return {
      casesOpened: opens ? 1 : 0,
      detectionsAdded: 1,
      detectionsRepeated: 0,
    };
  }) as never);
  jest
    .spyOn(SecurityDetectionService, "findOneBy")
    .mockImplementation((async () => {
      return { securityCaseId: CASE_ID };
    }) as never);
  jest
    .spyOn(SecurityCaseService, "getCaseLinkInDashboard")
    .mockImplementation((async () => {
      return URL.fromString(
        `https://oneuptime.example.com/dashboard/${PROJECT_ID.toString()}/security-events/cases/${CASE_ID.toString()}`,
      );
    }) as never);
  jest
    .spyOn(SecurityAutomaticResponseOwners, "tell")
    .mockImplementation((async (data: {
      subject: string;
      messageInMarkdown: string;
    }) => {
      told.push(data);
      return 1;
    }) as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("an alert whose decision names a trusted proxy, a load balancer's address and an unrelated address", () => {
  test("says so on the findings of the project's own two, and of nothing else", async () => {
    const result: PushedAlertsResult = await receive([
      normalize(alert({ value: TRUSTED_PROXY })),
      normalize(alert({ value: LOAD_BALANCER })),
      normalize(alert({ value: UNRELATED })),
    ]);

    expect(result.ownAddressBans).toBe(2);
    expect(inserted).toHaveLength(3);

    const proxy: JSONObject = inserted[0]!;
    const attributes: JSONObject = proxy["attributes"] as JSONObject;

    // It leads with it.
    expect(
      String(proxy["message"]).startsWith(
        `CrowdSec banned your own address ${TRUSTED_PROXY}. `,
      ),
    ).toBe(true);
    expect(String(proxy["message"])).toContain(
      `${TRUSTED_PROXY} is on your Trusted Proxies: OneUptime trusts it as one of your own proxies, and blocking it would cut off everyone it forwards.`,
    );
    // CrowdSec's own words stay, after it.
    expect(String(proxy["message"])).toContain(
      `(SSH Bruteforce from ${TRUSTED_PROXY} on sd-126005, banned for 4h)`,
    );
    expect(attributes[CROWDSEC_OWN_ADDRESS_ATTRIBUTE]).toBe(TRUSTED_PROXY);
    expect(attributes[CROWDSEC_OWN_ADDRESS_SOURCE_ATTRIBUTE]).toBe(
      SecurityProtectedAddressSource.TrustedProxy,
    );

    // A load balancer is one of the project's records: never named to whoever reads the finding.
    const balancer: JSONObject = inserted[1]!["attributes"] as JSONObject;
    expect(balancer[CROWDSEC_OWN_ADDRESS_ATTRIBUTE]).toBe(LOAD_BALANCER);
    expect(balancer[CROWDSEC_OWN_ADDRESS_SOURCE_ATTRIBUTE]).toBe(
      SecurityProtectedAddressSource.CloudResource,
    );
    expect(balancer[CROWDSEC_OWN_ADDRESS_REASON_ATTRIBUTE]).toBe(
      `${LOAD_BALANCER} is one of your project's own addresses.`,
    );
    expect(String(inserted[1]!["message"])).not.toContain("prod-alb");
    expect(String(inserted[1]!["message"])).not.toContain("Production");

    // The unrelated address is an alert like any other.
    const unrelated: JSONObject = inserted[2]!;
    expect(
      (unrelated["attributes"] as JSONObject)[CROWDSEC_OWN_ADDRESS_ATTRIBUTE],
    ).toBeUndefined();
    expect(String(unrelated["message"])).not.toContain("your own address");
  });

  test("opens a case of each at once, High, whatever the connection opens cases from, and tells the security owners", async () => {
    const result: PushedAlertsResult = await receive([
      normalize(alert({ value: TRUSTED_PROXY })),
      normalize(alert({ value: LOAD_BALANCER })),
      normalize(alert({ value: UNRELATED })),
    ]);

    expect(result.casesOpened).toBe(2);
    expect(
      signals.map((signal: SecurityDetectionSignal): string => {
        return signal.title;
      }),
    ).toEqual([
      `CrowdSec banned your own address ${TRUSTED_PROXY}`,
      `CrowdSec banned your own address ${LOAD_BALANCER}`,
    ]);

    const signal: SecurityDetectionSignal = signals[0]!;
    expect(signal).toEqual(
      expect.objectContaining({
        projectId: PROJECT_ID,
        source: SecurityDetectionSource.ConnectedProduct,
        severity: OcsfSeverity.High,
        groupValue: TRUSTED_PROXY,
        ruleName: CROWDSEC_OWN_ADDRESS_RULE_NAME,
        securityEventConnectionId: CONNECTION_ID,
        entities: [
          { type: SecurityEntityType.IpAddress, value: TRUSTED_PROXY },
        ],
      }),
    );
    expect(signal.fingerprint).toContain(`own-address:${TRUSTED_PROXY}`);
    expect(signal.description).toContain(
      `${TRUSTED_PROXY} is on your Trusted Proxies`,
    );
    // The fix: lift it in one click, or by hand, and allowlist it there.
    expect(signal.description).toContain("Lift CrowdSec's Ban");
    expect(signal.description).toContain(
      getCrowdSecLiftCommand(TRUSTED_PROXY)!,
    );
    expect(signal.description).toContain(
      getCrowdSecAllowlistAddCommand(TRUSTED_PROXY)!,
    );
    expect(signal.description).toContain("X-Forwarded-For");

    expect(told).toHaveLength(2);
    expect(told[0]?.subject).toBe(
      `CrowdSec banned your own address ${TRUSTED_PROXY}`,
    );
    expect(told[0]?.messageInMarkdown).toContain(
      `[Open the case](https://oneuptime.example.com/dashboard/${PROJECT_ID.toString()}/security-events/cases/${CASE_ID.toString()})`,
    );
    expect(told[0]?.messageInMarkdown).toContain(
      getCrowdSecAllowlistAddCommand(TRUSTED_PROXY)!,
    );
  });

  test("a second ban of the same address while its case is open joins it, and tells nobody again", async () => {
    await receive([normalize(alert({ value: TRUSTED_PROXY }))]);
    await receive([normalize(alert({ value: TRUSTED_PROXY }))]);

    expect(signals).toHaveLength(2);
    expect(told).toHaveLength(1);
  });

  test("is opened before CrowdSec's own detection of the same alert, so the case is the address's", async () => {
    const order: Array<string> = [];

    (SecurityCaseIngest.recordDetections as jest.Mock).mockImplementation(
      (async () => {
        order.push("own address");
        return { casesOpened: 1, detectionsAdded: 1, detectionsRepeated: 0 };
      }) as never,
    );
    (
      SecurityConnectionCases.recordImportedAlerts as jest.Mock
    ).mockImplementation((async () => {
      order.push("detection");
      return 1;
    }) as never);

    await receive([normalize(alert({ value: TRUSTED_PROXY }))]);

    expect(order).toEqual(["own address", "detection"]);
  });

  test("without the leave to change CrowdSec, the fix is the commands alone", async () => {
    isBlocking = false;

    await receive([normalize(alert({ value: TRUSTED_PROXY }))]);

    expect(signals[0]?.description).not.toContain("Lift CrowdSec's Ban");
    expect(signals[0]?.description).toContain(
      getCrowdSecLiftCommand(TRUSTED_PROXY)!,
    );
  });
});

describe("what is the project's own address, and what is not", () => {
  test("a private address no record names is not: it is merely not on the internet", async () => {
    const result: PushedAlertsResult = await receive([
      normalize(alert({ value: PRIVATE_UNNAMED })),
    ]);

    expect(result.ownAddressBans).toBe(0);
    expect(signals).toEqual([]);
  });

  test("a private address the project's Trusted Proxies hold is", async () => {
    const result: PushedAlertsResult = await receive([
      normalize(alert({ value: PRIVATE_PROXY })),
    ]);

    expect(result.ownAddressBans).toBe(1);
    expect(signals[0]?.description).toContain(
      `${PRIVATE_PROXY} is inside ${PRIVATE_PROXY_RANGE}.`,
    );
  });

  test("a range that holds a trusted proxy is, as a range: lifted and allowlisted by its range", async () => {
    await receive([
      normalize(alert({ value: "203.0.113.0/24", scope: "Range" })),
    ]);

    expect(signals[0]?.title).toBe(
      "CrowdSec banned your own address 203.0.113.0/24",
    );
    expect(signals[0]?.description).toContain(
      `203.0.113.0/24 holds ${TRUSTED_PROXY}.`,
    );
    // A range is no address entity: the case gathers on it all the same.
    expect(signals[0]?.entities).toEqual([]);
    expect(signals[0]?.groupValue).toBe("203.0.113.0/24");
    expect(signals[0]?.description).toContain(
      "sudo cscli decisions delete --range 203.0.113.0/24",
    );
  });

  test("a person's decision on it counts as CrowdSec's own does; a captcha says it challenged", async () => {
    const manual: JSONObject = JSON.parse(
      JSON.stringify(CROWDSEC_MANUAL_DECISION_ALERT),
    ) as JSONObject;
    manual["source"] = { scope: "Ip", value: TRUSTED_PROXY, ip: TRUSTED_PROXY };
    manual["decisions"] = [
      {
        duration: "24h",
        origin: "cscli",
        scenario: "manual 'captcha' from 'localhost'",
        scope: "Ip",
        type: "captcha",
        value: TRUSTED_PROXY,
      },
    ];

    await receive([normalize(manual)]);

    expect(signals[0]?.title).toBe(
      `CrowdSec challenged your own address ${TRUSTED_PROXY}`,
    );
  });

  test("never OneUptime's own ban coming back, the test alert, a simulated decision or one that has ended", () => {
    const own: JSONObject = alert({ value: TRUSTED_PROXY });
    own["scenario"] = CROWDSEC_ONEUPTIME_SCENARIO;
    own["decisions"] = [
      {
        duration: "4h",
        origin: CROWDSEC_ONEUPTIME_ORIGIN,
        scenario: CROWDSEC_ONEUPTIME_SCENARIO,
        scope: "Ip",
        type: "ban",
        value: TRUSTED_PROXY,
      },
    ];
    own["meta"] = [{ key: CROWDSEC_META_CONNECTION, value: "x" }];

    const testAlert: JSONObject = JSON.parse(
      JSON.stringify(CROWDSEC_NOTIFICATIONS_TEST_ALERT),
    ) as JSONObject;

    for (const payload of [
      own,
      testAlert,
      alert({ value: TRUSTED_PROXY, simulated: true }),
      alert({ value: TRUSTED_PROXY, duration: "-1m2s" }),
    ]) {
      expect(readCrowdSecDecisionsInForce(normalize(payload))).toEqual([]);
    }

    expect(
      readCrowdSecDecisionsInForce(normalize(alert({ value: TRUSTED_PROXY }))),
    ).toHaveLength(1);
  });

  test("when what the project protects cannot be read, nothing is said rather than something wrong", async () => {
    isProtectionReadable = false;

    const result: PushedAlertsResult = await receive([
      normalize(alert({ value: TRUSTED_PROXY })),
    ]);

    expect(result.ownAddressBans).toBe(0);
    expect(signals).toEqual([]);
    expect(inserted).toHaveLength(1);
  });

  test("a connection that is not enabled still says so on the finding, and opens no case", async () => {
    await receive(
      [normalize(alert({ value: TRUSTED_PROXY }))],
      connection({ isEnabled: false }),
    );

    expect(
      (inserted[0]!["attributes"] as JSONObject)[
        CROWDSEC_OWN_ADDRESS_ATTRIBUTE
      ],
    ).toBe(TRUSTED_PROXY);
    expect(signals).toEqual([]);
    expect(told).toEqual([]);
  });

  test("another product's alerts are never read for it", async () => {
    const found: Array<CrowdSecOwnAddressBan> =
      await CrowdSecOwnAddressBans.find({
        projectId: PROJECT_ID,
        events: [],
      });

    expect(found).toEqual([]);
  });
});

describe("the case's words", () => {
  test("say what CrowdSec did, what the address is, and the fix, in that order", () => {
    const ban: CrowdSecOwnAddressBan = {
      event: normalize(alert({ value: TRUSTED_PROXY })),
      decision: {
        type: "ban",
        scope: "Ip",
        value: TRUSTED_PROXY,
        origin: "crowdsec",
        scenario: "crowdsecurity/http-probing",
        duration: "4h",
      },
      value: TRUSTED_PROXY,
      scope: "Ip" as never,
      protection: PROTECTIONS.find(
        (protection: SecurityAddressProtection): boolean => {
          return protection.protectedValue === TRUSTED_PROXY;
        },
      )!,
      reason: `${TRUSTED_PROXY} is on your Trusted Proxies: OneUptime trusts it as one of your own proxies, and blocking it would cut off everyone it forwards.`,
    };

    const markdown: string = getCrowdSecOwnAddressMarkdown({
      ban,
      connectionName: "CrowdSec production",
      canLift: true,
    }).toString();
    const did: number = markdown.indexOf(`banned ${TRUSTED_PROXY}`);
    const what: number = markdown.indexOf("Trusted Proxies");
    const fix: number = markdown.indexOf("Lift the ban now");
    const allowlist: number = markdown.indexOf(
      "Keep CrowdSec from banning it again",
    );

    expect(did).toBeGreaterThan(-1);
    expect(what).toBeGreaterThan(did);
    expect(fix).toBeGreaterThan(what);
    expect(allowlist).toBeGreaterThan(fix);
    expect(markdown).toContain("`crowdsecurity/http-probing, for 4h`");
  });
});

describe("lifting CrowdSec's ban of one of the project's own addresses", () => {
  let lapi: FakeCrowdSecLapi;
  let url: string;
  let feed: Array<JSONObject>;

  beforeEach(async () => {
    lapi = new FakeCrowdSecLapi();
    lapi.addMachine("oneuptime", { password: "Rv8n2Qw7xKp4Lm9ZtY3sB6dF" });
    url = await lapi.start();
    feed = [];
    setCrowdSecOwnAddressTransportForTests(loopbackTransport);

    jest
      .spyOn(SecurityEventConnectionService, "findOneBy")
      .mockImplementation((async () => {
        const read: SecurityEventConnection = connection();
        read.config = {
          lapiUrl: url,
          machineId: "oneuptime",
          ...(isBlocking ? { [BLOCK_INDICATORS_KEY]: true } : {}),
        };
        return read;
      }) as never);
    jest
      .spyOn(SecurityEventConnectionService, "getConnectorSettings")
      .mockImplementation((async () => {
        return {
          provider: SecurityEventConnectorProvider.CrowdSec,
          config: {
            lapiUrl: url,
            machineId: "oneuptime",
            ...(isBlocking ? { [BLOCK_INDICATORS_KEY]: true } : {}),
          },
          secrets: { password: "Rv8n2Qw7xKp4Lm9ZtY3sB6dF" },
          alertingOnly: true,
        };
      }) as never);
    jest
      .spyOn(SecurityCaseService, "findOneBy")
      .mockImplementation((async () => {
        const found: SecurityCase = new SecurityCase();
        found._id = CASE_ID.toString();
        return found;
      }) as never);
    jest
      .spyOn(SecurityCaseFeedService, "createSecurityCaseFeedItem")
      .mockImplementation((async (item: JSONObject) => {
        feed.push(item);
      }) as never);
  });

  afterEach(async () => {
    resetCrowdSecOwnAddressTransportForTests();
    await lapi.stop();
  });

  test("ends CrowdSec's decisions on it, whoever made them, never OneUptime's own, and says so on the case", async () => {
    lapi.addDecisionAlert({
      machineId: "web-01",
      scenario: "crowdsecurity/http-probing",
      origin: "crowdsec",
      value: TRUSTED_PROXY,
      durationInMs: 4 * 60 * 60 * 1000,
    });
    lapi.addDecisionAlert({
      machineId: "localhost",
      scenario: "manual 'ban' from 'localhost'",
      origin: "cscli",
      value: TRUSTED_PROXY,
      durationInMs: 24 * 60 * 60 * 1000,
    });
    lapi.addDecisionAlert({
      machineId: "web-01",
      scenario: "crowdsecurity/http-probing",
      origin: "crowdsec",
      value: UNRELATED,
      durationInMs: 4 * 60 * 60 * 1000,
    });

    const lifted: { ended: number } = await CrowdSecOwnAddressBans.lift({
      projectId: PROJECT_ID,
      connectionId: CONNECTION_ID,
      value: TRUSTED_PROXY,
      securityCaseId: CASE_ID,
    });

    expect(lifted.ended).toBe(2);
    expect(
      lapi.activeDecisions().map((decision: { value: string }): string => {
        return decision.value;
      }),
    ).toEqual([UNRELATED]);
    expect(String(feed[0]?.["feedInfoInMarkdown"])).toContain(
      `Lifted CrowdSec's ban of \`${TRUSTED_PROXY}\` through the connection **CrowdSec production**: 2 decisions ended.`,
    );
  });

  test("a ban already gone ends nothing, and says so", async () => {
    const lifted: { ended: number } = await CrowdSecOwnAddressBans.lift({
      projectId: PROJECT_ID,
      connectionId: CONNECTION_ID,
      value: TRUSTED_PROXY,
      securityCaseId: CASE_ID,
    });

    expect(lifted.ended).toBe(0);
    expect(String(feed[0]?.["feedInfoInMarkdown"])).toContain(
      "nothing to lift",
    );
  });

  test("is refused where the connection may not change CrowdSec, with the command to run instead", async () => {
    isBlocking = false;

    await expect(
      CrowdSecOwnAddressBans.lift({
        projectId: PROJECT_ID,
        connectionId: CONNECTION_ID,
        value: TRUSTED_PROXY,
      }),
    ).rejects.toThrow(
      `OneUptime changes CrowdSec through a connection only while its Block addresses with CrowdSec is on. Turn it on, or lift the ban on the CrowdSec host: ${getCrowdSecLiftCommand(TRUSTED_PROXY)}`,
    );
  });

  test("is refused for an address that is not the project's own", async () => {
    lapi.addDecisionAlert({
      machineId: "web-01",
      scenario: "crowdsecurity/http-probing",
      origin: "crowdsec",
      value: UNRELATED,
      durationInMs: 4 * 60 * 60 * 1000,
    });

    await expect(
      CrowdSecOwnAddressBans.lift({
        projectId: PROJECT_ID,
        connectionId: CONNECTION_ID,
        value: UNRELATED,
      }),
    ).rejects.toThrow(
      `OneUptime lifts CrowdSec's bans of your own addresses only, and ${UNRELATED} is not one of them.`,
    );
    expect(lapi.activeDecisions()).toHaveLength(1);
  });

  test("is refused for what is no address", async () => {
    await expect(
      CrowdSecOwnAddressBans.lift({
        projectId: PROJECT_ID,
        connectionId: CONNECTION_ID,
        value: "not an address",
      }),
    ).rejects.toThrow("Name the address or range whose CrowdSec ban to lift");
  });
});
