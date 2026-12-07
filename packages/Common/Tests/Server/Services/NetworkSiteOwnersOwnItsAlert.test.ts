import AlertService from "../../../Server/Services/AlertService";
import AlertSeverityService from "../../../Server/Services/AlertSeverityService";
import NetworkSiteOwnerTeamService from "../../../Server/Services/NetworkSiteOwnerTeamService";
import NetworkSiteOwnerUserService from "../../../Server/Services/NetworkSiteOwnerUserService";
import NetworkSiteService from "../../../Server/Services/NetworkSiteService";
import CreateBy from "../../../Server/Types/Database/CreateBy";
import logger from "../../../Server/Utils/Logger";
import CreatedNotificationHold, {
  OwnersAddedBy,
} from "../../../Server/Utils/Notification/CreatedNotificationHold";
import Alert from "../../../Models/DatabaseModels/Alert";
import MonitorStatus from "../../../Models/DatabaseModels/MonitorStatus";
import NetworkSite from "../../../Models/DatabaseModels/NetworkSite";
import NetworkSiteOwnerTeam from "../../../Models/DatabaseModels/NetworkSiteOwnerTeam";
import NetworkSiteOwnerUser from "../../../Models/DatabaseModels/NetworkSiteOwnerUser";
import ObjectID from "../../../Types/ObjectID";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * A NETWORK SITE'S OWNERS OWN THE ALERT IT RAISES (#10188).
 *
 * A site that alerts when it is unhealthy raises one alert when its health
 * rolls up unhealthy (NetworkSiteService.syncSiteAlertForStatusTransition).
 * Sites have owners now - the Sites list adds and removes them in bulk, a
 * Meraki import's 700 stores at a time - and what owning a site does is
 * this:
 *
 *   - the site's people and teams are handed over with the alert's create
 *     to be its owners, told as any alert's owners are (notify owners on).
 *     The alert's own first steps add them - or its follow-up job, should
 *     the server stop right after the create, which lost them when the site
 *     added them once the create had returned (#12642);
 *   - so the alert's "Alert Created" notification waits for them as it
 *     waits for any owners its chain adds (CreatedNotificationHold): the
 *     site no longer holds it itself;
 *   - a site nobody owns hands over nobody, and its alert's created
 *     notification goes to the project's owners as before;
 *   - a failed read of its owners never loses the alert: it is raised
 *     without them, and the site still tracks it.
 *
 * And the owners are read for the one site, in its project, as OneUptime,
 * before the alert is created.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "10188000-0000-4000-8000-0000000000a1",
);
const SITE_ID: ObjectID = new ObjectID("10188000-0000-4000-8000-0000000000b1");
const SEVERITY_ID: ObjectID = new ObjectID(
  "10188000-0000-4000-8000-0000000000c1",
);
const ALERT_ID: ObjectID = new ObjectID("10188000-0000-4000-8000-0000000000d1");
const ALICE: ObjectID = new ObjectID("10188000-0000-4000-8000-0000000000e1");
const BOB: ObjectID = new ObjectID("10188000-0000-4000-8000-0000000000e2");
const STORE_OPS: ObjectID = new ObjectID(
  "10188000-0000-4000-8000-0000000000f1",
);

function store(): NetworkSite {
  const site: NetworkSite = new NetworkSite(SITE_ID);
  site.projectId = PROJECT_ID;
  site.name = "Store 0660";
  site.shouldAlertWhenUnhealthy = true;
  return site;
}

function offline(): MonitorStatus {
  const status: MonitorStatus = new MonitorStatus();
  status.name = "Offline";
  status.isOperationalState = false;
  return status;
}

// The private seam the rollup calls when a site's status moves.
async function siteGoesUnhealthy(site: NetworkSite): Promise<void> {
  await (
    NetworkSiteService as unknown as {
      syncSiteAlertForStatusTransition: (data: {
        site: NetworkSite;
        newStatus: MonitorStatus | null;
      }) => Promise<void>;
    }
  ).syncSiteAlertForStatusTransition({ site: site, newStatus: offline() });
}

let createdWith: Array<CreateBy<Alert>> = [];
// What happened, in order: "owners read" and "create".
let events: Array<string> = [];
let heldForTheSiteWhileCreating: Array<boolean> = [];
let addOwnersCalls: Array<Array<unknown>> = [];
let siteAlertWrites: Array<{ id: ObjectID; data: unknown }> = [];

beforeEach(() => {
  createdWith = [];
  events = [];
  heldForTheSiteWhileCreating = [];
  addOwnersCalls = [];
  siteAlertWrites = [];

  jest.spyOn(AlertSeverityService, "findOneBy").mockResolvedValue({
    id: SEVERITY_ID,
  } as never);

  jest.spyOn(AlertService, "create").mockImplementation((async (
    createBy: CreateBy<Alert>,
  ): Promise<Alert> => {
    createdWith.push(createBy);
    events.push("create");
    heldForTheSiteWhileCreating.push(
      CreatedNotificationHold.isAddingOwners(createBy as never, [
        OwnersAddedBy.Caller,
      ]),
    );
    return new Alert(ALERT_ID);
  }) as never);

  jest.spyOn(AlertService, "addOwners").mockImplementation((async (
    ...args: Array<unknown>
  ): Promise<unknown> => {
    addOwnersCalls.push(args);
    return { added: [], skipped: [] };
  }) as never);

  jest
    .spyOn(NetworkSiteService, "updateColumnsByIdWithoutHooks")
    .mockImplementation((async (data: {
      id: ObjectID;
      data: unknown;
    }): Promise<void> => {
      siteAlertWrites.push(data);
    }) as never);

  jest.spyOn(logger, "error").mockImplementation((() => {}) as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

function ownedBy(data: { users: Array<ObjectID>; teams: Array<ObjectID> }): {
  userQueries: Array<unknown>;
  teamQueries: Array<unknown>;
} {
  const userQueries: Array<unknown> = [];
  const teamQueries: Array<unknown> = [];

  jest
    .spyOn(NetworkSiteOwnerUserService, "findAllBy")
    .mockImplementation((async (findBy: { query: unknown; props: unknown }) => {
      userQueries.push(findBy);
      events.push("owners read");
      return data.users.map((userId: ObjectID): NetworkSiteOwnerUser => {
        const row: NetworkSiteOwnerUser = new NetworkSiteOwnerUser();
        row.userId = userId;
        return row;
      });
    }) as never);

  jest
    .spyOn(NetworkSiteOwnerTeamService, "findAllBy")
    .mockImplementation((async (findBy: { query: unknown; props: unknown }) => {
      teamQueries.push(findBy);
      events.push("owners read");
      return data.teams.map((teamId: ObjectID): NetworkSiteOwnerTeam => {
        const row: NetworkSiteOwnerTeam = new NetworkSiteOwnerTeam();
        row.teamId = teamId;
        return row;
      });
    }) as never);

  return { userQueries, teamQueries };
}

function ids(value: unknown): Array<string> {
  return ((value as Array<ObjectID> | undefined) || []).map(
    (id: ObjectID): string => {
      return id.toString();
    },
  );
}

describe("a network site's owners own the alert it raises", () => {
  test("REGRESSION: its people and teams go with the alert's create, to be told as any alert's are - not added once it returns", async () => {
    ownedBy({ users: [ALICE, BOB], teams: [STORE_OPS] });

    await siteGoesUnhealthy(store());

    expect(createdWith).toHaveLength(1);
    expect(createdWith[0]!.data.title).toBe(
      "Network site Store 0660 is Offline",
    );

    // Handed over with the create, for the alert's own first steps to add.
    const miscDataProps: Record<string, unknown> =
      createdWith[0]!.miscDataProps || {};

    expect(ids(miscDataProps["ownerUsers"])).toEqual([
      ALICE.toString(),
      BOB.toString(),
    ]);
    expect(ids(miscDataProps["ownerTeams"])).toEqual([STORE_OPS.toString()]);
    expect(miscDataProps["notifyOwners"]).toBe(true);
    // As OneUptime: only a root create's ask to tell them is honoured.
    expect(createdWith[0]!.props.isRoot).toBe(true);

    // Nothing is left for the site to add once the create returns.
    expect(addOwnersCalls).toEqual([]);

    // The site tracks its open alert.
    expect(siteAlertWrites).toEqual([
      { id: SITE_ID, data: { currentActiveAlertId: ALERT_ID } },
    ]);
  });

  test("the owners are read for the one site, in its project, as OneUptime - before the alert is created", async () => {
    const reads: { userQueries: Array<unknown>; teamQueries: Array<unknown> } =
      ownedBy({ users: [ALICE], teams: [] });

    await siteGoesUnhealthy(store());

    for (const read of [...reads.userQueries, ...reads.teamQueries]) {
      expect(read).toMatchObject({
        query: { networkSiteId: SITE_ID, projectId: PROJECT_ID },
        props: { isRoot: true },
      });
    }

    expect(reads.userQueries).toHaveLength(1);
    expect(reads.teamQueries).toHaveLength(1);
    expect(events).toEqual(["owners read", "owners read", "create"]);
  });

  test("the site holds no Created notification itself: the alert's chain adds the owners it waits for", async () => {
    ownedBy({ users: [ALICE], teams: [STORE_OPS] });

    await siteGoesUnhealthy(store());

    // Not said to be adding owners once the create returns: there are none to add then.
    expect(heldForTheSiteWhileCreating).toEqual([false]);
    expect(
      CreatedNotificationHold.isAddingOwners(createdWith[0]! as never, [
        OwnersAddedBy.Caller,
      ]),
    ).toBe(false);
  });

  test("a site nobody owns hands over nobody", async () => {
    ownedBy({ users: [], teams: [] });

    await siteGoesUnhealthy(store());

    expect(createdWith).toHaveLength(1);
    expect(createdWith[0]!.miscDataProps).toEqual({});
    expect(addOwnersCalls).toEqual([]);
  });

  test("a failed read of its owners never loses the alert: it is raised without them, and logged", async () => {
    jest
      .spyOn(NetworkSiteOwnerUserService, "getSiteOwners")
      .mockRejectedValue(new Error("connection reset") as never);

    await siteGoesUnhealthy(store());

    expect(createdWith).toHaveLength(1);
    expect(createdWith[0]!.miscDataProps).toEqual({});
    expect(addOwnersCalls).toEqual([]);
    expect(siteAlertWrites).toEqual([
      { id: SITE_ID, data: { currentActiveAlertId: ALERT_ID } },
    ]);
    expect(logger.error).toHaveBeenCalled();
  });

  test("a site that does not alert raises nothing, so reads no owners", async () => {
    const reads: { userQueries: Array<unknown>; teamQueries: Array<unknown> } =
      ownedBy({ users: [ALICE], teams: [] });

    const quiet: NetworkSite = store();
    quiet.shouldAlertWhenUnhealthy = false;

    await siteGoesUnhealthy(quiet);

    expect(createdWith).toEqual([]);
    expect(reads.userQueries).toEqual([]);
    expect(reads.teamQueries).toEqual([]);
    expect(addOwnersCalls).toEqual([]);
  });
});
