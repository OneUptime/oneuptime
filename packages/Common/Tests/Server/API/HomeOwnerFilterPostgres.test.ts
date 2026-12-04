import { mockRouter } from "./Helpers";
import PostgresListRouteHarness, {
  ListRequest,
} from "./PostgresListRouteHarness";
import AlertAPI from "../../../Server/API/AlertAPI";
import ArchivableValueAPI from "../../../Server/API/ArchivableValueAPI";
import DashboardHomeOverviewAPI from "../../../Server/API/DashboardHomeOverviewAPI";
import IncidentAPI from "../../../Server/API/IncidentAPI";
import MonitorAPI from "../../../Server/API/MonitorAPI";
import ScheduledMaintenanceAPI from "../../../Server/API/ScheduledMaintenanceAPI";
import ServiceLevelObjectiveAPI from "../../../Server/API/ServiceLevelObjectiveAPI";
import ScheduledMaintenanceStateService, {
  Service as ScheduledMaintenanceStateServiceType,
} from "../../../Server/Services/ScheduledMaintenanceStateService";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Incident from "../../../Models/DatabaseModels/Incident";
import ScheduledMaintenance from "../../../Models/DatabaseModels/ScheduledMaintenance";
import ScheduledMaintenanceState from "../../../Models/DatabaseModels/ScheduledMaintenanceState";
import OwnedBy, {
  OWNED_BY_QUERY_KEY,
} from "../../../Types/BaseDatabase/OwnedBy";
import PermissionScope from "../../../Types/Database/AccessControl/PermissionScope";
import {
  HOME_OVERVIEW_PARTS,
  HOME_OVERVIEW_TOTALS,
} from "../../../Types/Dashboard/DashboardHomeOverview";
import Dictionary from "../../../Types/Dictionary";
import { JSONObject } from "../../../Types/JSON";
import NotAuthorizedException from "../../../Types/Exception/NotAuthorizedException";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import SloStatus from "../../../Types/ServiceLevelObjective/SloStatus";
import ModelListCache from "../../../UI/Utils/ModelListCache";
import ProjectUtil from "../../../UI/Utils/Project";
import {
  fetchHomeOverview,
  HomeList,
  HomeOverviewData,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Home/HomeOverviewData";
import { isHomeOwnerFilterRefused } from "../../../../App/FeatureSet/Dashboard/src/Components/Home/HomeOwnerFilter";
import { fetchUpcomingMaintenance } from "../../../../App/FeatureSet/Dashboard/src/Components/Home/UpcomingMaintenance";
import { FilterOperator } from "../../../../App/FeatureSet/Dashboard/src/Components/ResourceOwners/FilterChipDropdownTypes";
import {
  buildOwnerFacetQuery,
  OWNER_ME_KEY,
  OWNER_MY_TEAMS_KEY,
} from "../../../../App/FeatureSet/Dashboard/src/Components/ResourceOwners/OwnerFacetQuery";
import { getJestSpyOn } from "../../Spy";
import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * HOME, FILTERED BY OWNER, ANSWERED BY POSTGRES (#12701).
 *
 * Home's Owner chip narrows its five numbers - open incidents, open alerts,
 * monitors that are not operational, maintenance in progress, SLOs at risk -
 * the rows of Needs attention and Upcoming maintenance to what the chip
 * matches. Here Home's own read code (fetchHomeOverview and
 * fetchUpcomingMaintenance, the Dashboard's) runs as it runs in the
 * browser, with the filter the chip's own code builds from what was picked
 * (buildOwnerFacetQuery), and every request it sends - the one request for
 * the five parts and the two totals (#12710), which carries the filter, and
 * Upcoming maintenance's state list and list - is answered by the route the
 * app registers for it, as a person of the project
 * (PostgresListRouteHarness): the user middleware reading their teams and
 * permission rows from the tables, the permission pipeline, each kind's own
 * service and TypeORM, on migrated Postgres. So each number below is what a
 * person in that project would read on Home:
 *
 *   - by a person, a team, a person and a team, two teams, not a team,
 *     nobody (Owner is empty) and anyone (Owner is not empty): the records
 *     those owners match, of each kind - a record two of them own counted
 *     once, a team's records not its members', an owner row marked deleted
 *     no owner - and nothing closed, resolved, ended, healthy, archived,
 *     switched off or of another project, whoever owns it;
 *   - Me and My teams (#12702) are read for whoever opens Home: the same
 *     filter shows Ada her records and Bob his, and My teams what their
 *     team owns;
 *   - the totals that tell "nothing is wrong" from "nothing is set up" stay
 *     the project's, and are read without the filter;
 *   - the filter never shows more than the reader could see without it: a
 *     private incident of a team they are not in stays out;
 *   - the chip is offered (isHomeOwnerFilterRefused, from the permissions
 *     the server tells the browser) exactly when the server answers every
 *     read it filters: by the project's own roles, by a custom role that
 *     reads every kind and its owners, and not by one that may read every
 *     kind but not, for one of them, who owns it.
 *
 * Opt in with RUN_POSTGRES_PICKER_SEARCH_TESTS=true (see the harness).
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_PICKER_SEARCH_TESTS"] === "true"
    ? describe
    : describe.skip;

jest.mock("../../../Server/EnvironmentConfig", () => {
  return {
    ...(jest.requireActual("../../../Server/EnvironmentConfig") as Record<
      string,
      unknown
    >),
    IsBillingEnabled: false,
  };
});

jest.mock("../../../Server/Utils/Express", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "../../../Server/Utils/Express",
  ) as Record<string, unknown>;

  return {
    ...actual,
    __esModule: true,
    default: {
      ...((actual["default"] as Record<string, unknown>) || {}),
      getRouter: () => {
        return mockRouter;
      },
    },
    getRouter: () => {
      return mockRouter;
    },
  };
});

jest.mock("../../../Server/Utils/Response", () => {
  return {
    __esModule: true,
    default: {
      sendEntityResponse: jest.fn(),
      sendEntityArrayResponse: jest.fn(),
      sendJsonObjectResponse: jest.fn(),
      sendEmptySuccessResponse: jest.fn(),
      sendErrorResponse: jest.fn(),
      setNoCacheHeaders: jest.fn(),
    },
  };
});

// The data source is the harness's; the app's own needs no migrations.
jest.mock("../../../Server/Infrastructure/Postgres/DataSourceOptions", () => {
  return {};
});

// Who owns a record of the project, as it was seeded.
type Owners =
  // Ada owns it.
  | "ada"
  // The SRE team owns it; Ada and Bob are in it.
  | "sre"
  // Bob owns it.
  | "bob"
  // Ada and the SRE team both own it.
  | "adaAndSre"
  // Nobody owns it.
  | "nobody"
  // The Payments team owns it; nobody is in it.
  | "payments"
  // Ada owned it: her owner row is marked deleted.
  | "adaRemoved";

// The open records of each kind, in the order they were seeded.
const OPEN: Array<Owners> = [
  "ada",
  "sre",
  "bob",
  "adaAndSre",
  "nobody",
  "payments",
  "adaRemoved",
];

const OWNERS_IN_WORDS: Record<Owners, string> = {
  ada: "owned by Ada",
  sre: "owned by the SRE team",
  bob: "owned by Bob",
  adaAndSre: "owned by Ada and the SRE team",
  nobody: "owned by nobody",
  payments: "owned by the Payments team",
  adaRemoved: "Ada no longer owns",
};

// What Home counts and lists, by the list of the overview it is in.
type HomeListName =
  | "activeIncidents"
  | "activeAlerts"
  | "notOperationalMonitors"
  | "ongoingMaintenance"
  | "slosNeedingAttention";

interface HomeKind {
  list: HomeListName;
  // How its records are named here: "Incident owned by Ada".
  noun: string;
  table: string;
  ownerUserTable: string;
  ownerTeamTable: string;
  // The column of an owner row that names its record.
  recordColumn: string;
  // The column a record's name is in.
  nameColumn: "title" | "name";
}

const HOME_KINDS: Array<HomeKind> = [
  {
    list: "activeIncidents",
    noun: "Incident",
    table: "Incident",
    ownerUserTable: "IncidentOwnerUser",
    ownerTeamTable: "IncidentOwnerTeam",
    recordColumn: "incidentId",
    nameColumn: "title",
  },
  {
    list: "activeAlerts",
    noun: "Alert",
    table: "Alert",
    ownerUserTable: "AlertOwnerUser",
    ownerTeamTable: "AlertOwnerTeam",
    recordColumn: "alertId",
    nameColumn: "title",
  },
  {
    list: "notOperationalMonitors",
    noun: "Monitor",
    table: "Monitor",
    ownerUserTable: "MonitorOwnerUser",
    ownerTeamTable: "MonitorOwnerTeam",
    recordColumn: "monitorId",
    nameColumn: "name",
  },
  {
    list: "ongoingMaintenance",
    noun: "Maintenance in progress",
    table: "ScheduledMaintenance",
    ownerUserTable: "ScheduledMaintenanceOwnerUser",
    ownerTeamTable: "ScheduledMaintenanceOwnerTeam",
    recordColumn: "scheduledMaintenanceId",
    nameColumn: "title",
  },
  {
    list: "slosNeedingAttention",
    noun: "SLO",
    table: "ServiceLevelObjective",
    ownerUserTable: "ServiceLevelObjectiveOwnerUser",
    ownerTeamTable: "ServiceLevelObjectiveOwnerTeam",
    recordColumn: "serviceLevelObjectiveId",
    nameColumn: "name",
  },
];

// Upcoming maintenance: events of the same kind, waiting for their start.
const UPCOMING_NOUN: string = "Upcoming maintenance";

const nameOf: (noun: string, owners: Owners) => string = (
  noun: string,
  owners: Owners,
): string => {
  return `${noun} ${OWNERS_IN_WORDS[owners]}`;
};

// The tables Home's reads touch with rows in them, besides the member's.
const TABLES: Array<string> = [
  "IncidentState",
  "IncidentSeverity",
  "AlertState",
  "AlertSeverity",
  "MonitorStatus",
  "ScheduledMaintenanceState",
  ...HOME_KINDS.flatMap((kind: HomeKind): Array<string> => {
    return [kind.table, kind.ownerUserTable, kind.ownerTeamTable];
  }),
];

interface RequiredColumn {
  name: string;
  type: string;
  udt: string;
  length: number | null;
}

// Someone Home is read as: in a team of their own, holding `permissions`.
interface Reader {
  name: string;
  userId: ObjectID;
  teamId: ObjectID;
  permissions: Array<Permission>;
}

const readerOf: (name: string, permissions: Array<Permission>) => Reader = (
  name: string,
  permissions: Array<Permission>,
): Reader => {
  return {
    name: name,
    userId: ObjectID.generate(),
    teamId: ObjectID.generate(),
    permissions: permissions,
  };
};

// What reads every kind Home counts, and every list of states it reads first.
const READS_EVERY_KIND: Array<Permission> = [
  Permission.ReadProjectIncident,
  Permission.ReadIncidentState,
  Permission.ReadIncidentSeverity,
  Permission.ReadAlert,
  Permission.ReadAlertState,
  Permission.ReadAlertSeverity,
  Permission.ReadProjectMonitor,
  Permission.ReadProjectMonitorStatus,
  Permission.ReadProjectScheduledMaintenance,
  Permission.ReadScheduledMaintenanceState,
  Permission.ReadServiceLevelObjective,
];

// And who owns each of them.
const READS_EVERY_OWNER: Array<Permission> = [
  Permission.ReadIncidentOwnerUser,
  Permission.ReadIncidentOwnerTeam,
  Permission.ReadAlertOwnerUser,
  Permission.ReadAlertOwnerTeam,
  Permission.ReadMonitorOwnerUser,
  Permission.ReadMonitorOwnerTeam,
  Permission.ReadScheduledMaintenanceOwnerUser,
  Permission.ReadScheduledMaintenanceOwnerTeam,
  Permission.ReadServiceLevelObjectiveOwnerUser,
  Permission.ReadServiceLevelObjectiveOwnerTeam,
];

// The product viewers, who read their product's owners; SLOs have no such role.
const PRODUCT_VIEWERS: Array<Permission> = [
  Permission.IncidentViewer,
  Permission.AlertViewer,
  Permission.MonitorViewer,
  Permission.ScheduledMaintenanceViewer,
  Permission.ReadServiceLevelObjective,
];

// Who the member set up first reads Home as: the project's default role.
const MEMBER: Reader = readerOf("Project Member", [Permission.ProjectMember]);
const PROJECT_OWNER: Reader = readerOf("Project Owner", [
  Permission.ProjectOwner,
]);

/*
 * Each reader of the role matrix, and whether the chip is theirs: the
 * project's roles, a custom role reading every kind and its owners, and two
 * that may read every kind but not who owns some of them.
 */
const ROLES: Array<[Reader, boolean]> = [
  [PROJECT_OWNER, true],
  [readerOf("Project Admin", [Permission.ProjectAdmin]), true],
  [MEMBER, true],
  [readerOf("Viewer", [Permission.Viewer]), true],
  [
    readerOf("a custom role reading every kind and its owners", [
      ...READS_EVERY_KIND,
      ...READS_EVERY_OWNER,
    ]),
    true,
  ],
  [
    readerOf("the product viewers, with who owns SLOs", [
      ...PRODUCT_VIEWERS,
      Permission.ReadServiceLevelObjectiveOwnerUser,
      Permission.ReadServiceLevelObjectiveOwnerTeam,
    ]),
    true,
  ],
  [
    readerOf("the product viewers, without who owns SLOs", PRODUCT_VIEWERS),
    false,
  ],
  [
    readerOf("a custom role reading every kind but none of its owners", [
      ...READS_EVERY_KIND,
    ]),
    false,
  ],
];

/*
 * What one reading of Home answered, and what it asked: the bodies of its
 * one request for the batch, and Upcoming maintenance's list reads.
 */
interface HomeRead {
  overview: HomeOverviewData;
  upcoming: { items: Array<ScheduledMaintenance>; count: number };
  posts: Array<JSONObject>;
  reads: Array<ListRequest>;
}

describePostgres(
  "Home, filtered by owner, counts on Postgres what the Owner chip matches (#12701)",
  () => {
    const harness: PostgresListRouteHarness = new PostgresListRouteHarness({
      schemaPrefix: "home_owner_filter",
      tables: TABLES,
    });

    /*
     * The routes Home reads through, as the app registers them: its one
     * request (DashboardHomeOverviewAPI, registered as it is imported), and
     * the lists Upcoming maintenance and the chip's permission check read.
     */
    new IncidentAPI();
    new AlertAPI();
    new MonitorAPI();
    new ScheduledMaintenanceAPI();
    new ServiceLevelObjectiveAPI();
    new ArchivableValueAPI<
      ScheduledMaintenanceState,
      ScheduledMaintenanceStateServiceType
    >(ScheduledMaintenanceState, ScheduledMaintenanceStateService);

    const projectId: ObjectID = ObjectID.generate();
    const otherProjectId: ObjectID = ObjectID.generate();

    // The people and teams records are owned by.
    const adaId: ObjectID = ObjectID.generate();
    const bobId: ObjectID = ObjectID.generate();
    const sreTeamId: ObjectID = ObjectID.generate();
    const paymentsTeamId: ObjectID = ObjectID.generate();

    // The states and statuses the records are in.
    const incidentStates: Dictionary<ObjectID> = {};
    const alertStates: Dictionary<ObjectID> = {};
    const maintenanceStates: Dictionary<ObjectID> = {};
    const monitorStatuses: Dictionary<ObjectID> = {};
    const incidentSeverityId: ObjectID = ObjectID.generate();
    const alertSeverityId: ObjectID = ObjectID.generate();

    const requiredColumns: Dictionary<Array<RequiredColumn>> = {};

    // An hour from the moment the suite started, `hours` times over.
    const startedAt: number = Date.now();
    const hoursFromNow: (hours: number) => Date = (hours: number): Date => {
      return new Date(startedAt + hours * 60 * 60 * 1000);
    };

    /*
     * A row of a copied table, every column a row needs given a value of
     * its type, and `row` over them.
     */
    const insertRow: (
      table: string,
      row: Dictionary<unknown>,
    ) => Promise<void> = async (
      table: string,
      row: Dictionary<unknown>,
    ): Promise<void> => {
      const filled: Dictionary<unknown> = {};
      const text: string = ObjectID.generate().toString();

      for (const column of requiredColumns[table] || []) {
        if (column.name in row) {
          continue;
        }

        if (column.udt === "uuid") {
          filled[column.name] = ObjectID.generate();
        } else if (["varchar", "text", "bpchar"].includes(column.udt)) {
          const value: string = `${column.name}-${text}`;
          filled[column.name] = column.length
            ? value.slice(0, column.length)
            : value;
        } else if (
          ["int2", "int4", "int8", "numeric", "float4", "float8"].includes(
            column.udt,
          )
        ) {
          filled[column.name] = 1;
        } else if (column.udt === "bool") {
          filled[column.name] = false;
        } else if (["timestamptz", "timestamp", "date"].includes(column.udt)) {
          filled[column.name] = new Date(startedAt);
        } else if (column.udt === "jsonb" || column.udt === "json") {
          filled[column.name] = "{}";
        } else if (column.type === "ARRAY") {
          filled[column.name] = "{}";
        } else if (column.type === "USER-DEFINED") {
          const labels: Array<{ enumlabel: string }> = (await harness.query(
            `SELECT e."enumlabel" FROM pg_enum e JOIN pg_type t ON t.oid = e."enumtypid" WHERE t."typname" = $1 ORDER BY e."enumsortorder" LIMIT 1`,
            [column.udt],
          )) as Array<{ enumlabel: string }>;
          filled[column.name] = labels[0]?.enumlabel;
        } else {
          throw new Error(
            `${table}.${column.name}: no value for a column of type ${column.type}.`,
          );
        }
      }

      await harness.insert(table, { ...filled, ...row });
    };

    // A person, in a team of their own that holds their permissions.
    const insertReader: (reader: Reader) => Promise<void> = async (
      reader: Reader,
    ): Promise<void> => {
      await insertRow("User", {
        _id: reader.userId,
        // A person's name is at most 50 characters; the role says who they are.
        name: "Home reader",
        email: `${reader.userId.toString()}@example.com`,
        slug: reader.userId.toString(),
        version: 1,
      });

      await insertRow("Team", {
        _id: reader.teamId,
        projectId: projectId,
        name: `The team of ${reader.name}`,
        slug: reader.teamId.toString(),
        version: 1,
      });

      await insertRow("TeamMember", {
        _id: ObjectID.generate(),
        projectId: projectId,
        teamId: reader.teamId,
        userId: reader.userId,
        hasAcceptedInvitation: true,
        version: 1,
      });

      for (const permission of reader.permissions) {
        await insertRow("TeamPermission", {
          _id: ObjectID.generate(),
          projectId: projectId,
          teamId: reader.teamId,
          permission: permission,
          isBlockPermission: false,
          scope: PermissionScope.All,
          version: 1,
        });
      }
    };

    // A state or status of the project's, with its place and flags.
    const insertState: (
      table: string,
      name: string,
      columns: Dictionary<unknown>,
    ) => Promise<ObjectID> = async (
      table: string,
      name: string,
      columns: Dictionary<unknown>,
    ): Promise<ObjectID> => {
      const id: ObjectID = ObjectID.generate();

      // A slug, where the table has one, is filled in as every required column is.
      await insertRow(table, {
        _id: id,
        projectId: projectId,
        name: name,
        color: "#16a34a",
        isArchived: false,
        version: 1,
        ...columns,
      });

      return id;
    };

    // The owner rows of a record, as they were seeded.
    const insertOwners: (data: {
      kind: HomeKind;
      recordId: ObjectID;
      owners: Owners;
      inProject: ObjectID;
    }) => Promise<void> = async (data: {
      kind: HomeKind;
      recordId: ObjectID;
      owners: Owners;
      inProject: ObjectID;
    }): Promise<void> => {
      const rows: Array<{ userId?: ObjectID; teamId?: ObjectID }> = {
        ada: [{ userId: adaId }],
        sre: [{ teamId: sreTeamId }],
        bob: [{ userId: bobId }],
        adaAndSre: [{ userId: adaId }, { teamId: sreTeamId }],
        nobody: [],
        payments: [{ teamId: paymentsTeamId }],
        adaRemoved: [{ userId: adaId }],
      }[data.owners];

      for (const row of rows) {
        await insertRow(
          row.userId ? data.kind.ownerUserTable : data.kind.ownerTeamTable,
          {
            _id: ObjectID.generate(),
            projectId: data.inProject,
            [data.kind.recordColumn]: data.recordId,
            ...(row.userId ? { userId: row.userId } : { teamId: row.teamId }),
            ...(data.owners === "adaRemoved" ? { deletedAt: new Date() } : {}),
            version: 1,
          },
        );
      }
    };

    // A record of a kind, named and owned as given, with its own columns.
    const insertRecord: (data: {
      kind: HomeKind;
      name: string;
      owners: Owners;
      columns: Dictionary<unknown>;
      inProject?: ObjectID | undefined;
    }) => Promise<ObjectID> = async (data: {
      kind: HomeKind;
      name: string;
      owners: Owners;
      columns: Dictionary<unknown>;
      inProject?: ObjectID | undefined;
    }): Promise<ObjectID> => {
      const id: ObjectID = ObjectID.generate();
      const inProject: ObjectID = data.inProject || projectId;

      // A slug, where the kind has one, is filled in as every required column is.
      await insertRow(data.kind.table, {
        _id: id,
        projectId: inProject,
        [data.kind.nameColumn]: data.name,
        version: 1,
        ...data.columns,
      });

      await insertOwners({
        kind: data.kind,
        recordId: id,
        owners: data.owners,
        inProject: inProject,
      });

      return id;
    };

    const kindOf: (list: HomeListName) => HomeKind = (
      list: HomeListName,
    ): HomeKind => {
      return HOME_KINDS.find((kind: HomeKind): boolean => {
        return kind.list === list;
      })!;
    };

    /*
     * The columns that make a record of `kind` open - what Home counts - the
     * `index`th of its kind; or closed, when `isOpen` is false.
     */
    const openColumnsOf: (
      kind: HomeKind,
      index: number,
      isOpen: boolean,
    ) => Dictionary<unknown> = (
      kind: HomeKind,
      index: number,
      isOpen: boolean,
    ): Dictionary<unknown> => {
      switch (kind.list) {
        case "activeIncidents":
          return {
            currentIncidentStateId: !isOpen
              ? incidentStates["Resolved"]
              : index % 2 === 0
                ? incidentStates["Identified"]
                : incidentStates["Acknowledged"],
            incidentSeverityId: incidentSeverityId,
            isPrivate: false,
          };
        case "activeAlerts":
          return {
            currentAlertStateId: !isOpen
              ? alertStates["Resolved"]
              : index % 2 === 0
                ? alertStates["Identified"]
                : alertStates["Acknowledged"],
            alertSeverityId: alertSeverityId,
            isPrivate: false,
          };
        case "notOperationalMonitors":
          return {
            monitorType: "Manual",
            currentMonitorStatusId: isOpen
              ? monitorStatuses["Offline"]
              : monitorStatuses["Operational"],
            isArchived: false,
            disableActiveMonitoring: false,
          };
        case "ongoingMaintenance":
          return {
            currentScheduledMaintenanceStateId: isOpen
              ? maintenanceStates["Ongoing"]
              : maintenanceStates["Ended"],
            startsAt: hoursFromNow(-2 - index),
            endsAt: hoursFromNow(isOpen ? 2 + index : -1),
          };
        case "slosNeedingAttention":
          return {
            sloStatus: !isOpen
              ? SloStatus.Healthy
              : index % 2 === 0
                ? SloStatus.AtRisk
                : SloStatus.BudgetExhausted,
            isEnabled: true,
            isArchived: false,
            errorBudgetRemainingPercentage: index,
          };
      }
    };

    // Each reader's Home, read through the routes as they would read it.
    const readHome: (
      reader: Reader,
      ownedBy: OwnedBy | null,
    ) => Promise<HomeRead> = async (
      reader: Reader,
      ownedBy: OwnedBy | null,
    ): Promise<HomeRead> => {
      // Upcoming maintenance's state list is read again, as this reader.
      ModelListCache.invalidateAll();

      const posts: Array<JSONObject> = harness.routeHomeOverviewPosts({
        userId: reader.userId,
        projectId: projectId,
      });
      const reads: Array<ListRequest> = harness.routeModelAPIReads({
        userId: reader.userId,
        projectId: projectId,
      });

      // What Home shows at once: with no product in use, nothing lands later.
      const overview: HomeOverviewData = (
        await fetchHomeOverview(projectId, [], ownedBy)
      ).data;
      const upcoming: { items: Array<ScheduledMaintenance>; count: number } =
        await fetchUpcomingMaintenance(projectId, ownedBy);

      return { overview, upcoming, posts, reads };
    };

    /*
     * Whether the server answers each read of a filtered Home as `reader`:
     * the batch and Upcoming maintenance. Waits for every read either sent,
     * so none of them is answered in the next test.
     */
    const isFilteredHomeAnswered: (
      reader: Reader,
      ownedBy: OwnedBy,
    ) => Promise<{ isAnswered: boolean; refusal: unknown }> = async (
      reader: Reader,
      ownedBy: OwnedBy,
    ): Promise<{ isAnswered: boolean; refusal: unknown }> => {
      ModelListCache.invalidateAll();

      harness.routeHomeOverviewPosts({
        userId: reader.userId,
        projectId: projectId,
      });
      const reads: Array<ListRequest> = harness.routeModelAPIReads({
        userId: reader.userId,
        projectId: projectId,
      });

      const settled: Array<PromiseSettledResult<unknown>> =
        await Promise.allSettled([
          fetchHomeOverview(projectId, [], ownedBy),
          fetchUpcomingMaintenance(projectId, ownedBy),
        ]);

      /*
       * A refusal of its state list ends Upcoming maintenance before its
       * list is sent: wait until none is left to send.
       */
      let sent: number = -1;

      while (sent !== reads.length) {
        sent = reads.length;
        await harness.readsSettled();
        await new Promise<void>((resolve: () => void) => {
          setTimeout(resolve, 10);
        });
      }

      const refused: PromiseSettledResult<unknown> | undefined = settled.find(
        (result: PromiseSettledResult<unknown>): boolean => {
          return result.status === "rejected";
        },
      );

      return {
        isAnswered: !refused,
        refusal:
          refused && refused.status === "rejected" ? refused.reason : undefined,
      };
    };

    const namesOf: (
      list: HomeList<BaseModel>,
      kind: HomeKind,
    ) => Array<string> = (
      list: HomeList<BaseModel>,
      kind: HomeKind,
    ): Array<string> => {
      return list.items
        .map((item: BaseModel): string => {
          return String(
            (item as unknown as Dictionary<unknown>)[kind.nameColumn],
          );
        })
        .sort();
    };

    const namesOfOwners: (
      noun: string,
      owners: Array<Owners>,
    ) => Array<string> = (
      noun: string,
      owners: Array<Owners>,
    ): Array<string> => {
      return owners
        .map((each: Owners): string => {
          return nameOf(noun, each);
        })
        .sort();
    };

    // The chip's filter for what was picked, as the chip's own code builds it.
    const chipOf: (operator: FilterOperator, keys: Array<string>) => OwnedBy = (
      operator: FilterOperator,
      keys: Array<string>,
    ): OwnedBy => {
      const ownedBy: OwnedBy | null = buildOwnerFacetQuery({
        operator: operator,
        ownerKeys: keys,
      });

      if (!ownedBy) {
        throw new Error(`The chip filters nothing: ${operator} ${keys}.`);
      }

      return ownedBy;
    };

    const ADA: string = `user:${adaId.toString()}`;
    const BOB: string = `user:${bobId.toString()}`;
    const SRE: string = `team:${sreTeamId.toString()}`;
    const PAYMENTS: string = `team:${paymentsTeamId.toString()}`;

    // Each way the chip can be set, and the open records it matches.
    const CHIPS: Array<[string, FilterOperator, Array<string>, Array<Owners>]> =
      [
        [
          "Owner is Ada: what she owns, not what her team owns",
          "is",
          [ADA],
          ["ada", "adaAndSre"],
        ],
        [
          "Owner is the SRE team: what it owns, not what its members own",
          "is",
          [SRE],
          ["sre", "adaAndSre"],
        ],
        [
          "Owner is Bob, who is in the SRE team: what he owns",
          "is",
          [BOB],
          ["bob"],
        ],
        [
          "Owner is Ada or the SRE team: what either owns, each once",
          "is",
          [ADA, SRE],
          ["ada", "sre", "adaAndSre"],
        ],
        [
          "Owner is the SRE or the Payments team",
          "is",
          [SRE, PAYMENTS],
          ["sre", "adaAndSre", "payments"],
        ],
        [
          "Owner is not the SRE team: the rest, those without owners included",
          "is_not",
          [SRE],
          ["ada", "bob", "nobody", "payments", "adaRemoved"],
        ],
        [
          "Owner is empty: what nobody owns, a removed owner none",
          "is_empty",
          [],
          ["nobody", "adaRemoved"],
        ],
        [
          "Owner is not empty: what anyone owns",
          "is_not_empty",
          [],
          ["ada", "sre", "bob", "adaAndSre", "payments"],
        ],
      ];

    // Every monitor and SLO that is not archived: the project's totals.
    let totalMonitors: number = 0;
    let totalSlos: number = 0;

    beforeAll(async () => {
      await harness.setUp();

      for (const table of [
        ...new Set([
          "User",
          "Project",
          "Team",
          "TeamMember",
          "TeamPermission",
          ...TABLES,
        ]),
      ]) {
        requiredColumns[table] = (
          (await harness.query(
            `SELECT "column_name", "data_type", "udt_name", "character_maximum_length" FROM information_schema.columns WHERE "table_schema" = 'public' AND "table_name" = $1 AND "is_nullable" = 'NO' AND "column_default" IS NULL`,
            [table],
          )) as Array<{
            column_name: string;
            data_type: string;
            udt_name: string;
            character_maximum_length: number | null;
          }>
        ).map(
          (column: {
            column_name: string;
            data_type: string;
            udt_name: string;
            character_maximum_length: number | null;
          }): RequiredColumn => {
            return {
              name: column.column_name,
              type: column.data_type,
              udt: column.udt_name,
              length: column.character_maximum_length,
            };
          },
        );
      }

      await harness.insertProject(projectId, "Shared project");
      await harness.insertProject(otherProjectId, "Another project");

      for (const [reader] of ROLES) {
        await insertReader(reader);
      }

      // Ada and Bob are the SRE team; the Payments team has nobody in it.
      for (const [id, name] of [
        [adaId, "Ada Synthetic"],
        [bobId, "Bob Synthetic"],
      ] as Array<[ObjectID, string]>) {
        await insertRow("User", {
          _id: id,
          name: name,
          email: `${id.toString()}@example.com`,
          slug: id.toString(),
          version: 1,
        });
      }

      for (const [teamId, name, members] of [
        [sreTeamId, "SRE", [adaId, bobId]],
        [paymentsTeamId, "Payments", []],
      ] as Array<[ObjectID, string, Array<ObjectID>]>) {
        await insertRow("Team", {
          _id: teamId,
          projectId: projectId,
          name: name,
          slug: teamId.toString(),
          version: 1,
        });

        for (const userId of members) {
          await insertRow("TeamMember", {
            _id: ObjectID.generate(),
            projectId: projectId,
            teamId: teamId,
            userId: userId,
            hasAcceptedInvitation: true,
            version: 1,
          });
        }
      }

      // Ada and Bob read Home as Project Members, through the SRE team.
      await insertRow("TeamPermission", {
        _id: ObjectID.generate(),
        projectId: projectId,
        teamId: sreTeamId,
        permission: Permission.ProjectMember,
        isBlockPermission: false,
        scope: PermissionScope.All,
        version: 1,
      });

      for (const [name, order, flags] of [
        ["Identified", 1, { isCreatedState: true }],
        ["Acknowledged", 2, { isAcknowledgedState: true }],
        ["Resolved", 3, { isResolvedState: true }],
      ] as Array<[string, number, Dictionary<unknown>]>) {
        incidentStates[name] = await insertState("IncidentState", name, {
          order: order,
          ...flags,
        });
        alertStates[name] = await insertState("AlertState", name, {
          order: order,
          ...flags,
        });
      }

      for (const [name, order, flags] of [
        ["Scheduled", 1, { isScheduledState: true }],
        ["Ongoing", 2, { isOngoingState: true }],
        ["Ended", 3, { isEndedState: true }],
        ["Completed", 4, { isResolvedState: true }],
      ] as Array<[string, number, Dictionary<unknown>]>) {
        maintenanceStates[name] = await insertState(
          "ScheduledMaintenanceState",
          name,
          { order: order, ...flags },
        );
      }

      for (const [name, priority, flags] of [
        ["Operational", 1, { isOperationalState: true, isOfflineState: false }],
        ["Offline", 2, { isOperationalState: false, isOfflineState: true }],
      ] as Array<[string, number, Dictionary<unknown>]>) {
        monitorStatuses[name] = await insertState("MonitorStatus", name, {
          priority: priority,
          ...flags,
        });
      }

      for (const [table, id] of [
        ["IncidentSeverity", incidentSeverityId],
        ["AlertSeverity", alertSeverityId],
      ] as Array<[string, ObjectID]>) {
        await insertRow(table, {
          _id: id,
          projectId: projectId,
          name: "Major",
          slug: `major-${id.toString()}`,
          color: "#dc2626",
          order: 1,
          isArchived: false,
          version: 1,
        });
      }

      for (const kind of HOME_KINDS) {
        // The open records, one for each way they can be owned.
        for (const [index, owners] of OPEN.entries()) {
          await insertRecord({
            kind,
            name: nameOf(kind.noun, owners),
            owners,
            columns: openColumnsOf(kind, index, true),
          });
        }

        // Closed, and owned by Ada and the SRE team: never counted.
        await insertRecord({
          kind,
          name: `${kind.noun} that is closed`,
          owners: "adaAndSre",
          columns: openColumnsOf(kind, 0, false),
        });

        // Open, and owned by Ada and the SRE team, in another project.
        await insertRecord({
          kind,
          name: `${kind.noun} of another project`,
          owners: "adaAndSre",
          columns: openColumnsOf(kind, 0, true),
          inProject: otherProjectId,
        });
      }

      // Down, but checked by nobody: archived, or with monitoring off.
      await insertRecord({
        kind: kindOf("notOperationalMonitors"),
        name: "Monitor that is archived",
        owners: "adaAndSre",
        columns: {
          ...openColumnsOf(kindOf("notOperationalMonitors"), 0, true),
          isArchived: true,
        },
      });
      await insertRecord({
        kind: kindOf("notOperationalMonitors"),
        name: "Monitor with monitoring off",
        owners: "adaAndSre",
        columns: {
          ...openColumnsOf(kindOf("notOperationalMonitors"), 0, true),
          disableActiveMonitoring: true,
        },
      });

      // At risk, but evaluated by nobody: archived, or switched off.
      await insertRecord({
        kind: kindOf("slosNeedingAttention"),
        name: "SLO that is archived",
        owners: "adaAndSre",
        columns: {
          ...openColumnsOf(kindOf("slosNeedingAttention"), 0, true),
          isArchived: true,
        },
      });
      await insertRecord({
        kind: kindOf("slosNeedingAttention"),
        name: "SLO that is switched off",
        owners: "adaAndSre",
        columns: {
          ...openColumnsOf(kindOf("slosNeedingAttention"), 0, true),
          isEnabled: false,
        },
      });

      // Every monitor and SLO but the archived ones, in this project.
      totalMonitors = OPEN.length + 2;
      totalSlos = OPEN.length + 2;

      // Upcoming maintenance, soonest first in the order they were seeded.
      for (const [index, owners] of OPEN.entries()) {
        await insertRecord({
          kind: kindOf("ongoingMaintenance"),
          name: nameOf(UPCOMING_NOUN, owners),
          owners,
          columns: {
            currentScheduledMaintenanceStateId: maintenanceStates["Scheduled"],
            startsAt: hoursFromNow(24 + index),
            endsAt: hoursFromNow(26 + index),
          },
        });
      }

      /*
       * Open, private, and owned by the Payments team, whom no reader is
       * in: a Project Owner sees it, a Project Member does not.
       */
      await insertRecord({
        kind: kindOf("activeIncidents"),
        name: "Private incident owned by the Payments team",
        owners: "payments",
        columns: {
          ...openColumnsOf(kindOf("activeIncidents"), 0, true),
          isPrivate: true,
        },
      });
    }, 600000);

    beforeEach(() => {
      // Each test's reader: the browser keeps what the server last told it, and no more.
      harness.forgetReaderPermissions();
      getJestSpyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(
        projectId,
      );
    });

    afterEach(() => {
      // Only this suite's own: the harness's mocks stay until tearDown.
      if (jest.isMockFunction(ProjectUtil.getCurrentProjectId)) {
        jest.mocked(ProjectUtil.getCurrentProjectId).mockRestore();
      }
    });

    afterAll(async () => {
      await harness.tearDown();
    });

    test("unfiltered, Home counts every open record of the project, and none closed or elsewhere", async () => {
      const home: HomeRead = await readHome(MEMBER, null);

      for (const kind of HOME_KINDS) {
        const list: HomeList<BaseModel> = home.overview[kind.list];

        expect({ list: kind.list, count: list.count }).toEqual({
          list: kind.list,
          count: OPEN.length,
        });
        // Five rows of the seven, each of them open and of this project.
        expect(list.items).toHaveLength(5);
        expect(namesOfOwners(kind.noun, OPEN)).toEqual(
          expect.arrayContaining(namesOf(list, kind)),
        );
      }

      expect(home.upcoming.count).toBe(OPEN.length);
      expect(
        home.upcoming.items.map((event: ScheduledMaintenance): string => {
          return event.title!;
        }),
      ).toEqual([
        nameOf(UPCOMING_NOUN, "ada"),
        nameOf(UPCOMING_NOUN, "sre"),
        nameOf(UPCOMING_NOUN, "bob"),
      ]);

      expect(home.overview.totalMonitors).toBe(totalMonitors);
      expect(home.overview.totalSlos).toBe(totalSlos);
    });

    test.each(CHIPS)(
      "%s - of each kind, and of what is coming up",
      async (
        _case: string,
        operator: FilterOperator,
        keys: Array<string>,
        expected: Array<Owners>,
      ) => {
        const home: HomeRead = await readHome(MEMBER, chipOf(operator, keys));

        for (const kind of HOME_KINDS) {
          const list: HomeList<BaseModel> = home.overview[kind.list];

          expect({
            list: kind.list,
            count: list.count,
            names: namesOf(list, kind),
          }).toEqual({
            list: kind.list,
            count: expected.length,
            names: namesOfOwners(kind.noun, expected),
          });
        }

        // Soonest first, the first three of those the chip matches.
        expect(home.upcoming.count).toBe(expected.length);
        expect(
          home.upcoming.items.map((event: ScheduledMaintenance): string => {
            return event.title!;
          }),
        ).toEqual(
          OPEN.filter((owners: Owners): boolean => {
            return expected.includes(owners);
          })
            .slice(0, 3)
            .map((owners: Owners): string => {
              return nameOf(UPCOMING_NOUN, owners);
            }),
        );

        // What the project has set up is the project's, whoever owns it.
        expect(home.overview.totalMonitors).toBe(totalMonitors);
        expect(home.overview.totalSlos).toBe(totalSlos);
      },
    );

    test("the batch is one request that carries the chip's filter; Upcoming maintenance's list carries it, its state list not", async () => {
      const ownedBy: OwnedBy = chipOf("is", [SRE]);
      const home: HomeRead = await readHome(MEMBER, ownedBy);

      const pathOf: (modelType: { new (): BaseModel }) => string = (modelType: {
        new (): BaseModel;
      }): string => {
        return new modelType().crudApiPath!.toString();
      };

      // Every part and both totals in one request, with the filter as a list sends it.
      expect(home.posts).toEqual([
        {
          parts: [...HOME_OVERVIEW_PARTS],
          totals: [...HOME_OVERVIEW_TOTALS],
          owners: ownedBy.toJSON(),
        },
      ]);

      // Upcoming maintenance: its states, the project's, then its list, filtered.
      expect(
        home.reads.map((read: ListRequest): unknown => {
          return {
            path: read.path,
            owners: read.query[OWNED_BY_QUERY_KEY],
          };
        }),
      ).toEqual([
        { path: pathOf(ScheduledMaintenanceState), owners: undefined },
        { path: pathOf(ScheduledMaintenance), owners: ownedBy },
      ]);

      // Unfiltered, the request carries no filter at all.
      const unfiltered: HomeRead = await readHome(MEMBER, null);

      expect(unfiltered.posts).toEqual([
        {
          parts: [...HOME_OVERVIEW_PARTS],
          totals: [...HOME_OVERVIEW_TOTALS],
        },
      ]);
    });

    test("a filter the server cannot read is refused, never read as the whole project", async () => {
      await expect(
        harness.postJsonObject({
          uri: "/dashboard/home-overview",
          body: {
            parts: [...HOME_OVERVIEW_PARTS],
            totals: [...HOME_OVERVIEW_TOTALS],
            owners: { _type: "OwnedBy", match: "AnyOf" },
          },
          userId: MEMBER.userId,
          projectId: projectId,
        }),
      ).rejects.toThrow("names at least one person");

      await expect(
        harness.postJsonObject({
          uri: "/dashboard/home-overview",
          body: {
            parts: [...HOME_OVERVIEW_PARTS],
            totals: [],
            owners: "team:sre",
          },
          userId: MEMBER.userId,
          projectId: projectId,
        }),
      ).rejects.toThrow("is the Owner filter");

      // Registered as the app registers it, as it was imported.
      expect(DashboardHomeOverviewAPI).toBeDefined();
    });

    // Ada and Bob, both of the SRE team, read Home as Project Members.
    const ADA_READER: Reader = {
      name: "Ada",
      userId: adaId,
      teamId: sreTeamId,
      permissions: [Permission.ProjectMember],
    };
    const BOB_READER: Reader = {
      name: "Bob",
      userId: bobId,
      teamId: sreTeamId,
      permissions: [Permission.ProjectMember],
    };

    test.each([
      [
        "Ada, Owner is Me: what she owns",
        ADA_READER,
        [OWNER_ME_KEY],
        ["ada", "adaAndSre"],
      ],
      [
        "Bob, Owner is Me: the same filter, what he owns",
        BOB_READER,
        [OWNER_ME_KEY],
        ["bob"],
      ],
      [
        "Ada, Owner is My teams: what the SRE team owns, not what its members own",
        ADA_READER,
        [OWNER_MY_TEAMS_KEY],
        ["sre", "adaAndSre"],
      ],
      [
        "Bob, Owner is Me or My teams: what he or the SRE team owns, each once",
        BOB_READER,
        [OWNER_ME_KEY, OWNER_MY_TEAMS_KEY],
        ["sre", "bob", "adaAndSre"],
      ],
    ] as Array<[string, Reader, Array<string>, Array<Owners>]>)(
      "%s - read for whoever opens Home",
      async (
        _case: string,
        reader: Reader,
        keys: Array<string>,
        expected: Array<Owners>,
      ) => {
        const ownedBy: OwnedBy = chipOf("is", keys);
        const home: HomeRead = await readHome(reader, ownedBy);

        // Words travel, not ids: the server reads them for the person asking.
        expect(home.posts).toHaveLength(1);
        expect(home.posts[0]!["owners"]).toEqual(ownedBy.toJSON());
        expect(JSON.stringify(home.posts)).not.toContain(
          reader.userId.toString(),
        );
        expect(JSON.stringify(home.posts)).not.toContain(sreTeamId.toString());

        for (const kind of HOME_KINDS) {
          const list: HomeList<BaseModel> = home.overview[kind.list];

          expect({
            list: kind.list,
            count: list.count,
            names: namesOf(list, kind),
          }).toEqual({
            list: kind.list,
            count: expected.length,
            names: namesOfOwners(kind.noun, expected),
          });
        }

        expect(home.upcoming.count).toBe(expected.length);
        expect(home.overview.totalMonitors).toBe(totalMonitors);
        expect(home.overview.totalSlos).toBe(totalSlos);
      },
    );

    test("a private incident stays its own: filtered by the team that owns it, a Project Member is not shown it, a Project Owner is", async () => {
      const byPayments: OwnedBy = chipOf("is", [PAYMENTS]);
      const privateIncident: string =
        "Private incident owned by the Payments team";

      const member: HomeRead = await readHome(MEMBER, byPayments);

      expect(member.overview.activeIncidents.count).toBe(1);
      expect(
        namesOf(member.overview.activeIncidents, kindOf("activeIncidents")),
      ).toEqual([nameOf("Incident", "payments")]);

      // Nor is it among the project's: the filter only ever narrows.
      const memberUnfiltered: HomeRead = await readHome(MEMBER, null);

      expect(memberUnfiltered.overview.activeIncidents.count).toBe(OPEN.length);

      const owner: HomeRead = await readHome(PROJECT_OWNER, byPayments);

      expect(owner.overview.activeIncidents.count).toBe(2);
      expect(
        namesOf(owner.overview.activeIncidents, kindOf("activeIncidents")),
      ).toEqual([nameOf("Incident", "payments"), privateIncident].sort());

      const ownerUnfiltered: HomeRead = await readHome(PROJECT_OWNER, null);

      expect(ownerUnfiltered.overview.activeIncidents.count).toBe(
        OPEN.length + 1,
      );
    });

    test.each(
      ROLES.map(
        ([reader, isOffered]: [Reader, boolean]): [string, Reader, boolean] => {
          return [reader.name, reader, isOffered];
        },
      ),
    )(
      "%s: the chip is offered exactly when the server answers every read it filters",
      async (_name: string, reader: Reader, isOffered: boolean) => {
        // What the server tells this reader's browser of their permissions.
        await harness.keepReaderPermissions({
          path: new Incident().crudApiPath!.toString(),
          userId: reader.userId,
          projectId: projectId,
        });

        expect(isHomeOwnerFilterRefused()).toBe(!isOffered);

        // Unfiltered, Home is theirs either way.
        const unfiltered: HomeRead = await readHome(reader, null);

        expect(unfiltered.overview.activeAlerts.count).toBe(OPEN.length);

        const filtered: { isAnswered: boolean; refusal: unknown } =
          await isFilteredHomeAnswered(reader, chipOf("is", [SRE]));

        expect(filtered.isAnswered).toBe(isOffered);

        if (!isOffered) {
          expect(filtered.refusal).toBeInstanceOf(NotAuthorizedException);
        }
      },
    );
  },
);
