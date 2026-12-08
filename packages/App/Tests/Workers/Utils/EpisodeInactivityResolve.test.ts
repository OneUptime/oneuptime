import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * EPISODES THAT RESOLVE THEMSELVES ONCE NOTHING NEW JOINS THEM
 * (EpisodeInactivityResolve), the engine AlertEpisode:ResolveInactiveEpisodes
 * and IncidentEpisode:ResolveInactiveEpisodes run.
 *
 * The jobs used to read the newest 1,000 open episodes of every project,
 * with no cursor, so past 1,000 the older ones - the quiet ones - were
 * never read and never resolved; and they started every due resolve at
 * once. These pin, against an in-memory database that answers
 * getInactiveEpisodesSql the way Postgres does
 * (EpisodeInactivityResolvePostgres.test.ts runs the SQL itself):
 *
 *   1. every due episode is resolved in one run, a keyset page at a time,
 *      however many open episodes there are - the first one created too;
 *   2. never more than EPISODE_INACTIVITY_RESOLVE_CONCURRENCY resolves at
 *      once, and one episode's failure never stops the rest;
 *   3. each episode is read again just before its resolve: one a new alert
 *      joined, or that was resolved, since its page was read is left alone;
 *   4. it stops at its deadline: no new page, no new resolve;
 *   5. the job reads nothing but the due episodes: one query a page, one a
 *      resolve.
 */

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

import JobDeadline from "Common/Server/Utils/JobDeadline";
import logger from "Common/Server/Utils/Logger";
import OneUptimeDate from "Common/Types/Date";
import ObjectID from "Common/Types/ObjectID";
import runEpisodeInactivityResolve, {
  EPISODE_INACTIVITY_RESOLVE_CONCURRENCY,
  EPISODE_INACTIVITY_RESOLVE_PAGE_SIZE,
  EpisodeInactivityResolveKind,
  EpisodeInactivityResolveResult,
  EpisodeInactivityTables,
  InactiveEpisodesRead,
  getInactiveEpisodesSql,
} from "../../../FeatureSet/Workers/Utils/EpisodeInactivityResolve";
import CronRunReport from "../../../FeatureSet/Workers/Utils/CronRunReport";
import InMemoryEpisodeLocks from "./InMemoryEpisodeLocks";

const NOW: Date = new Date("2026-12-03T10:00:00.000Z");
const TIMEOUT_MINUTES: number = 30;

const ALERT_TABLES: EpisodeInactivityTables = {
  episodeTable: "AlertEpisode",
  episodeRuleColumn: "alertGroupingRuleId",
  episodeLastMemberAddedColumn: "lastAlertAddedAt",
  ruleTable: "AlertGroupingRule",
};

const INCIDENT_TABLES: EpisodeInactivityTables = {
  episodeTable: "IncidentEpisode",
  episodeRuleColumn: "incidentGroupingRuleId",
  episodeLastMemberAddedColumn: "lastIncidentAddedAt",
  ruleTable: "IncidentGroupingRule",
};

const mockedLogger: { info: jest.Mock; error: jest.Mock } =
  logger as unknown as { info: jest.Mock; error: jest.Mock };

function id(prefix: string, index: number): ObjectID {
  return new ObjectID(
    `${prefix}-0000-4000-8000-${String(index).padStart(12, "0")}`,
  );
}

function minutesBeforeNow(minutes: number): Date {
  return new Date(NOW.getTime() - minutes * 60 * 1000);
}

interface FakeRule {
  enableInactivityTimeout: boolean;
  inactivityTimeoutMinutes: number;
  deleted?: boolean;
}

interface FakeEpisode {
  id: ObjectID;
  projectId: ObjectID;
  ruleId: ObjectID | null;
  lastMemberAddedAt: Date | null;
  createdAt: Date;
  resolvedAt: Date | null;
  deleted?: boolean;
}

interface QueryCall {
  read: InactiveEpisodesRead;
  params: Array<unknown>;
  returned: Array<string>;
}

// What the in-memory database holds, and what it was asked.
class FakeDatabase {
  public rules: Map<string, FakeRule> = new Map();
  public episodes: Array<FakeEpisode> = [];

  public queries: Array<QueryCall> = [];
  public resolved: Array<string> = [];
  // In order: "read <id>" for a re-read of one episode, "resolve <id>".
  public events: Array<string> = [];

  public resolvesInFlight: number = 0;
  public mostResolvesInFlight: number = 0;
  public resolveDelay: (() => Promise<void>) | null = null;
  public failResolveOf: Set<string> = new Set();
  // Runs after a page is read, before any of its episodes is resolved.
  public afterPageRead: ((call: QueryCall) => void) | null = null;
  // Runs as a resolve starts.
  public onResolve: ((episodeId: string) => void) | null = null;
  // The episodes' membership locks (EpisodeMembershipLock), in memory.
  public locks: InMemoryEpisodeLocks = new InMemoryEpisodeLocks();
  // Each re-read and resolve, and whether its episode's lock was held for it.
  public stepsUnderLock: Array<{ what: string; locked: boolean }> = [];

  public addRule(ruleId: ObjectID, rule: Partial<FakeRule> = {}): ObjectID {
    this.rules.set(ruleId.toString(), {
      enableInactivityTimeout: true,
      inactivityTimeoutMinutes: TIMEOUT_MINUTES,
      ...rule,
    });
    return ruleId;
  }

  public addEpisode(data: {
    id: ObjectID;
    ruleId: ObjectID | null;
    lastMemberAddedAt: Date | null;
    createdAt?: Date | undefined;
    resolvedAt?: Date | null | undefined;
    deleted?: boolean | undefined;
  }): void {
    this.episodes.push({
      id: data.id,
      projectId: id("aaaaaaaa", 1),
      ruleId: data.ruleId,
      lastMemberAddedAt: data.lastMemberAddedAt,
      createdAt: data.createdAt || minutesBeforeNow(24 * 60),
      resolvedAt: data.resolvedAt || null,
      deleted: data.deleted || false,
    });
  }

  public episode(episodeId: ObjectID): FakeEpisode {
    return this.episodes.find((episode: FakeEpisode) => {
      return episode.id.toString() === episodeId.toString();
    })!;
  }

  // getInactiveEpisodesSql, answered as Postgres answers it.
  private due(episode: FakeEpisode, now: Date): boolean {
    if (episode.resolvedAt || episode.deleted || !episode.ruleId) {
      return false;
    }

    const rule: FakeRule | undefined = this.rules.get(
      episode.ruleId.toString(),
    );

    if (
      !rule ||
      rule.deleted ||
      !rule.enableInactivityTimeout ||
      !(rule.inactivityTimeoutMinutes > 0)
    ) {
      return false;
    }

    const lastMemberAddedAt: Date =
      episode.lastMemberAddedAt || episode.createdAt;

    return (
      lastMemberAddedAt.getTime() <=
      now.getTime() - rule.inactivityTimeoutMinutes * 60 * 1000
    );
  }

  public kind(
    tables: EpisodeInactivityTables = ALERT_TABLES,
  ): EpisodeInactivityResolveKind {
    return {
      jobName: "AlertEpisode:ResolveInactiveEpisodes",
      memberName: "alert",
      tables,
      query: async (
        sql: string,
        params: Array<unknown>,
      ): Promise<Array<unknown>> => {
        const read: InactiveEpisodesRead | undefined = (
          [
            "first-page",
            "after-id",
            "one-episode",
          ] as Array<InactiveEpisodesRead>
        ).find((candidate: InactiveEpisodesRead) => {
          return sql === getInactiveEpisodesSql({ tables, read: candidate });
        });

        if (!read) {
          throw new Error(`Not a query the job makes: ${sql}`);
        }

        const now: Date = params[0] as Date;
        const limit: number = params[1] as number;
        const idParam: string | undefined = params[2] as string | undefined;

        const rows: Array<FakeEpisode> = this.episodes
          .filter((episode: FakeEpisode) => {
            if (!this.due(episode, now)) {
              return false;
            }
            if (read === "after-id") {
              return episode.id.toString() > idParam!;
            }
            if (read === "one-episode") {
              return episode.id.toString() === idParam!;
            }
            return true;
          })
          .sort((a: FakeEpisode, b: FakeEpisode) => {
            return a.id.toString() < b.id.toString() ? -1 : 1;
          })
          .slice(0, limit);

        const call: QueryCall = {
          read,
          params,
          returned: rows.map((episode: FakeEpisode) => {
            return episode.id.toString();
          }),
        };
        this.queries.push(call);

        if (read === "one-episode") {
          this.events.push(`read ${idParam}`);
          this.stepsUnderLock.push({
            what: `read ${idParam}`,
            locked: this.locks.isHeld(idParam!),
          });
        } else if (this.afterPageRead) {
          this.afterPageRead(call);
        }

        return rows.map((episode: FakeEpisode) => {
          return {
            episodeId: episode.id.toString(),
            projectId: episode.projectId.toString(),
            lastMemberAddedAt: episode.lastMemberAddedAt || episode.createdAt,
            inactivityTimeoutMinutes: this.rules.get(
              episode.ruleId!.toString(),
            )!.inactivityTimeoutMinutes,
          };
        });
      },
      resolveEpisode: async (episodeId: ObjectID): Promise<void> => {
        this.events.push(`resolve ${episodeId.toString()}`);
        this.stepsUnderLock.push({
          what: `resolve ${episodeId.toString()}`,
          locked: this.locks.isHeld(episodeId),
        });
        this.onResolve?.(episodeId.toString());
        this.resolvesInFlight++;
        this.mostResolvesInFlight = Math.max(
          this.mostResolvesInFlight,
          this.resolvesInFlight,
        );

        try {
          if (this.resolveDelay) {
            await this.resolveDelay();
          }

          if (this.failResolveOf.has(episodeId.toString())) {
            throw new Error(`could not resolve ${episodeId.toString()}`);
          }

          this.episode(episodeId).resolvedAt = NOW;
          this.resolved.push(episodeId.toString());
        } finally {
          this.resolvesInFlight--;
        }
      },
      withEpisodeLock: <T>(
        episodeId: ObjectID,
        work: () => Promise<T>,
      ): Promise<T> => {
        return this.locks.withLock(episodeId, work);
      },
    };
  }

  public pageReads(): Array<QueryCall> {
    return this.queries.filter((call: QueryCall) => {
      return call.read !== "one-episode";
    });
  }

  public episodeReads(): Array<QueryCall> {
    return this.queries.filter((call: QueryCall) => {
      return call.read === "one-episode";
    });
  }
}

function tick(): Promise<void> {
  return new Promise((resolve: () => void) => {
    setImmediate(resolve);
  });
}

let db: FakeDatabase;
// The run's report, as the job hands it on from RunCron.
let report: CronRunReport;

beforeEach(() => {
  jest.clearAllMocks();
  db = new FakeDatabase();
  report = new CronRunReport();
  jest.spyOn(OneUptimeDate, "getCurrentDate").mockImplementation(() => {
    return new Date(NOW);
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("every due episode, a page at a time", () => {
  test("with 5,000 open episodes, the quiet one created first is resolved in one run, with every other due one", async () => {
    const rule: ObjectID = db.addRule(id("rrrrrrrr", 1));

    /*
     * The first episode created: quiet for two days. Its id is the highest,
     * so it is on the last page - the old job read the newest 1,000 by
     * createdAt and never reached it.
     */
    const firstCreated: ObjectID = id("ffffffff", 0);
    db.addEpisode({
      id: firstCreated,
      ruleId: rule,
      createdAt: minutesBeforeNow(2 * 24 * 60),
      lastMemberAddedAt: minutesBeforeNow(2 * 24 * 60),
    });

    for (let index: number = 0; index < 4999; index++) {
      db.addEpisode({
        id: id("eeeeeeee", index),
        ruleId: rule,
        createdAt: minutesBeforeNow(60),
        lastMemberAddedAt: minutesBeforeNow(TIMEOUT_MINUTES + 1),
      });
    }

    const result: EpisodeInactivityResolveResult =
      await runEpisodeInactivityResolve({ kind: db.kind(), report });

    expect(result.episodesFound).toBe(5000);
    expect(result.episodesResolved).toBe(5000);
    expect(result.episodesNoLongerDue).toBe(0);
    expect(result.episodesFailed).toBe(0);
    expect(db.resolved).toHaveLength(5000);
    expect(db.resolved).toContain(firstCreated.toString());
    // The 1,001st too: never reached when the job read "the first 1,000".
    expect(db.resolved).toContain(id("eeeeeeee", 1000).toString());

    const fullPages: number = 5000 / EPISODE_INACTIVITY_RESOLVE_PAGE_SIZE;
    expect(result.pages).toBe(fullPages);
    // A full last page is followed by one empty read: then the run ends.
    expect(db.pageReads()).toHaveLength(fullPages + 1);
    expect(result.stoppedAtDeadline).toBe(false);
  });

  test("reads each page after the last episode of the one before, in _id order, at most a page at a time", async () => {
    const rule: ObjectID = db.addRule(id("rrrrrrrr", 1));

    for (
      let index: number = 0;
      index < EPISODE_INACTIVITY_RESOLVE_PAGE_SIZE * 2 + 5;
      index++
    ) {
      db.addEpisode({
        id: id("eeeeeeee", index),
        ruleId: rule,
        lastMemberAddedAt: minutesBeforeNow(TIMEOUT_MINUTES + 5),
      });
    }

    await runEpisodeInactivityResolve({ kind: db.kind(), report });

    expect(
      db.pageReads().map((call: QueryCall) => {
        return { read: call.read, params: call.params };
      }),
    ).toEqual([
      // The first page names no id: Postgres takes no parameter it does not use.
      {
        read: "first-page",
        params: [NOW, EPISODE_INACTIVITY_RESOLVE_PAGE_SIZE],
      },
      {
        read: "after-id",
        params: [
          NOW,
          EPISODE_INACTIVITY_RESOLVE_PAGE_SIZE,
          id("eeeeeeee", EPISODE_INACTIVITY_RESOLVE_PAGE_SIZE - 1).toString(),
        ],
      },
      {
        read: "after-id",
        params: [
          NOW,
          EPISODE_INACTIVITY_RESOLVE_PAGE_SIZE,
          id(
            "eeeeeeee",
            EPISODE_INACTIVITY_RESOLVE_PAGE_SIZE * 2 - 1,
          ).toString(),
        ],
      },
    ]);
    expect(db.resolved).toHaveLength(
      EPISODE_INACTIVITY_RESOLVE_PAGE_SIZE * 2 + 5,
    );
  });

  test("only due episodes are read: a rule without the timeout, with it at 0 or deleted, an episode still active, resolved, deleted or of no rule", async () => {
    const timeoutRule: ObjectID = db.addRule(id("rrrrrrrr", 1));
    const timeoutOff: ObjectID = db.addRule(id("rrrrrrrr", 2), {
      enableInactivityTimeout: false,
    });
    const zeroTimeout: ObjectID = db.addRule(id("rrrrrrrr", 3), {
      inactivityTimeoutMinutes: 0,
    });
    const deletedRule: ObjectID = db.addRule(id("rrrrrrrr", 4), {
      deleted: true,
    });
    const quiet: Date = minutesBeforeNow(TIMEOUT_MINUTES + 1);

    db.addEpisode({
      id: id("eeeeeeee", 1),
      ruleId: timeoutRule,
      lastMemberAddedAt: quiet,
    });
    db.addEpisode({
      id: id("eeeeeeee", 2),
      ruleId: timeoutOff,
      lastMemberAddedAt: quiet,
    });
    db.addEpisode({
      id: id("eeeeeeee", 3),
      ruleId: zeroTimeout,
      lastMemberAddedAt: quiet,
    });
    db.addEpisode({
      id: id("eeeeeeee", 4),
      ruleId: deletedRule,
      lastMemberAddedAt: quiet,
    });
    db.addEpisode({
      id: id("eeeeeeee", 5),
      ruleId: null,
      lastMemberAddedAt: quiet,
    });
    db.addEpisode({
      id: id("eeeeeeee", 6),
      ruleId: timeoutRule,
      lastMemberAddedAt: minutesBeforeNow(TIMEOUT_MINUTES - 1),
    });
    db.addEpisode({
      id: id("eeeeeeee", 7),
      ruleId: timeoutRule,
      lastMemberAddedAt: quiet,
      resolvedAt: minutesBeforeNow(1),
    });
    db.addEpisode({
      id: id("eeeeeeee", 8),
      ruleId: timeoutRule,
      lastMemberAddedAt: quiet,
      deleted: true,
    });
    // No alert recorded as joining: when the episode opened stands in.
    db.addEpisode({
      id: id("eeeeeeee", 9),
      ruleId: timeoutRule,
      lastMemberAddedAt: null,
      createdAt: quiet,
    });

    const result: EpisodeInactivityResolveResult =
      await runEpisodeInactivityResolve({ kind: db.kind(), report });

    const due: Array<string> = [
      id("eeeeeeee", 1).toString(),
      id("eeeeeeee", 9).toString(),
    ];

    expect(db.pageReads()).toHaveLength(1);
    expect(db.pageReads()[0]!.returned).toEqual(due);
    expect(db.resolved).toEqual(due);
    expect(result.episodesFound).toBe(2);
  });

  test("a run with nothing due reads one empty page and nothing else", async () => {
    const rule: ObjectID = db.addRule(id("rrrrrrrr", 1));
    db.addEpisode({
      id: id("eeeeeeee", 1),
      ruleId: rule,
      lastMemberAddedAt: minutesBeforeNow(1),
    });

    const result: EpisodeInactivityResolveResult =
      await runEpisodeInactivityResolve({ kind: db.kind(), report });

    expect(db.queries).toHaveLength(1);
    expect(db.queries[0]!.read).toBe("first-page");
    expect(db.resolved).toHaveLength(0);
    expect(result).toEqual({
      episodesFound: 0,
      episodesResolved: 0,
      episodesNoLongerDue: 0,
      episodesFailed: 0,
      pages: 0,
      stoppedAtDeadline: false,
    });
  });

  test("the incident kind's query names its own tables", async () => {
    const rule: ObjectID = db.addRule(id("rrrrrrrr", 1));
    db.addEpisode({
      id: id("eeeeeeee", 1),
      ruleId: rule,
      lastMemberAddedAt: minutesBeforeNow(TIMEOUT_MINUTES + 1),
    });

    // The stand-in answers only the SQL generated for the tables it is given.
    await runEpisodeInactivityResolve({
      kind: db.kind(INCIDENT_TABLES),
      report,
    });

    expect(db.resolved).toEqual([id("eeeeeeee", 1).toString()]);
  });
});

describe("a few resolves at a time", () => {
  test(`never more than ${EPISODE_INACTIVITY_RESOLVE_CONCURRENCY} resolves in flight, across pages`, async () => {
    const rule: ObjectID = db.addRule(id("rrrrrrrr", 1));

    for (
      let index: number = 0;
      index < EPISODE_INACTIVITY_RESOLVE_PAGE_SIZE + 50;
      index++
    ) {
      db.addEpisode({
        id: id("eeeeeeee", index),
        ruleId: rule,
        lastMemberAddedAt: minutesBeforeNow(TIMEOUT_MINUTES + 1),
      });
    }

    db.resolveDelay = async (): Promise<void> => {
      await tick();
      await tick();
    };

    await runEpisodeInactivityResolve({ kind: db.kind(), report });

    expect(db.resolved).toHaveLength(EPISODE_INACTIVITY_RESOLVE_PAGE_SIZE + 50);
    // Exactly the bound: the resolves did run side by side, and no wider.
    expect(db.mostResolvesInFlight).toBe(
      EPISODE_INACTIVITY_RESOLVE_CONCURRENCY,
    );
  });

  test("an episode's page is all resolved before the next page is read", async () => {
    const rule: ObjectID = db.addRule(id("rrrrrrrr", 1));

    for (
      let index: number = 0;
      index < EPISODE_INACTIVITY_RESOLVE_PAGE_SIZE + 1;
      index++
    ) {
      db.addEpisode({
        id: id("eeeeeeee", index),
        ruleId: rule,
        lastMemberAddedAt: minutesBeforeNow(TIMEOUT_MINUTES + 1),
      });
    }

    let resolvedWhenSecondPageRead: number = -1;
    db.afterPageRead = (call: QueryCall): void => {
      if (call.read === "after-id") {
        resolvedWhenSecondPageRead = db.resolved.length;
      }
    };

    await runEpisodeInactivityResolve({ kind: db.kind(), report });

    expect(resolvedWhenSecondPageRead).toBe(
      EPISODE_INACTIVITY_RESOLVE_PAGE_SIZE,
    );
  });

  test("one episode's failed resolve is logged and never stops the others, nor the run", async () => {
    const rule: ObjectID = db.addRule(id("rrrrrrrr", 1));

    for (let index: number = 0; index < 4; index++) {
      db.addEpisode({
        id: id("eeeeeeee", index),
        ruleId: rule,
        lastMemberAddedAt: minutesBeforeNow(TIMEOUT_MINUTES + 1),
      });
    }

    db.failResolveOf.add(id("eeeeeeee", 1).toString());

    const result: EpisodeInactivityResolveResult =
      await runEpisodeInactivityResolve({ kind: db.kind(), report });

    expect(db.resolved).toEqual([
      id("eeeeeeee", 0).toString(),
      id("eeeeeeee", 2).toString(),
      id("eeeeeeee", 3).toString(),
    ]);
    expect(result.episodesResolved).toBe(3);
    expect(result.episodesFailed).toBe(1);
    expect(mockedLogger.error).toHaveBeenCalledWith(
      expect.stringContaining(
        `Error processing episode ${id("eeeeeeee", 1).toString()}`,
      ),
    );
    // Still open, and still due: the next run tries it again.
    expect(db.episode(id("eeeeeeee", 1)).resolvedAt).toBeNull();
    /*
     * And the run ends as failed, saying how many failed, where it used to
     * end as one that went fine (#13052).
     */
    expect(report.getFailure()?.message).toBe(
      `1 of 4 episodes failed, the first: could not resolve ${id("eeeeeeee", 1).toString()}`,
    );
  });

  test("a failed page read fails the run, and resolves nothing", async () => {
    const kind: EpisodeInactivityResolveKind = db.kind();
    kind.query = async (): Promise<Array<unknown>> => {
      throw new Error("db connection reset");
    };

    await expect(runEpisodeInactivityResolve({ kind, report })).rejects.toThrow(
      "db connection reset",
    );
    expect(db.resolved).toHaveLength(0);
  });
});

describe("read again just before its resolve", () => {
  test("each episode is read again, by itself, right before it is resolved", async () => {
    const rule: ObjectID = db.addRule(id("rrrrrrrr", 1));
    db.addEpisode({
      id: id("eeeeeeee", 1),
      ruleId: rule,
      lastMemberAddedAt: minutesBeforeNow(TIMEOUT_MINUTES + 1),
    });

    await runEpisodeInactivityResolve({ kind: db.kind(), report });

    expect(db.episodeReads()).toHaveLength(1);
    expect(db.episodeReads()[0]!.params).toEqual([
      NOW,
      1,
      id("eeeeeeee", 1).toString(),
    ]);
    expect(db.events).toEqual([
      `read ${id("eeeeeeee", 1).toString()}`,
      `resolve ${id("eeeeeeee", 1).toString()}`,
    ]);
    expect(mockedLogger.info).toHaveBeenCalledWith(
      expect.stringContaining(
        `Resolving episode ${id("eeeeeeee", 1).toString()} due to inactivity (no new alert for ${TIMEOUT_MINUTES + 1} minutes, timeout: ${TIMEOUT_MINUTES} minutes)`,
      ),
    );
  });

  test("an episode a new alert joined after its page was read stays open - its new alert with it", async () => {
    const rule: ObjectID = db.addRule(id("rrrrrrrr", 1));

    for (let index: number = 0; index < 3; index++) {
      db.addEpisode({
        id: id("eeeeeeee", index),
        ruleId: rule,
        lastMemberAddedAt: minutesBeforeNow(TIMEOUT_MINUTES + 1),
      });
    }

    db.afterPageRead = (): void => {
      // An alert joins episode 1 while the page's resolves are under way.
      db.episode(id("eeeeeeee", 1)).lastMemberAddedAt = new Date(NOW);
    };

    const result: EpisodeInactivityResolveResult =
      await runEpisodeInactivityResolve({ kind: db.kind(), report });

    expect(db.resolved).toEqual([
      id("eeeeeeee", 0).toString(),
      id("eeeeeeee", 2).toString(),
    ]);
    expect(result.episodesFound).toBe(3);
    expect(result.episodesResolved).toBe(2);
    expect(result.episodesNoLongerDue).toBe(1);
    expect(db.episode(id("eeeeeeee", 1)).resolvedAt).toBeNull();
  });

  test("an episode resolved another way, or whose rule turned the timeout off, since its page was read is not resolved again", async () => {
    const rule: ObjectID = db.addRule(id("rrrrrrrr", 1));
    const otherRule: ObjectID = db.addRule(id("rrrrrrrr", 2));

    db.addEpisode({
      id: id("eeeeeeee", 0),
      ruleId: rule,
      lastMemberAddedAt: minutesBeforeNow(TIMEOUT_MINUTES + 1),
    });
    db.addEpisode({
      id: id("eeeeeeee", 1),
      ruleId: otherRule,
      lastMemberAddedAt: minutesBeforeNow(TIMEOUT_MINUTES + 1),
    });

    db.afterPageRead = (): void => {
      // Someone resolved episode 0 by hand; rule 2's timeout was turned off.
      db.episode(id("eeeeeeee", 0)).resolvedAt = new Date(NOW);
      db.rules.get(otherRule.toString())!.enableInactivityTimeout = false;
    };

    const result: EpisodeInactivityResolveResult =
      await runEpisodeInactivityResolve({ kind: db.kind(), report });

    expect(db.resolved).toHaveLength(0);
    expect(result.episodesNoLongerDue).toBe(2);
  });
});

describe("the deadline", () => {
  test("no new page is read, and no new resolve started, once the deadline passes", async () => {
    const rule: ObjectID = db.addRule(id("rrrrrrrr", 1));

    for (
      let index: number = 0;
      index < EPISODE_INACTIVITY_RESOLVE_PAGE_SIZE * 2;
      index++
    ) {
      db.addEpisode({
        id: id("eeeeeeee", index),
        ruleId: rule,
        lastMemberAddedAt: minutesBeforeNow(TIMEOUT_MINUTES + 1),
      });
    }

    const deadline: JobDeadline = new JobDeadline();

    // The deadline passes as the 8th resolve starts.
    db.onResolve = (): void => {
      if (
        db.events.filter((event: string) => {
          return event.startsWith("resolve ");
        }).length === 8
      ) {
        deadline.end();
      }
    };
    db.resolveDelay = async (): Promise<void> => {
      await tick();
    };

    const result: EpisodeInactivityResolveResult =
      await runEpisodeInactivityResolve({ kind: db.kind(), deadline, report });

    // The resolves already started finish; no other starts; no next page.
    expect(db.resolved).toHaveLength(8);
    expect(db.pageReads()).toHaveLength(1);
    expect(result.stoppedAtDeadline).toBe(true);
    expect(result.episodesResolved).toBe(8);
    // The episodes the deadline left are no failure: the next run gets to them.
    expect(report.hasFailed()).toBe(false);
  });

  test("a run whose deadline has passed reads nothing", async () => {
    const rule: ObjectID = db.addRule(id("rrrrrrrr", 1));
    db.addEpisode({
      id: id("eeeeeeee", 1),
      ruleId: rule,
      lastMemberAddedAt: minutesBeforeNow(TIMEOUT_MINUTES + 1),
    });

    const deadline: JobDeadline = new JobDeadline();
    deadline.end();

    const result: EpisodeInactivityResolveResult =
      await runEpisodeInactivityResolve({ kind: db.kind(), deadline, report });

    expect(db.queries).toHaveLength(0);
    expect(db.resolved).toHaveLength(0);
    expect(result.stoppedAtDeadline).toBe(true);
  });
});

describe("getInactiveEpisodesSql", () => {
  test.each([
    ["AlertEpisode", ALERT_TABLES],
    ["IncidentEpisode", INCIDENT_TABLES],
  ])(
    "%s: reads only open episodes of a live rule with the timeout on, quiet for at least the timeout, in _id order",
    (_name: string, tables: EpisodeInactivityTables) => {
      const sql: string = getInactiveEpisodesSql({
        tables,
        read: "first-page",
      });

      expect(sql).toContain(`FROM "${tables.episodeTable}" AS "episode"`);
      expect(sql).toContain(
        `JOIN "${tables.ruleTable}" AS "rule" ON "rule"."_id" = "episode"."${tables.episodeRuleColumn}" AND "rule"."deletedAt" IS NULL AND "rule"."enableInactivityTimeout" = true AND "rule"."inactivityTimeoutMinutes" > 0`,
      );
      expect(sql).toContain(
        `WHERE "episode"."resolvedAt" IS NULL AND "episode"."deletedAt" IS NULL`,
      );
      expect(sql).toContain(
        `COALESCE("episode"."${tables.episodeLastMemberAddedColumn}", "episode"."createdAt") <= $1::timestamptz - "rule"."inactivityTimeoutMinutes" * INTERVAL '1 minute'`,
      );
      expect(sql).toMatch(/ORDER BY "episode"\."_id" ASC LIMIT \$2$/);
      // The other kind's tables never appear.
      const other: EpisodeInactivityTables =
        tables === ALERT_TABLES ? INCIDENT_TABLES : ALERT_TABLES;
      expect(sql).not.toContain(other.episodeTable);
      expect(sql).not.toContain(other.ruleTable);
    },
  );

  test("the first page names no id, the next ones the id to read after, and a re-read the one episode", () => {
    const firstPage: string = getInactiveEpisodesSql({
      tables: ALERT_TABLES,
      read: "first-page",
    });
    const afterId: string = getInactiveEpisodesSql({
      tables: ALERT_TABLES,
      read: "after-id",
    });
    const oneEpisode: string = getInactiveEpisodesSql({
      tables: ALERT_TABLES,
      read: "one-episode",
    });

    expect(firstPage).not.toContain("$3");
    expect(afterId).toContain(`AND "episode"."_id" > $3::uuid ORDER BY`);
    expect(oneEpisode).toContain(`AND "episode"."_id" = $3::uuid ORDER BY`);
    // Otherwise the same query.
    expect(afterId.replace(` AND "episode"."_id" > $3::uuid`, "")).toBe(
      firstPage,
    );
    expect(oneEpisode.replace(` AND "episode"."_id" = $3::uuid`, "")).toBe(
      firstPage,
    );
  });
});

/*
 * #13294: a new alert (incident) joining an episode as the job resolves it
 * was resolved with it - the episode's resolve moves every member in it.
 * Now the episode is read again, and resolved, holding its membership lock,
 * the one the grouping engine holds while it adds a member to it.
 */
describe("read again, and resolved, holding the episode's membership lock (#13294)", () => {
  test("the re-read and the resolve both run holding the episode's lock, given back after", async () => {
    const rule: ObjectID = db.addRule(id("rrrrrrrr", 1));
    db.addEpisode({
      id: id("eeeeeeee", 1),
      ruleId: rule,
      lastMemberAddedAt: minutesBeforeNow(TIMEOUT_MINUTES + 1),
    });

    await runEpisodeInactivityResolve({ kind: db.kind(), report });

    expect(db.stepsUnderLock).toEqual([
      { what: `read ${id("eeeeeeee", 1).toString()}`, locked: true },
      { what: `resolve ${id("eeeeeeee", 1).toString()}`, locked: true },
    ]);
    expect(db.locks.events).toEqual([
      `lock ${id("eeeeeeee", 1).toString()}`,
      `unlock ${id("eeeeeeee", 1).toString()}`,
    ]);
  });

  test("a job that reaches an episode an alert is joining waits, then finds it no longer quiet and leaves it open", async () => {
    const rule: ObjectID = db.addRule(id("rrrrrrrr", 1));
    const episodeId: ObjectID = id("eeeeeeee", 1);
    db.addEpisode({
      id: episodeId,
      ruleId: rule,
      lastMemberAddedAt: minutesBeforeNow(TIMEOUT_MINUTES + 1),
    });

    // The grouping engine holds the episode's lock, adding an alert to it.
    let engineMayAdd: () => void = (): void => {};
    const engineGate: Promise<void> = new Promise<void>(
      (resolve: () => void) => {
        engineMayAdd = resolve;
      },
    );
    const engine: Promise<void> = db.locks.withLock(
      episodeId,
      async (): Promise<void> => {
        await engineGate;
        db.episode(episodeId).lastMemberAddedAt = new Date(NOW);
      },
    );

    const job: Promise<EpisodeInactivityResolveResult> =
      runEpisodeInactivityResolve({ kind: db.kind(), report });

    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 20);
    });
    // The page found it due; the job waits for the engine.
    expect(db.stepsUnderLock).toEqual([]);

    engineMayAdd();
    await engine;
    const result: EpisodeInactivityResolveResult = await job;

    expect(result.episodesResolved).toBe(0);
    expect(result.episodesNoLongerDue).toBe(1);
    expect(db.resolved).toEqual([]);
    expect(db.episode(episodeId).resolvedAt).toBeNull();
  });

  test("an episode whose resolve fails gives its lock back", async () => {
    const rule: ObjectID = db.addRule(id("rrrrrrrr", 1));
    db.addEpisode({
      id: id("eeeeeeee", 1),
      ruleId: rule,
      lastMemberAddedAt: minutesBeforeNow(TIMEOUT_MINUTES + 1),
    });
    db.failResolveOf.add(id("eeeeeeee", 1).toString());

    const result: EpisodeInactivityResolveResult =
      await runEpisodeInactivityResolve({ kind: db.kind(), report });

    expect(result.episodesFailed).toBe(1);
    expect(db.locks.isHeld(id("eeeeeeee", 1))).toBe(false);
    expect(db.locks.events).toEqual([
      `lock ${id("eeeeeeee", 1).toString()}`,
      `unlock ${id("eeeeeeee", 1).toString()}`,
    ]);
  });
});
