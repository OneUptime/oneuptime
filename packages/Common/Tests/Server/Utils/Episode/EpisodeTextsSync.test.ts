import EpisodeTextsSync, {
  EpisodeTemplateGuard,
  EpisodeTemplatedTexts,
  EpisodeTextsAsRead,
  EpisodeTextsToWrite,
  MAX_EPISODE_TEXT_SYNC_ATTEMPTS,
} from "../../../../Server/Utils/Episode/EpisodeTextsSync";
import logger from "../../../../Server/Utils/Logger";
import { fitEpisodeTitle } from "../../../../Server/Utils/Rules/GroupingRuleEpisodeTemplate";
import ColumnLength from "../../../../Types/Database/ColumnLength";
import ObjectID from "../../../../Types/ObjectID";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import type { Mock } from "jest-mock";

jest.mock("../../../../Server/Utils/Logger");

type AnyFunction = (...args: Array<any>) => any;

const EPISODE_ID: ObjectID = ObjectID.generate();

function renderForCount(
  episode: EpisodeTextsAsRead,
  count: number,
): EpisodeTemplatedTexts {
  const texts: EpisodeTemplatedTexts = {};

  if (episode.titleTemplate) {
    texts.title = fitEpisodeTitle(
      episode.titleTemplate.replace(/\{\{count\}\}/g, count.toString()) ||
        "Untitled Episode",
    );
  }

  if (episode.descriptionTemplate) {
    texts.description = episode.descriptionTemplate.replace(
      /\{\{count\}\}/g,
      count.toString(),
    );
  }

  return texts;
}

interface StandInRow {
  count: number | null | undefined;
  title: string | null;
  description: string | null;
  titleTemplate: string | null;
  descriptionTemplate: string | null;
}

interface WriteInput {
  texts: EpisodeTemplatedTexts;
  expectedCount: number;
  expectedTemplates: EpisodeTemplateGuard;
}

function writeRowIfUnchanged(row: StandInRow, input: WriteInput): boolean {
  if (row.count !== input.expectedCount) {
    return false;
  }

  if (
    input.expectedTemplates.titleTemplate !== undefined &&
    row.titleTemplate !== input.expectedTemplates.titleTemplate
  ) {
    return false;
  }

  if (
    input.expectedTemplates.descriptionTemplate !== undefined &&
    row.descriptionTemplate !== input.expectedTemplates.descriptionTemplate
  ) {
    return false;
  }

  if (input.texts.title !== undefined) {
    row.title = input.texts.title;
  }

  if (input.texts.description !== undefined) {
    row.description = input.texts.description;
  }

  return true;
}

afterEach(() => {
  jest.restoreAllMocks();
  (logger.error as Mock<AnyFunction>).mockClear();
});

describe("EpisodeTextsSync.getChangesToWrite", () => {
  test("returns both changed fields and their templates when both title and description differ", () => {
    const result: EpisodeTextsToWrite | null =
      EpisodeTextsSync.getChangesToWrite({
        episode: {
          title: "Checkout is slow (2)",
          description: "2 alerts on checkout",
          titleTemplate: "Checkout is slow ({{count}})",
          descriptionTemplate: "{{count}} alerts on checkout",
        },
        rendered: {
          title: "Checkout is slow (3)",
          description: "3 alerts on checkout",
        },
      });

    expect(result).toEqual({
      texts: {
        title: "Checkout is slow (3)",
        description: "3 alerts on checkout",
      },
      expectedTemplates: {
        titleTemplate: "Checkout is slow ({{count}})",
        descriptionTemplate: "{{count}} alerts on checkout",
      },
    });
  });

  test("returns only the column that changed along with only its template", () => {
    const titleOnly: EpisodeTextsToWrite | null =
      EpisodeTextsSync.getChangesToWrite({
        episode: {
          title: "Checkout is slow (2)",
          description: "Static description",
          titleTemplate: "Checkout is slow ({{count}})",
          descriptionTemplate: "Static description",
        },
        rendered: {
          title: "Checkout is slow (3)",
          description: "Static description",
        },
      });

    expect(titleOnly).toEqual({
      texts: {
        title: "Checkout is slow (3)",
      },
      expectedTemplates: {
        titleTemplate: "Checkout is slow ({{count}})",
      },
    });

    const descriptionOnly: EpisodeTextsToWrite | null =
      EpisodeTextsSync.getChangesToWrite({
        episode: {
          title: "Static title",
          description: "Count: 2",
          titleTemplate: "Static title",
          descriptionTemplate: "Count: {{count}}",
        },
        rendered: {
          title: "Static title",
          description: "Count: 3",
        },
      });

    expect(descriptionOnly).toEqual({
      texts: {
        description: "Count: 3",
      },
      expectedTemplates: {
        descriptionTemplate: "Count: {{count}}",
      },
    });
  });

  test("returns null when both texts already match or when nothing was rendered", () => {
    expect(
      EpisodeTextsSync.getChangesToWrite({
        episode: {
          title: "Checkout is slow (3)",
          description: "3 alerts",
          titleTemplate: "Checkout is slow ({{count}})",
          descriptionTemplate: "{{count}} alerts",
        },
        rendered: {
          title: "Checkout is slow (3)",
          description: "3 alerts",
        },
      }),
    ).toBeNull();

    expect(
      EpisodeTextsSync.getChangesToWrite({
        episode: {
          title: "Checkout is slow",
          description: null,
          titleTemplate: null,
          descriptionTemplate: null,
        },
        rendered: {},
      }),
    ).toBeNull();
  });

  test("includes description when stored description is null and rendered text is non-empty", () => {
    expect(
      EpisodeTextsSync.getChangesToWrite({
        episode: {
          title: "Static",
          description: null,
          titleTemplate: null,
          descriptionTemplate: "{{count}} alerts",
        },
        rendered: {
          description: "3 alerts",
        },
      }),
    ).toEqual({
      texts: {
        description: "3 alerts",
      },
      expectedTemplates: {
        descriptionTemplate: "{{count}} alerts",
      },
    });
  });
});

describe("EpisodeTextsSync.sync", () => {
  test("no-ops without writing when title and description already match the current count", async () => {
    const row: StandInRow = {
      count: 2,
      title: "Checkout is slow (2)",
      description: "2 alerts",
      titleTemplate: "Checkout is slow ({{count}})",
      descriptionTemplate: "{{count}} alerts",
    };
    const writeIfUnchanged: Mock<AnyFunction> = jest.fn();

    const isWritten: boolean = await EpisodeTextsSync.sync({
      episodeId: EPISODE_ID,
      readEpisode: async (): Promise<EpisodeTextsAsRead> => {
        return { ...row };
      },
      renderForCount: renderForCount,
      writeIfUnchanged: writeIfUnchanged,
    });

    expect(isWritten).toBe(false);
    expect(writeIfUnchanged).not.toHaveBeenCalled();
  });

  test("updates stale title and description at the current count with count and template guards", async () => {
    const row: StandInRow = {
      count: 3,
      title: "Checkout is slow (2)",
      description: "2 alerts",
      titleTemplate: "Checkout is slow ({{count}})",
      descriptionTemplate: "{{count}} alerts",
    };
    const writes: Array<{
      texts: EpisodeTemplatedTexts;
      expectedCount: number;
      expectedTemplates: EpisodeTemplateGuard;
    }> = [];

    const isWritten: boolean = await EpisodeTextsSync.sync({
      episodeId: EPISODE_ID,
      readEpisode: async (): Promise<EpisodeTextsAsRead> => {
        return { ...row };
      },
      renderForCount: renderForCount,
      writeIfUnchanged: async (input: WriteInput): Promise<boolean> => {
        writes.push(input);
        return writeRowIfUnchanged(row, input);
      },
    });

    expect(isWritten).toBe(true);
    expect(writes).toEqual([
      {
        texts: {
          title: "Checkout is slow (3)",
          description: "3 alerts",
        },
        expectedCount: 3,
        expectedTemplates: {
          titleTemplate: "Checkout is slow ({{count}})",
          descriptionTemplate: "{{count}} alerts",
        },
      },
    ]);
    expect(row.title).toBe("Checkout is slow (3)");
    expect(row.description).toBe("3 alerts");
  });

  test("retries when another add advances the count between read and write, settling on the latest count", async () => {
    const row: StandInRow = {
      count: 3,
      title: "Checkout is slow (2)",
      description: "2 alerts",
      titleTemplate: "Checkout is slow ({{count}})",
      descriptionTemplate: "{{count}} alerts",
    };
    let attempt: number = 0;

    const isWritten: boolean = await EpisodeTextsSync.sync({
      episodeId: EPISODE_ID,
      readEpisode: async (): Promise<EpisodeTextsAsRead> => {
        return { ...row };
      },
      renderForCount: renderForCount,
      writeIfUnchanged: async (input: WriteInput): Promise<boolean> => {
        attempt++;
        if (attempt === 1) {
          // Concurrent standalone join increments count to 4 before CAS lands.
          row.count = 4;
        } else if (attempt === 2) {
          // Second concurrent standalone join increments count to 5 before CAS lands.
          row.count = 5;
        }
        return writeRowIfUnchanged(row, input);
      },
    });

    expect(isWritten).toBe(true);
    expect(attempt).toBe(3);
    expect(row.title).toBe("Checkout is slow (5)");
    expect(row.description).toBe("5 alerts");
  });

  test("stops cleanly without a second write if a concurrent add already updated the texts before retry reads", async () => {
    const row: StandInRow = {
      count: 3,
      title: "Checkout is slow (2)",
      description: "2 alerts",
      titleTemplate: "Checkout is slow ({{count}})",
      descriptionTemplate: "{{count}} alerts",
    };
    let writeCalls: number = 0;

    const isWritten: boolean = await EpisodeTextsSync.sync({
      episodeId: EPISODE_ID,
      readEpisode: async (): Promise<EpisodeTextsAsRead> => {
        return { ...row };
      },
      renderForCount: renderForCount,
      writeIfUnchanged: async (input: WriteInput): Promise<boolean> => {
        writeCalls++;
        if (writeCalls === 1) {
          // Concurrent add bumped count to 4 and already wrote matching texts.
          row.count = 4;
          row.title = "Checkout is slow (4)";
          row.description = "4 alerts";
        }
        return writeRowIfUnchanged(row, input);
      },
    });

    expect(isWritten).toBe(false);
    expect(writeCalls).toBe(1);
    expect(row.title).toBe("Checkout is slow (4)");
    expect(row.description).toBe("4 alerts");
  });

  test("retries with the new template when the template itself changed between read and CAS", async () => {
    const row: StandInRow = {
      count: 3,
      title: "Old title (2)",
      description: null,
      titleTemplate: "Old title ({{count}})",
      descriptionTemplate: null,
    };
    let writeCalls: number = 0;

    const isWritten: boolean = await EpisodeTextsSync.sync({
      episodeId: EPISODE_ID,
      readEpisode: async (): Promise<EpisodeTextsAsRead> => {
        return { ...row };
      },
      renderForCount: renderForCount,
      writeIfUnchanged: async (input: WriteInput): Promise<boolean> => {
        writeCalls++;
        if (writeCalls === 1) {
          row.titleTemplate = "New title ({{count}})";
          row.title = "New title (2)";
        }
        return writeRowIfUnchanged(row, input);
      },
    });

    expect(isWritten).toBe(true);
    expect(writeCalls).toBe(2);
    expect(row.title).toBe("New title (3)");
  });

  test("preserves fitEpisodeTitle truncation for long titles", async () => {
    const longPrefix: string = "A".repeat(ColumnLength.LongText - 2);
    const row: StandInRow = {
      count: 3,
      title: fitEpisodeTitle(`${longPrefix} (2)`),
      description: null,
      titleTemplate: `${longPrefix} ({{count}})`,
      descriptionTemplate: null,
    };
    const writeIfUnchanged: Mock<AnyFunction> = jest.fn();

    // Truncated title at count 3 equals truncated title at count 2 -> no write.
    const isWrittenSame: boolean = await EpisodeTextsSync.sync({
      episodeId: EPISODE_ID,
      readEpisode: async (): Promise<EpisodeTextsAsRead> => {
        return { ...row };
      },
      renderForCount: renderForCount,
      writeIfUnchanged: writeIfUnchanged,
    });

    expect(isWrittenSame).toBe(false);
    expect(writeIfUnchanged).not.toHaveBeenCalled();

    // Slightly shorter prefix where the count sits before the truncation cut.
    const countVisiblePrefix: string = "B".repeat(ColumnLength.LongText - 10);
    const rowVisible: StandInRow = {
      count: 3,
      title: fitEpisodeTitle(`${countVisiblePrefix} (2) extra tail text`),
      description: null,
      titleTemplate: `${countVisiblePrefix} ({{count}}) extra tail text`,
      descriptionTemplate: null,
    };

    const isWrittenVisible: boolean = await EpisodeTextsSync.sync({
      episodeId: EPISODE_ID,
      readEpisode: async (): Promise<EpisodeTextsAsRead> => {
        return { ...rowVisible };
      },
      renderForCount: renderForCount,
      writeIfUnchanged: async (input: WriteInput): Promise<boolean> => {
        return writeRowIfUnchanged(rowVisible, input);
      },
    });

    expect(isWrittenVisible).toBe(true);
    expect(rowVisible.title!.length).toBeLessThanOrEqual(ColumnLength.LongText);
    expect(rowVisible.title).toContain("(3)");
  });

  test("returns false without writing when the episode is missing or deleted after a CAS miss", async () => {
    const writeMissing: Mock<AnyFunction> = jest.fn();

    expect(
      await EpisodeTextsSync.sync({
        episodeId: EPISODE_ID,
        readEpisode: async (): Promise<null> => {
          return null;
        },
        renderForCount: renderForCount,
        writeIfUnchanged: writeMissing,
      }),
    ).toBe(false);
    expect(writeMissing).not.toHaveBeenCalled();

    let reads: number = 0;
    const isWritten: boolean = await EpisodeTextsSync.sync({
      episodeId: EPISODE_ID,
      readEpisode: async (): Promise<EpisodeTextsAsRead | null> => {
        reads++;
        if (reads === 1) {
          return {
            count: 3,
            title: "Checkout is slow (2)",
            description: null,
            titleTemplate: "Checkout is slow ({{count}})",
            descriptionTemplate: null,
          };
        }
        return null;
      },
      renderForCount: renderForCount,
      writeIfUnchanged: async (): Promise<boolean> => {
        return false;
      },
    });

    expect(isWritten).toBe(false);
    expect(reads).toBe(2);
    expect(logger.error).not.toHaveBeenCalled();
  });

  test("returns false without writing when count is null, undefined, or non-integer", async () => {
    for (const badCount of [null, undefined, 1.5, Number.NaN]) {
      const write: Mock<AnyFunction> = jest.fn();

      const isWritten: boolean = await EpisodeTextsSync.sync({
        episodeId: EPISODE_ID,
        readEpisode: async (): Promise<EpisodeTextsAsRead> => {
          return {
            count: badCount,
            title: "Checkout is slow (2)",
            description: null,
            titleTemplate: "Checkout is slow ({{count}})",
            descriptionTemplate: null,
          };
        },
        renderForCount: renderForCount,
        writeIfUnchanged: write,
      });

      expect(isWritten).toBe(false);
      expect(write).not.toHaveBeenCalled();
    }
  });

  test("gives up and logs after MAX_EPISODE_TEXT_SYNC_ATTEMPTS when contention never clears", async () => {
    let reads: number = 0;
    let writes: number = 0;

    const isWritten: boolean = await EpisodeTextsSync.sync({
      episodeId: EPISODE_ID,
      readEpisode: async (): Promise<EpisodeTextsAsRead> => {
        reads++;
        return {
          count: 2 + reads,
          title: "Checkout is slow (2)",
          description: null,
          titleTemplate: "Checkout is slow ({{count}})",
          descriptionTemplate: null,
        };
      },
      renderForCount: renderForCount,
      writeIfUnchanged: async (): Promise<boolean> => {
        writes++;
        return false;
      },
    });

    expect(isWritten).toBe(false);
    expect(reads).toBe(MAX_EPISODE_TEXT_SYNC_ATTEMPTS);
    expect(writes).toBe(MAX_EPISODE_TEXT_SYNC_ATTEMPTS);
    expect(logger.error).toHaveBeenCalledTimes(1);
    expect(logger.error).toHaveBeenCalledWith(
      expect.stringContaining(String(MAX_EPISODE_TEXT_SYNC_ATTEMPTS)),
      { episodeId: EPISODE_ID.toString() },
    );
  });
});
