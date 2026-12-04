import { mockRouter } from "./Helpers";
import PostgresListRouteHarness, {
  ListedPage,
  valuesOf,
} from "./PostgresListRouteHarness";
import BaseAPI from "../../../Server/API/BaseAPI";
import DashboardHomeOverviewAPI from "../../../Server/API/DashboardHomeOverviewAPI";
import DataObservabilityAPI from "../../../Server/API/DataObservabilityAPI";
import SecurityCaseAPI from "../../../Server/API/SecurityCaseAPI";
import SecurityPlaybookRunAPI from "../../../Server/API/SecurityPlaybookRunAPI";
import TelemetryExceptionAPI from "../../../Server/API/TelemetryExceptionAPI";
import AIInsightService, {
  Service as AIInsightServiceType,
} from "../../../Server/Services/AIInsightService";
import DataSecurityIssueService, {
  Service as DataSecurityIssueServiceType,
} from "../../../Server/Services/DataSecurityIssueService";
import SecurityCaseStatusService, {
  Service as SecurityCaseStatusServiceType,
} from "../../../Server/Services/SecurityCaseStatusService";
import AIInsight from "../../../Models/DatabaseModels/AIInsight";
import DataSecurityIssue from "../../../Models/DatabaseModels/DataSecurityIssue";
import SecurityCaseStatus from "../../../Models/DatabaseModels/SecurityCaseStatus";
import SecurityPlaybookRun from "../../../Models/DatabaseModels/SecurityPlaybookRun";
import AIInsightStatus from "../../../Types/AI/AIInsightStatus";
import Includes from "../../../Types/BaseDatabase/Includes";
import IsNull from "../../../Types/BaseDatabase/IsNull";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import {
  DASHBOARD_HOME_OVERVIEW_ROUTE,
  HOME_ATTENTION_LIST_LIMIT,
  HOME_OVERVIEW_PARTS,
  HOME_OVERVIEW_SIGNALS,
  HOME_OVERVIEW_TOTALS,
  HomeOverviewPart,
  HomeOverviewSignal,
} from "../../../Types/Dashboard/DashboardHomeOverview";
import { LIMIT_PER_PROJECT } from "../../../Types/Database/LimitMax";
import { DATA_OBSERVABILITY_API_ROUTES } from "../../../Types/DataObservability/DataObservabilityApiTypes";
import DataSecurityIssueStatus from "../../../Types/DataSecurity/DataSecurityIssueStatus";
import Dictionary from "../../../Types/Dictionary";
import { JSONArray, JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import SecurityPlaybookRunStatus from "../../../Types/SecurityPlaybook/SecurityPlaybookRunStatus";
import PermissionGate from "../../../UI/Utils/PermissionGate";
import SecurityCaseStatuses from "../../../Utils/SecurityCase/SecurityCaseStatuses";
import {
  afterAll,
  afterEach,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * HOME'S PRODUCT SIGNALS, IN ITS ONE REQUEST, THROUGH THE REAL SERVER ON
 * MIGRATED POSTGRES (#12726).
 *
 * The Dashboard read the open work of the products a project uses with up to
 * six more requests: its security cases (after the status list), the
 * playbook runs waiting for approval, its data security issues, its
 * unresolved exceptions and its AI insights - each through the model's
 * stock list route, as its reader, a read refused counting as none. Now the
 * one request reads them on the server (DashboardHomeOverviewAPI). It must
 * answer each as that read answered it, for every reader: the same rows, in
 * the same order, the same count - and none where the read was refused.
 *
 * So here one project holds open and closed work of every product, some
 * cases labelled Production; and for each reader the one request is set
 * against the stock routes the Dashboard used to read, with the very query,
 * columns, order and page it sent - the playbook runs' columns decided by
 * the reader's own permission snapshot, as the Dashboard decided them
 * (PermissionGate). Every read goes through the routes the app registers:
 * the real user middleware reading the reader's teams, roles and labels from
 * the tables, the permission pipeline and TypeORM.
 *
 * Opt in with RUN_POSTGRES_PICKER_SEARCH_TESTS=true against a database the
 * registered migrations have been applied to (see PostgresListRouteHarness):
 *
 *   RUN_POSTGRES_PICKER_SEARCH_TESTS=true \
 *   PICKER_SEARCH_TEST_DATABASE_HOST=127.0.0.1 \
 *   PICKER_SEARCH_TEST_DATABASE_PORT=5400 \
 *   DATABASE_PASSWORD=... node node_modules/.bin/jest --runInBand \
 *     Tests/Server/API/DashboardHomeOverviewSignalsPostgres.test.ts --forceExit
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

interface StockRead {
  path: string;
  query: Dictionary<unknown>;
  select: Dictionary<unknown>;
  sort: Dictionary<unknown>;
}

// A signal's rows, by id in order, and how many match.
interface SignalSeen {
  ids: Array<string>;
  count: number;
}

const NONE: SignalSeen = { ids: [], count: 0 };

/*
 * A row of a signal, by its id - or, for Data Observability's issues
 * (#12739), items of no record of their own, by all they hold.
 */
const rowIdOf: (row: JSONObject) => string = (row: JSONObject): string => {
  return row["_id"] !== undefined ? String(row["_id"]) : JSON.stringify(row);
};

describePostgres(
  "Home's product signals in its one request, through the real server on Postgres (#12726)",
  () => {
    const harness: PostgresListRouteHarness = new PostgresListRouteHarness({
      schemaPrefix: "home_signals",
      tables: [
        "SecurityCase",
        "SecurityCaseStatus",
        "SecurityCasePriority",
        "SecurityCaseLabel",
        "SecurityPlaybookRun",
        "DataSecurityIssue",
        "TelemetryException",
        "AIInsight",
      ],
    });

    // The stock routes, as the app registers them, and Home's.
    new SecurityCaseAPI();
    new SecurityPlaybookRunAPI();
    new TelemetryExceptionAPI();
    new BaseAPI<SecurityCaseStatus, SecurityCaseStatusServiceType>(
      SecurityCaseStatus,
      SecurityCaseStatusService,
    );
    new BaseAPI<DataSecurityIssue, DataSecurityIssueServiceType>(
      DataSecurityIssue,
      DataSecurityIssueService,
    );
    new BaseAPI<AIInsight, AIInsightServiceType>(AIInsight, AIInsightService);
    // Data Observability's Issues route, which the Dashboard read its issues from (#12739).
    new DataObservabilityAPI();

    const project: ObjectID = ObjectID.generate();

    // Reads every product: a project member who is a Security Viewer too.
    const viewer: ObjectID = ObjectID.generate();
    // A project member, and no more: no security product is theirs to read.
    const member: ObjectID = ObjectID.generate();
    // A member whose Security Viewer role reaches what is labelled Production.
    const labelled: ObjectID = ObjectID.generate();
    // May read playbook runs, and nothing else of Security Events.
    const runsOnly: ObjectID = ObjectID.generate();
    // Of another company: no member of the project.
    const outsider: ObjectID = ObjectID.generate();

    const production: ObjectID = ObjectID.generate();

    const statuses: Dictionary<ObjectID> = {};
    const priority: ObjectID = ObjectID.generate();
    const caseIds: Array<ObjectID> = [];

    // A minute apart, oldest first: what sorts the newest first.
    let clock: number = Date.parse("2026-12-01T09:00:00.000Z");

    const nextMoment: () => Date = (): Date => {
      clock += 60 * 1000;
      return new Date(clock);
    };

    const insertStatus: (data: {
      name: string;
      order: number;
      flags: Dictionary<boolean>;
    }) => Promise<void> = async (data: {
      name: string;
      order: number;
      flags: Dictionary<boolean>;
    }): Promise<void> => {
      const id: ObjectID = ObjectID.generate();
      statuses[data.name] = id;

      await harness.insert("SecurityCaseStatus", {
        _id: id,
        projectId: project,
        name: data.name,
        slug: id.toString(),
        color: "#000000",
        order: data.order,
        ...data.flags,
        version: 1,
      });
    };

    const insertCase: (data: {
      title: string;
      status: string;
      isLabelled?: boolean | undefined;
    }) => Promise<ObjectID> = async (data: {
      title: string;
      status: string;
      isLabelled?: boolean | undefined;
    }): Promise<ObjectID> => {
      const id: ObjectID = ObjectID.generate();
      const at: Date = nextMoment();

      await harness.insert("SecurityCase", {
        _id: id,
        projectId: project,
        title: data.title,
        securityCaseStatusId: statuses[data.status]!,
        securityCasePriorityId: priority,
        caseNumber: caseIds.length + 1,
        lastDetectedAt: at,
        createdAt: at,
        version: 1,
      });

      if (data.isLabelled) {
        await harness.insert("SecurityCaseLabel", {
          securityCaseId: id,
          labelId: production,
        });
      }

      caseIds.push(id);
      return id;
    };

    const insertRun: (data: {
      name: string;
      status: SecurityPlaybookRunStatus;
      caseId: ObjectID;
    }) => Promise<void> = async (data: {
      name: string;
      status: SecurityPlaybookRunStatus;
      caseId: ObjectID;
    }): Promise<void> => {
      await harness.insert("SecurityPlaybookRun", {
        _id: ObjectID.generate(),
        projectId: project,
        securityCaseId: data.caseId,
        playbookName: data.name,
        status: data.status,
        createdAt: nextMoment(),
        version: 1,
      });
    };

    const insertDataSecurityIssue: (data: {
      title: string;
      status: DataSecurityIssueStatus;
      riskScore: number;
    }) => Promise<void> = async (data: {
      title: string;
      status: DataSecurityIssueStatus;
      riskScore: number;
    }): Promise<void> => {
      const id: ObjectID = ObjectID.generate();

      await harness.insert("DataSecurityIssue", {
        _id: id,
        projectId: project,
        // The store is not read here.
        dataStoreId: ObjectID.generate(),
        issueKey: id.toString(),
        checkId: "public-bucket",
        title: data.title,
        severity: "High",
        status: data.status,
        riskScore: data.riskScore,
        lastDetectedAt: nextMoment(),
        version: 1,
      });
    };

    const insertException: (data: {
      type: string;
      isResolved?: boolean | undefined;
      isArchived?: boolean | undefined;
      mergedInto?: ObjectID | undefined;
    }) => Promise<ObjectID> = async (data: {
      type: string;
      isResolved?: boolean | undefined;
      isArchived?: boolean | undefined;
      mergedInto?: ObjectID | undefined;
    }): Promise<ObjectID> => {
      const id: ObjectID = ObjectID.generate();

      await harness.insert("TelemetryException", {
        _id: id,
        projectId: project,
        primaryEntityId: ObjectID.generate(),
        fingerprint: id.toString(),
        exceptionType: data.type,
        message: `${data.type} thrown`,
        occuranceCount: 3,
        lastSeenAt: nextMoment(),
        unhandled: false,
        isResolved: Boolean(data.isResolved),
        isArchived: Boolean(data.isArchived),
        ...(data.mergedInto
          ? { mergedIntoTelemetryExceptionId: data.mergedInto }
          : {}),
        version: 1,
      });

      return id;
    };

    const insertInsight: (data: {
      title: string;
      status: AIInsightStatus;
    }) => Promise<void> = async (data: {
      title: string;
      status: AIInsightStatus;
    }): Promise<void> => {
      const id: ObjectID = ObjectID.generate();
      const at: Date = nextMoment();

      await harness.insert("AIInsight", {
        _id: id,
        projectId: project,
        insightType: "Anomaly",
        status: data.status,
        severity: "High",
        fingerprint: id.toString(),
        title: data.title,
        detailMarkdown: "What was seen.",
        firstSeenAt: at,
        lastSeenAt: at,
        createdAt: at,
        version: 1,
      });
    };

    // What the Dashboard's read of each signal sent before #12726 (HomeOverviewData).
    const RUN_SELECT: Dictionary<unknown> = {
      _id: true,
      playbookName: true,
      securityCaseId: true,
      createdAt: true,
      securityCase: {
        _id: true,
        title: true,
        caseNumber: true,
        caseNumberWithPrefix: true,
      },
    };

    const stockReadOf: (
      signal: HomeOverviewSignal,
      openStatusIds: Array<ObjectID>,
    ) => StockRead = (
      signal: HomeOverviewSignal,
      openStatusIds: Array<ObjectID>,
    ): StockRead => {
      switch (signal) {
        case HomeOverviewSignal.OpenDataObservabilityIssues:
          throw new Error(
            "Data Observability's issues were read from their Issues route, not a list route.",
          );
        case HomeOverviewSignal.OpenSecurityCases:
          return {
            path: "/security-case",
            query: {
              projectId: project,
              securityCaseStatusId: new Includes(openStatusIds),
            },
            select: {
              _id: true,
              title: true,
              caseNumber: true,
              caseNumberWithPrefix: true,
              lastDetectedAt: true,
              createdAt: true,
              securityCaseStatus: { _id: true, name: true, color: true },
              securityCasePriority: { _id: true, name: true, color: true },
            },
            sort: { lastDetectedAt: SortOrder.Descending },
          };
        case HomeOverviewSignal.PendingSecurityApprovals:
          return {
            path: "/security-playbook-run",
            query: {
              projectId: project,
              status: SecurityPlaybookRunStatus.WaitingForApproval,
            },
            // Decided by the reader's own snapshot, as the Dashboard decided it.
            select: PermissionGate.getSelectReadableThroughRelations(
              SecurityPlaybookRun,
              RUN_SELECT as never,
            ) as Dictionary<unknown>,
            sort: { createdAt: SortOrder.Descending },
          };
        case HomeOverviewSignal.OpenDataSecurityIssues:
          return {
            path: "/data-security-issue",
            query: { projectId: project, status: DataSecurityIssueStatus.Open },
            select: {
              _id: true,
              title: true,
              severity: true,
              riskScore: true,
              lastDetectedAt: true,
              createdAt: true,
            },
            sort: { riskScore: SortOrder.Descending },
          };
        case HomeOverviewSignal.UnresolvedExceptions:
          return {
            path: "/telemetry-exception",
            query: {
              projectId: project,
              isResolved: false,
              isArchived: false,
              mergedIntoTelemetryExceptionId: new IsNull(),
            },
            select: {
              _id: true,
              exceptionType: true,
              message: true,
              occuranceCount: true,
              lastSeenAt: true,
              unhandled: true,
            },
            sort: { lastSeenAt: SortOrder.Descending },
          };
        case HomeOverviewSignal.NewAiInsights:
          return {
            path: "/ai-insight",
            query: {
              projectId: project,
              status: new Includes([
                AIInsightStatus.ActionRequired,
                AIInsightStatus.Detected,
              ]),
            },
            select: {
              _id: true,
              title: true,
              severity: true,
              status: true,
              createdAt: true,
            },
            sort: { createdAt: SortOrder.Descending },
          };
      }
    };

    /*
     * What the stock routes answer the reader, as the Dashboard read them: a
     * read refused - its catch - is none. The cases ask for the open
     * statuses first, as the Dashboard's status list did.
     */
    const stockSignalOf: (
      userId: ObjectID,
      signal: HomeOverviewSignal,
    ) => Promise<SignalSeen & { rows: Array<JSONObject> }> = async (
      userId: ObjectID,
      signal: HomeOverviewSignal,
    ): Promise<SignalSeen & { rows: Array<JSONObject> }> => {
      /*
       * The reader's own permission snapshot, as their browser keeps it from
       * the first answer it gets: of a route they may read.
       */
      harness.forgetReaderPermissions();

      for (const path of ["/security-playbook-run", "/telemetry-exception"]) {
        try {
          await harness.keepReaderPermissions({
            path: path,
            userId: userId,
            projectId: project,
          });
          break;
        } catch {
          // Refused them: the next.
        }
      }

      try {
        /*
         * Data Observability's issues, as the Dashboard read them beside its
         * request before #12739: the Issues route's first five, and how many
         * in all.
         */
        if (signal === HomeOverviewSignal.OpenDataObservabilityIssues) {
          const issues: JSONObject = await harness.postJsonObject({
            uri: DATA_OBSERVABILITY_API_ROUTES.issues,
            body: { skip: 0, limit: HOME_ATTENTION_LIST_LIMIT },
            userId: userId,
            projectId: project,
          });
          const rows: Array<JSONObject> = issues["items"] as Array<JSONObject>;

          return {
            ids: rows.map(rowIdOf),
            count: issues["totalCount"] as number,
            rows: rows,
          };
        }

        let openStatusIds: Array<ObjectID> = [];

        if (signal === HomeOverviewSignal.OpenSecurityCases) {
          const statusPage: ListedPage = await harness.list({
            path: "/security-case-status",
            query: { projectId: project },
            select: {
              _id: true,
              order: true,
              isArchived: true,
              isNewStatus: true,
              isAcknowledgedStatus: true,
              isContainedStatus: true,
              isClosedStatus: true,
            },
            sort: { order: SortOrder.Ascending },
            limit: LIMIT_PER_PROJECT,
            skip: 0,
            userId: userId,
            projectId: project,
          });

          openStatusIds = SecurityCaseStatuses.getOpenStatusIds(
            statusPage.rows,
          ).map((id: string): ObjectID => {
            return new ObjectID(id);
          });

          if (openStatusIds.length === 0) {
            return { ...NONE, rows: [] };
          }
        }

        const read: StockRead = stockReadOf(signal, openStatusIds);
        const page: ListedPage = await harness.list({
          path: read.path,
          query: read.query,
          select: read.select,
          sort: read.sort,
          limit: HOME_ATTENTION_LIST_LIMIT,
          skip: 0,
          userId: userId,
          projectId: project,
        });

        return {
          ids: valuesOf(page, "_id").map(String),
          count: page.count,
          rows: JSON.parse(JSON.stringify(page.rows)) as Array<JSONObject>,
        };
      } catch {
        return { ...NONE, rows: [] };
      } finally {
        harness.forgetReaderPermissions();
      }
    };

    // Home's one request, as the Dashboard sends it.
    const readHome: (
      userId: ObjectID,
      body: JSONObject,
    ) => Promise<JSONObject> = async (
      userId: ObjectID,
      body: JSONObject,
    ): Promise<JSONObject> => {
      return await harness.postJsonObject({
        uri: DASHBOARD_HOME_OVERVIEW_ROUTE,
        body: body,
        userId: userId,
        projectId: project,
      });
    };

    const readSignals: (userId: ObjectID) => Promise<JSONObject> = async (
      userId: ObjectID,
    ): Promise<JSONObject> => {
      return await readHome(userId, { signals: [...HOME_OVERVIEW_SIGNALS] });
    };

    const signalOf: (
      answer: JSONObject,
      signal: HomeOverviewSignal,
    ) => SignalSeen & { rows: Array<JSONObject>; isLate?: unknown } = (
      answer: JSONObject,
      signal: HomeOverviewSignal,
    ): SignalSeen & { rows: Array<JSONObject>; isLate?: unknown } => {
      const value: JSONObject = answer[signal] as JSONObject;
      const rows: Array<JSONObject> = value[
        "items"
      ] as JSONArray as Array<JSONObject>;

      return {
        ids: rows.map(rowIdOf),
        count: value["count"] as number,
        rows: rows,
        isLate: value["isLate"],
      };
    };

    // Every signal of the one request against the Dashboard's own read of it.
    const expectEverySignalAsTheDashboardReadIt: (
      userId: ObjectID,
    ) => Promise<void> = async (userId: ObjectID): Promise<void> => {
      const answer: JSONObject = await readSignals(userId);

      for (const signal of HOME_OVERVIEW_SIGNALS) {
        const seen: SignalSeen & { isLate?: unknown } = signalOf(
          answer,
          signal,
        );
        const stock: SignalSeen = await stockSignalOf(userId, signal);

        expect({
          signal,
          ids: seen.ids,
          count: seen.count,
          isLate: seen.isLate,
        }).toEqual({
          signal,
          ids: stock.ids,
          count: stock.count,
          isLate: undefined,
        });
      }
    };

    beforeAll(async () => {
      // Home's route is registered as its module is read, beside the stock ones.
      expect(DashboardHomeOverviewAPI).toBeDefined();

      await harness.setUp();
      await harness.insertProject(project, "Acme");
      await harness.insertLabel({
        id: production,
        projectId: project,
        name: "Production",
      });

      await harness.insertMember({
        userId: viewer,
        projectId: project,
        teamId: ObjectID.generate(),
        permission: Permission.ProjectMember,
      });
      await harness.insertTeamPermission({
        userId: viewer,
        projectId: project,
        teamId: ObjectID.generate(),
        permission: Permission.SecurityViewer,
      });

      await harness.insertMember({
        userId: member,
        projectId: project,
        teamId: ObjectID.generate(),
        permission: Permission.ProjectMember,
      });

      await harness.insertMember({
        userId: labelled,
        projectId: project,
        teamId: ObjectID.generate(),
        permission: Permission.ProjectMember,
      });
      await harness.insertTeamPermission({
        userId: labelled,
        projectId: project,
        teamId: ObjectID.generate(),
        permission: Permission.SecurityViewer,
        labelIds: [production],
      });

      await harness.insertMember({
        userId: runsOnly,
        projectId: project,
        teamId: ObjectID.generate(),
        permission: Permission.ReadSecurityPlaybookRun,
      });

      await insertStatus({
        name: "New",
        order: 1,
        flags: { isNewStatus: true },
      });
      await insertStatus({
        name: "Contained",
        order: 2,
        flags: { isContainedStatus: true },
      });
      await insertStatus({
        name: "Closed",
        order: 3,
        flags: { isClosedStatus: true },
      });
      await harness.insert("SecurityCasePriority", {
        _id: priority,
        projectId: project,
        name: "High",
        slug: priority.toString(),
        color: "#ff0000",
        order: 1,
        version: 1,
      });

      // Seven open cases - two labelled Production - and three closed.
      for (let index: number = 1; index <= 7; index++) {
        await insertCase({
          title: `Case ${index}`,
          status: index % 2 === 0 ? "Contained" : "New",
          isLabelled: index <= 2,
        });
      }
      for (let index: number = 1; index <= 3; index++) {
        await insertCase({ title: `Closed case ${index}`, status: "Closed" });
      }

      // Three runs waiting for approval, two that ran.
      for (let index: number = 1; index <= 3; index++) {
        await insertRun({
          name: `Waiting ${index}`,
          status: SecurityPlaybookRunStatus.WaitingForApproval,
          caseId: caseIds[index - 1]!,
        });
      }
      await insertRun({
        name: "Done",
        status: SecurityPlaybookRunStatus.Succeeded,
        caseId: caseIds[0]!,
      });
      await insertRun({
        name: "Failed",
        status: SecurityPlaybookRunStatus.Failed,
        caseId: caseIds[1]!,
      });

      // Six open data security issues of different risk, two resolved.
      for (const riskScore of [40, 95, 10, 70, 55, 85]) {
        await insertDataSecurityIssue({
          title: `Issue at ${riskScore}`,
          status: DataSecurityIssueStatus.Open,
          riskScore: riskScore,
        });
      }
      await insertDataSecurityIssue({
        title: "Fixed",
        status: DataSecurityIssueStatus.Resolved,
        riskScore: 99,
      });
      await insertDataSecurityIssue({
        title: "Accepted",
        status: DataSecurityIssueStatus.Accepted,
        riskScore: 98,
      });

      // Seven unresolved exceptions; one resolved, one archived, one merged.
      const kept: ObjectID = await insertException({ type: "TypeError 1" });
      for (let index: number = 2; index <= 7; index++) {
        await insertException({ type: `TypeError ${index}` });
      }
      await insertException({ type: "Resolved", isResolved: true });
      await insertException({ type: "Archived", isArchived: true });
      await insertException({ type: "Merged", mergedInto: kept });

      // Three insights to look at, two done with.
      await insertInsight({
        title: "Error rate doubled",
        status: AIInsightStatus.ActionRequired,
      });
      await insertInsight({
        title: "Latency drift",
        status: AIInsightStatus.Detected,
      });
      await insertInsight({
        title: "Memory leak",
        status: AIInsightStatus.Detected,
      });
      await insertInsight({
        title: "Fixed",
        status: AIInsightStatus.Resolved,
      });
      await insertInsight({
        title: "Not a problem",
        status: AIInsightStatus.Dismissed,
      });
    }, 120 * 1000);

    afterEach(() => {
      harness.forgetReaderPermissions();
    });

    afterAll(async () => {
      await harness.tearDown();
    });

    test("for a reader of every product, each signal holds the rows and count the Dashboard's own read of it held", async () => {
      await expectEverySignalAsTheDashboardReadIt(viewer);
    });

    test("their numbers leave out what is closed, ran, resolved, accepted, archived, merged or done with", async () => {
      const answer: JSONObject = await readSignals(viewer);

      expect(signalOf(answer, HomeOverviewSignal.OpenSecurityCases).count).toBe(
        7,
      );
      expect(
        signalOf(answer, HomeOverviewSignal.PendingSecurityApprovals).count,
      ).toBe(3);
      expect(
        signalOf(answer, HomeOverviewSignal.OpenDataSecurityIssues).count,
      ).toBe(6);
      expect(
        signalOf(answer, HomeOverviewSignal.UnresolvedExceptions).count,
      ).toBe(7);
      expect(signalOf(answer, HomeOverviewSignal.NewAiInsights).count).toBe(3);

      // The first five of each, in the Dashboard's order: the riskiest issue first.
      const issues: Array<JSONObject> = signalOf(
        answer,
        HomeOverviewSignal.OpenDataSecurityIssues,
      ).rows;
      expect(issues).toHaveLength(HOME_ATTENTION_LIST_LIMIT);
      expect(
        issues.map((row: JSONObject): unknown => {
          return row["riskScore"];
        }),
      ).toEqual([95, 85, 70, 55, 40]);

      // Each run with its case, the reader may read cases.
      for (const run of signalOf(
        answer,
        HomeOverviewSignal.PendingSecurityApprovals,
      ).rows) {
        expect((run["securityCase"] as JSONObject)["title"]).toEqual(
          expect.stringMatching(/^Case \d$/),
        );
      }
    });

    test("a project member, who may read no security product, reads none of it - and the rest as the Dashboard read it", async () => {
      await expectEverySignalAsTheDashboardReadIt(member);

      const answer: JSONObject = await readSignals(member);

      expect(signalOf(answer, HomeOverviewSignal.OpenSecurityCases)).toEqual(
        expect.objectContaining({ ids: [], count: 0 }),
      );
      expect(
        signalOf(answer, HomeOverviewSignal.PendingSecurityApprovals),
      ).toEqual(expect.objectContaining({ ids: [], count: 0 }));
      expect(
        signalOf(answer, HomeOverviewSignal.OpenDataSecurityIssues),
      ).toEqual(expect.objectContaining({ ids: [], count: 0 }));
      expect(
        signalOf(answer, HomeOverviewSignal.UnresolvedExceptions).count,
      ).toBe(7);
      expect(signalOf(answer, HomeOverviewSignal.NewAiInsights).count).toBe(3);
    });

    /*
     * Cases carry labels, but labels decide no one's access to them: a
     * Security Viewer whose role names Production reads every case, on the
     * cases list as here.
     */
    test("a reader whose role names Production reads the cases the cases list showed them - every one, labels deciding no access to cases", async () => {
      await expectEverySignalAsTheDashboardReadIt(labelled);

      const answer: JSONObject = await readSignals(labelled);

      expect(signalOf(answer, HomeOverviewSignal.OpenSecurityCases).count).toBe(
        7,
      );
    });

    /*
     * A playbook run is read through its case (OwnedThrough): a reader who
     * may read runs and no case reads none of them, on the runs list as here
     * - never the runs with their cases' columns refused whole.
     */
    test("a reader of playbook runs alone reads none of them, a run being read through its case, as the Dashboard's own read answered", async () => {
      await expectEverySignalAsTheDashboardReadIt(runsOnly);

      const answer: JSONObject = await readSignals(runsOnly);

      expect(
        signalOf(answer, HomeOverviewSignal.PendingSecurityApprovals),
      ).toEqual(expect.objectContaining({ ids: [], count: 0 }));
      expect(signalOf(answer, HomeOverviewSignal.OpenSecurityCases)).toEqual(
        expect.objectContaining({ ids: [], count: 0 }),
      );
    });

    test("the signals come in the batch's one request with its parts and totals, and alone in a request of their own", async () => {
      const batch: JSONObject = await readHome(viewer, {
        parts: [...HOME_OVERVIEW_PARTS],
        totals: [...HOME_OVERVIEW_TOTALS],
        signals: [
          HomeOverviewSignal.UnresolvedExceptions,
          HomeOverviewSignal.NewAiInsights,
        ],
      });

      expect(batch[HomeOverviewPart.ActiveIncidents]).toEqual({
        items: [],
        count: 0,
      });
      expect(
        signalOf(batch, HomeOverviewSignal.UnresolvedExceptions).count,
      ).toBe(7);
      expect(signalOf(batch, HomeOverviewSignal.NewAiInsights).count).toBe(3);
      // Only what was asked for.
      expect(batch[HomeOverviewSignal.OpenSecurityCases]).toBeUndefined();

      const alone: JSONObject = await readHome(viewer, {
        signals: [HomeOverviewSignal.OpenSecurityCases],
      });

      expect(Object.keys(alone)).toEqual([
        HomeOverviewSignal.OpenSecurityCases,
      ]);
      expect(signalOf(alone, HomeOverviewSignal.OpenSecurityCases).count).toBe(
        7,
      );
    });

    test("someone who is no member of the project reads nothing of it, as the lists refuse them", async () => {
      await expect(readSignals(outsider)).rejects.toThrow();
    });
  },
);
