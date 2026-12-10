import EpisodeSeverityRaise, {
  EpisodeSeverityAsRead,
  MAX_SEVERITY_RAISE_ATTEMPTS,
} from "../../../../Server/Utils/Episode/EpisodeSeverityRaise";
import logger from "../../../../Server/Utils/Logger";
import BadDataException from "../../../../Types/Exception/BadDataException";
import ObjectID from "../../../../Types/ObjectID";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { Mock } from "jest-mock";

jest.mock("../../../../Server/Utils/Logger");

/*
 * AN EPISODE'S SEVERITY IS RAISED ONLY OVER THE SEVERITY IT WAS COMPARED
 * WITH (EpisodeSeverityRaise, #13647).
 *
 * A raise reads the episode, compares its severity with the new one, and
 * writes the new one held to the version it read: a write that finds the
 * episode written since lands nothing, and the raise reads it again and
 * decides again. These pin, on an episode that stands in for the row - a
 * severity and a version, written only at the version a write names, as the
 * database writes it:
 *
 *   - which severity raises which: a lower order is the more severe, and
 *     not knowing an order raises, as a raise always has;
 *   - two raises at the same moment, the read of one between the other's
 *     read and write, in every order: the episode ends at the more severe,
 *     and a raise that lost to a more severe one writes nothing more;
 *   - several at once end at the most severe, and every severity written is
 *     more severe than the one before it;
 *   - a raise that keeps losing gives up, logged, and never writes over
 *     what it did not compare with;
 *   - an episode not found, deleted meanwhile, or read without a version.
 */

const EPISODE_ID: ObjectID = new ObjectID(
  "0193c0de-1364-4abc-8def-0000000000e1",
);

// The project's severities: the lower the order, the more severe.
const CRITICAL: number = 1;
const MAJOR: number = 2;
const MINOR: number = 3;
const WARNING: number = 4;

const NAMES: Record<number, string> = {
  [CRITICAL]: "Critical",
  [MAJOR]: "Major",
  [MINOR]: "Minor",
  [WARNING]: "Warning",
};

// The episode's row, as the database holds it.
class EpisodeRow {
  public severityOrder: number | null;
  public version: number = 1;
  public isDeleted: boolean = false;
  // Each severity written to it, in order.
  public readonly written: Array<string> = [];

  public constructor(severityOrder: number | null) {
    this.severityOrder = severityOrder;
  }

  public read(): EpisodeSeverityAsRead | null {
    if (this.isDeleted) {
      return null;
    }

    return { severityOrder: this.severityOrder, version: this.version };
  }

  // The write of a severity held to a version: lands only on that version.
  public writeAtVersion(severityOrder: number, version: number): boolean {
    if (this.isDeleted || version !== this.version) {
      return false;
    }

    this.severityOrder = severityOrder;
    this.version++;
    this.written.push(NAMES[severityOrder]!);
    return true;
  }
}

/*
 * The steps raises take in an order a test sets: each step named waits for
 * the one before it in `order` to be done. A step not named runs as it
 * comes.
 */
class Turns {
  private readonly order: Array<string>;
  private readonly gates: Array<{ promise: Promise<void>; open: () => void }>;

  public constructor(order: Array<string>) {
    this.order = order;
    this.gates = order.map((): { promise: Promise<void>; open: () => void } => {
      let open: () => void = (): void => {};
      const promise: Promise<void> = new Promise<void>(
        (resolve: () => void): void => {
          open = resolve;
        },
      );
      return { promise, open };
    });
    this.gates[0]?.open();
  }

  public async run<T>(step: string, work: () => T): Promise<T> {
    const index: number = this.order.indexOf(step);

    if (index === -1) {
      return work();
    }

    await this.gates[index]!.promise;

    const result: T = work();

    this.gates[index + 1]?.open();

    return result;
  }
}

// One raise of the episode to a severity, and what it did.
interface Raise {
  name: string;
  reads: number;
  writes: number;
  newOrderReads: number;
  isRaised?: boolean;
}

/*
 * A raise of `row` to `severityOrder`, its first read and first write each
 * taken in its turn ("Critical reads", "Critical writes"); its later ones
 * run as they come.
 */
function raise(
  row: EpisodeRow,
  severityOrder: number,
  turns: Turns,
): { raise: Raise; done: Promise<boolean> } {
  const name: string = NAMES[severityOrder]!;
  const state: Raise = { name, reads: 0, writes: 0, newOrderReads: 0 };

  const done: Promise<boolean> = EpisodeSeverityRaise.raise({
    episodeId: EPISODE_ID,
    readEpisode: async (): Promise<EpisodeSeverityAsRead | null> => {
      state.reads++;
      return await turns.run(
        state.reads === 1 ? `${name} reads` : `${name} reads again`,
        (): EpisodeSeverityAsRead | null => {
          return row.read();
        },
      );
    },
    readNewSeverityOrder: async (): Promise<number | null> => {
      state.newOrderReads++;
      return severityOrder;
    },
    writeAtVersion: async (version: number): Promise<boolean> => {
      state.writes++;
      return await turns.run(
        state.writes === 1 ? `${name} writes` : `${name} writes again`,
        (): boolean => {
          return row.writeAtVersion(severityOrder, version);
        },
      );
    },
  }).then((isRaised: boolean): boolean => {
    state.isRaised = isRaised;
    return isRaised;
  });

  return { raise: state, done };
}

// Raises of `row` to each of `severityOrders`, at once, their steps in `order`.
async function raiseAtOnce(
  row: EpisodeRow,
  severityOrders: Array<number>,
  order: Array<string>,
): Promise<Array<Raise>> {
  const turns: Turns = new Turns(order);
  const started: Array<{ raise: Raise; done: Promise<boolean> }> =
    severityOrders.map(
      (severityOrder: number): { raise: Raise; done: Promise<boolean> } => {
        return raise(row, severityOrder, turns);
      },
    );

  await Promise.all(
    started.map((one: { done: Promise<boolean> }): Promise<boolean> => {
      return one.done;
    }),
  );

  return started.map((one: { raise: Raise }): Raise => {
    return one.raise;
  });
}

afterEach(() => {
  jest.restoreAllMocks();
  jest.mocked(logger.error).mockClear();
});

describe("EpisodeSeverityRaise.isMoreSevere", () => {
  test.each([
    { newOrder: CRITICAL, currentOrder: MINOR, isMoreSevere: true },
    { newOrder: MAJOR, currentOrder: MINOR, isMoreSevere: true },
    { newOrder: MINOR, currentOrder: MINOR, isMoreSevere: false },
    { newOrder: WARNING, currentOrder: MINOR, isMoreSevere: false },
    // An episode with no severity, or one whose order is not known.
    { newOrder: WARNING, currentOrder: null, isMoreSevere: true },
    // A new severity whose order is not known.
    { newOrder: null, currentOrder: CRITICAL, isMoreSevere: true },
  ])(
    "a severity at $newOrder raises one at $currentOrder: $isMoreSevere",
    (data: {
      newOrder: number | null;
      currentOrder: number | null;
      isMoreSevere: boolean;
    }) => {
      expect(
        EpisodeSeverityRaise.isMoreSevere({
          newOrder: data.newOrder,
          currentOrder: data.currentOrder,
        }),
      ).toBe(data.isMoreSevere);
    },
  );
});

describe("EpisodeSeverityRaise.raise, one at a time", () => {
  test("a more severe one is written, held to the version it read", async () => {
    const row: EpisodeRow = new EpisodeRow(MINOR);
    const versions: Array<number> = [];

    const isRaised: boolean = await EpisodeSeverityRaise.raise({
      episodeId: EPISODE_ID,
      readEpisode: async (): Promise<EpisodeSeverityAsRead | null> => {
        return row.read();
      },
      readNewSeverityOrder: async (): Promise<number | null> => {
        return CRITICAL;
      },
      writeAtVersion: async (version: number): Promise<boolean> => {
        versions.push(version);
        return row.writeAtVersion(CRITICAL, version);
      },
    });

    expect(isRaised).toBe(true);
    expect(row.written).toEqual(["Critical"]);
    expect(versions).toEqual([1]);
  });

  test.each([MINOR, WARNING])(
    "one as severe as the episode's, or less (order %s), writes nothing",
    async (severityOrder: number) => {
      const row: EpisodeRow = new EpisodeRow(MINOR);

      const [state] = await raiseAtOnce(row, [severityOrder], []);

      expect(state!.isRaised).toBe(false);
      expect(state!.writes).toBe(0);
      expect(row.written).toEqual([]);
      expect(row.version).toBe(1);
    },
  );

  test("an episode with no severity takes the new one, without its order being asked", async () => {
    const row: EpisodeRow = new EpisodeRow(null);

    const [state] = await raiseAtOnce(row, [WARNING], []);

    expect(state!.isRaised).toBe(true);
    expect(row.written).toEqual(["Warning"]);
    expect(state!.newOrderReads).toBe(0);
  });

  test("an episode not found is refused, as a raise always refused it", async () => {
    const row: EpisodeRow = new EpisodeRow(MINOR);
    row.isDeleted = true;

    await expect(raiseAtOnce(row, [CRITICAL], [])).rejects.toEqual(
      new BadDataException("Episode not found."),
    );
    expect(row.written).toEqual([]);
  });

  test("an episode read without a version is not raised: its write could not be held to what was compared", async () => {
    const writeAtVersion: Mock<(version: number) => Promise<boolean>> = jest.fn(
      async (): Promise<boolean> => {
        return true;
      },
    );

    await expect(
      EpisodeSeverityRaise.raise({
        episodeId: EPISODE_ID,
        readEpisode: async (): Promise<EpisodeSeverityAsRead | null> => {
          return { severityOrder: MINOR, version: undefined };
        },
        readNewSeverityOrder: async (): Promise<number | null> => {
          return CRITICAL;
        },
        writeAtVersion: writeAtVersion,
      }),
    ).rejects.toEqual(
      new BadDataException(
        "The episode's severity was not raised: its version could not be read.",
      ),
    );
    expect(writeAtVersion).not.toHaveBeenCalled();
  });
});

describe("EpisodeSeverityRaise.raise, two at the same moment (#13647)", () => {
  /*
   * The race the issue names: the less severe raise written last. Before
   * #13647 it wrote over the more severe one and the episode ended below a
   * record it held.
   */
  test.each([
    {
      first: "Critical",
      order: [
        "Critical reads",
        "Major reads",
        "Critical writes",
        "Major writes",
      ],
    },
    {
      first: "Major",
      order: [
        "Major reads",
        "Critical reads",
        "Critical writes",
        "Major writes",
      ],
    },
  ])(
    "$first reads first, the other reads before Critical writes, and Major writes last: the episode ends at Critical, written once",
    async (data: { first: string; order: Array<string> }) => {
      const row: EpisodeRow = new EpisodeRow(MINOR);

      const [critical, major] = await raiseAtOnce(
        row,
        [CRITICAL, MAJOR],
        data.order,
      );

      expect(row.severityOrder).toBe(CRITICAL);
      expect(row.written).toEqual(["Critical"]);
      expect(row.version).toBe(2);

      expect(critical!.isRaised).toBe(true);
      expect(critical!.writes).toBe(1);

      // Major's write landed nothing; it read again, and Critical stood.
      expect(major!.isRaised).toBe(false);
      expect(major!.writes).toBe(1);
      expect(major!.reads).toBe(2);
    },
  );

  /*
   * The more severe written last: it finds Major written since its read,
   * reads again, and raises over it - two raises, each written once, as two
   * in a row are.
   */
  test.each([
    {
      first: "Critical",
      order: [
        "Critical reads",
        "Major reads",
        "Major writes",
        "Critical writes",
      ],
    },
    {
      first: "Major",
      order: [
        "Major reads",
        "Critical reads",
        "Major writes",
        "Critical writes",
      ],
    },
  ])(
    "$first reads first, the other reads before Major writes, and Critical writes last: Critical raises over Major",
    async (data: { first: string; order: Array<string> }) => {
      const row: EpisodeRow = new EpisodeRow(MINOR);

      const [critical, major] = await raiseAtOnce(
        row,
        [CRITICAL, MAJOR],
        data.order,
      );

      expect(row.severityOrder).toBe(CRITICAL);
      expect(row.written).toEqual(["Major", "Critical"]);

      expect(major!.isRaised).toBe(true);
      expect(major!.writes).toBe(1);

      // Its first write landed nothing; over Major, its second did.
      expect(critical!.isRaised).toBe(true);
      expect(critical!.writes).toBe(2);
      expect(critical!.reads).toBe(2);
    },
  );

  test("two as severe as each other at once: one writes, the other finds it as severe and writes nothing more", async () => {
    const row: EpisodeRow = new EpisodeRow(MINOR);

    const raises: Array<Raise> = await raiseAtOnce(
      row,
      [CRITICAL, CRITICAL],
      [],
    );

    expect(row.written).toEqual(["Critical"]);
    expect(
      raises.map((state: Raise): boolean | undefined => {
        return state.isRaised;
      }),
    ).toEqual([true, false]);
  });

  test("the new severity's order is asked once, however many times the raise reads the episode", async () => {
    const row: EpisodeRow = new EpisodeRow(MINOR);

    const [critical] = await raiseAtOnce(
      row,
      [CRITICAL, MAJOR],
      ["Critical reads", "Major reads", "Major writes", "Critical writes"],
    );

    expect(critical!.reads).toBe(2);
    expect(critical!.newOrderReads).toBe(1);
  });
});

describe("EpisodeSeverityRaise.raise, several at the same moment", () => {
  // The orders of the severities written to `row`, in the order written.
  function writtenOrders(row: EpisodeRow): Array<number> {
    return row.written.map((name: string): number => {
      return Number(
        Object.keys(NAMES).find((order: string): boolean => {
          return NAMES[Number(order)] === name;
        }),
      );
    });
  }

  function expectEachMoreSevere(row: EpisodeRow): void {
    const orders: Array<number> = writtenOrders(row);

    for (let index: number = 1; index < orders.length; index++) {
      expect(orders[index]!).toBeLessThan(orders[index - 1]!);
    }
  }

  test("every one reads before any writes, the most severe written first: the episode ends at the most severe, written once", async () => {
    const row: EpisodeRow = new EpisodeRow(WARNING);

    const raises: Array<Raise> = await raiseAtOnce(
      row,
      [MINOR, CRITICAL, MAJOR],
      [
        "Minor reads",
        "Critical reads",
        "Major reads",
        "Critical writes",
        "Major writes",
        "Minor writes",
      ],
    );

    expect(row.severityOrder).toBe(CRITICAL);
    expect(row.written).toEqual(["Critical"]);
    expect(
      raises.map((state: Raise): boolean | undefined => {
        return state.isRaised;
      }),
    ).toEqual([false, true, false]);
  });

  test("every one reads before any writes, the least severe written first: each is written over the one before, each more severe", async () => {
    const row: EpisodeRow = new EpisodeRow(WARNING);

    await raiseAtOnce(
      row,
      [MINOR, CRITICAL, MAJOR],
      [
        "Minor reads",
        "Critical reads",
        "Major reads",
        "Minor writes",
        "Major writes",
        "Critical writes",
      ],
    );

    expect(row.severityOrder).toBe(CRITICAL);
    expect(row.written).toEqual(["Minor", "Major", "Critical"]);
    expectEachMoreSevere(row);
  });

  test("ten at once, read and written as they come: the episode ends at the most severe of them, written once, and each severity written is more severe than the one before", async () => {
    const row: EpisodeRow = new EpisodeRow(WARNING);

    await raiseAtOnce(
      row,
      [
        MINOR,
        MAJOR,
        WARNING,
        CRITICAL,
        MINOR,
        MAJOR,
        CRITICAL,
        MINOR,
        MAJOR,
        WARNING,
      ],
      [],
    );

    expect(row.severityOrder).toBe(CRITICAL);
    expect(
      row.written.filter((name: string): boolean => {
        return name === "Critical";
      }),
    ).toEqual(["Critical"]);
    expectEachMoreSevere(row);
  });
});

describe("EpisodeSeverityRaise.raise, when the episode keeps changing", () => {
  test(`a raise whose write never lands gives up after ${MAX_SEVERITY_RAISE_ATTEMPTS} attempts, logged, and never writes unguarded`, async () => {
    const row: EpisodeRow = new EpisodeRow(MINOR);
    const versions: Array<number> = [];

    const isRaised: boolean = await EpisodeSeverityRaise.raise({
      episodeId: EPISODE_ID,
      readEpisode: async (): Promise<EpisodeSeverityAsRead | null> => {
        const read: EpisodeSeverityAsRead | null = row.read();
        // Something else writes the episode - not its severity - each time.
        row.version++;
        return read;
      },
      readNewSeverityOrder: async (): Promise<number | null> => {
        return CRITICAL;
      },
      writeAtVersion: async (version: number): Promise<boolean> => {
        versions.push(version);
        return row.writeAtVersion(CRITICAL, version);
      },
    });

    expect(isRaised).toBe(false);
    expect(row.written).toEqual([]);
    expect(versions).toHaveLength(MAX_SEVERITY_RAISE_ATTEMPTS);
    expect(jest.mocked(logger.error)).toHaveBeenCalledWith(
      `The episode's severity was not raised: it was written by something else each of the ${MAX_SEVERITY_RAISE_ATTEMPTS} times this raise was about to write it.`,
      { episodeId: EPISODE_ID.toString() },
    );
  });

  test("an episode deleted after a write that landed nothing is not raised, and nothing is refused", async () => {
    const row: EpisodeRow = new EpisodeRow(MINOR);
    let writes: number = 0;

    const isRaised: boolean = await EpisodeSeverityRaise.raise({
      episodeId: EPISODE_ID,
      readEpisode: async (): Promise<EpisodeSeverityAsRead | null> => {
        return row.read();
      },
      readNewSeverityOrder: async (): Promise<number | null> => {
        return CRITICAL;
      },
      writeAtVersion: async (): Promise<boolean> => {
        writes++;
        // Deleted between its read and its write.
        row.isDeleted = true;
        return false;
      },
    });

    expect(isRaised).toBe(false);
    expect(writes).toBe(1);
    expect(row.written).toEqual([]);
  });
});
