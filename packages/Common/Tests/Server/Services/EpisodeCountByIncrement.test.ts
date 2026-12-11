import AlertEpisodeMemberService from "../../../Server/Services/AlertEpisodeMemberService";
import AlertEpisodeService from "../../../Server/Services/AlertEpisodeService";
import AlertService from "../../../Server/Services/AlertService";
import IncidentEpisodeMemberService from "../../../Server/Services/IncidentEpisodeMemberService";
import IncidentEpisodeService from "../../../Server/Services/IncidentEpisodeService";
import IncidentService from "../../../Server/Services/IncidentService";
import { OnDelete } from "../../../Server/Types/Database/Hooks";
import logger from "../../../Server/Utils/Logger";
import { MAX_EPISODE_TEXT_SYNC_ATTEMPTS } from "../../../Server/Utils/Episode/EpisodeTextsSync";
import WaitingRunsOnRecordChange from "../../../Server/Utils/OnCall/WaitingRunsOnRecordChange";
import Alert from "../../../Models/DatabaseModels/Alert";
import AlertEpisode from "../../../Models/DatabaseModels/AlertEpisode";
import AlertEpisodeMember from "../../../Models/DatabaseModels/AlertEpisodeMember";
import DatabaseBaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Incident from "../../../Models/DatabaseModels/Incident";
import IncidentEpisode from "../../../Models/DatabaseModels/IncidentEpisode";
import IncidentEpisodeMember from "../../../Models/DatabaseModels/IncidentEpisodeMember";
import ColumnLength from "../../../Types/Database/ColumnLength";
import ObjectID from "../../../Types/ObjectID";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import type { Mock } from "jest-mock";

jest.mock("../../../Server/Utils/Logger");

/*
 * AN EPISODE'S COUNT GOES UP AS MEMBERS ARE ADDED, AND IS COUNTED AGAIN AS
 * THEY GO (#12325).
 *
 * Each alert (incident) added recounted the episode's members - a count of
 * every one of them - and wrote the count, then the last-added time, through
 * two updates. Now an add counts up by as many as it added, in one statement
 * that also writes the last-added time; a title or description written from
 * a template follows, written only while the count is still the one the add
 * left. A record deleted takes its members with it in the database, so its
 * episodes are counted again, as a member removed has them counted.
 *
 * The services run as written; their reads and writes are stubbed.
 */

type AnyFunction = (...args: Array<any>) => any;
type AnyService = Record<string, AnyFunction>;

interface Kind {
  name: string;
  plural: string;
  episodeService: AnyService;
  memberService: AnyService;
  recordService: AnyService;
  episodeModel: { new (): DatabaseBaseModel };
  recordModel: { new (): DatabaseBaseModel };
  memberModel: { new (): DatabaseBaseModel };
  countAdded: string;
  syncTexts: string;
  recount: string;
  countColumn: string;
  lastAddedColumn: string;
  episodeIdColumn: string;
  recordIdColumn: string;
  placeholder: string;
  startWaitingRuns: string;
  findEpisodesOfRecords: string;
}

const KINDS: Array<Kind> = [
  {
    name: "alert",
    plural: "alerts",
    episodeService: AlertEpisodeService as unknown as AnyService,
    memberService: AlertEpisodeMemberService as unknown as AnyService,
    recordService: AlertService as unknown as AnyService,
    episodeModel: AlertEpisode,
    recordModel: Alert,
    memberModel: AlertEpisodeMember,
    countAdded: "countAlertsAdded",
    syncTexts: "syncTextsToAlertCount",
    recount: "updateAlertCount",
    countColumn: "alertCount",
    lastAddedColumn: "lastAlertAddedAt",
    episodeIdColumn: "alertEpisodeId",
    recordIdColumn: "alertId",
    placeholder: "{{alertCount}}",
    startWaitingRuns: "startForAlertEpisode",
    findEpisodesOfRecords: "findEpisodesOfAlerts",
  },
  {
    name: "incident",
    plural: "incidents",
    episodeService: IncidentEpisodeService as unknown as AnyService,
    memberService: IncidentEpisodeMemberService as unknown as AnyService,
    recordService: IncidentService as unknown as AnyService,
    episodeModel: IncidentEpisode,
    recordModel: Incident,
    memberModel: IncidentEpisodeMember,
    countAdded: "countIncidentsAdded",
    syncTexts: "syncTextsToIncidentCount",
    recount: "updateIncidentCount",
    countColumn: "incidentCount",
    lastAddedColumn: "lastIncidentAddedAt",
    episodeIdColumn: "incidentEpisodeId",
    recordIdColumn: "incidentId",
    placeholder: "{{incidentCount}}",
    startWaitingRuns: "startForIncidentEpisode",
    findEpisodesOfRecords: "findEpisodesOfIncidents",
  },
];

const EPISODE_ID: ObjectID = ObjectID.generate();

interface Episode {
  titleTemplate?: string;
  descriptionTemplate?: string;
  title?: string;
  description?: string;
}

interface Stubs {
  added: Mock<AnyFunction>;
  compareAndSet: Mock<AnyFunction>;
  waitingRuns: Mock<AnyFunction>;
  membersCounted: Mock<AnyFunction>;
  updated: Mock<AnyFunction>;
}

/*
 * The episode as stored, the count the add's statement answers with, and
 * whether the count is still that when its title is written.
 */
function stub(
  kind: Kind,
  options: {
    episode: Episode | null;
    countAfterAdd: number | null;
    isStillThatCount?: boolean | undefined;
  },
): Stubs {
  const added: Mock<AnyFunction> = jest
    .spyOn(
      kind.episodeService,
      "atomicAddToColumnsByIdAndGetValuesWithoutHooks",
    )
    .mockResolvedValue(
      (options.countAfterAdd === null
        ? null
        : { [kind.countColumn]: options.countAfterAdd }) as never,
    ) as unknown as Mock<AnyFunction>;

  jest
    .spyOn(kind.episodeService, "findOneById")
    .mockResolvedValue(
      (options.episode
        ? Object.assign(new kind.episodeModel(), options.episode)
        : null) as never,
    );

  const compareAndSet: Mock<AnyFunction> = jest
    .spyOn(kind.episodeService, "compareAndSetColumnsByIdWithoutHooks")
    .mockResolvedValue(
      (options.isStillThatCount ?? true) as never,
    ) as unknown as Mock<AnyFunction>;

  const waitingRuns: Mock<AnyFunction> = jest
    .spyOn(
      WaitingRunsOnRecordChange as unknown as AnyService,
      kind.startWaitingRuns,
    )
    .mockResolvedValue(0 as never) as unknown as Mock<AnyFunction>;

  // A count of the episode's members, and an update through its hooks: neither is made.
  const membersCounted: Mock<AnyFunction> = jest
    .spyOn(kind.memberService, "countBy")
    .mockRejectedValue(
      new Error("an add counted the episode's members") as never,
    ) as unknown as Mock<AnyFunction>;
  const updated: Mock<AnyFunction> = jest
    .spyOn(kind.episodeService, "updateOneById")
    .mockRejectedValue(
      new Error("an add updated the episode through its hooks") as never,
    ) as unknown as Mock<AnyFunction>;

  return { added, compareAndSet, waitingRuns, membersCounted, updated };
}

function countAdded(kind: Kind, added: number): Promise<void> {
  return kind.episodeService[kind.countAdded]!({
    episodeId: EPISODE_ID,
    added: added,
  });
}

afterEach(() => {
  jest.restoreAllMocks();
  (logger.error as Mock<AnyFunction>).mockClear();
});

describe.each(KINDS)("$plural added to an episode (#12325)", (kind: Kind) => {
  const templated: (count: number) => Episode = (count: number): Episode => {
    return {
      titleTemplate: `${kind.placeholder} ${kind.plural} on Checkout`,
      descriptionTemplate: `Checkout has ${kind.placeholder} ${kind.plural}.`,
      title: `${count} ${kind.plural} on Checkout`,
      description: `Checkout has ${count} ${kind.plural}.`,
    };
  };

  test("count up by as many as were added, in one statement that also writes the last-added time - no count of the members, no update through the episode's hooks", async () => {
    const stubs: Stubs = stub(kind, {
      episode: templated(4),
      countAfterAdd: 7,
    });
    const before: number = Date.now();

    await countAdded(kind, 3);

    expect(stubs.added).toHaveBeenCalledTimes(1);
    const statement: Record<string, any> = stubs.added.mock
      .calls[0]![0] as Record<string, any>;
    expect(statement["id"]).toBe(EPISODE_ID);
    expect(statement["add"]).toEqual({ [kind.countColumn]: 3 });
    expect(Object.keys(statement["set"])).toEqual([kind.lastAddedColumn]);
    expect(
      (statement["set"][kind.lastAddedColumn] as Date).getTime(),
    ).toBeGreaterThanOrEqual(before);
    expect(statement["keepUpdatedAtMonotonic"]).toBe(true);

    expect(stubs.membersCounted).not.toHaveBeenCalled();
    expect(stubs.updated).not.toHaveBeenCalled();
  });

  test("a title and description written from a template follow the count the add left - written only while the count is still that", async () => {
    const stubs: Stubs = stub(kind, {
      episode: templated(4),
      countAfterAdd: 7,
    });

    await countAdded(kind, 3);

    expect(stubs.compareAndSet).toHaveBeenCalledTimes(1);
    expect(stubs.compareAndSet).toHaveBeenCalledWith({
      id: EPISODE_ID,
      data: {
        title: `7 ${kind.plural} on Checkout`,
        description: `Checkout has 7 ${kind.plural}.`,
      },
      expectedData: {
        [kind.countColumn]: 7,
        titleTemplate: `${kind.placeholder} ${kind.plural} on Checkout`,
        descriptionTemplate: `Checkout has ${kind.placeholder} ${kind.plural}.`,
      },
    });

    // The on-call rules read the title: the episode's waiting runs are matched again.
    expect(stubs.waitingRuns).toHaveBeenCalledTimes(1);
    expect(stubs.waitingRuns).toHaveBeenCalledWith(EPISODE_ID);
  });

  test("REGRESSION: when another add moved the count on first, its title stands - this one's is not written over it, and no waiting run is matched for it", async () => {
    const stubs: Stubs = stub(kind, {
      episode: templated(8),
      countAfterAdd: 7,
      isStillThatCount: false,
    });

    await countAdded(kind, 1);

    expect(stubs.compareAndSet).toHaveBeenCalledTimes(1);
    expect(stubs.waitingRuns).not.toHaveBeenCalled();
  });

  test("an episode with no template has its count written, and nothing else", async () => {
    const stubs: Stubs = stub(kind, {
      episode: { title: "Checkout is down", description: "As it says." },
      countAfterAdd: 2,
    });

    await countAdded(kind, 1);

    expect(stubs.added).toHaveBeenCalledTimes(1);
    expect(stubs.compareAndSet).not.toHaveBeenCalled();
    expect(stubs.waitingRuns).not.toHaveBeenCalled();
  });

  test("only what the count changes is written: a template without the count leaves its text as it is", async () => {
    const stubs: Stubs = stub(kind, {
      episode: {
        titleTemplate: "Checkout is down",
        descriptionTemplate: `Checkout has ${kind.placeholder} ${kind.plural}.`,
        title: "Checkout is down",
        description: `Checkout has 1 ${kind.plural}.`,
      },
      countAfterAdd: 2,
    });

    await countAdded(kind, 1);

    expect(stubs.compareAndSet).toHaveBeenCalledWith({
      id: EPISODE_ID,
      data: { description: `Checkout has 2 ${kind.plural}.` },
      expectedData: {
        [kind.countColumn]: 2,
        descriptionTemplate: `Checkout has ${kind.placeholder} ${kind.plural}.`,
      },
    });
  });

  test("an episode deleted meanwhile: the add's statement finds no row, and nothing more is read or written", async () => {
    const stubs: Stubs = stub(kind, {
      episode: templated(1),
      countAfterAdd: null,
    });

    await countAdded(kind, 1);

    expect(kind.episodeService["findOneById"]).not.toHaveBeenCalled();
    expect(stubs.compareAndSet).not.toHaveBeenCalled();
  });

  test("none added writes nothing", async () => {
    const stubs: Stubs = stub(kind, {
      episode: templated(1),
      countAfterAdd: 1,
    });

    await countAdded(kind, 0);

    expect(stubs.added).not.toHaveBeenCalled();
  });

  test("a waiting run that fails to start is logged, and never fails the add", async () => {
    const stubs: Stubs = stub(kind, {
      episode: templated(1),
      countAfterAdd: 2,
    });
    stubs.waitingRuns.mockRejectedValue(new Error("database hiccup") as never);

    await expect(countAdded(kind, 1)).resolves.toBeUndefined();
    expect(logger.error).toHaveBeenCalledWith(
      expect.stringContaining("Starting waiting on-call runs failed"),
      expect.anything(),
    );
  });

  test("members going recount the episode, as before: a count of them, and its title and description from it", async () => {
    jest.spyOn(kind.memberService, "countBy").mockResolvedValue({
      toNumber: () => {
        return 5;
      },
    } as never);
    jest
      .spyOn(kind.episodeService, "findOneById")
      .mockResolvedValue(
        Object.assign(new kind.episodeModel(), templated(6)) as never,
      );
    const updated: Mock<AnyFunction> = jest
      .spyOn(kind.episodeService, "updateOneById")
      .mockResolvedValue(1 as never) as unknown as Mock<AnyFunction>;

    await kind.episodeService[kind.recount]!(EPISODE_ID);

    expect(updated).toHaveBeenCalledWith(
      expect.objectContaining({
        id: EPISODE_ID,
        data: {
          [kind.countColumn]: 5,
          title: `5 ${kind.plural} on Checkout`,
          description: `Checkout has 5 ${kind.plural}.`,
        },
      }),
    );
  });

  test("REGRESSION (#13665): syncTexts refreshes stale templated title and description at the current count, guarded on count and templates", async () => {
    const episode: Record<string, unknown> = {
      ...templated(2),
      [kind.countColumn]: 3,
    };

    jest
      .spyOn(kind.episodeService, "findOneById")
      .mockResolvedValue(
        Object.assign(new kind.episodeModel(), episode) as never,
      );

    const compareAndSet: Mock<AnyFunction> = jest
      .spyOn(kind.episodeService, "compareAndSetColumnsByIdWithoutHooks")
      .mockResolvedValue(true as never) as unknown as Mock<AnyFunction>;

    const waitingRuns: Mock<AnyFunction> = jest
      .spyOn(
        WaitingRunsOnRecordChange as unknown as AnyService,
        kind.startWaitingRuns,
      )
      .mockResolvedValue(0 as never) as unknown as Mock<AnyFunction>;

    await kind.episodeService[kind.syncTexts]!(EPISODE_ID);

    expect(compareAndSet).toHaveBeenCalledTimes(1);
    expect(compareAndSet).toHaveBeenCalledWith({
      id: EPISODE_ID,
      data: {
        title: `3 ${kind.plural} on Checkout`,
        description: `Checkout has 3 ${kind.plural}.`,
      },
      expectedData: {
        [kind.countColumn]: 3,
        titleTemplate: `${kind.placeholder} ${kind.plural} on Checkout`,
        descriptionTemplate: `Checkout has ${kind.placeholder} ${kind.plural}.`,
      },
    });
    expect(waitingRuns).toHaveBeenCalledTimes(1);
    expect(waitingRuns).toHaveBeenCalledWith(EPISODE_ID);
  });

  test("REGRESSION (#13665): syncTexts does not write when title and description already match the current count", async () => {
    const episode: Record<string, unknown> = {
      ...templated(2),
      [kind.countColumn]: 2,
    };

    jest
      .spyOn(kind.episodeService, "findOneById")
      .mockResolvedValue(
        Object.assign(new kind.episodeModel(), episode) as never,
      );

    const compareAndSet: Mock<AnyFunction> = jest
      .spyOn(kind.episodeService, "compareAndSetColumnsByIdWithoutHooks")
      .mockResolvedValue(true as never) as unknown as Mock<AnyFunction>;

    const waitingRuns: Mock<AnyFunction> = jest
      .spyOn(
        WaitingRunsOnRecordChange as unknown as AnyService,
        kind.startWaitingRuns,
      )
      .mockResolvedValue(0 as never) as unknown as Mock<AnyFunction>;

    await kind.episodeService[kind.syncTexts]!(EPISODE_ID);

    expect(compareAndSet).not.toHaveBeenCalled();
    expect(waitingRuns).not.toHaveBeenCalled();
  });

  test("REGRESSION (#13665): syncTexts retries CAS when another add advances the count mid-refresh and settles on the latest count", async () => {
    const stored: Record<string, unknown> = {
      ...templated(2),
      [kind.countColumn]: 3,
    };
    let casAttempts: number = 0;

    jest
      .spyOn(kind.episodeService, "findOneById")
      .mockImplementation((async (): Promise<DatabaseBaseModel> => {
        return Object.assign(new kind.episodeModel(), stored);
      }) as never);

    const compareAndSet: Mock<AnyFunction> = jest
      .spyOn(kind.episodeService, "compareAndSetColumnsByIdWithoutHooks")
      .mockImplementation((async (input: {
        data: Record<string, unknown>;
        expectedData: Record<string, unknown>;
      }): Promise<boolean> => {
        casAttempts++;
        if (casAttempts === 1) {
          // Another standalone add advances count from 3 to 4 before CAS lands.
          stored[kind.countColumn] = 4;
          return false;
        }
        if (stored[kind.countColumn] !== input.expectedData[kind.countColumn]) {
          return false;
        }
        Object.assign(stored, input.data);
        return true;
      }) as never) as unknown as Mock<AnyFunction>;

    const waitingRuns: Mock<AnyFunction> = jest
      .spyOn(
        WaitingRunsOnRecordChange as unknown as AnyService,
        kind.startWaitingRuns,
      )
      .mockResolvedValue(0 as never) as unknown as Mock<AnyFunction>;

    await kind.episodeService[kind.syncTexts]!(EPISODE_ID);

    expect(compareAndSet).toHaveBeenCalledTimes(2);
    expect(stored["title"]).toBe(`4 ${kind.plural} on Checkout`);
    expect(stored["description"]).toBe(`Checkout has 4 ${kind.plural}.`);
    expect(waitingRuns).toHaveBeenCalledTimes(1);
  });

  test("REGRESSION (#13665): syncTexts fits long titles to ColumnLength.LongText and logs without failing if waiting runs throw", async () => {
    const longPrefix: string = "X".repeat(ColumnLength.LongText - 20);
    const titleTemplate: string = `${longPrefix} (${kind.placeholder}) trailing details beyond limit`;
    const stored: Record<string, unknown> = {
      titleTemplate: titleTemplate,
      title: `${longPrefix} (2) trailing…`,
      [kind.countColumn]: 3,
    };

    jest
      .spyOn(kind.episodeService, "findOneById")
      .mockResolvedValue(
        Object.assign(new kind.episodeModel(), stored) as never,
      );

    const compareAndSet: Mock<AnyFunction> = jest
      .spyOn(kind.episodeService, "compareAndSetColumnsByIdWithoutHooks")
      .mockResolvedValue(true as never) as unknown as Mock<AnyFunction>;

    jest
      .spyOn(
        WaitingRunsOnRecordChange as unknown as AnyService,
        kind.startWaitingRuns,
      )
      .mockRejectedValue(new Error("database hiccup") as never);

    await expect(
      kind.episodeService[kind.syncTexts]!(EPISODE_ID),
    ).resolves.toBeUndefined();

    expect(compareAndSet).toHaveBeenCalledTimes(1);
    const writtenTitle: string = (
      compareAndSet.mock.calls[0]![0] as { data: { title: string } }
    ).data.title;
    expect(writtenTitle.length).toBeLessThanOrEqual(ColumnLength.LongText);
    expect(writtenTitle).toContain("(3)");
    expect(writtenTitle.endsWith("…")).toBe(true);
    expect(logger.error).toHaveBeenCalledWith(
      expect.stringContaining("Starting waiting on-call runs failed"),
      expect.anything(),
    );
  });

  test("REGRESSION (#13665): syncTexts gives up and logs after MAX_EPISODE_TEXT_SYNC_ATTEMPTS under perpetual contention", async () => {
    let reads: number = 0;

    jest
      .spyOn(kind.episodeService, "findOneById")
      .mockImplementation((async (): Promise<DatabaseBaseModel> => {
        reads++;
        return Object.assign(new kind.episodeModel(), {
          ...templated(2),
          [kind.countColumn]: 2 + reads,
        });
      }) as never);

    const compareAndSet: Mock<AnyFunction> = jest
      .spyOn(kind.episodeService, "compareAndSetColumnsByIdWithoutHooks")
      .mockResolvedValue(false as never) as unknown as Mock<AnyFunction>;

    const waitingRuns: Mock<AnyFunction> = jest
      .spyOn(
        WaitingRunsOnRecordChange as unknown as AnyService,
        kind.startWaitingRuns,
      )
      .mockResolvedValue(0 as never) as unknown as Mock<AnyFunction>;

    await kind.episodeService[kind.syncTexts]!(EPISODE_ID);

    expect(compareAndSet).toHaveBeenCalledTimes(MAX_EPISODE_TEXT_SYNC_ATTEMPTS);
    expect(waitingRuns).not.toHaveBeenCalled();
    expect(logger.error).toHaveBeenCalledTimes(1);
  });
});

describe.each(KINDS)(
  "a $name deleted: its episodes are counted again (#12325)",
  (kind: Kind) => {
    const OTHER_EPISODE_ID: ObjectID = ObjectID.generate();

    function record(inEpisode: boolean): DatabaseBaseModel {
      const row: DatabaseBaseModel = new kind.recordModel();
      row._id = ObjectID.generate().toString();
      (row as unknown as Record<string, unknown>)[kind.episodeIdColumn] =
        inEpisode ? EPISODE_ID : undefined;
      return row;
    }

    function member(episodeId: ObjectID): DatabaseBaseModel {
      const row: DatabaseBaseModel = new kind.memberModel();
      (row as unknown as Record<string, unknown>)[kind.episodeIdColumn] =
        episodeId;
      return row;
    }

    function findEpisodesOf(
      records: Array<DatabaseBaseModel>,
    ): Promise<Array<ObjectID>> {
      return kind.recordService[kind.findEpisodesOfRecords]!(records);
    }

    function deleted(
      episodeIds: Array<ObjectID>,
      deletedIds: Array<ObjectID>,
    ): Promise<OnDelete<DatabaseBaseModel>> {
      return kind.recordService["onDeleteSuccess"]!(
        {
          deleteBy: { query: {}, props: { isRoot: true } },
          carryForward: {
            [kind.plural]: [],
            episodeIds: episodeIds,
          },
        },
        deletedIds,
      );
    }

    test("the episodes of the ones in an episode are read from their members - every episode each is in", async () => {
      const read: Mock<AnyFunction> = jest
        .spyOn(kind.memberService, "findBy")
        .mockResolvedValue([
          member(EPISODE_ID),
          member(OTHER_EPISODE_ID),
          member(EPISODE_ID),
        ] as never) as unknown as Mock<AnyFunction>;
      const inEpisode: DatabaseBaseModel = record(true);

      const episodeIds: Array<ObjectID> = await findEpisodesOf([
        inEpisode,
        record(false),
      ]);

      expect(
        episodeIds.map((id: ObjectID): string => {
          return id.toString();
        }),
      ).toEqual([EPISODE_ID.toString(), OTHER_EPISODE_ID.toString()]);

      // Only the one in an episode is looked up.
      const query: Record<string, any> = (
        read.mock.calls[0]![0] as Record<string, any>
      )["query"];
      expect(JSON.stringify(query[kind.recordIdColumn])).toContain(
        inEpisode._id!,
      );
    });

    test("none in an episode reads nothing", async () => {
      const read: Mock<AnyFunction> = jest
        .spyOn(kind.memberService, "findBy")
        .mockResolvedValue([] as never) as unknown as Mock<AnyFunction>;

      expect(await findEpisodesOf([record(false)])).toEqual([]);
      expect(read).not.toHaveBeenCalled();
    });

    test("once deleted, each of their episodes is counted again; a recount that fails is logged and never fails the delete", async () => {
      const recounted: Mock<AnyFunction> = jest
        .spyOn(kind.episodeService, kind.recount)
        .mockRejectedValueOnce(new Error("database hiccup") as never)
        .mockResolvedValue(undefined as never) as unknown as Mock<AnyFunction>;

      await deleted([EPISODE_ID, OTHER_EPISODE_ID], [ObjectID.generate()]);

      expect(recounted).toHaveBeenCalledTimes(2);
      expect(recounted).toHaveBeenCalledWith(EPISODE_ID);
      expect(recounted).toHaveBeenCalledWith(OTHER_EPISODE_ID);
      expect(logger.error).toHaveBeenCalledWith(
        expect.stringContaining(EPISODE_ID.toString()),
        expect.anything(),
      );
    });

    test("nothing deleted counts nothing again", async () => {
      const recounted: Mock<AnyFunction> = jest
        .spyOn(kind.episodeService, kind.recount)
        .mockResolvedValue(undefined as never) as unknown as Mock<AnyFunction>;

      await deleted([EPISODE_ID], []);

      expect(recounted).not.toHaveBeenCalled();
    });
  },
);
