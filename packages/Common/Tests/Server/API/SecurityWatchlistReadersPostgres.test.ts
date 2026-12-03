import { mockRouter } from "./Helpers";
import PostgresListRouteHarness, {
  ListedPage,
} from "./PostgresListRouteHarness";
import BaseAPI from "../../../Server/API/BaseAPI";
import DetectionRuleAPI from "../../../Server/API/DetectionRuleAPI";
import MonitorAPI from "../../../Server/API/MonitorAPI";
import SecurityWatchlistAPI from "../../../Server/API/SecurityWatchlistAPI";
import DetectionRuleService from "../../../Server/Services/DetectionRuleService";
import MonitorService from "../../../Server/Services/MonitorService";
import SecurityHuntService, {
  Service as SecurityHuntServiceType,
} from "../../../Server/Services/SecurityHuntService";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../../../Server/Utils/Express";
import Response from "../../../Server/Utils/Response";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import DetectionRule from "../../../Models/DatabaseModels/DetectionRule";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import SecurityHunt from "../../../Models/DatabaseModels/SecurityHunt";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import { LIMIT_PER_PROJECT } from "../../../Types/Database/LimitMax";
import MonitorStep from "../../../Types/Monitor/MonitorStep";
import { MonitorStepSecurityEventsMonitorUtil } from "../../../Types/Monitor/MonitorStepSecurityEventsMonitor";
import MonitorSteps from "../../../Types/Monitor/MonitorSteps";
import MonitorType from "../../../Types/Monitor/MonitorType";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import {
  SECURITY_WATCHLIST_READERS_PATH,
  SecurityWatchlistReadersAnswerJSON,
  toSecurityWatchlistReadersAnswerJSON,
} from "../../../Types/SecurityEvent/SecurityWatchlistReaders";
import {
  WatchlistReadingHunt,
  WatchlistReadingMonitor,
  collectWatchlistReaders,
} from "../../../Utils/SecurityEvent/SecurityWatchlistReaderMatch";
import { WatchlistReadingRule } from "../../../Utils/SecurityEvent/Sigma/SigmaWatchlists";
import {
  afterAll,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * WHAT READS EACH OF A PROJECT'S WATCHLISTS, THROUGH THE REAL SERVER
 * (#12433).
 *
 * The Watchlists pages read the project's detection rules with their YAML,
 * its Security Events monitors with their steps and its hunts with their
 * searches - the first 10,000 of each - and matched them in the browser to
 * say what reads each list. They ask the server now (POST
 * /security-watchlist/readers), which reads only the records that may read
 * a list, under the member's own permissions, and answers each reader's
 * kind, id and name.
 *
 * On migrated Postgres, with 5,000 rules, 5,000 Security Events monitors
 * and 5,000 hunts that read no list, named to sort first, and past them the
 * ones that do - asked as an admin, as a Security Viewer (who reads rules
 * and hunts, not monitors), as a member whose team reads only the monitors
 * with a label, and as one who reads no rule - through
 * SecurityWatchlistAPI's route and the user middleware that builds each
 * member's permissions from the tables. What the pages found is read
 * through the same server's list routes, as they read it.
 *
 * Opt in with RUN_POSTGRES_PICKER_SEARCH_TESTS=true (PostgresListRouteHarness).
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

// Of each kind, more records that read no list than a page of the answer would ever hold.
const OTHERS: number = 5000;

// The most the answer may weigh (#12433's acceptance): 50 KB.
const MOST_ANSWER_BYTES: number = 50 * 1024;

function yamlReading(list: string): string {
  return [
    `title: reads ${list}`,
    "logsource:",
    "  product: okta",
    "detection:",
    "  selection:",
    `    principalUser|expand: '%${list}%'`,
    "  condition: selection",
  ].join("\n");
}

const PLAIN_YAML: string = [
  "title: plain",
  "logsource:",
  "  product: okta",
  "detection:",
  "  selection:",
  "    principalUser: bob",
  "  condition: selection",
].join("\n");

// A Security Events monitor's steps as the database stores them, reading these lists.
function storedStepsReading(lists: Array<string>): string {
  const step: MonitorStep = new MonitorStep();
  step.setSecurityEventsMonitor({
    ...MonitorStepSecurityEventsMonitorUtil.getDefault(),
    watchlistFilters: lists.map((list: string) => {
      return { field: "principalUser", watchlist: list };
    }),
  });

  const steps: MonitorSteps = new MonitorSteps();
  steps.setMonitorStepsInstanceArray([step]);

  return JSON.stringify(MonitorSteps.toDatabaseJSON(steps.toJSON()));
}

// Bytes, as JSON writes the value.
function bytesOf(value: unknown): number {
  return Buffer.byteLength(JSON.stringify(value), "utf8");
}

// A service's findBy, watched: the rows each read returned.
interface FindBySpy {
  mock: { results: Array<{ value: unknown }> };
  mockRestore: () => void;
}

describePostgres(
  "What reads each watchlist, decided with queries, through the real server (#12433)",
  () => {
    const harness: PostgresListRouteHarness = new PostgresListRouteHarness({
      schemaPrefix: "watchlist_readers",
      tables: ["DetectionRule", "Monitor", "MonitorLabel", "SecurityHunt"],
    });

    // The routes, as the app registers them: the readers', and the lists the pages read.
    new SecurityWatchlistAPI();
    new DetectionRuleAPI();
    new MonitorAPI();
    new BaseAPI<SecurityHunt, SecurityHuntServiceType>(
      SecurityHunt,
      SecurityHuntService,
    );

    const projectId: ObjectID = ObjectID.generate();
    const otherProjectId: ObjectID = ObjectID.generate();
    // Reads everything.
    const adminId: ObjectID = ObjectID.generate();
    // Reads rules and hunts, and no monitor.
    const securityViewerId: ObjectID = ObjectID.generate();
    // Reads rules and hunts, and only the monitors with the label.
    const labelReaderId: ObjectID = ObjectID.generate();
    // Reads no rule.
    const strangerId: ObjectID = ObjectID.generate();
    const labelId: ObjectID = ObjectID.generate();
    const monitorStatusId: ObjectID = ObjectID.generate();

    // The records that read a list.
    const vipSignInId: ObjectID = ObjectID.generate();
    const vipMfaResetId: ObjectID = ObjectID.generate();
    const adminFromOutsideId: ObjectID = ObjectID.generate();
    const vipFailuresLabelledId: ObjectID = ObjectID.generate();
    const vipWatchId: ObjectID = ObjectID.generate();
    const weeklyReviewId: ObjectID = ObjectID.generate();

    const insertRule: (data: {
      id: ObjectID;
      name: string;
      yaml: string;
      inProject?: ObjectID | undefined;
    }) => Promise<void> = async (data: {
      id: ObjectID;
      name: string;
      yaml: string;
      inProject?: ObjectID | undefined;
    }): Promise<void> => {
      await harness.insert("DetectionRule", {
        _id: data.id,
        version: 1,
        projectId: data.inProject || projectId,
        name: data.name,
        sigmaRuleYaml: data.yaml,
      });
    };

    const insertMonitor: (data: {
      id: ObjectID;
      name: string;
      lists: Array<string>;
      inProject?: ObjectID | undefined;
      isLabelled?: boolean | undefined;
    }) => Promise<void> = async (data: {
      id: ObjectID;
      name: string;
      lists: Array<string>;
      inProject?: ObjectID | undefined;
      isLabelled?: boolean | undefined;
    }): Promise<void> => {
      await harness.query(
        `INSERT INTO "${harness.schema}"."Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps")
         VALUES ($1, 1, $2, $3, $4, $5, $6, $7::jsonb)`,
        [
          data.id.toString(),
          (data.inProject || projectId).toString(),
          data.name,
          `${data.name.toLowerCase().replace(/[^a-z0-9]+/g, "-")}-${data.id.toString()}`,
          MonitorType.SecurityEvents,
          monitorStatusId.toString(),
          storedStepsReading(data.lists),
        ],
      );

      if (data.isLabelled) {
        await harness.insert("MonitorLabel", {
          monitorId: data.id,
          labelId: labelId,
        });
      }
    };

    const insertHunt: (data: {
      id: ObjectID;
      name: string;
      searchQuery: string;
      inProject?: ObjectID | undefined;
    }) => Promise<void> = async (data: {
      id: ObjectID;
      name: string;
      searchQuery: string;
      inProject?: ObjectID | undefined;
    }): Promise<void> => {
      await harness.insert("SecurityHunt", {
        _id: data.id,
        version: 1,
        projectId: data.inProject || projectId,
        name: data.name,
        searchQuery: data.searchQuery,
      });
    };

    // The route, as the member: its middleware, then its handler.
    const askAs: (
      userId: ObjectID,
    ) => Promise<SecurityWatchlistReadersAnswerJSON> = async (
      userId: ObjectID,
    ): Promise<SecurityWatchlistReadersAnswerJSON> => {
      jest.mocked(Response.sendJsonObjectResponse).mockClear();

      const req: ExpressRequest = {
        method: "POST",
        params: {},
        query: {},
        cookies: {},
        headers: {
          authorization: `Bearer ${userId.toString()}`,
          tenantid: projectId.toString(),
        },
        body: {},
      } as unknown as ExpressRequest;
      const res: ExpressResponse = {
        set: jest.fn(),
        setHeader: jest.fn(),
        status: jest.fn().mockReturnThis(),
        json: jest.fn(),
        send: jest.fn(),
      } as unknown as ExpressResponse;
      const route: (typeof mockRouter.routes)[number] = mockRouter.match(
        "post",
        `/security-watchlist${SECURITY_WATCHLIST_READERS_PATH}`,
      );

      for (const middleware of route.middlewares) {
        let isPassed: boolean = false;

        await middleware(req, res, ((error?: unknown) => {
          if (!error) {
            isPassed = true;
          }
        }) as NextFunction);

        if (!isPassed) {
          throw new Error("The question was refused before it was read.");
        }
      }

      let forwardedError: unknown = undefined;

      await route.handlerFunction(req, res, ((error: unknown) => {
        forwardedError = error;
      }) as NextFunction);

      if (forwardedError) {
        throw forwardedError;
      }

      const call: Array<unknown> | undefined = jest.mocked(
        Response.sendJsonObjectResponse,
      ).mock.calls[0];

      if (!call) {
        throw new Error("The route answered nothing.");
      }

      return JSON.parse(
        JSON.stringify(call[2]),
      ) as SecurityWatchlistReadersAnswerJSON;
    };

    /*
     * What the pages read, through the list routes as the member, and what
     * they found in it: every rule, Security Events monitor and hunt of the
     * project, by name, the first 10,000 of each.
     */
    const asThePagesRead: (userId: ObjectID) => Promise<{
      answer: SecurityWatchlistReadersAnswerJSON;
      bytes: number;
    }> = async (
      userId: ObjectID,
    ): Promise<{
      answer: SecurityWatchlistReadersAnswerJSON;
      bytes: number;
    }> => {
      const rules: ListedPage<DetectionRule> =
        await harness.list<DetectionRule>({
          path: "/detection-rule",
          query: { projectId },
          select: { _id: true, name: true, sigmaRuleYaml: true },
          sort: { name: SortOrder.Ascending },
          limit: LIMIT_PER_PROJECT,
          userId,
          projectId,
        });
      const monitors: ListedPage<Monitor> = await harness.list<Monitor>({
        path: "/monitor",
        query: { projectId, monitorType: MonitorType.SecurityEvents },
        select: { _id: true, name: true, monitorSteps: true },
        sort: { name: SortOrder.Ascending },
        limit: LIMIT_PER_PROJECT,
        userId,
        projectId,
      });
      const hunts: ListedPage<SecurityHunt> = await harness.list<SecurityHunt>({
        path: "/security-hunt",
        query: { projectId },
        select: { _id: true, name: true, searchQuery: true },
        sort: { name: SortOrder.Ascending },
        limit: LIMIT_PER_PROJECT,
        userId,
        projectId,
      });

      return {
        answer: toSecurityWatchlistReadersAnswerJSON(
          collectWatchlistReaders({
            rules: rules.rows.map(
              (rule: DetectionRule): WatchlistReadingRule => {
                return {
                  id: rule.id!.toString(),
                  name: rule.name || "",
                  sigmaRuleYaml: rule.sigmaRuleYaml,
                };
              },
            ),
            monitors: monitors.rows.map(
              (monitor: Monitor): WatchlistReadingMonitor => {
                return {
                  id: monitor.id!.toString(),
                  name: monitor.name || "",
                  monitorSteps: monitor.monitorSteps,
                };
              },
            ),
            hunts: hunts.rows.map(
              (hunt: SecurityHunt): WatchlistReadingHunt => {
                return {
                  id: hunt.id!.toString(),
                  name: hunt.name || "",
                  searchQuery: hunt.searchQuery,
                };
              },
            ),
          }),
        ),
        bytes:
          bytesOf(BaseModel.toJSONArray(rules.rows, DetectionRule)) +
          bytesOf(BaseModel.toJSONArray(monitors.rows, Monitor)) +
          bytesOf(BaseModel.toJSONArray(hunts.rows, SecurityHunt)),
      };
    };

    // The names an answer gives each list, by its key.
    const namesOf: (
      answer: SecurityWatchlistReadersAnswerJSON,
    ) => Record<string, Array<string>> = (
      answer: SecurityWatchlistReadersAnswerJSON,
    ): Record<string, Array<string>> => {
      const names: Record<string, Array<string>> = {};

      for (const list of answer.lists) {
        names[list.key] = list.readers.map(
          (reader: { kind: string; name: string }): string => {
            return `${reader.name} (${reader.kind})`;
          },
        );
      }

      return names;
    };

    beforeAll(async () => {
      await harness.setUp();

      await harness.insertProject(projectId, "Harbour logistics");
      await harness.insertProject(otherProjectId, "Another project");

      await harness.insertLabel({
        id: labelId,
        projectId: projectId,
        name: "Detection team",
      });

      await harness.insertMember({
        userId: adminId,
        projectId: projectId,
        teamId: ObjectID.generate(),
        permission: Permission.ProjectAdmin,
      });
      await harness.insertMember({
        userId: securityViewerId,
        projectId: projectId,
        teamId: ObjectID.generate(),
        permission: Permission.SecurityViewer,
      });
      await harness.insertMember({
        userId: labelReaderId,
        projectId: projectId,
        teamId: ObjectID.generate(),
        permission: Permission.ReadProjectDetectionRule,
      });
      await harness.insertTeamPermission({
        userId: labelReaderId,
        projectId: projectId,
        teamId: ObjectID.generate(),
        permission: Permission.ReadProjectMonitor,
        labelIds: [labelId],
      });
      await harness.insertMember({
        userId: strangerId,
        projectId: projectId,
        teamId: ObjectID.generate(),
        permission: Permission.ReadProjectIncident,
      });

      // 5,000 of each kind that read no list, named to sort before any other, each in one statement.
      await harness.query(
        `INSERT INTO "${harness.schema}"."DetectionRule" ("_id", "version", "projectId", "name", "sigmaRuleYaml")
         SELECT gen_random_uuid(), 1, $1, 'a-rule-' || lpad(i::text, 6, '0'), $2
         FROM generate_series(1, $3) AS i`,
        [projectId.toString(), PLAIN_YAML, OTHERS],
      );
      await harness.query(
        `INSERT INTO "${harness.schema}"."Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps")
         SELECT gen_random_uuid(), 1, $1, 'a-monitor-' || lpad(i::text, 6, '0'), 'a-monitor-' || i || '-' || gen_random_uuid(), $2, $3, $4::jsonb
         FROM generate_series(1, $5) AS i`,
        [
          projectId.toString(),
          MonitorType.SecurityEvents,
          monitorStatusId.toString(),
          storedStepsReading([]),
          OTHERS,
        ],
      );
      await harness.query(
        `INSERT INTO "${harness.schema}"."SecurityHunt" ("_id", "version", "projectId", "name", "searchQuery")
         SELECT gen_random_uuid(), 1, $1, 'a-hunt-' || lpad(i::text, 6, '0'), $2
         FROM generate_series(1, $3) AS i`,
        [projectId.toString(), "severity:High user:alice", OTHERS],
      );

      // Past them: the ones that read a list.
      await insertRule({
        id: vipSignInId,
        name: "zz-VIP sign-in",
        yaml: yamlReading("vip_users"),
      });
      await insertRule({
        id: vipMfaResetId,
        name: "zz-VIP MFA reset",
        yaml: yamlReading("VIP_USERS"),
      });
      await insertRule({
        id: adminFromOutsideId,
        name: "zz-Admin from outside",
        yaml: yamlReading("admins"),
      });
      await insertMonitor({
        id: vipFailuresLabelledId,
        name: "zz-VIP failures",
        lists: ["vip_users", "admins"],
        isLabelled: true,
      });
      await insertMonitor({
        id: vipWatchId,
        name: "zz-VIP watch",
        lists: ["vip_users"],
      });
      await insertHunt({
        id: weeklyReviewId,
        name: "zz-Weekly admin review",
        searchQuery: "-ip:%ADMINS% severity:High",
      });

      // Another project's readers read nothing here.
      await insertRule({
        id: ObjectID.generate(),
        name: "zz-Another project's rule",
        yaml: yamlReading("vip_users"),
        inProject: otherProjectId,
      });
      await insertMonitor({
        id: ObjectID.generate(),
        name: "zz-Another project's monitor",
        lists: ["vip_users"],
        inProject: otherProjectId,
      });
      await insertHunt({
        id: ObjectID.generate(),
        name: "zz-Another project's hunt",
        searchQuery: "user:%vip_users%",
        inProject: otherProjectId,
      });

      await harness.analyze("DetectionRule");
      await harness.analyze("Monitor");
      await harness.analyze("SecurityHunt");
    }, 240000);

    afterAll(async () => {
      await harness.tearDown();
    });

    test("as an admin: every reader of every list, as the pages found them, in a sliver of what they read", async () => {
      const answer: SecurityWatchlistReadersAnswerJSON = await askAs(adminId);
      const pages: {
        answer: SecurityWatchlistReadersAnswerJSON;
        bytes: number;
      } = await asThePagesRead(adminId);

      expect(answer).toEqual(pages.answer);
      expect(namesOf(answer)).toEqual({
        vip_users: [
          "zz-VIP MFA reset (Detection Rule)",
          "zz-VIP sign-in (Detection Rule)",
          "zz-VIP failures (Monitor)",
          "zz-VIP watch (Monitor)",
        ],
        admins: [
          "zz-Admin from outside (Detection Rule)",
          "zz-VIP failures (Monitor)",
          "zz-Weekly admin review (Hunt)",
        ],
      });

      // The answer is under 50 KB; what the pages read for it was thousands of times that.
      expect(bytesOf(answer)).toBeLessThan(MOST_ANSWER_BYTES);
      expect(pages.bytes).toBeGreaterThan(1000 * bytesOf(answer));
    }, 120000);

    test("only the records that may read a list are read - never the 5,000 others of each kind", async () => {
      const spies: Array<FindBySpy> = [
        jest.spyOn(DetectionRuleService, "findBy"),
        jest.spyOn(MonitorService, "findBy"),
        jest.spyOn(SecurityHuntService, "findBy"),
      ] as unknown as Array<FindBySpy>;

      try {
        await askAs(adminId);

        const readIds: Array<Array<string>> = [];

        for (const spy of spies) {
          const ids: Array<string> = [];

          for (const result of spy.mock.results) {
            for (const row of (await result.value) as Array<BaseModel>) {
              ids.push(row.id!.toString());
            }
          }

          readIds.push(ids.sort());
        }

        expect(readIds).toEqual([
          [
            vipSignInId.toString(),
            vipMfaResetId.toString(),
            adminFromOutsideId.toString(),
          ].sort(),
          [vipFailuresLabelledId.toString(), vipWatchId.toString()].sort(),
          [weeklyReviewId.toString()],
        ]);
      } finally {
        for (const spy of spies) {
          spy.mockRestore();
        }
      }
    });

    test("a Security Viewer, who may not read monitors, is answered with the rules and hunts, as the pages answered them", async () => {
      const answer: SecurityWatchlistReadersAnswerJSON =
        await askAs(securityViewerId);

      expect(namesOf(answer)).toEqual({
        vip_users: [
          "zz-VIP MFA reset (Detection Rule)",
          "zz-VIP sign-in (Detection Rule)",
        ],
        admins: [
          "zz-Admin from outside (Detection Rule)",
          "zz-Weekly admin review (Hunt)",
        ],
      });
    });

    test("a member whose team reads only the labelled monitors is answered with those alone, beside the rules and hunts", async () => {
      const answer: SecurityWatchlistReadersAnswerJSON =
        await askAs(labelReaderId);

      expect(answer).toEqual((await asThePagesRead(labelReaderId)).answer);
      expect(namesOf(answer)["vip_users"]).toEqual([
        "zz-VIP MFA reset (Detection Rule)",
        "zz-VIP sign-in (Detection Rule)",
        "zz-VIP failures (Monitor)",
      ]);
    }, 120000);

    test("a member who may not read the rules is refused: the readers are not known", async () => {
      await expect(askAs(strangerId)).rejects.toThrow();
    });

    test("no other project's reader is ever answered", async () => {
      const ids: Array<string> = (await askAs(adminId)).lists.flatMap(
        (list: { readers: Array<{ id: string }> }): Array<string> => {
          return list.readers.map((reader: { id: string }): string => {
            return reader.id;
          });
        },
      );

      expect(new Set(ids)).toEqual(
        new Set([
          vipSignInId.toString(),
          vipMfaResetId.toString(),
          adminFromOutsideId.toString(),
          vipFailuresLabelledId.toString(),
          vipWatchId.toString(),
          weeklyReviewId.toString(),
        ]),
      );
    });
  },
);
