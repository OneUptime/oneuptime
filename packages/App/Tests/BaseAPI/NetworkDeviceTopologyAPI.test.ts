import { mockRouter } from "Common/Tests/Server/API/Helpers";
import NetworkDeviceService from "Common/Server/Services/NetworkDeviceService";
import NetworkInterfaceService from "Common/Server/Services/NetworkInterfaceService";
import NetworkEndpointService from "Common/Server/Services/NetworkEndpointService";
import NetworkDeviceLinkService from "Common/Server/Services/NetworkDeviceLinkService";
import MonitorStatusService from "Common/Server/Services/MonitorStatusService";
import NetworkDeviceLinkRuleService from "Common/Server/Services/NetworkDeviceLinkRuleService";
import NetworkTopologySuppressionService from "Common/Server/Services/NetworkTopologySuppressionService";
import NetworkDeviceRoleService from "Common/Server/Services/NetworkDeviceRoleService";
import CommonAPI from "Common/Server/API/CommonAPI";
import Response from "Common/Server/Utils/Response";
import NetworkDevice from "Common/Models/DatabaseModels/NetworkDevice";
import NetworkDeviceRole from "Common/Models/DatabaseModels/NetworkDeviceRole";
import NetworkInterface from "Common/Models/DatabaseModels/NetworkInterface";
import MonitorStatus from "Common/Models/DatabaseModels/MonitorStatus";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import NetworkDeviceLink from "Common/Models/DatabaseModels/NetworkDeviceLink";
import NetworkDeviceMonitoringMethod, {
  LEGACY_SNMP_MONITORING_METHOD,
} from "Common/Types/NetworkDevice/NetworkDeviceMonitoringMethod";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "Common/Server/Utils/Express";
import { beforeEach, describe, expect, jest, test } from "@jest/globals";

jest.mock("Common/Server/Utils/Express", () => {
  return {
    __esModule: true,
    default: {
      getRouter: () => {
        return mockRouter;
      },
    },
  };
});

jest.mock("Common/Server/Utils/Response", () => {
  return {
    __esModule: true,
    default: {
      sendJsonObjectResponse: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Middleware/UserAuthorization", () => {
  return {
    __esModule: true,
    default: {
      getUserMiddleware: jest.fn(),
    },
  };
});

jest.mock("Common/Server/API/CommonAPI", () => {
  return {
    __esModule: true,
    default: {
      getDatabaseCommonInteractionProps: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/NetworkDeviceService", () => {
  return { __esModule: true, default: { findBy: jest.fn() } };
});

jest.mock("Common/Server/Services/NetworkInterfaceService", () => {
  return { __esModule: true, default: { findBy: jest.fn() } };
});

jest.mock("Common/Server/Services/NetworkEndpointService", () => {
  return { __esModule: true, default: { findBy: jest.fn() } };
});

jest.mock("Common/Server/Services/NetworkDeviceLinkService", () => {
  return { __esModule: true, default: { findBy: jest.fn() } };
});

jest.mock("Common/Server/Services/MonitorStatusService", () => {
  return { __esModule: true, default: { findBy: jest.fn() } };
});

jest.mock("Common/Server/Services/NetworkDeviceLinkRuleService", () => {
  return { __esModule: true, default: { findBy: jest.fn() } };
});

jest.mock("Common/Server/Services/NetworkTopologySuppressionService", () => {
  return {
    __esModule: true,
    default: { getSuppressedNodeKeys: jest.fn() },
  };
});

jest.mock("Common/Server/Services/NetworkDeviceRoleService", () => {
  return { __esModule: true, default: { findBy: jest.fn() } };
});

/*
 * Importing the API module registers its route on the mocked router so the
 * handler can be invoked directly, with every service call observable.
 */
import NetworkDeviceTopologyAPI from "../../FeatureSet/BaseAPI/API/NetworkDeviceTopology";

new NetworkDeviceTopologyAPI().getRouter();

const projectId: ObjectID = ObjectID.generate();

const commonAPI: { getDatabaseCommonInteractionProps: jest.Mock } =
  CommonAPI as unknown as { getDatabaseCommonInteractionProps: jest.Mock };
const deviceService: { findBy: jest.Mock } =
  NetworkDeviceService as unknown as { findBy: jest.Mock };
const interfaceService: { findBy: jest.Mock } =
  NetworkInterfaceService as unknown as { findBy: jest.Mock };
const endpointService: { findBy: jest.Mock } =
  NetworkEndpointService as unknown as { findBy: jest.Mock };
const deviceLinkService: { findBy: jest.Mock } =
  NetworkDeviceLinkService as unknown as { findBy: jest.Mock };
const monitorStatusService: { findBy: jest.Mock } =
  MonitorStatusService as unknown as { findBy: jest.Mock };
const linkRuleService: { findBy: jest.Mock } =
  NetworkDeviceLinkRuleService as unknown as { findBy: jest.Mock };
const suppressionService: { getSuppressedNodeKeys: jest.Mock } =
  NetworkTopologySuppressionService as unknown as {
    getSuppressedNodeKeys: jest.Mock;
  };
const deviceRoleService: { findBy: jest.Mock } =
  NetworkDeviceRoleService as unknown as { findBy: jest.Mock };
const responseUtil: { sendJsonObjectResponse: jest.Mock } =
  Response as unknown as { sendJsonObjectResponse: jest.Mock };

const mockResponse: ExpressResponse = {} as ExpressResponse;

type CallTopologyFunction = (body: JSONObject) => Promise<NextFunction>;

const callTopology: CallTopologyFunction = async (
  body: JSONObject,
): Promise<NextFunction> => {
  const next: NextFunction = jest.fn() as unknown as NextFunction;
  const req: ExpressRequest = { body: body } as unknown as ExpressRequest;
  await mockRouter
    .match("post", "/network-device/topology")
    .handlerFunction(req, mockResponse, next);
  return next;
};

function makeDevice(name: string): NetworkDevice {
  const device: NetworkDevice = new NetworkDevice(ObjectID.generate());
  device.name = name;
  return device;
}

function makeInterface(deviceId: ObjectID, index: number): NetworkInterface {
  const row: NetworkInterface = new NetworkInterface(ObjectID.generate());
  row.networkDeviceId = deviceId;
  row.interfaceIndex = index;
  row.name = `Gi0/${index}`;
  row.isOperationallyUp = true;
  return row;
}

function lastInterfaceQuery(): JSONObject {
  return interfaceService.findBy.mock.calls[0]![0] as JSONObject;
}

function lastResponseBody(): JSONObject {
  expect(responseUtil.sendJsonObjectResponse).toHaveBeenCalledTimes(1);
  return responseUtil.sendJsonObjectResponse.mock.calls[0]![2] as JSONObject;
}

/*
 * QueryHelper.any() compiles to a TypeORM Raw operator whose object-literal
 * parameters carry the id list; this digs the list back out so a test can
 * pin exactly which device ids the query was scoped to.
 */
function idsInAnyOperator(operator: unknown): Array<string> {
  const parameters: JSONObject = (operator as JSONObject)[
    "objectLiteralParameters"
  ] as JSONObject;
  return Object.values(parameters)[0] as Array<string>;
}

describe("POST /network-device/topology", () => {
  beforeEach(() => {
    jest.clearAllMocks();
    commonAPI.getDatabaseCommonInteractionProps.mockResolvedValue({
      tenantId: projectId,
    } as never);
    deviceService.findBy.mockResolvedValue([] as never);
    interfaceService.findBy.mockResolvedValue([] as never);
    endpointService.findBy.mockResolvedValue([] as never);
    deviceLinkService.findBy.mockResolvedValue([] as never);
    monitorStatusService.findBy.mockResolvedValue([] as never);
    linkRuleService.findBy.mockResolvedValue([] as never);
    suppressionService.getSuppressedNodeKeys.mockResolvedValue(
      new Set<string>() as never,
    );
    deviceRoleService.findBy.mockResolvedValue([] as never);
  });

  /*
   * Regression: the interface query used to be project-wide with a 10,000
   * row cap, so a site-scoped request could spend the whole cap on devices
   * that are not on the map and come back with none of its own interfaces —
   * every edge rendering with no up/down state, port name or utilization.
   */
  test("scopes the interface query to the devices actually in the graph", async () => {
    const siteId: ObjectID = ObjectID.generate();
    const deviceA: NetworkDevice = makeDevice("store-sw1");
    const deviceB: NetworkDevice = makeDevice("store-sw2");
    deviceService.findBy.mockResolvedValue([deviceA, deviceB] as never);

    const next: NextFunction = await callTopology({
      siteId: siteId.toString(),
    });
    expect(next).not.toHaveBeenCalled();

    // The device query is site-scoped...
    const deviceQuery: JSONObject = (
      deviceService.findBy.mock.calls[0]![0] as JSONObject
    )["query"] as JSONObject;
    expect((deviceQuery["siteId"] as ObjectID).toString()).toBe(
      siteId.toString(),
    );

    // ...and the interface query follows it, rather than staying project-wide.
    const interfaceQuery: JSONObject = lastInterfaceQuery()[
      "query"
    ] as JSONObject;
    expect((interfaceQuery["projectId"] as ObjectID).toString()).toBe(
      projectId.toString(),
    );
    expect(idsInAnyOperator(interfaceQuery["networkDeviceId"])).toEqual([
      deviceA.id!.toString(),
      deviceB.id!.toString(),
    ]);
  });

  /*
   * A role's icon (#12555) is read with the rest of the role, and every node
   * of the role carries it, so the map draws it without a second read. An
   * icon the map cannot draw - a hand-edited row - reaches no node.
   */
  test("reads each role's icon, and stamps it on the role's nodes", async () => {
    const kiosk: NetworkDevice = makeDevice("lobby-kiosk");
    kiosk.deviceRole = "kiosk";
    const odd: NetworkDevice = makeDevice("odd-box");
    odd.deviceRole = "odd";
    const plain: NetworkDevice = makeDevice("plain-box");
    plain.deviceRole = "plain";
    deviceService.findBy.mockResolvedValue([kiosk, odd, plain] as never);

    const role: (
      key: string,
      topologyIcon: string | undefined,
    ) => NetworkDeviceRole = (
      key: string,
      topologyIcon: string | undefined,
    ): NetworkDeviceRole => {
      const row: NetworkDeviceRole = new NetworkDeviceRole(ObjectID.generate());
      row.key = key;
      row.name = key;
      row.topologyShape = "rounded-square";
      if (topologyIcon !== undefined) {
        row.topologyIcon = topologyIcon;
      }
      return row;
    };
    deviceRoleService.findBy.mockResolvedValue([
      role("kiosk", "kiosk"),
      role("odd", "hologram"),
      role("plain", undefined),
    ] as never);

    await callTopology({});

    const select: JSONObject = (
      deviceRoleService.findBy.mock.calls[0]![0] as JSONObject
    )["select"] as JSONObject;
    expect(select["topologyIcon"]).toBe(true);

    const iconOf: (name: string) => unknown = (name: string): unknown => {
      return (lastResponseBody()["nodes"] as Array<JSONObject>).find(
        (node: JSONObject): boolean => {
          return node["name"] === name;
        },
      )?.["roleIcon"];
    };
    expect(iconOf("lobby-kiosk")).toBe("kiosk");
    expect(iconOf("odd-box")).toBeUndefined();
    expect(iconOf("plain-box")).toBeUndefined();
  });

  test("skips the interface query entirely when the graph has no devices", async () => {
    deviceService.findBy.mockResolvedValue([] as never);

    await callTopology({});

    expect(interfaceService.findBy).not.toHaveBeenCalled();
    expect(endpointService.findBy).not.toHaveBeenCalled();
  });

  test("enriches nodes with the interface rows the scoped query returned", async () => {
    const device: NetworkDevice = makeDevice("store-sw1");
    deviceService.findBy.mockResolvedValue([device] as never);
    interfaceService.findBy.mockResolvedValue([
      makeInterface(device.id!, 1),
    ] as never);

    await callTopology({ siteId: ObjectID.generate().toString() });

    const body: JSONObject = lastResponseBody();
    expect((body["nodes"] as Array<JSONObject>).length).toBe(1);
    expect((body["nodes"] as Array<JSONObject>)[0]!["name"]).toBe("store-sw1");
  });

  /*
   * isTruncated drives a "only part of it is shown, use search to narrow it
   * down" banner — a statement about missing DEVICES. Interface-cap loss
   * leaves every node and edge present and search cannot fix it, so it must
   * not raise that flag.
   */
  test("a full interface page does not set isTruncated, it sets interfacesTruncated", async () => {
    const device: NetworkDevice = makeDevice("core-sw1");
    deviceService.findBy.mockResolvedValue([device] as never);

    const rows: Array<NetworkInterface> = [];
    for (let index: number = 0; index < LIMIT_PER_PROJECT; index++) {
      rows.push(makeInterface(device.id!, index));
    }
    interfaceService.findBy.mockResolvedValue(rows as never);

    await callTopology({ siteId: ObjectID.generate().toString() });

    const body: JSONObject = lastResponseBody();
    expect(body["isTruncated"]).toBe(false);
    expect(body["interfacesTruncated"]).toBe(true);
  });

  test("a full device page sets isTruncated and leaves interfacesTruncated false", async () => {
    const devices: Array<NetworkDevice> = [];
    for (let index: number = 0; index < LIMIT_PER_PROJECT; index++) {
      devices.push(makeDevice(`sw-${index}`));
    }
    deviceService.findBy.mockResolvedValue(devices as never);
    interfaceService.findBy.mockResolvedValue([] as never);

    await callTopology({});

    const body: JSONObject = lastResponseBody();
    expect(body["isTruncated"]).toBe(true);
    expect(body["interfacesTruncated"]).toBe(false);
  });

  test("neither flag is set for a small graph", async () => {
    deviceService.findBy.mockResolvedValue([makeDevice("sw1")] as never);

    await callTopology({});

    const body: JSONObject = lastResponseBody();
    expect(body["isTruncated"]).toBe(false);
    expect(body["interfacesTruncated"]).toBe(false);
  });

  /*
   * Issue #13659: the link drawer shows the speed each end's port
   * negotiated, which only reaches it if the interface query asks for the
   * column and the handler hands it to the builder. A row with none - the
   * NULL the database hands back for a port never walked - sends no speed
   * at all, not a null the drawer would have to read around.
   */
  test("carries each port's negotiated speed to its end of the link", async () => {
    const core: NetworkDevice = makeDevice("core-sw1");
    const access: NetworkDevice = makeDevice("access-sw1");
    access.lldpNeighbors = [
      {
        localInterfaceIndex: 1,
        remoteSysName: "core-sw1",
        remotePortId: "Gi0/24",
      },
      {
        localInterfaceIndex: 2,
        remoteSysName: "lobby-ap",
        remotePortId: "eth0",
      },
    ] as never;
    deviceService.findBy.mockResolvedValue([access, core] as never);

    const accessUplink: NetworkInterface = makeInterface(access.id!, 1);
    accessUplink.speedInMbps = 100;
    const coreDownlink: NetworkInterface = makeInterface(core.id!, 24);
    coreDownlink.speedInMbps = 1000;
    const apPort: NetworkInterface = makeInterface(access.id!, 2);
    apPort.speedInMbps = null as unknown as number;
    interfaceService.findBy.mockResolvedValue([
      accessUplink,
      coreDownlink,
      apPort,
    ] as never);

    await callTopology({});

    expect((lastInterfaceQuery()["select"] as JSONObject)["speedInMbps"]).toBe(
      true,
    );

    // As the browser receives it.
    const edges: Array<JSONObject> = JSON.parse(
      JSON.stringify(lastResponseBody()["edges"]),
    ) as Array<JSONObject>;
    const endAt: (
      edge: JSONObject | undefined,
      nodeId: string,
    ) => JSONObject | undefined = (
      edge: JSONObject | undefined,
      nodeId: string,
    ): JSONObject | undefined => {
      return (
        edge?.["fromNodeId"] === nodeId
          ? edge["fromInterface"]
          : edge?.["toInterface"]
      ) as JSONObject | undefined;
    };

    const uplink: JSONObject | undefined = edges.find(
      (edge: JSONObject): boolean => {
        return [edge["fromNodeId"], edge["toNodeId"]].includes(
          core.id!.toString(),
        );
      },
    );
    expect(endAt(uplink, access.id!.toString())).toMatchObject({
      interfaceName: "Gi0/1",
      speedInMbps: 100,
    });
    expect(endAt(uplink, core.id!.toString())).toMatchObject({
      interfaceName: "Gi0/24",
      speedInMbps: 1000,
    });

    const toAccessPoint: JSONObject | undefined = edges.find(
      (edge: JSONObject): boolean => {
        return edge["toPort"] === "eth0";
      },
    );
    const apPortEnd: JSONObject | undefined = endAt(
      toAccessPoint,
      access.id!.toString(),
    );
    expect(apPortEnd).toMatchObject({
      interfaceName: "Gi0/2",
      isOperationallyUp: true,
    });
    expect(apPortEnd).not.toHaveProperty("speedInMbps");
  });
});

/*
 * --- Site-scoped link rules (issue #3260) ---
 *
 * A link rule links every device carrying ALL the child labels to the SINGLE
 * device carrying ALL the parent labels. "Single" needs a universe to be
 * single in, and until the `scope` column existed that universe was whatever
 * the topology query happened to return. On the global map — every site at
 * once — fourteen units' routers all carried `SubCategory:Router`, the rule
 * reported `ambiguousParent`, and EVERY rule-derived uplink disappeared,
 * including the thirteen that were never ambiguous.
 *
 * These tests exercise the whole endpoint rather than the resolver, because
 * the parts that actually broke live at this seam: the columns the device
 * query asks for, and the fact that rule links reach the client as edges of
 * the built topology rather than as a list of their own.
 */

import Label from "Common/Models/DatabaseModels/Label";
import NetworkSite from "Common/Models/DatabaseModels/NetworkSite";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import NetworkDeviceLinkRule from "Common/Models/DatabaseModels/NetworkDeviceLinkRule";
import NetworkDeviceLinkRuleUtil from "Common/Utils/Monitor/NetworkDeviceLinkRuleUtil";

function makeLabel(): Label {
  return new Label(ObjectID.generate());
}

function makeSite(name: string): NetworkSite {
  const site: NetworkSite = new NetworkSite(ObjectID.generate());
  site.name = name;
  return site;
}

/*
 * A device that knows where it lives. Both halves matter and they come from
 * the same row: siteId is what the resolver groups on, and site.name is the
 * only thing a warning has to call a site by — reading the name off the
 * device row rather than a separate site query is what keeps a viewer from
 * being told the name of a site they cannot read.
 *
 * Passing `null` for the site leaves siteId genuinely undefined, which is the
 * state a device has before anyone has assigned it.
 */
function makeSitedDevice(
  name: string,
  site: NetworkSite | null,
  labels: Array<Label>,
): NetworkDevice {
  const device: NetworkDevice = makeDevice(name);
  if (site) {
    device.siteId = site.id!;
    device.site = site;
  }
  device.labels = labels;
  return device;
}

function makeLinkRule(
  name: string,
  childLabels: Array<Label>,
  parentLabels: Array<Label>,
  scope: string | undefined,
): NetworkDeviceLinkRule {
  const rule: NetworkDeviceLinkRule = new NetworkDeviceLinkRule(
    ObjectID.generate(),
  );
  rule.name = name;
  rule.isEnabled = true;
  rule.childDeviceLabels = childLabels;
  rule.parentDeviceLabels = parentLabels;
  /*
   * Left unset rather than set to "Project" for the project-scope cases: an
   * absent column is what every rule written before #3260 actually holds, and
   * that NULL reading as Project is the compatibility promise being pinned.
   */
  if (scope !== undefined) {
    rule.scope = scope;
  }
  return rule;
}

interface SiteStar {
  site: NetworkSite;
  router: NetworkDevice;
  switches: Array<NetworkDevice>;
}

/*
 * One site's worth of the shape the issue is about: a single router carrying
 * the parent label and some switches carrying the child label, all in the
 * same site.
 */
function makeSiteStar(
  siteName: string,
  switchCount: number,
  routerLabel: Label,
  switchLabel: Label,
): SiteStar {
  const site: NetworkSite = makeSite(siteName);
  const switches: Array<NetworkDevice> = [];
  for (let index: number = 0; index < switchCount; index++) {
    switches.push(
      makeSitedDevice(`${siteName}-sw${index}`, site, [switchLabel]),
    );
  }
  return {
    site: site,
    router: makeSitedDevice(`${siteName}-rtr`, site, [routerLabel]),
    switches: switches,
  };
}

function devicesOf(stars: Array<SiteStar>): Array<NetworkDevice> {
  const devices: Array<NetworkDevice> = [];
  for (const star of stars) {
    devices.push(star.router);
    devices.push(...star.switches);
  }
  return devices;
}

interface Issue3260Fixture {
  devices: Array<NetworkDevice>;
  // The thirteen units whose router is unmistakable.
  healthy: Array<SiteStar>;
  // Unit 14, the one with two routers.
  broken: SiteStar;
}

/*
 * The reported topology, rebuilt: fourteen units, each with one router
 * carrying `SubCategory:Router` and one switch carrying the child label —
 * except Unit 14, which has a second router. Thirteen of the fourteen
 * questions this rule asks have a single obvious answer; only the fourteenth
 * does not.
 */
function makeIssue3260Fixture(
  routerLabel: Label,
  switchLabel: Label,
): Issue3260Fixture {
  const stars: Array<SiteStar> = [];
  for (let unit: number = 1; unit <= 14; unit++) {
    stars.push(makeSiteStar(`Unit ${unit}`, 1, routerLabel, switchLabel));
  }
  const broken: SiteStar = stars[13]!;
  const secondRouter: NetworkDevice = makeSitedDevice(
    "Unit 14-rtr-b",
    broken.site,
    [routerLabel],
  );
  return {
    devices: [...devicesOf(stars), secondRouter],
    healthy: stars.slice(0, 13),
    broken: broken,
  };
}

/*
 * Rule links do not travel as a list of their own: the handler pushes them
 * into manualLinkInput and NetworkTopologyUtil.buildTopology merges them into
 * the edge map, so what the client sees is edges whose node ids are the
 * device ids themselves. Every assertion about what a rule drew therefore has
 * to read the built graph.
 */
function edgePairs(body: JSONObject): Array<string> {
  return (body["edges"] as Array<JSONObject>)
    .map((edge: JSONObject) => {
      return `${edge["fromNodeId"] as string}->${edge["toNodeId"] as string}`;
    })
    .sort();
}

function uplinkPair(child: NetworkDevice, parent: NetworkDevice): string {
  return `${child.id!.toString()}->${parent.id!.toString()}`;
}

function warningsIn(body: JSONObject): Array<JSONObject> {
  return body["linkRuleWarnings"] as Array<JSONObject>;
}

function resetTopologyMocks(): void {
  jest.clearAllMocks();
  commonAPI.getDatabaseCommonInteractionProps.mockResolvedValue({
    tenantId: projectId,
  } as never);
  deviceService.findBy.mockResolvedValue([] as never);
  interfaceService.findBy.mockResolvedValue([] as never);
  endpointService.findBy.mockResolvedValue([] as never);
  deviceLinkService.findBy.mockResolvedValue([] as never);
  monitorStatusService.findBy.mockResolvedValue([] as never);
  linkRuleService.findBy.mockResolvedValue([] as never);
  suppressionService.getSuppressedNodeKeys.mockResolvedValue(
    new Set<string>() as never,
  );
}

describe("POST /network-device/topology — site-scoped link rules", () => {
  beforeEach(() => {
    resetTopologyMocks();
  });

  /*
   * Site scoping is only as good as the columns it reads. An unselected
   * siteId comes back undefined on every row, which normalises to "no site" —
   * so a site-scoped rule would skip the entire fleet and report it as
   * unassigned devices. site.name is what lets a failing site be NAMED
   * instead of appearing as "an unnamed site"; it rides on the device row
   * because NetworkSite.name is readable on a relation query, so no separate
   * site query (which would 403 a device-only role and take the whole map
   * down with it) is needed.
   */
  test("asks the device query for the site columns site scoping depends on", async () => {
    await callTopology({});

    const select: JSONObject = (
      deviceService.findBy.mock.calls[0]![0] as JSONObject
    )["select"] as JSONObject;
    expect(select["siteId"]).toBe(true);
    expect(select["site"]).toEqual({ name: true });
    // The labels the rules match on still have to come back too.
    expect(select["labels"]).toEqual({ _id: true });
  });

  /*
   * An unselected scope column arrives as undefined, and undefined parses to
   * Project by design — so forgetting it here would not throw or warn, it
   * would quietly resolve every Site rule the operator saved at project
   * scope and put the map straight back to the #3260 behaviour.
   */
  test("asks the rule query for the scope column", async () => {
    await callTopology({});

    const select: JSONObject = (
      linkRuleService.findBy.mock.calls[0]![0] as JSONObject
    )["select"] as JSONObject;
    expect(select["scope"]).toBe(true);
  });

  /*
   * The core of site scoping: the same "exactly one parent" question asked
   * once per site. Two sites, each with its own router, must produce two
   * separate stars — and crucially no edge between a switch in one site and
   * the router in the other, which is the cable nobody has.
   */
  test("a site-scoped rule draws one star per site and never across sites", async () => {
    const routerLabel: Label = makeLabel();
    const switchLabel: Label = makeLabel();
    const unitA: SiteStar = makeSiteStar("Unit A", 2, routerLabel, switchLabel);
    const unitB: SiteStar = makeSiteStar("Unit B", 2, routerLabel, switchLabel);

    deviceService.findBy.mockResolvedValue(devicesOf([unitA, unitB]) as never);
    linkRuleService.findBy.mockResolvedValue([
      makeLinkRule("Uplink to router", [switchLabel], [routerLabel], "Site"),
    ] as never);

    await callTopology({});

    const body: JSONObject = lastResponseBody();

    /*
     * Exactly these four edges — the equality is what rules out a cross-site
     * pair, since any extra edge would fail it.
     */
    expect(edgePairs(body)).toEqual(
      [
        uplinkPair(unitA.switches[0]!, unitA.router),
        uplinkPair(unitA.switches[1]!, unitA.router),
        uplinkPair(unitB.switches[0]!, unitB.router),
        uplinkPair(unitB.switches[1]!, unitB.router),
      ].sort(),
    );

    /*
     * A rule is stated in child and parent labels, so unlike a hand-drawn
     * cable it knows which end is up without anyone saying — the edge has to
     * carry that as parentNodeId or the layout draws a bag of peers.
     */
    for (const edge of body["edges"] as Array<JSONObject>) {
      expect(edge["protocols"]).toEqual(["manual"]);
      expect(edge["name"]).toBe("Uplink to router");
      expect(edge["parentNodeId"]).toBe(edge["toNodeId"]);
    }

    // Nothing failed anywhere, so the rule owes the operator no explanation.
    expect(warningsIn(body)).toEqual([]);
  });

  /*
   * ISSUE #3260, THE BROKEN HALF — now the documented meaning of Project
   * scope rather than a bug. One ambiguity in Unit 14 makes the single
   * project-wide question unanswerable, and all fourteen stars vanish. Pinned
   * so that "Project" keeps meaning exactly what every rule saved before the
   * column existed already meant.
   */
  test("issue #3260: a Project-scoped rule over fourteen units' routers draws nothing at all", async () => {
    const routerLabel: Label = makeLabel();
    const switchLabel: Label = makeLabel();
    const fixture: Issue3260Fixture = makeIssue3260Fixture(
      routerLabel,
      switchLabel,
    );

    deviceService.findBy.mockResolvedValue(fixture.devices as never);
    linkRuleService.findBy.mockResolvedValue([
      makeLinkRule(
        "Uplink to router",
        [switchLabel],
        [routerLabel],
        // No scope column at all: the state of every pre-#3260 rule row.
        undefined,
      ),
    ] as never);

    await callTopology({});

    const body: JSONObject = lastResponseBody();

    // Not "most of the map" — none of it, including the thirteen good sites.
    expect(edgePairs(body)).toEqual([]);

    const warnings: Array<JSONObject> = warningsIn(body);
    expect(warnings.length).toBe(1);
    expect(warnings[0]!["reason"]).toBe("ambiguousParent");
    // Fifteen routers across fourteen units, counted project-wide.
    expect(warnings[0]!["message"]).toBe(
      "15 devices carry the parent labels. Exactly one must, or there is no way to tell which is the uplink.",
    );
  });

  /*
   * ISSUE #3260, THE FIXED HALF — the same devices and the same labels, with
   * the scope column set. Thirteen sites draw, the fourteenth is named, and
   * the account of it is ONE warning row: the banner's length is bounded by
   * the number of rules the operator wrote, not by the number of sites in
   * their project.
   */
  test("issue #3260: the same rule at Site scope draws the thirteen good units and names the fourteenth", async () => {
    const routerLabel: Label = makeLabel();
    const switchLabel: Label = makeLabel();
    const fixture: Issue3260Fixture = makeIssue3260Fixture(
      routerLabel,
      switchLabel,
    );

    deviceService.findBy.mockResolvedValue(fixture.devices as never);
    linkRuleService.findBy.mockResolvedValue([
      makeLinkRule("Uplink to router", [switchLabel], [routerLabel], "Site"),
    ] as never);

    await callTopology({});

    const body: JSONObject = lastResponseBody();

    expect(edgePairs(body)).toEqual(
      fixture.healthy
        .map((star: SiteStar) => {
          return uplinkPair(star.switches[0]!, star.router);
        })
        .sort(),
    );

    /*
     * Unit 14's switch is still floating — site scoping does not guess a
     * parent, it just stops one site's ambiguity from erasing the others.
     */
    const brokenChildId: string = fixture.broken.switches[0]!.id!.toString();
    expect(
      edgePairs(body).some((pair: string) => {
        return pair.includes(brokenChildId);
      }),
    ).toBe(false);

    /*
     * One row, not fourteen: getWarning summarises the whole rule, and the
     * coverage fraction is what tells the operator the map is mostly working
     * rather than mostly broken.
     */
    const warnings: Array<JSONObject> = warningsIn(body);
    expect(warnings.length).toBe(1);
    expect(warnings[0]!["reason"]).toBe("ambiguousParent");
    expect(warnings[0]!["message"]).toBe(
      "Drawing in 13 of 14 sites. 2 devices carry the parent labels in Unit 14. Exactly one must, or there is no way to tell which is the uplink.",
    );
  });

  /*
   * The silence case, and it is the one that decides whether the banner is
   * read at all. A parent label like `SubCategory:Router` exists in nearly
   * every site by construction, so a rule that reported every site it touched
   * would produce a wall of text on a perfectly healthy map and be ignored
   * inside a week.
   */
  test("a fully healthy fourteen-site rule returns no warnings whatsoever", async () => {
    const routerLabel: Label = makeLabel();
    const switchLabel: Label = makeLabel();
    const stars: Array<SiteStar> = [];
    for (let unit: number = 1; unit <= 14; unit++) {
      stars.push(makeSiteStar(`Unit ${unit}`, 2, routerLabel, switchLabel));
    }

    deviceService.findBy.mockResolvedValue(devicesOf(stars) as never);
    linkRuleService.findBy.mockResolvedValue([
      makeLinkRule("Uplink to router", [switchLabel], [routerLabel], "Site"),
    ] as never);

    await callTopology({});

    const body: JSONObject = lastResponseBody();
    expect(edgePairs(body).length).toBe(28);
    expect(warningsIn(body)).toEqual([]);
  });

  /*
   * Truncation is a fact about the QUERY, not about the rule, so it is
   * admitted by the endpoint rather than baked into the resolver's sentences.
   *
   * The query that has to be complete is the link-rule SWEEP, not the map's
   * own page — see the #3321 block at the end of this file. This is the case
   * where even the sweep gave up: a fleet past its ten-page cap, where "no
   * device carries the parent labels" really might be about devices nobody
   * looked at, and the operator would otherwise go hunting for a labelling
   * mistake that does not exist.
   */
  test("every warning admits it when even the link-rule sweep was truncated", async () => {
    const routerLabel: Label = makeLabel();
    const switchLabel: Label = makeLabel();

    const devices: Array<NetworkDevice> = [];
    for (let index: number = 0; index < LIMIT_PER_PROJECT; index++) {
      devices.push(
        makeSitedDevice(`sw-${index}`, null, index === 0 ? [switchLabel] : []),
      );
    }
    /*
     * Every page comes back full, including the one-row probe past the cap:
     * a fleet with no end in sight, which is the only state that earns the
     * caveat.
     */
    deviceService.findBy.mockResolvedValue(devices as never);
    // Nobody carries the parent label — possibly only because of the cap.
    linkRuleService.findBy.mockResolvedValue([
      makeLinkRule("Uplink to router", [switchLabel], [routerLabel], undefined),
    ] as never);

    await callTopology({});

    const body: JSONObject = lastResponseBody();
    expect(body["isTruncated"]).toBe(true);

    const warnings: Array<JSONObject> = warningsIn(body);
    expect(warnings.length).toBe(1);
    for (const warning of warnings) {
      expect(
        (warning["message"] as string).endsWith(
          NetworkDeviceLinkRuleUtil.TRUNCATED_DEVICE_LIST_NOTE,
        ),
      ).toBe(true);
    }
    // The resolver's own sentence survives in front of the caveat.
    expect(warnings[0]!["message"]).toBe(
      `No device carries the parent labels, so there is nothing to uplink to. ${NetworkDeviceLinkRuleUtil.TRUNCATED_DEVICE_LIST_NOTE}`,
    );
  });

  /*
   * The other side of the same coin: when the whole fleet was returned there
   * is nothing to hedge about, and hedging anyway would teach the operator to
   * discount every warning they ever read.
   */
  test("a complete device list leaves the truncation caveat off the warning", async () => {
    const routerLabel: Label = makeLabel();
    const switchLabel: Label = makeLabel();

    deviceService.findBy.mockResolvedValue([
      makeSitedDevice("sw1", null, [switchLabel]),
      makeSitedDevice("sw2", null, []),
    ] as never);
    linkRuleService.findBy.mockResolvedValue([
      makeLinkRule("Uplink to router", [switchLabel], [routerLabel], undefined),
    ] as never);

    await callTopology({});

    const body: JSONObject = lastResponseBody();
    expect(body["isTruncated"]).toBe(false);

    const warnings: Array<JSONObject> = warningsIn(body);
    expect(warnings.length).toBe(1);
    for (const warning of warnings) {
      expect(warning["message"]).not.toContain(
        NetworkDeviceLinkRuleUtil.TRUNCATED_DEVICE_LIST_NOTE,
      );
    }
  });

  /*
   * A device with no site is EXCLUDED from a site-scoped rule — not pooled
   * with the other unassigned devices (which would ask "exactly one parent
   * among everything nobody has filed yet", a question no operator posed) and
   * not given a singleton site. It must not break the sites that do resolve,
   * and it must be said out loud, because the fix here is "assign this device
   * to a site" and nothing else on the map would ever suggest that.
   */
  test("a device with no siteId is skipped by a site-scoped rule and reported, not silently dropped", async () => {
    const routerLabel: Label = makeLabel();
    const switchLabel: Label = makeLabel();
    const unit: SiteStar = makeSiteStar("Unit A", 1, routerLabel, switchLabel);
    const unassigned: NetworkDevice = makeSitedDevice("spare-sw", null, [
      switchLabel,
    ]);

    // The state of a device nobody has filed yet: no column, not an empty one.
    expect(unassigned.siteId).toBeUndefined();

    deviceService.findBy.mockResolvedValue([
      ...devicesOf([unit]),
      unassigned,
    ] as never);
    linkRuleService.findBy.mockResolvedValue([
      makeLinkRule("Uplink to router", [switchLabel], [routerLabel], "Site"),
    ] as never);

    await callTopology({});

    const body: JSONObject = lastResponseBody();

    // Unit A still draws, and the unassigned switch is on no edge at all.
    expect(edgePairs(body)).toEqual([
      uplinkPair(unit.switches[0]!, unit.router),
    ]);

    const warnings: Array<JSONObject> = warningsIn(body);
    expect(warnings.length).toBe(1);
    expect(warnings[0]!["reason"]).toBe("devicesWithoutSite");
    /*
     * No "Drawing in 1 of 1 sites." preamble: a coverage fraction over a
     * single applicable site says nothing the sentence after it does not.
     */
    expect(warnings[0]!["message"]).toBe(
      "1 device carrying the child labels is not assigned to a site, so this site-scoped rule skips it.",
    );
  });
});

/*
 * ISSUE #3321 — link rules past the device row cap.
 *
 * The map is capped at LIMIT_PER_PROJECT devices because past that there is
 * nothing a human can read. Resolving the link RULES on that same page does
 * not degrade in the same way: "is there exactly one router in this site" is
 * answered WRONGLY, not partially, when the router sat outside the page. The
 * reporter's 949-site estate came back as "Drawing in 252 of 949 sites… no
 * device carries the parent labels in … 694 more sites", on a fleet whose
 * routers were all present and correctly labelled.
 *
 * So the rules read the fleet themselves, in pages, and only when the map's
 * page came back full — the one circumstance in which the two device sets can
 * differ at all.
 */
describe("POST /network-device/topology — link rules past the device row cap", () => {
  beforeEach(() => {
    resetTopologyMocks();
  });

  /*
   * The handler asks the device service two different questions and the tests
   * have to tell the answers apart the way the reader does: by the columns.
   * The map's page reads `name`; the sweep reads four columns and no name;
   * the past-the-cap probe reads nothing but `_id`.
   */
  type DeviceCall = {
    query: JSONObject;
    select: JSONObject;
    sort: JSONObject | undefined;
    limit: number;
    skip: number;
  };

  function deviceCalls(): Array<DeviceCall> {
    return deviceService.findBy.mock.calls.map((call: Array<unknown>) => {
      const findBy: JSONObject = call[0] as JSONObject;
      return {
        query: findBy["query"] as JSONObject,
        select: findBy["select"] as JSONObject,
        sort: findBy["sort"] as JSONObject | undefined,
        limit: findBy["limit"] as number,
        skip: findBy["skip"] as number,
      };
    });
  }

  function isSweepCall(call: DeviceCall): boolean {
    return call.select["name"] === undefined;
  }

  function sweepCalls(): Array<DeviceCall> {
    return deviceCalls().filter(isSweepCall);
  }

  /*
   * The map gets `renderPage` whatever it asks for; the sweep gets a real
   * slice of `fleet`, so a test that mis-pages shows up as missing devices
   * rather than as an infinite loop.
   */
  function serveDevices(data: {
    renderPage: Array<NetworkDevice>;
    fleet?: Array<NetworkDevice> | undefined;
  }): void {
    deviceService.findBy.mockImplementation(((
      findBy: JSONObject,
    ): Promise<Array<NetworkDevice>> => {
      const select: JSONObject = findBy["select"] as JSONObject;
      if (select["name"] !== undefined) {
        return Promise.resolve(data.renderPage);
      }
      const fleet: Array<NetworkDevice> = data.fleet || data.renderPage;
      const skip: number = findBy["skip"] as number;
      const limit: number = findBy["limit"] as number;
      return Promise.resolve(fleet.slice(skip, skip + limit));
    }) as never);
  }

  /** `count` labelless devices, purely to push the page over the row cap. */
  function filler(count: number): Array<NetworkDevice> {
    const devices: Array<NetworkDevice> = [];
    for (let index: number = 0; index < count; index++) {
      devices.push(makeSitedDevice(`filler-${index}`, null, []));
    }
    return devices;
  }

  interface FranchiseFleet {
    // Every device in the project, routers included.
    fleet: Array<NetworkDevice>;
    // What the map's capped query can actually return — no routers in it.
    renderPage: Array<NetworkDevice>;
    stars: Array<SiteStar>;
  }

  /*
   * The reporter's estate: 949 units, each with one router carrying the
   * parent label and eleven switches carrying the child label. Eleven,
   * because the switches alone have to overflow the row cap — that overflow
   * is the bug, and a fixture that fits under the cap would pass either way.
   */
  function makeIssue3321Fleet(
    routerLabel: Label,
    switchLabel: Label,
  ): FranchiseFleet {
    const stars: Array<SiteStar> = [];
    for (let unit: number = 1; unit <= 949; unit++) {
      stars.push(
        makeSiteStar(
          `WB Franchise Unit ${`${unit}`.padStart(4, "0")}`,
          11,
          routerLabel,
          switchLabel,
        ),
      );
    }

    const switches: Array<NetworkDevice> = [];
    for (const star of stars) {
      switches.push(...star.switches);
    }

    return {
      fleet: devicesOf(stars),
      renderPage: switches.slice(0, LIMIT_PER_PROJECT),
      stars: stars,
    };
  }

  /*
   * THE REPORTED BUG. Same devices, same labels, same rule — the only thing
   * that changed is which device list the rule was judged on.
   */
  test("issue #3321: 949 correctly labelled sites produce no warning at all", async () => {
    const routerLabel: Label = makeLabel();
    const switchLabel: Label = makeLabel();
    const fixture: FranchiseFleet = makeIssue3321Fleet(
      routerLabel,
      switchLabel,
    );

    serveDevices({ renderPage: fixture.renderPage, fleet: fixture.fleet });
    linkRuleService.findBy.mockResolvedValue([
      makeLinkRule(
        "Router link with Switch",
        [switchLabel],
        [routerLabel],
        "Site",
      ),
    ] as never);

    await callTopology({});

    const body: JSONObject = lastResponseBody();

    // The MAP is still truncated — that part of the report was never wrong.
    expect(body["isTruncated"]).toBe(true);
    // The rules are not. Not one of the 949 sites is misconfigured.
    expect(warningsIn(body)).toEqual([]);
  });

  /*
   * The same fixture read the old way, kept as the counter-example: without
   * the sweep the endpoint reports 949 broken sites and 10,439 stranded
   * devices, which is the banner in the issue. If a change ever puts rule
   * resolution back on the map's page, this is what it will read like.
   */
  test("issue #3321: the map's own page alone would report every site as broken", async () => {
    const routerLabel: Label = makeLabel();
    const switchLabel: Label = makeLabel();
    const fixture: FranchiseFleet = makeIssue3321Fleet(
      routerLabel,
      switchLabel,
    );

    // No fleet behind it: the sweep sees exactly what the map sees.
    serveDevices({ renderPage: fixture.renderPage });
    linkRuleService.findBy.mockResolvedValue([
      makeLinkRule(
        "Router link with Switch",
        [switchLabel],
        [routerLabel],
        "Site",
      ),
    ] as never);

    await callTopology({});

    const warnings: Array<JSONObject> = warningsIn(lastResponseBody());
    expect(warnings.length).toBe(1);
    expect(warnings[0]!["reason"]).toBe("noParentMatched");
    expect(warnings[0]!["message"]).toContain("No site resolved this rule.");
  });

  test("a complete map page is reused, so an ordinary project runs one device query", async () => {
    /*
     * The sweep is a second pass over the fleet. Paying for it on every map
     * load — including a project with forty devices — would be a real cost
     * for a difference that cannot exist below the cap.
     */
    const routerLabel: Label = makeLabel();
    const switchLabel: Label = makeLabel();
    const unit: SiteStar = makeSiteStar("Unit A", 2, routerLabel, switchLabel);

    serveDevices({ renderPage: devicesOf([unit]) });
    linkRuleService.findBy.mockResolvedValue([
      makeLinkRule("Uplink", [switchLabel], [routerLabel], "Site"),
    ] as never);

    await callTopology({});

    expect(sweepCalls()).toEqual([]);
    expect(deviceService.findBy).toHaveBeenCalledTimes(1);

    // And the rule still resolves off the page it reused.
    const body: JSONObject = lastResponseBody();
    expect(edgePairs(body)).toEqual(
      [
        uplinkPair(unit.switches[0]!, unit.router),
        uplinkPair(unit.switches[1]!, unit.router),
      ].sort(),
    );
  });

  test("a truncated map with no link rules at all still runs one device query", async () => {
    serveDevices({ renderPage: filler(LIMIT_PER_PROJECT) });
    linkRuleService.findBy.mockResolvedValue([] as never);

    await callTopology({});

    expect(sweepCalls()).toEqual([]);
    expect(warningsIn(lastResponseBody())).toEqual([]);
  });

  test("a rule with an empty label set is not worth a fleet sweep", async () => {
    /*
     * It resolves to noChildLabels whatever devices exist, so reading ten
     * pages to confirm that would be ten queries spent on a foregone
     * conclusion — and the warning it produces is identical either way.
     */
    const routerLabel: Label = makeLabel();

    serveDevices({ renderPage: filler(LIMIT_PER_PROJECT) });
    linkRuleService.findBy.mockResolvedValue([
      makeLinkRule("Half-written rule", [], [routerLabel], "Site"),
    ] as never);

    await callTopology({});

    expect(sweepCalls()).toEqual([]);
    const warnings: Array<JSONObject> = warningsIn(lastResponseBody());
    expect(warnings.length).toBe(1);
    expect(warnings[0]!["reason"]).toBe("noChildLabels");
  });

  test("the sweep reads only the four columns the resolver needs", async () => {
    /*
     * The map's page carries forty columns per device. Reading those again
     * across ten pages is what would make a full-fleet pass unaffordable —
     * and none of them is rendered on this path, so none is read.
     */
    const routerLabel: Label = makeLabel();
    const switchLabel: Label = makeLabel();

    serveDevices({ renderPage: filler(LIMIT_PER_PROJECT) });
    linkRuleService.findBy.mockResolvedValue([
      makeLinkRule("Uplink", [switchLabel], [routerLabel], "Site"),
    ] as never);

    await callTopology({});

    const sweep: DeviceCall = sweepCalls()[0]!;
    expect(Object.keys(sweep.select).sort()).toEqual([
      "_id",
      "labels",
      "site",
      "siteId",
    ]);
    expect(sweep.select["labels"]).toEqual({ _id: true });
    expect(sweep.select["site"]).toEqual({ name: true });
    // Archived devices are ghosts on the map and must not vote on a parent.
    expect(sweep.query["isArchived"]).toBe(false);
    expect((sweep.query["projectId"] as ObjectID).toString()).toBe(
      projectId.toString(),
    );
    expect(sweep.limit).toBe(LIMIT_PER_PROJECT);
  });

  test("the sweep pages by id, not by the default createdAt", async () => {
    /*
     * A discovery import stamps thousands of devices with one createdAt, and
     * rows tied on the sort key can shift between pages — read twice or
     * skipped. A skipped router is exactly the phantom "no parent in this
     * site" the sweep exists to remove, so an unstable sort would reintroduce
     * the bug in a form that only shows up at scale.
     */
    const routerLabel: Label = makeLabel();
    const switchLabel: Label = makeLabel();

    serveDevices({ renderPage: filler(LIMIT_PER_PROJECT) });
    linkRuleService.findBy.mockResolvedValue([
      makeLinkRule("Uplink", [switchLabel], [routerLabel], "Site"),
    ] as never);

    await callTopology({});

    for (const sweep of sweepCalls()) {
      expect(sweep.sort).toEqual({ _id: SortOrder.Ascending });
    }
  });

  test("the sweep walks page after page until one comes back short", async () => {
    const routerLabel: Label = makeLabel();
    const switchLabel: Label = makeLabel();
    const unit: SiteStar = makeSiteStar("Unit A", 1, routerLabel, switchLabel);

    const renderPage: Array<NetworkDevice> = filler(LIMIT_PER_PROJECT);
    serveDevices({
      renderPage: renderPage,
      // The unit's router and switch sit on the far side of the cap.
      fleet: [...renderPage, ...devicesOf([unit])],
    });
    linkRuleService.findBy.mockResolvedValue([
      makeLinkRule("Uplink", [switchLabel], [routerLabel], "Site"),
    ] as never);

    await callTopology({});

    expect(
      sweepCalls().map((call: DeviceCall) => {
        return call.skip;
      }),
    ).toEqual([0, LIMIT_PER_PROJECT]);
    // Unit A resolved, so it says nothing about it.
    expect(warningsIn(lastResponseBody())).toEqual([]);
  });

  test("a fleet of exactly the sweep's cap does not confess to a truncation", async () => {
    /*
     * A full last page is not proof that more devices exist. Hedging anyway
     * would put "some of these may be false alarms" on a warning that is
     * certain, and a caveat attached to warnings that do not need it teaches
     * operators to discount the ones that do.
     */
    const routerLabel: Label = makeLabel();
    const switchLabel: Label = makeLabel();
    const page: Array<NetworkDevice> = filler(LIMIT_PER_PROJECT);
    page[0] = makeSitedDevice("lonely-switch", null, [switchLabel]);

    // Ten full pages and then genuinely nothing.
    deviceService.findBy.mockImplementation(((
      findBy: JSONObject,
    ): Promise<Array<NetworkDevice>> => {
      const select: JSONObject = findBy["select"] as JSONObject;
      if (select["name"] !== undefined || (findBy["skip"] as number) === 0) {
        return Promise.resolve(page);
      }
      if ((findBy["skip"] as number) >= LIMIT_PER_PROJECT * 10) {
        return Promise.resolve([]);
      }
      return Promise.resolve(page);
    }) as never);

    linkRuleService.findBy.mockResolvedValue([
      makeLinkRule("Uplink", [switchLabel], [routerLabel], undefined),
    ] as never);

    await callTopology({});

    const probe: DeviceCall = sweepCalls()[sweepCalls().length - 1]!;
    expect(probe.limit).toBe(1);
    expect(probe.skip).toBe(LIMIT_PER_PROJECT * 10);
    expect(probe.select).toEqual({ _id: true });

    const warnings: Array<JSONObject> = warningsIn(lastResponseBody());
    expect(warnings.length).toBe(1);
    expect(warnings[0]!["message"]).not.toContain(
      NetworkDeviceLinkRuleUtil.TRUNCATED_DEVICE_LIST_NOTE,
    );
  });

  test("a truncated map with a complete sweep leaves the caveat off a real failure", async () => {
    /*
     * The behaviour change that matters most day to day. The old endpoint
     * hedged on the MAP's cap, so on a large estate every warning — right or
     * wrong — ended in "some of these may be false alarms". Here the sweep
     * read the whole fleet and the failure is real, so it is stated plainly.
     */
    const routerLabel: Label = makeLabel();
    const switchLabel: Label = makeLabel();
    const good: SiteStar = makeSiteStar("Unit A", 1, routerLabel, switchLabel);
    const site: NetworkSite = makeSite("Unit B");
    const orphan: NetworkDevice = makeSitedDevice("unit-b-sw1", site, [
      switchLabel,
    ]);

    const renderPage: Array<NetworkDevice> = filler(LIMIT_PER_PROJECT);
    serveDevices({
      renderPage: renderPage,
      fleet: [...renderPage, ...devicesOf([good]), orphan],
    });
    linkRuleService.findBy.mockResolvedValue([
      makeLinkRule("Uplink", [switchLabel], [routerLabel], "Site"),
    ] as never);

    await callTopology({});

    const body: JSONObject = lastResponseBody();
    expect(body["isTruncated"]).toBe(true);

    const warnings: Array<JSONObject> = warningsIn(body);
    expect(warnings.length).toBe(1);
    expect(warnings[0]!["message"]).toBe(
      "Drawing in 1 of 2 sites. No device carries the parent labels in Unit B, so 1 device there has no uplink.",
    );
  });

  test("the sweep follows a site-scoped request rather than reading the project", async () => {
    /*
     * A request for one site's map must not have its rules judged against
     * every device in the project: a second router in another building would
     * report this site as ambiguous, which is the failure this whole feature
     * was built to stop.
     */
    const routerLabel: Label = makeLabel();
    const switchLabel: Label = makeLabel();
    const siteId: ObjectID = ObjectID.generate();

    serveDevices({ renderPage: filler(LIMIT_PER_PROJECT) });
    linkRuleService.findBy.mockResolvedValue([
      makeLinkRule("Uplink", [switchLabel], [routerLabel], "Site"),
    ] as never);

    await callTopology({ siteId: siteId.toString() });

    for (const sweep of sweepCalls()) {
      expect((sweep.query["siteId"] as ObjectID).toString()).toBe(
        siteId.toString(),
      );
    }
  });

  test("the sweep carries the caller's permission props, never root", async () => {
    /*
     * The map is permission-scoped: a viewer only sees devices they can read,
     * and a warning may only name a site whose devices they can read. A sweep
     * running as root would leak both — the existence of devices and the
     * names of the sites holding them.
     */
    const routerLabel: Label = makeLabel();
    const switchLabel: Label = makeLabel();
    const userId: ObjectID = ObjectID.generate();
    commonAPI.getDatabaseCommonInteractionProps.mockResolvedValue({
      tenantId: projectId,
      userId: userId,
    } as never);

    serveDevices({ renderPage: filler(LIMIT_PER_PROJECT) });
    linkRuleService.findBy.mockResolvedValue([
      makeLinkRule("Uplink", [switchLabel], [routerLabel], "Site"),
    ] as never);

    await callTopology({});

    for (const call of deviceService.findBy.mock.calls) {
      const props: JSONObject = (call[0] as JSONObject)["props"] as JSONObject;
      expect(props["isRoot"]).toBeUndefined();
      expect((props["userId"] as ObjectID).toString()).toBe(userId.toString());
    }
  });

  /*
   * The audit list. "and 694 more sites" is a blast radius; the operator
   * still has to be told which buildings to walk into.
   */
  test("the payload names every failing site, not just the three in the sentence", async () => {
    const routerLabel: Label = makeLabel();
    const switchLabel: Label = makeLabel();
    const good: SiteStar = makeSiteStar("Unit A", 1, routerLabel, switchLabel);

    const broken: Array<NetworkDevice> = [];
    for (const name of ["Unit B", "Unit C", "Unit D", "Unit E"]) {
      const site: NetworkSite = makeSite(name);
      broken.push(makeSitedDevice(`${name}-sw1`, site, [switchLabel]));
      broken.push(makeSitedDevice(`${name}-sw2`, site, [switchLabel]));
    }

    deviceService.findBy.mockResolvedValue([
      ...devicesOf([good]),
      ...broken,
    ] as never);
    linkRuleService.findBy.mockResolvedValue([
      makeLinkRule("Uplink", [switchLabel], [routerLabel], "Site"),
    ] as never);

    await callTopology({});

    const warnings: Array<JSONObject> = warningsIn(lastResponseBody());
    expect(warnings.length).toBe(1);
    expect(warnings[0]!["siteCount"]).toBe(4);

    const sites: Array<JSONObject> = warnings[0]!["sites"] as Array<JSONObject>;
    expect(
      sites.map((site: JSONObject) => {
        return [
          site["siteName"],
          site["reason"],
          site["strandedDeviceCount"],
          site["matchedParentCount"],
        ];
      }),
    ).toEqual([
      ["Unit B", "noParentMatched", 2, 0],
      ["Unit C", "noParentMatched", 2, 0],
      ["Unit D", "noParentMatched", 2, 0],
      ["Unit E", "noParentMatched", 2, 0],
    ]);
    // The sentence itself only ever names three of them.
    expect(warnings[0]!["message"]).toContain(
      "Unit B, Unit C, Unit D and 1 more site",
    );
  });

  test("a project-scoped warning carries no site list to expand", async () => {
    const routerLabel: Label = makeLabel();
    const switchLabel: Label = makeLabel();

    deviceService.findBy.mockResolvedValue([
      makeSitedDevice("sw1", makeSite("Unit A"), [switchLabel]),
    ] as never);
    linkRuleService.findBy.mockResolvedValue([
      makeLinkRule("Uplink", [switchLabel], [routerLabel], undefined),
    ] as never);

    await callTopology({});

    const warnings: Array<JSONObject> = warningsIn(lastResponseBody());
    expect(warnings.length).toBe(1);
    expect(warnings[0]!["sites"]).toBeUndefined();
    expect(warnings[0]!["siteCount"]).toBeUndefined();
  });
});

/*
 * Issue #3562 — a monitor-backed device is never polled, so its poll columns
 * are either NULL or the last thing a probe found before it was switched
 * over from SNMP. The graph's shared rule reads `monitoringMethod` to know
 * which, and this endpoint is the one place that copies a device ROW into
 * the graph's input by hand: forgetting the column in the select, or in the
 * mapping, leaves the field undefined — which parses as SNMP and draws the
 * device red off a months-old lastSeenAt while the device list beside the
 * map reads Pending. Neither omission fails to compile.
 */
describe("POST /network-device/topology — monitor-backed devices", () => {
  beforeEach(() => {
    resetTopologyMocks();
    deviceRoleService.findBy.mockResolvedValue([] as never);
  });

  test("asks the device query for the monitoring method beside the poll columns", async () => {
    await callTopology({});

    const select: JSONObject = (
      deviceService.findBy.mock.calls[0]![0] as JSONObject
    )["select"] as JSONObject;
    expect(select["monitoringMethod"]).toBe(true);
    // The facts it qualifies still have to come back with it.
    expect(select["isReachable"]).toBe(true);
    expect(select["lastSeenAt"]).toBe(true);
    expect(select["currentMonitorStatusId"]).toBe(true);
  });

  test("an unbound monitor-backed device with leftover poll columns is unknown, not down", async () => {
    // Long past any staleness window the default interval can produce.
    const monthsAgo: Date = new Date(Date.now() - 90 * 24 * 60 * 60 * 1000);

    const switchedOver: NetworkDevice = makeDevice("ping-only-ap");
    switchedOver.monitoringMethod = NetworkDeviceMonitoringMethod.Monitor;
    // No poll outcome at all (exactOptionalPropertyTypes forbids `= undefined`).
    delete switchedOver.isReachable;
    switchedOver.lastSeenAt = monthsAgo;

    // The same columns on a device that IS polled: the legacy freshness branch.
    const stillWalked: NetworkDevice = makeDevice("walked-sw");
    delete stillWalked.isReachable;
    stillWalked.lastSeenAt = monthsAgo;

    deviceService.findBy.mockResolvedValue([
      switchedOver,
      stillWalked,
    ] as never);

    await callTopology({});

    const statusByName: Map<string, string> = new Map<string, string>();
    for (const node of lastResponseBody()["nodes"] as Array<JSONObject>) {
      statusByName.set(node["name"] as string, node["status"] as string);
    }

    expect(statusByName.get("ping-only-ap")).toBe("unknown");
    expect(statusByName.get("walked-sw")).toBe("down");
  });
});

/*
 * Issue #3562, health precedence. A stamped MonitorStatus is the device's
 * verdict ONLY for a monitor-backed device. A probe-polled device is judged
 * by its own poll, and the stamp on it is informational.
 *
 * The distinction is not academic here. A Network Device monitor watching a
 * switch stamps that switch's status, and a perfectly ordinary criterion —
 * "interface down → Offline" — stamps Offline on a switch that answers every
 * single ping. Before the gate below, the map took that stamp as the verdict
 * and drew the switch red while its own row in the device list, the summary
 * tiles and the Status chip (all read from `isReachable`) said Up. One dark
 * access port turned a healthy site red on the map.
 *
 * The gate has to live in THIS file and not in the graph: buildTopology
 * takes `monitorStatus` as the verdict whenever it is present
 * (NetworkTopologyUtil.deviceStatus), so the only place that can decide
 * whether a stamp is evidence is the code that copies the device row into
 * the graph's input. Nothing about dropping the check fails to compile, and
 * with `monitorStatusService.findBy` mocked empty — as every other block in
 * this file leaves it — nothing else here would notice either.
 */
describe("POST /network-device/topology — a stamp decides only for a monitor-backed device", () => {
  beforeEach(() => {
    resetTopologyMocks();
    deviceRoleService.findBy.mockResolvedValue([] as never);
  });

  function makeStatus(isOfflineState: boolean): MonitorStatus {
    const status: MonitorStatus = new MonitorStatus(ObjectID.generate());
    status.name = isOfflineState ? "Offline" : "Operational";
    status.isOfflineState = isOfflineState;
    status.isOperationalState = !isOfflineState;
    return status;
  }

  /*
   * A device with a poll that landed just now, so freshness plays no part in
   * the verdict and the assertions below are about `isReachable` and the
   * stamp alone.
   */
  function makePolledDevice(data: {
    name: string;
    isReachable: boolean;
    monitoringMethod?: NetworkDeviceMonitoringMethod | undefined;
    stampedStatusId?: ObjectID | undefined;
  }): NetworkDevice {
    const device: NetworkDevice = makeDevice(data.name);
    device.isReachable = data.isReachable;
    device.lastPolledAt = new Date();
    device.lastSeenAt = new Date();
    device.pollingIntervalInMinutes = 5;

    if (data.monitoringMethod) {
      device.monitoringMethod = data.monitoringMethod;
    }

    if (data.stampedStatusId) {
      device.currentMonitorStatusId = data.stampedStatusId;
    }

    return device;
  }

  type StatusByNameFunction = () => Map<string, string>;

  const statusByName: StatusByNameFunction = (): Map<string, string> => {
    const byName: Map<string, string> = new Map<string, string>();
    for (const node of lastResponseBody()["nodes"] as Array<JSONObject>) {
      byName.set(node["name"] as string, node["status"] as string);
    }
    return byName;
  };

  test("one Offline stamp, two devices: it is the verdict for the bound one and informational for the polled one", async () => {
    const offline: MonitorStatus = makeStatus(true);

    /*
     * The switch from the report: answering its probe, and stamped Offline
     * by an "interface down" criterion on the monitor watching it.
     */
    const polled: NetworkDevice = makePolledDevice({
      name: "core-sw1",
      isReachable: true,
      monitoringMethod: NetworkDeviceMonitoringMethod.Probe,
      stampedStatusId: offline.id!,
    });

    /*
     * The same stamp on a device nothing polls. Its poll columns are the
     * leftovers of whatever it was before it was bound, so the stamp is the
     * only honest source of health it has.
     */
    const bound: NetworkDevice = makePolledDevice({
      name: "bound-ap",
      isReachable: true,
      monitoringMethod: NetworkDeviceMonitoringMethod.Monitor,
      stampedStatusId: offline.id!,
    });

    deviceService.findBy.mockResolvedValue([polled, bound] as never);
    monitorStatusService.findBy.mockResolvedValue([offline] as never);

    await callTopology({});

    const byName: Map<string, string> = statusByName();
    expect(byName.get("core-sw1")).toBe("up");
    expect(byName.get("bound-ap")).toBe("down");
  });

  /*
   * The gate is one-directional on purpose. Ignoring the stamp for a
   * probe-polled device must not turn into "a probe-polled device is
   * whatever its stamp is not" — the poll decides, and a device that stopped
   * answering is down however green the monitor watching it happens to be.
   */
  test("an Operational stamp cannot mask a probe-polled device that stopped answering", async () => {
    const operational: MonitorStatus = makeStatus(false);

    const polled: NetworkDevice = makePolledDevice({
      name: "branch-rtr1",
      isReachable: false,
      monitoringMethod: NetworkDeviceMonitoringMethod.Probe,
      stampedStatusId: operational.id!,
    });

    deviceService.findBy.mockResolvedValue([polled] as never);
    monitorStatusService.findBy.mockResolvedValue([operational] as never);

    await callTopology({});

    expect(statusByName().get("branch-rtr1")).toBe("down");
  });

  /*
   * Rows written before ping-first polling carry "SNMP" or NULL in the
   * column, and both parse to Probe — they were probe-polled all along. A
   * gate that compared the raw string to "Probe" instead of going through
   * NetworkDeviceMonitoringMethodUtil would hand every one of those devices'
   * stamps back to the graph, which is the whole fleet of an upgraded
   * install.
   */
  test('a legacy row — "SNMP", or no method at all — is probe-polled, so its stamp stays informational', async () => {
    const offline: MonitorStatus = makeStatus(true);

    const legacySnmp: NetworkDevice = makePolledDevice({
      name: "legacy-sw",
      isReachable: true,
      stampedStatusId: offline.id!,
    });
    legacySnmp.monitoringMethod =
      LEGACY_SNMP_MONITORING_METHOD as NetworkDeviceMonitoringMethod;

    // Never written: the column did not exist when this row was created.
    const noMethod: NetworkDevice = makePolledDevice({
      name: "unmigrated-sw",
      isReachable: true,
      stampedStatusId: offline.id!,
    });

    deviceService.findBy.mockResolvedValue([legacySnmp, noMethod] as never);
    monitorStatusService.findBy.mockResolvedValue([offline] as never);

    await callTopology({});

    const byName: Map<string, string> = statusByName();
    expect(byName.get("legacy-sw")).toBe("up");
    expect(byName.get("unmigrated-sw")).toBe("up");
  });

  /*
   * And the monitor-backed half still reads the ladder at its OFFLINE end
   * rather than at its operational one: MonitorStatus is a ladder, and a
   * Degraded device is reachable. Drawing it red would say the link is dead,
   * which is a louder claim than the status is making.
   */
  test("a monitor-backed device stamped with a non-offline status is drawn up, not red", async () => {
    const degraded: MonitorStatus = makeStatus(false);
    degraded.name = "Degraded";
    degraded.isOperationalState = false;

    const bound: NetworkDevice = makePolledDevice({
      name: "degraded-ap",
      isReachable: false,
      monitoringMethod: NetworkDeviceMonitoringMethod.Monitor,
      stampedStatusId: degraded.id!,
    });

    deviceService.findBy.mockResolvedValue([bound] as never);
    monitorStatusService.findBy.mockResolvedValue([degraded] as never);

    await callTopology({});

    expect(statusByName().get("degraded-ap")).toBe("up");
  });
});

/*
 * Issue #5185: a device OneUptime only pings has none of the SNMP columns the
 * role classifier reads, so the map drew a switch a discovery scan had read
 * over SNMP as an unknown box - while Inventory, from the same reading, said
 * Switch. The classifier now reads the device's effective system description
 * and object ID: its own poll's, or what discovery read when its poll has not
 * (NetworkDeviceAssetFacts).
 */
describe("POST /network-device/topology - roles from what discovery read", () => {
  beforeEach(() => {
    resetTopologyMocks();
    deviceRoleService.findBy.mockResolvedValue([] as never);
  });

  const C2960X_SYS_DESCR: string =
    "Cisco IOS Software, C2960X Software (C2960X-UNIVERSALK9-M), Version 15.2(7)E8, RELEASE SOFTWARE (fc3)";

  function scanReading(value: string, readAt: string): JSONObject {
    return {
      value: value,
      method: "snmp",
      readBy: { type: "discoveryScan", id: ObjectID.generate().toString() },
      readAt: readAt,
    };
  }

  // A ping-only device, named by its address, that a scan read over SNMP.
  function pingOnlyDevice(discoveredDetails?: JSONObject): NetworkDevice {
    const device: NetworkDevice = makeDevice("10.20.12.7");
    device.hostname = "10.20.12.7";
    if (discoveredDetails) {
      device.discoveredDetails = discoveredDetails;
    }
    return device;
  }

  function roleOf(name: string): string | undefined {
    const node: JSONObject | undefined = (
      lastResponseBody()["nodes"] as Array<JSONObject>
    ).find((candidate: JSONObject) => {
      return candidate["name"] === name;
    });
    return node?.["role"] as string | undefined;
  }

  test("asks the device query for what discovery read, and when the poll last read it", async () => {
    await callTopology({});

    const select: JSONObject = (
      deviceService.findBy.mock.calls[0]![0] as JSONObject
    )["select"] as JSONObject;
    expect(select["discoveredDetails"]).toBe(true);
    expect(select["lastSnmpSeenAt"]).toBe(true);
    // The device's own columns are still read beside them.
    expect(select["sysDescr"]).toBe(true);
    expect(select["sysObjectId"]).toBe(true);
  });

  test("a ping-only device a scan read as a Catalyst switch is drawn as a switch", async () => {
    deviceService.findBy.mockResolvedValue([
      pingOnlyDevice({
        sysDescr: scanReading(C2960X_SYS_DESCR, "2026-10-23T07:00:00.000Z"),
        sysObjectId: scanReading(
          "1.3.6.1.4.1.9.1.1208",
          "2026-10-23T07:00:00.000Z",
        ),
      }),
    ] as never);

    await callTopology({});

    expect(roleOf("10.20.12.7")).toBe("switch");
  });

  test("the same device without what discovery read is still drawn as unknown", async () => {
    deviceService.findBy.mockResolvedValue([pingOnlyDevice()] as never);

    await callTopology({});

    expect(roleOf("10.20.12.7")).toBe("unknown");
  });

  test("a device its own poll read since the scan is drawn as its poll says", async () => {
    const device: NetworkDevice = pingOnlyDevice({
      sysDescr: scanReading(C2960X_SYS_DESCR, "2026-10-23T07:00:00.000Z"),
    });
    device.sysDescr =
      "Cisco Adaptive Security Appliance Version 9.16(4), firewall";
    device.lastSnmpSeenAt = new Date("2026-10-23T08:00:00.000Z");
    deviceService.findBy.mockResolvedValue([device] as never);

    await callTopology({});

    expect(roleOf("10.20.12.7")).toBe("firewall");
  });

  test("an operator's role still beats anything discovery read", async () => {
    const device: NetworkDevice = pingOnlyDevice({
      sysDescr: scanReading(C2960X_SYS_DESCR, "2026-10-23T07:00:00.000Z"),
    });
    device.deviceRole = "router";
    deviceService.findBy.mockResolvedValue([device] as never);

    await callTopology({});

    expect(roleOf("10.20.12.7")).toBe("router");
  });
});

/*
 * Issue #6965: a monitor nobody checks - its monitoring turned off, or
 * archived - holds only the status its last check saw. A cable drawn by hand
 * and bound to such a monitor is still a line on the map, but it is drawn as
 * one nothing reports on, never red (or green) from that frozen status. The
 * Network Map's site links follow the same rule (NetworkSiteHierarchy).
 */
describe("POST /network-device/topology - a hand-drawn link takes its monitor's status only while the monitor is checked", () => {
  beforeEach(() => {
    resetTopologyMocks();
    deviceRoleService.findBy.mockResolvedValue([] as never);
  });

  function makeOfflineStatus(): MonitorStatus {
    const status: MonitorStatus = new MonitorStatus(ObjectID.generate());
    status.name = "Offline";
    status.isOfflineState = true;
    status.isOperationalState = false;
    return status;
  }

  function makeLinkMonitor(data: {
    statusId: ObjectID;
    disableActiveMonitoring?: boolean | undefined;
    isArchived?: boolean | undefined;
  }): Monitor {
    const monitor: Monitor = new Monitor(ObjectID.generate());
    monitor.currentMonitorStatusId = data.statusId;

    if (typeof data.disableActiveMonitoring === "boolean") {
      monitor.disableActiveMonitoring = data.disableActiveMonitoring;
    }

    if (typeof data.isArchived === "boolean") {
      monitor.isArchived = data.isArchived;
    }

    return monitor;
  }

  function makeManualLink(data: {
    name: string;
    from: NetworkDevice;
    to: NetworkDevice;
    monitor?: Monitor | undefined;
  }): NetworkDeviceLink {
    const link: NetworkDeviceLink = new NetworkDeviceLink(ObjectID.generate());
    link.name = data.name;
    link.fromDeviceId = data.from.id!;
    link.toDeviceId = data.to.id!;

    if (data.monitor) {
      link.monitor = data.monitor;
    }

    return link;
  }

  function edgeByName(name: string): JSONObject {
    const edge: JSONObject | undefined = (
      lastResponseBody()["edges"] as Array<JSONObject>
    ).find((candidate: JSONObject): boolean => {
      return candidate["name"] === name;
    });
    expect(edge).toBeDefined();
    return edge!;
  }

  test("the link query reads the two switches of the link's monitor beside its status", async () => {
    await callTopology({});

    const select: JSONObject = (
      deviceLinkService.findBy.mock.calls[0]![0] as JSONObject
    )["select"] as JSONObject;
    expect(select["monitor"]).toEqual({
      currentMonitorStatusId: true,
      isArchived: true,
      disableActiveMonitoring: true,
    });
  });

  test("a link whose monitor is checked and Offline is drawn down", async () => {
    const offline: MonitorStatus = makeOfflineStatus();
    const core: NetworkDevice = makeDevice("core-sw1");
    const access: NetworkDevice = makeDevice("access-sw1");

    deviceService.findBy.mockResolvedValue([core, access] as never);
    deviceLinkService.findBy.mockResolvedValue([
      makeManualLink({
        name: "Uplink",
        from: access,
        to: core,
        monitor: makeLinkMonitor({
          statusId: offline.id!,
          disableActiveMonitoring: false,
          isArchived: false,
        }),
      }),
    ] as never);
    monitorStatusService.findBy.mockResolvedValue([offline] as never);

    await callTopology({});

    expect(edgeByName("Uplink")["monitorState"]).toBe("down");
  });

  test.each([
    {
      label: "has its monitoring turned off",
      flags: { disableActiveMonitoring: true, isArchived: false },
    },
    {
      label: "is archived",
      flags: { disableActiveMonitoring: false, isArchived: true },
    },
  ])(
    "a link whose monitor $label is drawn with no status, and its frozen status is not even read",
    async ({
      flags,
    }: {
      flags: { disableActiveMonitoring: boolean; isArchived: boolean };
    }) => {
      const offline: MonitorStatus = makeOfflineStatus();
      const core: NetworkDevice = makeDevice("core-sw1");
      const access: NetworkDevice = makeDevice("access-sw1");

      deviceService.findBy.mockResolvedValue([core, access] as never);
      deviceLinkService.findBy.mockResolvedValue([
        makeManualLink({
          name: "Uplink",
          from: access,
          to: core,
          monitor: makeLinkMonitor({
            statusId: offline.id!,
            ...flags,
          }),
        }),
      ] as never);
      monitorStatusService.findBy.mockResolvedValue([offline] as never);

      await callTopology({});

      const edge: JSONObject = edgeByName("Uplink");
      // Still a line between the two devices...
      expect(edge["protocols"]).toEqual(["manual"]);
      // ...but not one the frozen Offline colors red.
      expect(edge["monitorState"]).toBeUndefined();
      /*
       * Nothing else on this map holds a status, so the status lookup has no
       * id to resolve: the frozen one never reaches it.
       */
      expect(monitorStatusService.findBy).not.toHaveBeenCalled();
    },
  );

  test("one link's monitor turned off leaves the other link's checked monitor in charge of its color", async () => {
    const offline: MonitorStatus = makeOfflineStatus();
    const core: NetworkDevice = makeDevice("core-sw1");
    const accessA: NetworkDevice = makeDevice("access-sw1");
    const accessB: NetworkDevice = makeDevice("access-sw2");

    deviceService.findBy.mockResolvedValue([core, accessA, accessB] as never);
    deviceLinkService.findBy.mockResolvedValue([
      makeManualLink({
        name: "Turned off",
        from: accessA,
        to: core,
        monitor: makeLinkMonitor({
          statusId: offline.id!,
          disableActiveMonitoring: true,
          isArchived: false,
        }),
      }),
      makeManualLink({
        name: "Checked",
        from: accessB,
        to: core,
        monitor: makeLinkMonitor({
          statusId: offline.id!,
          disableActiveMonitoring: false,
          isArchived: false,
        }),
      }),
    ] as never);
    monitorStatusService.findBy.mockResolvedValue([offline] as never);

    await callTopology({});

    expect(edgeByName("Turned off")["monitorState"]).toBeUndefined();
    expect(edgeByName("Checked")["monitorState"]).toBe("down");
  });

  /*
   * A monitor row read without either switch - an older reader, or a row
   * whose columns came back empty - is a monitor that is checked: the map
   * goes on drawing what it drew before the switches were read.
   */
  test("a link monitor read without its switches still colors the link", async () => {
    const offline: MonitorStatus = makeOfflineStatus();
    const core: NetworkDevice = makeDevice("core-sw1");
    const access: NetworkDevice = makeDevice("access-sw1");

    deviceService.findBy.mockResolvedValue([core, access] as never);
    deviceLinkService.findBy.mockResolvedValue([
      makeManualLink({
        name: "Uplink",
        from: access,
        to: core,
        monitor: makeLinkMonitor({ statusId: offline.id! }),
      }),
    ] as never);
    monitorStatusService.findBy.mockResolvedValue([offline] as never);

    await callTopology({});

    expect(edgeByName("Uplink")["monitorState"]).toBe("down");
  });

  test("a link with no monitor is drawn with no status, as before", async () => {
    const core: NetworkDevice = makeDevice("core-sw1");
    const access: NetworkDevice = makeDevice("access-sw1");

    deviceService.findBy.mockResolvedValue([core, access] as never);
    deviceLinkService.findBy.mockResolvedValue([
      makeManualLink({ name: "Uplink", from: access, to: core }),
    ] as never);

    await callTopology({});

    expect(edgeByName("Uplink")["monitorState"]).toBeUndefined();
  });
});

/*
 * Issue #7346: a monitor-backed device takes its status from its bound
 * monitor, and only while that monitor is checked - turned off or archived,
 * the server leaves the device's stamp empty, so the map draws it "unknown".
 * The device pages say why ("Monitoring off", "Monitor archived") and open
 * the monitor; the map's drawer said "Unknown" and nothing else. So each
 * device node carries why nothing checks its bound monitor, and which
 * monitor that is - and a node whose monitor is checked carries nothing.
 */
describe("POST /network-device/topology - a device node says why nothing checks its bound monitor", () => {
  beforeEach(() => {
    resetTopologyMocks();
    deviceRoleService.findBy.mockResolvedValue([] as never);
  });

  function makeBoundDevice(data: {
    name: string;
    monitoringMethod?: NetworkDeviceMonitoringMethod | undefined;
    monitorId?: ObjectID | undefined;
    disableActiveMonitoring?: boolean | undefined;
    isArchived?: boolean | undefined;
    // Read without the monitor at all - an older reader.
    withoutMonitor?: boolean | undefined;
  }): NetworkDevice {
    const device: NetworkDevice = makeDevice(data.name);
    device.monitoringMethod =
      data.monitoringMethod || NetworkDeviceMonitoringMethod.Monitor;

    if (data.monitorId) {
      device.monitorId = data.monitorId;
    }

    if (!data.withoutMonitor) {
      const monitor: Monitor = new Monitor(data.monitorId);

      if (typeof data.disableActiveMonitoring === "boolean") {
        monitor.disableActiveMonitoring = data.disableActiveMonitoring;
      }

      if (typeof data.isArchived === "boolean") {
        monitor.isArchived = data.isArchived;
      }

      device.monitor = monitor;
    }

    return device;
  }

  function nodeByName(name: string): JSONObject {
    const node: JSONObject | undefined = (
      lastResponseBody()["nodes"] as Array<JSONObject>
    ).find((candidate: JSONObject): boolean => {
      return candidate["name"] === name;
    });
    expect(node).toBeDefined();
    return node!;
  }

  test("the device query reads the bound monitor's id and its two switches", async () => {
    await callTopology({});

    const select: JSONObject = (
      deviceService.findBy.mock.calls[0]![0] as JSONObject
    )["select"] as JSONObject;
    expect(select["monitorId"]).toBe(true);
    expect(select["monitor"]).toEqual({
      isArchived: true,
      disableActiveMonitoring: true,
    });
    // Still the columns the device's own status is drawn from.
    expect(select["monitoringMethod"]).toBe(true);
    expect(select["currentMonitorStatusId"]).toBe(true);
  });

  test.each([
    {
      label: "has its monitoring turned off",
      flags: { disableActiveMonitoring: true, isArchived: false },
      reason: "monitoringOff",
    },
    {
      label: "is archived",
      flags: { disableActiveMonitoring: false, isArchived: true },
      reason: "monitorArchived",
    },
    {
      label: "is archived with its monitoring turned off too",
      flags: { disableActiveMonitoring: true, isArchived: true },
      reason: "monitorArchived",
    },
  ])(
    "a monitor-backed device whose monitor $label is unknown, and its node names the reason and the monitor",
    async ({
      flags,
      reason,
    }: {
      flags: { disableActiveMonitoring: boolean; isArchived: boolean };
      reason: string;
    }) => {
      const monitorId: ObjectID = ObjectID.generate();
      deviceService.findBy.mockResolvedValue([
        makeBoundDevice({ name: "branch-ap", monitorId, ...flags }),
      ] as never);

      await callTopology({});

      const node: JSONObject = nodeByName("branch-ap");
      expect(node["status"]).toBe("unknown");
      expect(node["isManaged"]).toBe(true);
      expect(node["monitorNotChecked"]).toEqual({
        monitorId: monitorId.toString(),
        reason,
      });
      // A JSON payload: the id is a string, not an ObjectID.
      expect(
        typeof (node["monitorNotChecked"] as JSONObject)["monitorId"],
      ).toBe("string");
    },
  );

  test("a monitor-backed device whose monitor is checked carries no reason at all", async () => {
    deviceService.findBy.mockResolvedValue([
      makeBoundDevice({
        name: "branch-ap",
        monitorId: ObjectID.generate(),
        disableActiveMonitoring: false,
        isArchived: false,
      }),
    ] as never);

    await callTopology({});

    expect(Object.keys(nodeByName("branch-ap"))).not.toContain(
      "monitorNotChecked",
    );
  });

  test("a monitor read without its switches counts as checked", async () => {
    deviceService.findBy.mockResolvedValue([
      makeBoundDevice({ name: "branch-ap", monitorId: ObjectID.generate() }),
      makeBoundDevice({
        name: "branch-ap-2",
        monitorId: ObjectID.generate(),
        withoutMonitor: true,
      }),
    ] as never);

    await callTopology({});

    expect(nodeByName("branch-ap")["monitorNotChecked"]).toBeUndefined();
    expect(nodeByName("branch-ap-2")["monitorNotChecked"]).toBeUndefined();
  });

  /*
   * A probe-polled device judges itself by its own poll: a monitor watching
   * it, turned off or not, is not why it reads what it reads.
   */
  test("a probe-polled device with a turned-off monitor beside it carries no reason", async () => {
    deviceService.findBy.mockResolvedValue([
      makeBoundDevice({
        name: "core-sw1",
        monitoringMethod: NetworkDeviceMonitoringMethod.Probe,
        monitorId: ObjectID.generate(),
        disableActiveMonitoring: true,
        isArchived: true,
      }),
    ] as never);

    await callTopology({});

    expect(nodeByName("core-sw1")["monitorNotChecked"]).toBeUndefined();
  });

  // Nothing bound: the device pages' "No monitor", not this.
  test("a monitor-backed device with no monitor bound carries no reason", async () => {
    deviceService.findBy.mockResolvedValue([
      makeBoundDevice({
        name: "branch-ap",
        disableActiveMonitoring: true,
        isArchived: true,
      }),
    ] as never);

    await callTopology({});

    expect(nodeByName("branch-ap")["monitorNotChecked"]).toBeUndefined();
  });

  test("each device's node names its own monitor: one turned off, one archived, one checked", async () => {
    const offId: ObjectID = ObjectID.generate();
    const archivedId: ObjectID = ObjectID.generate();
    deviceService.findBy.mockResolvedValue([
      makeBoundDevice({
        name: "ap-off",
        monitorId: offId,
        disableActiveMonitoring: true,
        isArchived: false,
      }),
      makeBoundDevice({
        name: "ap-archived",
        monitorId: archivedId,
        disableActiveMonitoring: false,
        isArchived: true,
      }),
      makeBoundDevice({
        name: "ap-checked",
        monitorId: ObjectID.generate(),
        disableActiveMonitoring: false,
        isArchived: false,
      }),
    ] as never);

    await callTopology({});

    expect(nodeByName("ap-off")["monitorNotChecked"]).toEqual({
      monitorId: offId.toString(),
      reason: "monitoringOff",
    });
    expect(nodeByName("ap-archived")["monitorNotChecked"]).toEqual({
      monitorId: archivedId.toString(),
      reason: "monitorArchived",
    });
    expect(nodeByName("ap-checked")["monitorNotChecked"]).toBeUndefined();
  });
});
