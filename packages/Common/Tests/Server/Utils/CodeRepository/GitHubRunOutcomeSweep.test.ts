import GitHubRunOutcomeSweep from "../../../../Server/Utils/CodeRepository/GitHub/GitHubRunOutcomeSweep";
import GitHubRunReply, {
  GitHubOutcomeDelivery,
  GitHubOutcomeDeliveryStatus,
} from "../../../../Server/Utils/CodeRepository/GitHub/GitHubRunReply";
import GitHubConversation, {
  GitHubIssueComment,
} from "../../../../Server/Utils/CodeRepository/GitHub/GitHubConversation";
import GitHubInstallationBinding from "../../../../Server/Utils/CodeRepository/GitHub/GitHubInstallationBinding";
import AIRunService from "../../../../Server/Services/AIRunService";
import AIAgentTaskPullRequestService from "../../../../Server/Services/AIAgentTaskPullRequestService";
import logger from "../../../../Server/Utils/Logger";
import AIRun from "../../../../Models/DatabaseModels/AIRun";
import AIRunStatus from "../../../../Types/AI/AIRunStatus";
import CodeFixTaskContext, {
  GitHubTaskContext,
} from "../../../../Types/AI/CodeFixTaskContext";
import GitHubCommandType from "../../../../Types/CodeRepository/GitHubCommand";
import HTTPErrorResponse from "../../../../Types/API/HTTPErrorResponse";
import OneUptimeDate from "../../../../Types/Date";
import ObjectID from "../../../../Types/ObjectID";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

/*
 * THE GITHUB OUTCOME SWEEP TELLS A REFUSAL FOR GOOD FROM A FAILURE THAT
 * PASSES (#12613).
 *
 * AIAgent:ReportGitHubRunOutcomes answers each GitHub-started run in its
 * thread. A write GitHub did not take left the run unmarked, so an outage
 * could recover - and so a run whose thread was deleted, whose repository
 * was archived, or whose App lacked Issues: Read and write was tried every
 * minute for a day, 1,440 failed writes, and, read longest waiting first,
 * 100 such runs held every newer run out of the batch. Now a refusal for
 * good marks the run after one try, and a failure that may pass holds the
 * run back 2, 5 and then 15 minutes at a time, or until GitHub's rate limit
 * resets.
 *
 * Here the sweep runs tick after tick against an in-memory AIRun table that
 * reads as findRunsAwaitingReport does (GitHubRunsAwaitingReportPostgres runs
 * that read on Postgres) and a fake GitHub that answers by issue number and
 * by the time of the tick.
 */

const NOW: Date = new Date("2026-12-03T12:00:00.000Z");

interface Row {
  id: ObjectID;
  projectId: ObjectID;
  completedAt: Date;
  taskContext: CodeFixTaskContext;
}

type AIRunUpdate = Parameters<typeof AIRunService.updateOneById>[0];

// What GitHub answers a write to an issue at a time: nothing when it takes it.
type GitHubAnswer = (issueNumber: number, at: Date) => unknown;

function minutesAfterNow(minutes: number): Date {
  return OneUptimeDate.addRemoveMinutes(NOW, minutes);
}

function answer(
  status: number,
  message: string,
  headers: Record<string, string> = {},
): HTTPErrorResponse {
  return new HTTPErrorResponse(status, { message }, headers);
}

function githubContext(issueNumber: number): GitHubTaskContext {
  return {
    codeRepositoryId: "6650f0b1a1b2c3d4e5f60718",
    installationId: "4242",
    organizationName: "acme",
    repositoryName: "api",
    commandType: GitHubCommandType.Implement,
    instruction: "fix the flaky retry",
    issueNumber: issueNumber,
  };
}

describe("GitHubRunOutcomeSweep", () => {
  let table: Array<Row>;
  let clock: Date;
  let gitHubAnswers: GitHubAnswer;
  // Each write the sweep sent GitHub: the issue, and the minute after NOW.
  let writes: Array<{ issueNumber: number; minute: number }>;
  let warn: SpyInstance<typeof logger.warn>;

  function seedRun(data: {
    issueNumber: number;
    finishedMinutesAgo: number;
    github?: Partial<GitHubTaskContext> | undefined;
  }): Row {
    const row: Row = {
      id: ObjectID.generate(),
      projectId: ObjectID.generate(),
      completedAt: minutesAfterNow(-data.finishedMinutesAgo),
      taskContext: {
        github: (data.github ||
          githubContext(data.issueNumber)) as GitHubTaskContext,
      },
    };

    table.push(row);

    return row;
  }

  // A row's GitHub context as stored now.
  function stored(row: Row): GitHubTaskContext {
    return row.taskContext.github as GitHubTaskContext;
  }

  function asRun(row: Row): AIRun {
    const run: AIRun = new AIRun();

    run.id = row.id;
    run.projectId = row.projectId;
    run.status = AIRunStatus.Completed;
    run.taskContext = JSON.parse(JSON.stringify(row.taskContext));

    return run;
  }

  // What AIRunService.updateOneById does to the table: the context replaced.
  async function applyUpdate(update: AIRunUpdate): Promise<number> {
    const row: Row | undefined = table.find((candidate: Row) => {
      return candidate.id.toString() === update.id!.toString();
    });
    const data: { taskContext: CodeFixTaskContext } =
      update.data as unknown as {
        taskContext: CodeFixTaskContext;
      };

    row!.taskContext = JSON.parse(JSON.stringify(data.taskContext));

    return 1;
  }

  async function tickAt(minute: number): Promise<void> {
    clock = minutesAfterNow(minute);
    await GitHubRunOutcomeSweep.sweepOnce({ now: clock });
  }

  function writeMinutes(issueNumber: number): Array<number> {
    return writes
      .filter((write: { issueNumber: number }) => {
        return write.issueNumber === issueNumber;
      })
      .map((write: { minute: number }) => {
        return write.minute;
      });
  }

  beforeEach(() => {
    table = [];
    clock = NOW;
    writes = [];
    gitHubAnswers = (): unknown => {
      return undefined;
    };

    // Read as findRunsAwaitingReport's SQL reads (#12369, #12613).
    jest
      .spyOn(GitHubRunReply, "findRunsAwaitingReport")
      .mockImplementation(
        async (data: {
          since: Date;
          limit: number;
          now?: Date | undefined;
        }): Promise<Array<AIRun>> => {
          const due: string = (data.now || clock).toISOString();

          return table
            .filter((row: Row): boolean => {
              const github: GitHubTaskContext | undefined =
                row.taskContext.github;

              return (
                Boolean(github) &&
                !github!.reportedToGitHubAt &&
                row.completedAt.getTime() > data.since.getTime() &&
                (!github!.nextOutcomeReportAt ||
                  github!.nextOutcomeReportAt <= due)
              );
            })
            .sort((a: Row, b: Row): number => {
              return a.completedAt.getTime() - b.completedAt.getTime();
            })
            .slice(0, data.limit)
            .map(asRun);
        },
      );

    jest.spyOn(AIRunService, "updateOneById").mockImplementation(applyUpdate);

    jest
      .spyOn(GitHubConversation, "createIssueComment")
      .mockImplementation(
        async (
          call: Parameters<typeof GitHubConversation.createIssueComment>[0],
        ): Promise<GitHubIssueComment> => {
          writes.push({
            issueNumber: call.issueNumber,
            minute: Math.round((clock.getTime() - NOW.getTime()) / 60_000),
          });

          const refusal: unknown = gitHubAnswers(call.issueNumber, clock);

          if (refusal) {
            throw refusal;
          }

          return {
            commentId: 1000 + call.issueNumber,
            htmlUrl: `https://github.com/acme/api/issues/${call.issueNumber}`,
            body: call.body,
            authorLogin: "oneuptime[bot]",
            isBot: true,
            createdAt: clock.toISOString(),
          };
        },
      );

    jest
      .spyOn(GitHubConversation, "addReactionToComment")
      .mockResolvedValue(true);
    jest
      .spyOn(GitHubInstallationBinding, "isInstallationBoundToProject")
      .mockResolvedValue(true);
    jest.spyOn(AIAgentTaskPullRequestService, "findBy").mockResolvedValue([]);

    // Silenced: what the sweep says is read through the spies.
    jest.spyOn(logger, "info").mockImplementation((): void => {});
    jest.spyOn(logger, "error").mockImplementation((): void => {});
    jest.spyOn(logger, "debug").mockImplementation((): void => {});
    warn = jest.spyOn(logger, "warn").mockImplementation((): void => {});
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  describe("a refusal for good is marked after one try, and never tried again", () => {
    test.each([
      ["a deleted thread", 404, "Not Found"],
      ["issues turned off", 410, "Issues are disabled for this repo"],
      [
        "an archived repository",
        403,
        "Repository was archived so is read-only.",
      ],
      [
        "a locked conversation",
        403,
        "Unable to create comment because issue is locked.",
      ],
      [
        "an App without Issues: Read and write",
        403,
        "Resource not accessible by integration",
      ],
    ])("%s (%d)", async (_: string, status: number, message: string) => {
      const row: Row = seedRun({ issueNumber: 7, finishedMinutesAgo: 5 });
      gitHubAnswers = (): unknown => {
        return answer(status, message);
      };

      for (let minute: number = 0; minute <= 90; minute++) {
        await tickAt(minute);
      }

      expect(writeMinutes(7)).toEqual([0]);
      expect(typeof stored(row).reportedToGitHubAt).toBe("string");
      expect(stored(row).nextOutcomeReportAt).toBeUndefined();
      expect(
        warn.mock.calls.some((call: Array<unknown>) => {
          return String(call[0]).includes(
            `GitHub refuses the outcome of run ${row.id.toString()} for good (GitHub answered ${status}: ${message})`,
          );
        }),
      ).toBe(true);
    });
  });

  test("a failure that may pass holds the run back 2, 5, then 15 minutes, and the answer lands once GitHub takes it", async () => {
    const row: Row = seedRun({ issueNumber: 7, finishedMinutesAgo: 5 });
    let failures: number = 0;
    gitHubAnswers = (): unknown => {
      failures++;
      return failures <= 4 ? answer(502, "Bad Gateway") : undefined;
    };

    for (let minute: number = 0; minute <= 60; minute++) {
      await tickAt(minute);
    }

    expect(writeMinutes(7)).toEqual([0, 2, 7, 22, 37]);
    expect(typeof stored(row).reportedToGitHubAt).toBe("string");
    expect(stored(row).outcomeReportAttempts).toBe(4);
  });

  test("100 runs GitHub keeps failing do not hold back a run that finished after them", async () => {
    for (let issueNumber: number = 1; issueNumber <= 100; issueNumber++) {
      seedRun({
        issueNumber: issueNumber,
        finishedMinutesAgo: 120 - issueNumber,
      });
    }
    const newRun: Row = seedRun({ issueNumber: 500, finishedMinutesAgo: 1 });
    gitHubAnswers = (issueNumber: number): unknown => {
      return issueNumber === 500
        ? undefined
        : answer(503, "Service Unavailable");
    };

    // The batch is the 100 that waited longest; each fails, and sits out.
    await tickAt(0);
    expect(writes).toHaveLength(100);
    expect(writeMinutes(500)).toEqual([]);

    // A minute later, the new run is answered, and nothing else is tried.
    await tickAt(1);
    expect(writeMinutes(500)).toEqual([1]);
    expect(writes).toHaveLength(101);
    expect(typeof stored(newRun).reportedToGitHubAt).toBe("string");
  });

  test("an hour's outage: every answer lands within a quarter of an hour of its end, in 7 writes where trying every minute took 61", async () => {
    const rows: Array<Row> = [1, 2, 3, 4, 5].map((issueNumber: number): Row => {
      return seedRun({
        issueNumber: issueNumber,
        finishedMinutesAgo: issueNumber,
      });
    });
    gitHubAnswers = (_: number, at: Date): unknown => {
      return at.getTime() < minutesAfterNow(60).getTime()
        ? answer(503, "Service Unavailable")
        : undefined;
    };

    for (let minute: number = 0; minute <= 90; minute++) {
      await tickAt(minute);
    }

    for (const row of rows) {
      const minutes: Array<number> = writeMinutes(stored(row).issueNumber!);

      expect(typeof stored(row).reportedToGitHubAt).toBe("string");
      expect(minutes).toEqual([0, 2, 7, 22, 37, 52, 67]);
      expect(minutes[minutes.length - 1]!).toBeLessThanOrEqual(60 + 15);
    }
  });

  test("a rate limit's reset is waited for", async () => {
    const row: Row = seedRun({ issueNumber: 7, finishedMinutesAgo: 5 });
    const reset: number = Math.floor(minutesAfterNow(30).getTime() / 1000);
    gitHubAnswers = (_: number, at: Date): unknown => {
      return at.getTime() < minutesAfterNow(30).getTime()
        ? answer(403, "API rate limit exceeded for installation ID 4242.", {
            "x-ratelimit-remaining": "0",
            "x-ratelimit-reset": String(reset),
          })
        : undefined;
    };

    await tickAt(0);
    expect(stored(row).nextOutcomeReportAt).toBe("2026-12-03T12:30:00.000Z");

    for (let minute: number = 1; minute <= 31; minute++) {
      await tickAt(minute);
    }

    expect(writeMinutes(7)).toEqual([0, 30]);
    expect(typeof stored(row).reportedToGitHubAt).toBe("string");
  });

  describe("as before", () => {
    test("an answer GitHub takes is marked reported, and not held back", async () => {
      const row: Row = seedRun({ issueNumber: 7, finishedMinutesAgo: 5 });

      await tickAt(0);
      await tickAt(1);

      expect(writeMinutes(7)).toEqual([0]);
      expect(typeof stored(row).reportedToGitHubAt).toBe("string");
      expect(stored(row).outcomeReportAttempts).toBeUndefined();
    });

    test("an installation no longer bound to the project is marked, and nothing is written", async () => {
      const row: Row = seedRun({ issueNumber: 7, finishedMinutesAgo: 5 });
      jest
        .spyOn(GitHubInstallationBinding, "isInstallationBoundToProject")
        .mockResolvedValue(false);

      await tickAt(0);

      expect(writes).toEqual([]);
      expect(typeof stored(row).reportedToGitHubAt).toBe("string");
    });

    test("a context with nothing to report to is marked, and nothing is written", async () => {
      const row: Row = seedRun({
        issueNumber: 7,
        finishedMinutesAgo: 5,
        github: { installationId: "4242" },
      });

      await tickAt(0);

      expect(writes).toEqual([]);
      expect(typeof stored(row).reportedToGitHubAt).toBe("string");
    });

    test("a run that cannot be marked does not stop the rest of the sweep", async () => {
      const first: Row = seedRun({ issueNumber: 7, finishedMinutesAgo: 6 });
      const second: Row = seedRun({ issueNumber: 8, finishedMinutesAgo: 5 });
      jest
        .spyOn(AIRunService, "updateOneById")
        .mockImplementation(async (update: AIRunUpdate): Promise<number> => {
          if (update.id!.toString() === first.id.toString()) {
            throw new Error("connection terminated");
          }

          return await applyUpdate(update);
        });

      await tickAt(0);

      expect(writeMinutes(7)).toEqual([0]);
      expect(writeMinutes(8)).toEqual([0]);
      expect(stored(first).reportedToGitHubAt).toBeUndefined();
      expect(typeof stored(second).reportedToGitHubAt).toBe("string");
    });
  });

  describe("deliverOutcome says why an outcome did not land", () => {
    function run(github: GitHubTaskContext): AIRun {
      return asRun(seedRun({ issueNumber: 7, finishedMinutesAgo: 5, github }));
    }

    test("a deleted acknowledgement is no refusal: the outcome is posted as a new comment", async () => {
      jest
        .spyOn(GitHubConversation, "updateIssueComment")
        .mockRejectedValue(answer(404, "Not Found"));
      const github: GitHubTaskContext = {
        ...githubContext(7),
        acknowledgementCommentId: 555,
      };

      const delivery: GitHubOutcomeDelivery =
        await GitHubRunReply.deliverOutcome({
          run: run(github),
          github: github,
          now: NOW,
        });

      expect(delivery).toEqual({
        status: GitHubOutcomeDeliveryStatus.Delivered,
      });
      expect(writeMinutes(7)).toEqual([0]);
    });

    test("the thread gone as well: refused for good, with what GitHub said", async () => {
      jest
        .spyOn(GitHubConversation, "updateIssueComment")
        .mockRejectedValue(answer(404, "Not Found"));
      gitHubAnswers = (): unknown => {
        return answer(404, "Not Found");
      };
      const github: GitHubTaskContext = {
        ...githubContext(7),
        acknowledgementCommentId: 555,
      };

      const delivery: GitHubOutcomeDelivery =
        await GitHubRunReply.deliverOutcome({
          run: run(github),
          github: github,
          now: NOW,
        });

      expect(delivery).toEqual({
        status: GitHubOutcomeDeliveryStatus.RefusedForGood,
        reason: "GitHub answered 404: Not Found",
      });
    });

    test("an outage: failed, to be tried again", async () => {
      gitHubAnswers = (): unknown => {
        return answer(502, "Bad Gateway");
      };
      const github: GitHubTaskContext = githubContext(7);

      const delivery: GitHubOutcomeDelivery =
        await GitHubRunReply.deliverOutcome({
          run: run(github),
          github: github,
          now: NOW,
        });

      expect(delivery).toEqual({
        status: GitHubOutcomeDeliveryStatus.Failed,
        reason: "GitHub answered 502: Bad Gateway",
        retryNotBefore: undefined,
      });
      // reportOutcome, which the rest of the code reads, still says false.
      await expect(
        GitHubRunReply.reportOutcome({ run: run(github), github: github }),
      ).resolves.toBe(false);
    });
  });
});
