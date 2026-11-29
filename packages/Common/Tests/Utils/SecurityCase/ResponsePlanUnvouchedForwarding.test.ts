import { JSONObject } from "../../../Types/JSON";
import {
  SECURITY_CASE_MATCHES_MAX_UNVOUCHED_ADDRESSES,
  SecurityCaseMatchesJson,
  SecurityCaseUnvouchedAddressJson,
  parseSecurityCaseMatches,
} from "../../../Types/SecurityCase/SecurityCaseMatches";
import SecurityCaseStage from "../../../Types/SecurityCase/SecurityCaseStage";
import { SecurityEntityType } from "../../../Types/SecurityCase/SecurityEntity";
import { SECURITY_REQUEST_ATTRIBUTES } from "../../../Types/SecurityEvent/SecurityEventRequestOutcome";
import NetworkAddressBlockUtil, {
  NetworkAddressBlock,
} from "../../../Utils/NetworkTraffic/NetworkAddressBlock";
import {
  getCaseUnvouchedAddresses,
  readCaseUnvouchedAddresses,
} from "../../../Utils/SecurityCase/CaseClaimedClientAddress";
import {
  ResponsePlanInput,
  buildResponsePlan,
} from "../../../Utils/SecurityCase/ResponsePlan/ResponsePlanBuilder";
import { canonicalAddress } from "../../../Utils/SecurityCase/SecurityConnectionMatch";
import {
  ResponseAddressBlocking,
  ResponsePlan,
  ResponseStep,
} from "../../../Utils/SecurityCase/ResponsePlan/ResponsePlanTypes";
import {
  ClientAddressTrust,
  MAX_FORWARDED_BY,
  NO_TRUSTED_PROXIES,
  TrustedProxies,
  UNVOUCHED_PROXY_REASONS,
  UnvouchedProxyReason,
  isUnvouchedProxyReason,
  readUnvouchedProxyReason,
} from "../../../Utils/SecurityEvent/ClientAddressTrust";
import { describe, expect, test } from "@jest/globals";

/*
 * #11498: A CASE'S RESPONSE PLAN SAYS WHEN THE ADDRESS IT OFFERS TO BLOCK
 * CAME THROUGH A PROXY NOTHING VOUCHES FOR.
 *
 * Since #11389 an address a private proxy forwarded, when nothing the
 * project trusts vouches for that proxy, is never blocked automatically:
 * the proxy may work at the TCP level and have passed on what the client
 * wrote. But the person who blocks it from the case's Response Plan was
 * told nothing. Now the case's matches say, for each such address, the
 * proxy and why it is not vouched for - worked out on the server with the
 * project's trusted proxies as they are now - and the address's block step
 * carries it to the page.
 *
 * Held here: why each proxy is not vouched for (readUnvouchedProxyReason),
 * the addresses a case's events name so (readCaseUnvouchedAddresses), the
 * Dashboard's reading of them from the answer (parseSecurityCaseMatches),
 * and the block steps that carry them (buildResponsePlan).
 */

const FORWARDED: string = "203.0.113.70";
const SECOND_FORWARDED: string = "198.51.100.44";
const VERIFIED: string = "198.51.100.20";
const PRIVATE_PROXY: string = "10.0.1.57";
const PUBLIC_PROXY: string = "52.1.2.3";
const PRIVATE_TARGET: string = "10.20.0.9";

function blocks(...ranges: Array<string>): Array<NetworkAddressBlock> {
  return ranges.map((range: string): NetworkAddressBlock => {
    return NetworkAddressBlockUtil.parse(range)!;
  });
}

function proxies(data: Partial<TrustedProxies> = {}): TrustedProxies {
  return { blocks: [], ...data };
}

// An event of the case, as the server's answer says it.
function event(principalIp: string, attributes: JSONObject): JSONObject {
  return {
    time: "2026-11-28T10:30:00.000Z",
    eventUid: `log:${principalIp}:0`,
    sourceId: "11111111-1111-4111-8111-111111111111",
    severityName: "Medium",
    className: "HTTP Activity",
    categoryName: "Application Activity",
    activityName: "Get",
    statusName: "Failure",
    message: "GET /../../etc/passwd → 404",
    vendorName: "OneUptime",
    productName: "Your logs",
    ruleName: "",
    principalUser: "",
    principalHost: "",
    principalIp,
    targetUser: "",
    targetHost: "",
    targetIp: "",
    targetPort: null,
    processName: "",
    processCommandLine: "",
    observables: [principalIp],
    mitreTactics: [],
    mitreTechniques: [],
    attributes,
    traceId: "",
    spanId: "",
    sessionId: "",
    requestOutcome: "Rejected",
    hunt: null,
  };
}

// A request a proxy forwarded, as the walk marked it when it was read.
function forwarded(principalIp: string, forwardedBy: string): JSONObject {
  return event(principalIp, {
    [SECURITY_REQUEST_ATTRIBUTES.clientAddressTrust]:
      ClientAddressTrust.TrustedProxy,
    [SECURITY_REQUEST_ATTRIBUTES.forwardedBy]: forwardedBy,
  });
}

// A request whose address is its connection's own.
function direct(principalIp: string): JSONObject {
  return event(principalIp, {
    [SECURITY_REQUEST_ATTRIBUTES.clientAddressTrust]: ClientAddressTrust.Peer,
  });
}

// A detection of the case, with the events it matched.
function detection(index: number, events: Array<JSONObject>): JSONObject {
  return {
    id: `66666666-6666-4666-8666-${String(index).padStart(12, "0")}`,
    source: "Detection Rule",
    title: `Path traversal attempts - ${FORWARDED}`,
    severity: "Medium",
    groupValue: FORWARDED,
    ruleName: "Path traversal attempts",
    eventCount: events.length,
    fireCount: 1,
    firstSeenAt: "2026-11-28T10:30:00.000Z",
    lastSeenAt: "2026-11-28T10:31:00.000Z",
    sampleMessage: "",
    isOpening: index === 0,
    rule: null,
    threatIntelFeedId: "",
    securityEventConnectionId: "",
    basis: "RuleCondition",
    windowStart: "2026-11-28T10:25:00.000Z",
    windowEnd: "2026-11-28T10:35:00.000Z",
    events,
    matchedEventCount: events.length,
    outcomes: { Rejected: events.length },
  };
}

// The answer of /security-case-context/matches, before the server adds what is unvouched.
function answer(
  events: Array<JSONObject>,
  extra: JSONObject = {},
  more: Array<Array<JSONObject>> = [],
): JSONObject {
  const detections: Array<JSONObject> = [events, ...more].map(
    (each: Array<JSONObject>, index: number): JSONObject => {
      return detection(index, each);
    },
  );

  return {
    detections,
    detectionCount: detections.length,
    unreadableSources: [],
    failedSources: [],
    ...extra,
  };
}

function matchesOf(
  events: Array<JSONObject>,
  extra: JSONObject = {},
): SecurityCaseMatchesJson {
  return parseSecurityCaseMatches(answer(events, extra));
}

describe("why a proxy is not vouched for", () => {
  test("a forwarding whose proxies the event cannot all name: unnamed", () => {
    expect(readUnvouchedProxyReason({ hop: "" }, proxies())).toBe(
      UnvouchedProxyReason.Unnamed,
    );
  });

  test("a private address nothing lists, trusted at most for being private: private and unlisted", () => {
    for (const trustsPrivateAddresses of [true, false, undefined]) {
      expect(
        readUnvouchedProxyReason(
          { hop: PRIVATE_PROXY },
          proxies({ trustsPrivateAddresses }),
        ),
      ).toBe(UnvouchedProxyReason.PrivateUnlisted);
    }

    // An IPv6 unique local address is private too, as a dual-stack proxy-only subnet's is.
    expect(
      readUnvouchedProxyReason({ hop: "fd20:6b5:b5dc::1a" }, proxies()),
    ).toBe(UnvouchedProxyReason.PrivateUnlisted);
  });

  test("where a load balancer that passes on what a client wrote connects from: never trusted, even listed", () => {
    const passesOn: TrustedProxies = proxies({
      // Listed under Trusted Proxies, and untrusted all the same.
      blocks: blocks("10.0.1.0/24"),
      untrustedBlocks: blocks("10.0.1.0/24"),
      trustsPrivateAddresses: true,
    });

    expect(readUnvouchedProxyReason({ hop: PRIVATE_PROXY }, passesOn)).toBe(
      UnvouchedProxyReason.PassesOn,
    );
  });

  test("a public address that is none of the project's trusted proxies now: not trusted", () => {
    expect(readUnvouchedProxyReason({ hop: PUBLIC_PROXY }, proxies())).toBe(
      UnvouchedProxyReason.NotTrusted,
    );
    expect(
      readUnvouchedProxyReason({ hop: "2600:1f18:4a3::5" }, NO_TRUSTED_PROXIES),
    ).toBe(UnvouchedProxyReason.NotTrusted);
  });

  test("a proxy written with its port is read as its address", () => {
    expect(
      readUnvouchedProxyReason({ hop: `${PUBLIC_PROXY}:443` }, proxies()),
    ).toBe(UnvouchedProxyReason.NotTrusted);
  });

  test("the reasons an answer may carry, and nothing else", () => {
    expect([...UNVOUCHED_PROXY_REASONS].sort()).toEqual(
      ["not-trusted", "passes-on", "private-unlisted", "unnamed"].sort(),
    );

    for (const reason of UNVOUCHED_PROXY_REASONS) {
      expect(isUnvouchedProxyReason(reason)).toBe(true);
    }

    for (const value of ["", "Unnamed", "trusted", 1, null, undefined, {}]) {
      expect(isUnvouchedProxyReason(value)).toBe(false);
    }
  });
});

describe("the addresses a case's events name through a proxy nothing vouches for", () => {
  test("each with its proxy and why, read with the trusted proxies as they are now", () => {
    const matches: SecurityCaseMatchesJson = matchesOf([
      forwarded(FORWARDED, PRIVATE_PROXY),
      forwarded(SECOND_FORWARDED, PUBLIC_PROXY),
      direct(VERIFIED),
    ]);

    expect(
      readCaseUnvouchedAddresses({
        matches,
        proxies: proxies({ trustsPrivateAddresses: true }),
      }),
    ).toEqual([
      {
        address: FORWARDED,
        proxy: PRIVATE_PROXY,
        reason: UnvouchedProxyReason.PrivateUnlisted,
      },
      {
        address: SECOND_FORWARDED,
        proxy: PUBLIC_PROXY,
        reason: UnvouchedProxyReason.NotTrusted,
      },
    ]);
  });

  test("none once the proxy is listed: an HTTP proxy of the project's vouches for what it forwards", () => {
    const matches: SecurityCaseMatchesJson = matchesOf([
      forwarded(FORWARDED, PRIVATE_PROXY),
    ]);

    expect(
      readCaseUnvouchedAddresses({
        matches,
        proxies: proxies({ blocks: blocks("10.0.1.0/24") }),
      }),
    ).toEqual([]);
  });

  test("a proxy found since to be a load balancer that passes on what a client wrote, even listed", () => {
    const matches: SecurityCaseMatchesJson = matchesOf([
      forwarded(FORWARDED, PRIVATE_PROXY),
    ]);

    expect(
      readCaseUnvouchedAddresses({
        matches,
        proxies: proxies({
          blocks: blocks("10.0.1.0/24"),
          untrustedBlocks: blocks("10.0.1.57"),
        }),
      }),
    ).toEqual([
      {
        address: FORWARDED,
        proxy: PRIVATE_PROXY,
        reason: UnvouchedProxyReason.PassesOn,
      },
    ]);
  });

  test("an event that names none of its proxies, or as many as it keeps: unnamed, with no proxy", () => {
    const tooMany: string = Array.from(
      { length: MAX_FORWARDED_BY },
      (_: unknown, index: number): string => {
        return `10.0.0.${index + 1}`;
      },
    ).join(", ");
    const matches: SecurityCaseMatchesJson = matchesOf([
      forwarded(FORWARDED, ""),
      forwarded(SECOND_FORWARDED, tooMany),
    ]);

    expect(
      readCaseUnvouchedAddresses({
        matches,
        // Every one listed: only the ones it may not have named are unknown.
        proxies: proxies({ blocks: blocks("10.0.0.0/24") }),
      }),
    ).toEqual([
      { address: FORWARDED, proxy: "", reason: UnvouchedProxyReason.Unnamed },
      {
        address: SECOND_FORWARDED,
        proxy: "",
        reason: UnvouchedProxyReason.Unnamed,
      },
    ]);
  });

  test("an address its connection's own, or a log's own words, name: none", () => {
    expect(
      readCaseUnvouchedAddresses({
        matches: matchesOf([direct(VERIFIED), event(FORWARDED, {})]),
        proxies: proxies(),
      }),
    ).toEqual([]);
    expect(
      readCaseUnvouchedAddresses({ matches: null, proxies: proxies() }),
    ).toEqual([]);
  });

  test("an address once, as its first event names it, whatever the others say", () => {
    const matches: SecurityCaseMatchesJson = matchesOf([
      forwarded(FORWARDED, PRIVATE_PROXY),
      forwarded(FORWARDED, PUBLIC_PROXY),
    ]);

    expect(readCaseUnvouchedAddresses({ matches, proxies: proxies() })).toEqual(
      [
        {
          address: FORWARDED,
          proxy: PRIVATE_PROXY,
          reason: UnvouchedProxyReason.PrivateUnlisted,
        },
      ],
    );
  });

  test("at most as many as an answer names, in the order the events name them - the same addresses a playbook waits on", () => {
    // Five detections of 25 events, as many as the answer explains: 125 addresses.
    const detectionsEvents: Array<Array<JSONObject>> = Array.from(
      { length: 5 },
      (_: unknown, detectionIndex: number): Array<JSONObject> => {
        return Array.from(
          { length: 25 },
          (__: unknown, eventIndex: number): JSONObject => {
            return forwarded(
              `203.0.${detectionIndex}.${eventIndex + 1}`,
              PRIVATE_PROXY,
            );
          },
        );
      },
    );
    const matches: SecurityCaseMatchesJson = parseSecurityCaseMatches(
      answer(detectionsEvents[0]!, {}, detectionsEvents.slice(1)),
    );
    const read: Array<SecurityCaseUnvouchedAddressJson> =
      readCaseUnvouchedAddresses({ matches, proxies: proxies() });

    expect(
      getCaseUnvouchedAddresses({ matches, proxies: proxies() }).size,
    ).toBe(125);

    expect(read).toHaveLength(SECURITY_CASE_MATCHES_MAX_UNVOUCHED_ADDRESSES);
    expect(
      read.map((entry: SecurityCaseUnvouchedAddressJson): string => {
        return entry.address;
      }),
    ).toEqual(
      [
        ...getCaseUnvouchedAddresses({ matches, proxies: proxies() }).keys(),
      ].slice(0, SECURITY_CASE_MATCHES_MAX_UNVOUCHED_ADDRESSES),
    );
  });
});

describe("the Dashboard's reading of them from the answer", () => {
  test("an answer that does not say - an older server's - reads as not said, never as none", () => {
    const matches: SecurityCaseMatchesJson = matchesOf([]);

    expect(matches.unvouchedAddresses).toBeUndefined();
    expect("unvouchedAddresses" in matches).toBe(false);
    expect(
      matchesOf([], { unvouchedAddresses: "nope" }).unvouchedAddresses,
    ).toBeUndefined();
  });

  test("reads each address canonical, with its proxy and why", () => {
    expect(
      matchesOf([], {
        unvouchedAddresses: [
          {
            address: "2001:DB8:0:0:0:0:0:7",
            proxy: " 10.0.1.57 ",
            reason: "private-unlisted",
          },
          { address: FORWARDED, proxy: "", reason: "unnamed" },
          {
            address: SECOND_FORWARDED,
            proxy: "52.1.2.3:443",
            reason: "not-trusted",
          },
          {
            address: "203.0.113.9",
            proxy: "[fd20::1]:80",
            reason: "passes-on",
          },
        ],
      }).unvouchedAddresses,
    ).toEqual([
      {
        // As every reader of a case's addresses writes them.
        address: canonicalAddress("2001:db8::7"),
        proxy: PRIVATE_PROXY,
        reason: UnvouchedProxyReason.PrivateUnlisted,
      },
      { address: FORWARDED, proxy: "", reason: UnvouchedProxyReason.Unnamed },
      {
        address: SECOND_FORWARDED,
        proxy: PUBLIC_PROXY,
        reason: UnvouchedProxyReason.NotTrusted,
      },
      {
        address: "203.0.113.9",
        proxy: "fd20::1",
        reason: UnvouchedProxyReason.PassesOn,
      },
    ]);
  });

  test("leaves out what it cannot read: no address, a reason it does not know, not an entry at all, an address twice", () => {
    expect(
      matchesOf([], {
        unvouchedAddresses: [
          { address: "", proxy: PRIVATE_PROXY, reason: "private-unlisted" },
          { address: "not-an-address", proxy: "", reason: "unnamed" },
          { address: FORWARDED, proxy: PRIVATE_PROXY, reason: "because" },
          { address: FORWARDED, proxy: PRIVATE_PROXY },
          "203.0.113.70",
          null,
          {
            address: FORWARDED,
            proxy: PRIVATE_PROXY,
            reason: "private-unlisted",
          },
          { address: FORWARDED, proxy: PUBLIC_PROXY, reason: "not-trusted" },
        ],
      }).unvouchedAddresses,
    ).toEqual([
      {
        address: FORWARDED,
        proxy: PRIVATE_PROXY,
        reason: UnvouchedProxyReason.PrivateUnlisted,
      },
    ]);
  });

  test("reads at most as many as a plan has block steps for", () => {
    const many: Array<JSONObject> = Array.from(
      { length: SECURITY_CASE_MATCHES_MAX_UNVOUCHED_ADDRESSES + 5 },
      (_: unknown, index: number): JSONObject => {
        return {
          address: `203.0.113.${index + 1}`,
          proxy: PRIVATE_PROXY,
          reason: "private-unlisted",
        };
      },
    );

    expect(
      matchesOf([], { unvouchedAddresses: many }).unvouchedAddresses,
    ).toHaveLength(SECURITY_CASE_MATCHES_MAX_UNVOUCHED_ADDRESSES);
  });
});

describe("the block steps that carry them", () => {
  const BLOCKING: ResponseAddressBlocking = {
    destinations: ["Cloudflare"],
    blocks: [],
    runStates: {},
  };

  function plan(
    matches: SecurityCaseMatchesJson,
    overrides: Partial<ResponsePlanInput> = {},
  ): ResponsePlan {
    return buildResponsePlan({
      entities: [
        { type: SecurityEntityType.IpAddress, value: FORWARDED },
        { type: SecurityEntityType.IpAddress, value: VERIFIED },
        { type: SecurityEntityType.IpAddress, value: PRIVATE_TARGET },
      ],
      mitreTactics: ["TA0001"],
      mitreTechniques: ["T1190"],
      isAssigned: false,
      hasIncident: false,
      stage: SecurityCaseStage.New,
      hasContainedStatus: true,
      matches,
      playbooks: [],
      ranPlaybookIds: [],
      tasks: [],
      ai: null,
      ...overrides,
    });
  }

  // The server's answer: its events, and what it says of them.
  function served(proxiesNow: TrustedProxies): SecurityCaseMatchesJson {
    const raw: SecurityCaseMatchesJson = matchesOf([
      forwarded(FORWARDED, PRIVATE_PROXY),
      direct(VERIFIED),
      forwarded(PRIVATE_TARGET, PRIVATE_PROXY),
    ]);

    return parseSecurityCaseMatches(
      answer(
        [
          forwarded(FORWARDED, PRIVATE_PROXY),
          direct(VERIFIED),
          forwarded(PRIVATE_TARGET, PRIVATE_PROXY),
        ],
        {
          unvouchedAddresses: readCaseUnvouchedAddresses({
            matches: raw,
            proxies: proxiesNow,
          }) as unknown as Array<JSONObject>,
        },
      ),
    );
  }

  function stepsCarrying(built: ResponsePlan): Record<string, unknown> {
    const carried: Record<string, unknown> = {};

    for (const step of built.steps) {
      if (step.unvouchedForwarding) {
        carried[step.key] = step.unvouchedForwarding;
      }
    }

    return carried;
  }

  test("the block of an address a private proxy nobody lists forwarded says through which, and why - whether the blocklist is read or not", () => {
    for (const addressBlocking of [BLOCKING, undefined]) {
      expect(
        stepsCarrying(
          plan(served(proxies({ trustsPrivateAddresses: true })), {
            addressBlocking,
          }),
        ),
      ).toEqual({
        [`contain:block-ip:${FORWARDED}`]: {
          proxy: PRIVATE_PROXY,
          reason: UnvouchedProxyReason.PrivateUnlisted,
        },
      });
    }
  });

  test("an address its connection's own names, and a private address, which is isolated rather than blocked, carry nothing", () => {
    const built: ResponsePlan = plan(served(proxies()), {
      addressBlocking: BLOCKING,
    });

    for (const step of built.steps) {
      if (step.key !== `contain:block-ip:${FORWARDED}`) {
        expect({ key: step.key, carried: step.unvouchedForwarding }).toEqual({
          key: step.key,
          carried: undefined,
        });
      }
    }
  });

  test("nothing once the proxy is listed, and nothing from a server that does not say", () => {
    expect(
      stepsCarrying(
        plan(served(proxies({ blocks: blocks("10.0.1.0/24") })), {
          addressBlocking: BLOCKING,
        }),
      ),
    ).toEqual({});
    expect(
      stepsCarrying(
        plan(matchesOf([forwarded(FORWARDED, PRIVATE_PROXY)]), {
          addressBlocking: BLOCKING,
        }),
      ),
    ).toEqual({});
  });

  test("an address the answer writes otherwise is the entity's all the same", () => {
    const address: string = "2001:db8::7";
    const built: ResponsePlan = plan(
      matchesOf([], {
        unvouchedAddresses: [
          {
            address: "2001:0DB8:0000:0000:0000:0000:0000:0007",
            proxy: PRIVATE_PROXY,
            reason: "private-unlisted",
          },
        ],
      }),
      {
        entities: [{ type: SecurityEntityType.IpAddress, value: address }],
        addressBlocking: BLOCKING,
      },
    );

    expect(stepsCarrying(built)).toEqual({
      [`contain:block-ip:${address}`]: {
        proxy: PRIVATE_PROXY,
        reason: UnvouchedProxyReason.PrivateUnlisted,
      },
    });
  });

  test("the step keeps its key: a tick or a check of it is the same step's", () => {
    const keys: (built: ResponsePlan) => Array<string> = (
      built: ResponsePlan,
    ): Array<string> => {
      return built.steps.map((step: ResponseStep): string => {
        return step.key;
      });
    };

    expect(
      keys(plan(served(proxies()), { addressBlocking: BLOCKING })),
    ).toEqual(
      keys(
        plan(served(proxies({ blocks: blocks("10.0.1.0/24") })), {
          addressBlocking: BLOCKING,
        }),
      ),
    );
  });
});
