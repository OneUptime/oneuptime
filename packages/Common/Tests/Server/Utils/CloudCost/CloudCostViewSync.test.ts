import CloudCostGroup from "../../../../Models/DatabaseModels/CloudCostGroup";
import CloudCostView from "../../../../Models/DatabaseModels/CloudCostView";
import Team from "../../../../Models/DatabaseModels/Team";
import CloudAccountService from "../../../../Server/Services/CloudAccountService";
import CloudCostGroupService from "../../../../Server/Services/CloudCostGroupService";
import CloudCostService from "../../../../Server/Services/CloudCostService";
import CloudCostViewService from "../../../../Server/Services/CloudCostViewService";
import CloudResourceService from "../../../../Server/Services/CloudResourceService";
import TeamService from "../../../../Server/Services/TeamService";
import GlobalCache from "../../../../Server/Infrastructure/GlobalCache";
import JobDeadline from "../../../../Server/Utils/JobDeadline";
import {
  SQL,
  Statement,
} from "../../../../Server/Utils/AnalyticsDatabase/Statement";
import CloudCostViewSync, {
  CLOUD_COST_READ_SETTLE_MS,
  isCloudCostTagViewDue,
} from "../../../../Server/Utils/CloudCost/CloudCostViewSync";
import logger from "../../../../Server/Utils/Logger";
import { CloudCostViewGrouping } from "../../../../Types/Cloud/CloudCostAllocation";
import { CloudCostRuleField } from "../../../../Types/Cloud/CloudCostRules";
import ObjectID from "../../../../Types/ObjectID";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock, SpyInstance } from "jest-mock";

// Postgres' raw query, as a repository's manager runs it.
type RawQuery = (sql: string, parameters: Array<unknown>) => Promise<unknown>;

/*
 * THE HOURLY JOB'S READS OF A TAG'S VALUES (#12256).
 *
 * A cost view made per tag value gets a group for each value its tag
 * carries, read over the whole cost history kept (400 days of every cost's
 * tags). A new value can only come with costs written - by a read of an
 * account's costs, twice a day - so the hourly job reads a view's values
 * again only when:
 *   - its groups were never made;
 *   - a person changed it since they were (its tag, say, whose own make
 *     after the save may have failed);
 *   - its project's costs were read since, less half an hour for a read still
 *     landing when they were made (a summary is stamped with the time its
 *     read began).
 * Two views on the same tag of one project read it once. A view per owner
 * team, read from Postgres, is kept in step every hour as before; and a
 * view saved, or whose groups a person asks for, reads its values then,
 * whatever the costs.
 *
 * Postgres and ClickHouse are stood in for here; the costs' read times are
 * read from a real Postgres in CloudCostGroupsPostgres.test.ts.
 */

const P1: string = "0192f1a0-1100-7000-8000-000000012256";
const P2: string = "0192f1a0-1100-7000-8000-000000022256";
const TEAM_VIEW: string = "0192f1a0-1100-7000-8000-0000000e0001";
const TEAM_VIEW_TOO: string = "0192f1a0-1100-7000-8000-0000000e0002";
const OTHER_PROJECT_VIEW: string = "0192f1a0-1100-7000-8000-0000000e0003";
const OWNER_VIEW: string = "0192f1a0-1100-7000-8000-0000000e0004";
const PAYMENTS_TEAM: string = "0192f1a0-1100-7000-8000-0000000a0001";

// The run, and when the views' groups were last made: an hour before.
const RUN_AT: Date = new Date("2026-12-03T10:00:00.000Z");
const MADE_AT: Date = new Date("2026-12-03T09:00:00.000Z");

function minutes(date: Date, count: number): Date {
  return new Date(date.getTime() + count * 60 * 1000);
}

describe("isCloudCostTagViewDue", () => {
  test("a view whose groups were never made is due", () => {
    expect(isCloudCostTagViewDue({})).toBe(true);
    expect(
      isCloudCostTagViewDue({
        groupsMadeAt: null,
        costsReadAt: minutes(MADE_AT, -600),
      }),
    ).toBe(true);
  });

  test("no read of the project's costs since its groups were made: not due", () => {
    // Never read at all.
    expect(isCloudCostTagViewDue({ groupsMadeAt: MADE_AT })).toBe(false);
    // Read well before they were made: what it wrote was there to be read.
    expect(
      isCloudCostTagViewDue({
        groupsMadeAt: MADE_AT,
        costsReadAt: new Date(MADE_AT.getTime() - CLOUD_COST_READ_SETTLE_MS),
      }),
    ).toBe(false);
    expect(
      isCloudCostTagViewDue({
        groupsMadeAt: MADE_AT,
        costsReadAt: minutes(MADE_AT, -31),
        lastModifiedAt: minutes(MADE_AT, -5),
      }),
    ).toBe(false);
  });

  test("a read of the costs since its groups were made: due", () => {
    expect(
      isCloudCostTagViewDue({
        groupsMadeAt: MADE_AT,
        costsReadAt: minutes(MADE_AT, 30),
      }),
    ).toBe(true);
  });

  test("a read that began shortly before they were made may have landed after: due", () => {
    expect(CLOUD_COST_READ_SETTLE_MS).toBe(30 * 60 * 1000);
    expect(
      isCloudCostTagViewDue({
        groupsMadeAt: MADE_AT,
        costsReadAt: minutes(MADE_AT, -10),
      }),
    ).toBe(true);
    expect(
      isCloudCostTagViewDue({
        groupsMadeAt: MADE_AT,
        costsReadAt: minutes(MADE_AT, -29),
      }),
    ).toBe(true);
  });

  test("a view a person changed since its groups were made: due, whatever the costs", () => {
    expect(
      isCloudCostTagViewDue({
        groupsMadeAt: MADE_AT,
        lastModifiedAt: minutes(MADE_AT, 1),
      }),
    ).toBe(true);
  });
});

describe("the hourly job, between reads of the costs", () => {
  interface Fixture {
    views: Array<CloudCostView>;
    // CloudAccount rows: project and its summary's readAt.
    accounts: Array<{ projectId: string; readAt: string | null }>;
    // Each view's groups so far, by view.
    groups: Map<string, Array<CloudCostGroup>>;
    // What the tag carries in the costs, by project.
    tagValues: Map<string, Array<string>>;
  }

  let fixture: Fixture;
  let executeQuery: SpyInstance<typeof CloudCostService.executeQuery>;
  let accountsQuery: Mock<RawQuery>;
  let created: Array<{ viewId: string; name: string; key: string }>;
  let madeAt: Array<{ viewId: string; at: Date }>;
  // The project each ClickHouse read was for, in order.
  let readsFor: Array<string>;

  function view(data: {
    id: string;
    projectId: string;
    grouping: CloudCostViewGrouping;
    tagKey?: string;
    groupsMadeAt?: Date | undefined;
    lastModifiedAt?: Date | undefined;
  }): CloudCostView {
    const made: CloudCostView = new CloudCostView();
    made.id = new ObjectID(data.id);
    made.projectId = new ObjectID(data.projectId);
    made.grouping = data.grouping;

    if (data.tagKey) {
      made.tagKey = data.tagKey;
    }

    if (data.groupsMadeAt) {
      made.groupsMadeAt = data.groupsMadeAt;
    }

    if (data.lastModifiedAt) {
      made.lastModifiedAt = data.lastModifiedAt;
    }

    return made;
  }

  function groupFor(key: string): CloudCostGroup {
    const group: CloudCostGroup = new CloudCostGroup();
    group.id = ObjectID.generate();
    group.name = key;
    group.automaticKey = key;
    return group;
  }

  function viewOf(id: unknown): CloudCostView | undefined {
    return fixture.views.find((entry: CloudCostView): boolean => {
      return entry.id!.toString() === String(id).toLowerCase();
    });
  }

  beforeEach(() => {
    created = [];
    madeAt = [];
    readsFor = [];
    fixture = {
      views: [
        view({
          id: TEAM_VIEW,
          projectId: P1,
          grouping: CloudCostViewGrouping.TagValue,
          tagKey: "team",
          groupsMadeAt: MADE_AT,
        }),
        view({
          id: TEAM_VIEW_TOO,
          projectId: P1,
          grouping: CloudCostViewGrouping.TagValue,
          tagKey: "team",
          groupsMadeAt: MADE_AT,
        }),
        view({
          id: OTHER_PROJECT_VIEW,
          projectId: P2,
          grouping: CloudCostViewGrouping.TagValue,
          tagKey: "team",
          groupsMadeAt: MADE_AT,
        }),
        view({
          id: OWNER_VIEW,
          projectId: P1,
          grouping: CloudCostViewGrouping.OwnerTeam,
          groupsMadeAt: MADE_AT,
        }),
      ],
      // Both projects' costs last read the day before.
      accounts: [
        { projectId: P1, readAt: "2026-12-02T09:00:00.000Z" },
        { projectId: P2, readAt: "2026-12-02T21:00:00.000Z" },
      ],
      groups: new Map([
        [TEAM_VIEW, [groupFor("payments")]],
        [TEAM_VIEW_TOO, [groupFor("payments")]],
        [OTHER_PROJECT_VIEW, []],
        [OWNER_VIEW, []],
      ]),
      tagValues: new Map([
        [P1, ["payments", "search"]],
        [P2, ["data"]],
      ]),
    };

    jest.spyOn(CloudCostViewService, "findBy").mockImplementation((async () => {
      return fixture.views;
    }) as never);
    jest
      .spyOn(CloudCostViewService, "findOneById")
      .mockImplementation((async (data: { id: ObjectID }) => {
        return viewOf(data.id) || null;
      }) as never);
    jest
      .spyOn(CloudCostViewService, "updateOneById")
      .mockImplementation((async (data: {
        id: ObjectID;
        data: { groupsMadeAt: Date };
      }) => {
        madeAt.push({ viewId: data.id.toString(), at: data.data.groupsMadeAt });
      }) as never);
    jest
      .spyOn(CloudCostGroupService, "findBy")
      .mockImplementation((async (data: {
        query: { cloudCostViewId: ObjectID };
      }) => {
        return fixture.groups.get(data.query.cloudCostViewId.toString()) || [];
      }) as never);
    jest
      .spyOn(CloudCostGroupService, "create")
      .mockImplementation((async (data: { data: CloudCostGroup }) => {
        const viewId: string = data.data.cloudCostViewId!.toString();

        created.push({
          viewId,
          name: data.data.name!,
          key: data.data.automaticKey!,
        });
        // Kept, as Postgres would: the view's next make finds it.
        fixture.groups.set(viewId, [
          ...(fixture.groups.get(viewId) || []),
          data.data,
        ]);
        return data.data;
      }) as never);

    accountsQuery = jest.fn<RawQuery>(async () => {
      return fixture.accounts;
    });
    jest.spyOn(CloudAccountService, "getRepository").mockReturnValue({
      manager: { query: accountsQuery },
    } as never);

    // The owner teams' reads: Postgres, never ClickHouse.
    jest.spyOn(CloudResourceService, "getRepository").mockReturnValue({
      manager: {
        query: async () => {
          return [{ teamId: PAYMENTS_TEAM }];
        },
      },
    } as never);
    jest.spyOn(TeamService, "findBy").mockImplementation((async () => {
      const team: Team = new Team();
      team.id = new ObjectID(PAYMENTS_TEAM);
      team.name = "Payments";
      return [team];
    }) as never);

    // ClickHouse, stood in for: the tag's values in each project's costs.
    jest
      .spyOn(CloudCostService, "getScopedWhere")
      .mockImplementation((async (data: { query: { projectId: ObjectID } }) => {
        return SQL` AND projectId = ${data.query.projectId.toString()}`;
      }) as never);
    jest.spyOn(CloudCostService, "getTableReference").mockReturnValue({
      databaseName: "oneuptime",
      tableName: "CloudCostV1",
    });
    executeQuery = jest
      .spyOn(CloudCostService, "executeQuery")
      .mockImplementation((async (statement: Statement) => {
        const projectId: string = String(
          Object.values(statement.query_params).find(
            (value: unknown): boolean => {
              return value === P1 || value === P2;
            },
          ),
        );

        readsFor.push(projectId);

        return {
          json: async () => {
            return {
              data: (fixture.tagValues.get(projectId) || []).map(
                (value: string) => {
                  return { value, amount: 1 };
                },
              ),
            };
          },
        };
      }) as never);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  // What a run wrote of when each view's groups were made, as the next tick reads it.
  function keepMadeAt(): void {
    for (const entry of madeAt) {
      viewOf(entry.viewId)!.groupsMadeAt = entry.at;
    }
  }

  function createdFor(viewId: string): Array<string> {
    return created
      .filter((entry: { viewId: string }): boolean => {
        return entry.viewId === viewId;
      })
      .map((entry: { key: string }): string => {
        return entry.key;
      });
  }

  test("no costs read since the views' groups were made: no read of ClickHouse at all", async () => {
    const made: number = await CloudCostViewSync.makeGroupsForAllViews(RUN_AT);

    expect(executeQuery).not.toHaveBeenCalled();
    // One read of Postgres for both projects' costs.
    expect(accountsQuery).toHaveBeenCalledTimes(1);
    expect(accountsQuery.mock.calls[0]![1]).toEqual([[P1, P2]]);
    // The views per tag value are left as they were, groupsMadeAt too.
    expect(createdFor(TEAM_VIEW)).toEqual([]);
    expect(
      madeAt.map((entry: { viewId: string }): string => {
        return entry.viewId;
      }),
    ).toEqual([OWNER_VIEW]);
    // The view per owner team is kept in step every hour, from Postgres.
    expect(createdFor(OWNER_VIEW)).toEqual([PAYMENTS_TEAM]);
    expect(made).toBe(1);
  });

  test("a project's costs read since: its views read the tag once, and its new value gets a group in each", async () => {
    fixture.accounts.push({
      projectId: P1,
      readAt: "2026-12-03T09:30:00.000Z",
    });

    const made: number = await CloudCostViewSync.makeGroupsForAllViews(RUN_AT);

    // Project 1's two views on "team": one read. Project 2's costs: not read since.
    expect(readsFor).toEqual([P1]);
    expect(createdFor(TEAM_VIEW)).toEqual(["search"]);
    expect(createdFor(TEAM_VIEW_TOO)).toEqual(["search"]);
    expect(createdFor(OTHER_PROJECT_VIEW)).toEqual([]);
    expect(made).toBe(3);
    // Made as of the run: the next tick reads again only after another read of the costs.
    expect(
      madeAt.filter((entry: { viewId: string }): boolean => {
        return entry.viewId === TEAM_VIEW || entry.viewId === TEAM_VIEW_TOO;
      }),
    ).toEqual([
      { viewId: TEAM_VIEW, at: RUN_AT },
      { viewId: TEAM_VIEW_TOO, at: RUN_AT },
    ]);
  });

  test("the tick after: nothing read since the groups were made, nothing read again", async () => {
    fixture.accounts.push({
      projectId: P1,
      readAt: "2026-12-03T09:30:00.000Z",
    });
    await CloudCostViewSync.makeGroupsForAllViews(RUN_AT);
    expect(readsFor).toEqual([P1]);

    // What the run wrote, as the next tick reads it.
    keepMadeAt();
    readsFor = [];

    // 11:00: the 09:30 read began half an hour before 10:00's make, which read what it kept.
    await CloudCostViewSync.makeGroupsForAllViews(minutes(RUN_AT, 60));
    expect(readsFor).toEqual([]);
    expect(executeQuery).toHaveBeenCalledTimes(1);
  });

  test("a read still running when the groups were made: read again on the next tick, then not", async () => {
    fixture.accounts.push({
      projectId: P1,
      readAt: "2026-12-03T09:30:00.000Z",
    });
    await CloudCostViewSync.makeGroupsForAllViews(RUN_AT);
    keepMadeAt();
    readsFor = [];

    // A second account's read, begun at 09:52, kept its rows - a new value - after 10:00's make.
    fixture.accounts.push({
      projectId: P1,
      readAt: "2026-12-03T09:52:00.000Z",
    });
    fixture.tagValues.set(P1, ["payments", "search", "ops"]);

    await CloudCostViewSync.makeGroupsForAllViews(minutes(RUN_AT, 60));
    expect(readsFor).toEqual([P1]);
    expect(createdFor(TEAM_VIEW)).toEqual(["search", "ops"]);
    expect(createdFor(TEAM_VIEW_TOO)).toEqual(["search", "ops"]);

    keepMadeAt();
    readsFor = [];

    await CloudCostViewSync.makeGroupsForAllViews(minutes(RUN_AT, 120));
    expect(readsFor).toEqual([]);
  });

  test("a read of the costs that began before the groups were made, and landed after: read again on the next tick", async () => {
    // Began at 08:55, its rows and summary landed after 09:00's make.
    fixture.accounts.push({
      projectId: P2,
      readAt: "2026-12-03T08:55:00.000Z",
    });

    await CloudCostViewSync.makeGroupsForAllViews(RUN_AT);

    expect(readsFor).toEqual([P2]);
    expect(createdFor(OTHER_PROJECT_VIEW)).toEqual(["data"]);
  });

  test("a view a person changed since its groups were made reads again, whatever the costs", async () => {
    viewOf(TEAM_VIEW_TOO)!.lastModifiedAt = minutes(MADE_AT, 5);

    await CloudCostViewSync.makeGroupsForAllViews(RUN_AT);

    expect(readsFor).toEqual([P1]);
    expect(createdFor(TEAM_VIEW_TOO)).toEqual(["search"]);
    // Its sibling on the same tag is not due: it reads nothing, and makes nothing.
    expect(createdFor(TEAM_VIEW)).toEqual([]);
  });

  test("a view whose groups were never made reads", async () => {
    fixture.views = fixture.views.map((entry: CloudCostView): CloudCostView => {
      return entry.id!.toString() === OTHER_PROJECT_VIEW
        ? view({
            id: OTHER_PROJECT_VIEW,
            projectId: P2,
            grouping: CloudCostViewGrouping.TagValue,
            tagKey: "team",
          })
        : entry;
    });

    await CloudCostViewSync.makeGroupsForAllViews(RUN_AT);

    expect(readsFor).toEqual([P2]);
    expect(createdFor(OTHER_PROJECT_VIEW)).toEqual(["data"]);
  });

  test("when the costs' reads cannot be told, every view per tag value reads, each tag once per project", async () => {
    accountsQuery.mockImplementation(async () => {
      throw new Error("Postgres is away");
    });
    const logged: SpyInstance<typeof logger.error> = jest
      .spyOn(logger, "error")
      .mockImplementation((() => {}) as never);

    await CloudCostViewSync.makeGroupsForAllViews(RUN_AT);

    expect(readsFor).toEqual([P1, P2]);
    expect(createdFor(TEAM_VIEW)).toEqual(["search"]);
    expect(createdFor(TEAM_VIEW_TOO)).toEqual(["search"]);
    expect(createdFor(OTHER_PROJECT_VIEW)).toEqual(["data"]);
    expect(String(logged.mock.calls[0]![0])).toContain("Postgres is away");
  });

  test("a shared read that fails is tried again by the next view on the tag", async () => {
    fixture.accounts.push({
      projectId: P1,
      readAt: "2026-12-03T09:30:00.000Z",
    });
    const logged: SpyInstance<typeof logger.error> = jest
      .spyOn(logger, "error")
      .mockImplementation((() => {}) as never);
    const actual: typeof CloudCostService.executeQuery =
      executeQuery.getMockImplementation()!;
    executeQuery.mockImplementationOnce((async () => {
      readsFor.push("failed");
      throw new Error("ClickHouse is away");
    }) as never);
    executeQuery.mockImplementation(actual);

    await CloudCostViewSync.makeGroupsForAllViews(RUN_AT);

    expect(readsFor).toEqual(["failed", P1]);
    expect(createdFor(TEAM_VIEW)).toEqual([]);
    expect(createdFor(TEAM_VIEW_TOO)).toEqual(["search"]);
    expect(String(logged.mock.calls[0]![0])).toContain("ClickHouse is away");
  });

  test("a view saved, or whose groups a person asks for, reads its values then, whatever the costs", async () => {
    expect(
      await CloudCostViewSync.makeGroupsForView(new ObjectID(TEAM_VIEW)),
    ).toBe(1);
    expect(
      await CloudCostViewSync.makeGroupsForView(new ObjectID(TEAM_VIEW_TOO)),
    ).toBe(1);

    // Each read its own: no run shares them.
    expect(readsFor).toEqual([P1, P1]);
    expect(accountsQuery).not.toHaveBeenCalled();
  });

  test("a view with no room left reads nothing, as before", async () => {
    fixture.accounts.push({
      projectId: P1,
      readAt: "2026-12-03T09:30:00.000Z",
    });
    fixture.groups.set(
      TEAM_VIEW,
      Array.from({ length: 1000 }, (_value: unknown, index: number) => {
        return groupFor(`value-${index}`);
      }),
    );

    await CloudCostViewSync.makeGroupsForAllViews(RUN_AT);

    // The other view on the tag still reads it: once.
    expect(readsFor).toEqual([P1]);
    expect(createdFor(TEAM_VIEW)).toEqual([]);
    expect(createdFor(TEAM_VIEW_TOO)).toEqual(["search"]);
  });

  test("the views' groups made by the hourly job carry the tag's rule", async () => {
    fixture.accounts.push({
      projectId: P2,
      readAt: "2026-12-03T09:30:00.000Z",
    });
    const create: SpyInstance<typeof CloudCostGroupService.create> = jest.spyOn(
      CloudCostGroupService,
      "create",
    );

    await CloudCostViewSync.makeGroupsForAllViews(RUN_AT);

    const group: CloudCostGroup = (
      create.mock.calls[0]![0] as { data: CloudCostGroup }
    ).data;

    expect(group.rules).toEqual([
      expect.objectContaining({
        conditions: [
          expect.objectContaining({
            field: CloudCostRuleField.Tag,
            key: "team",
            values: ["data"],
          }),
        ],
      }),
    ]);
  });

  /*
   * Cloud:MakeCloudCostGroups hands its run over (#12154): a view at a time,
   * in order of id from the one after the view its last run started last,
   * and none once the run's deadline has passed. The run's place is kept in
   * memory here, in place of Valkey.
   */
  describe("the hourly job's run, stopped at its deadline", () => {
    const JOB_NAME: string = "Cloud:MakeCloudCostGroups";
    let cursors: Map<string, string>;
    let placesKept: Array<string>;

    beforeEach(() => {
      cursors = new Map<string, string>();
      placesKept = [];

      jest
        .spyOn(GlobalCache, "getString")
        .mockImplementation(
          async (_namespace: string, key: string): Promise<string | null> => {
            return cursors.get(key) || null;
          },
        );
      jest
        .spyOn(GlobalCache, "setString")
        .mockImplementation(
          async (
            _namespace: string,
            key: string,
            value: string,
          ): Promise<void> => {
            placesKept.push(value);
            cursors.set(key, value);
          },
        );
      jest.spyOn(logger, "warn").mockImplementation((() => {}) as never);

      // Both projects' costs read since the views' groups were made: every view is due.
      fixture.accounts.push(
        { projectId: P1, readAt: "2026-12-03T09:30:00.000Z" },
        { projectId: P2, readAt: "2026-12-03T09:30:00.000Z" },
      );
      // Read from Postgres in another order than their ids'.
      fixture.views = [...fixture.views].reverse();
    });

    function madeFor(): Array<string> {
      return madeAt.map((entry: { viewId: string }): string => {
        return entry.viewId;
      });
    }

    // The run's deadline passes as the view's groups are made.
    function endDeadlineAt(viewId: string, deadline: JobDeadline): void {
      jest
        .spyOn(CloudCostViewService, "updateOneById")
        .mockImplementation((async (data: {
          id: ObjectID;
          data: { groupsMadeAt: Date };
        }) => {
          madeAt.push({
            viewId: data.id.toString(),
            at: data.data.groupsMadeAt,
          });

          if (data.id.toString() === viewId) {
            deadline.end();
          }
        }) as never);
    }

    test("without a job's run: the views in the order read, and no place read or kept", async () => {
      await CloudCostViewSync.makeGroupsForAllViews(RUN_AT);

      expect(madeFor()).toEqual([
        OWNER_VIEW,
        OTHER_PROJECT_VIEW,
        TEAM_VIEW_TOO,
        TEAM_VIEW,
      ]);
      expect(GlobalCache.getString).not.toHaveBeenCalled();
      expect(placesKept).toEqual([]);
    });

    test("the job's run: every view once, in order of id", async () => {
      await CloudCostViewSync.makeGroupsForAllViews(RUN_AT, {
        jobName: JOB_NAME,
        deadline: new JobDeadline(),
      });

      expect(madeFor()).toEqual([
        TEAM_VIEW,
        TEAM_VIEW_TOO,
        OTHER_PROJECT_VIEW,
        OWNER_VIEW,
      ]);
      expect(cursors.get(JOB_NAME)).toBe(OWNER_VIEW);
    });

    test("starts no view once its deadline has passed; the view in flight is finished", async () => {
      const deadline: JobDeadline = new JobDeadline();
      endDeadlineAt(TEAM_VIEW_TOO, deadline);

      await CloudCostViewSync.makeGroupsForAllViews(RUN_AT, {
        jobName: JOB_NAME,
        deadline: deadline,
      });

      expect(madeFor()).toEqual([TEAM_VIEW, TEAM_VIEW_TOO]);
      expect(createdFor(TEAM_VIEW_TOO)).toEqual(["search"]);
      expect(createdFor(OTHER_PROJECT_VIEW)).toEqual([]);
      expect(cursors.get(JOB_NAME)).toBe(TEAM_VIEW_TOO);
      expect(logger.warn).toHaveBeenCalledWith(
        `${JOB_NAME}: started 2 of 4 before its deadline passed; its next run carries on with the rest.`,
      );
    });

    test("the next run starts with the views the stopped one did not reach", async () => {
      const deadline: JobDeadline = new JobDeadline();
      endDeadlineAt(TEAM_VIEW_TOO, deadline);

      await CloudCostViewSync.makeGroupsForAllViews(RUN_AT, {
        jobName: JOB_NAME,
        deadline: deadline,
      });
      keepMadeAt();
      madeAt = [];

      await CloudCostViewSync.makeGroupsForAllViews(minutes(RUN_AT, 60), {
        jobName: JOB_NAME,
        deadline: new JobDeadline(),
      });

      // Project 2's view, then the owner view; project 1's, made an hour ago, have nothing to do.
      expect(madeFor()).toEqual([OTHER_PROJECT_VIEW, OWNER_VIEW]);
      expect(createdFor(OTHER_PROJECT_VIEW)).toEqual(["data"]);
      expect(cursors.get(JOB_NAME)).toBe(OWNER_VIEW);
    });

    test("a view with nothing to do is passed over without keeping the run's place", async () => {
      fixture.accounts = [];

      await CloudCostViewSync.makeGroupsForAllViews(RUN_AT, {
        jobName: JOB_NAME,
        deadline: new JobDeadline(),
      });

      // Only the view per owner team had work: one place kept, not four.
      expect(madeFor()).toEqual([OWNER_VIEW]);
      expect(placesKept).toEqual([OWNER_VIEW]);
    });
  });
});

describe("CloudCostViewSync.readCostsReadAt", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("each project's newest read of its accounts' costs; a summary with no time read is left out", async () => {
    const query: Mock<RawQuery> = jest.fn<RawQuery>(async () => {
      return [
        { projectId: P1, readAt: "2026-12-02T09:00:00.000Z" },
        { projectId: P1, readAt: "2026-12-03T09:30:00.000Z" },
        { projectId: P1, readAt: "not a time" },
        { projectId: P2.toUpperCase(), readAt: "2026-12-02T21:00:00.000Z" },
        { projectId: P2, readAt: null },
      ];
    });
    jest.spyOn(CloudAccountService, "getRepository").mockReturnValue({
      manager: { query },
    } as never);

    const readAt: Map<string, Date> = await CloudCostViewSync.readCostsReadAt([
      new ObjectID(P1),
      new ObjectID(P2.toUpperCase()),
      new ObjectID(P1),
    ]);

    expect(readAt).toEqual(
      new Map([
        [P1, new Date("2026-12-03T09:30:00.000Z")],
        [P2, new Date("2026-12-02T21:00:00.000Z")],
      ]),
    );
    // Each project once, in lower case; deleted accounts and those never read left out.
    expect(query.mock.calls[0]![1]).toEqual([[P1, P2]]);
    expect(query.mock.calls[0]![0]).toContain('"deletedAt" IS NULL');
    expect(query.mock.calls[0]![0]).toContain('"costSummary" IS NOT NULL');
  });

  test("no projects: no read", async () => {
    const query: Mock<RawQuery> = jest.fn<RawQuery>(async () => {
      return [];
    });
    jest.spyOn(CloudAccountService, "getRepository").mockReturnValue({
      manager: { query },
    } as never);

    expect(await CloudCostViewSync.readCostsReadAt([])).toEqual(new Map());
    expect(query).not.toHaveBeenCalled();
  });
});
