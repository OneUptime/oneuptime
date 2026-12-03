import SnmpTrapForwarder, {
  MAX_SNMP_TRAPS_WAITING_TO_FORWARD,
  SNMP_TRAP_BATCH_MAX_TRAPS,
  SNMP_TRAP_BATCH_MAX_WAIT_MS,
  SNMP_TRAP_BATCH_ROUTE_RETRY_AFTER_MS,
  SnmpTrapBatchAnswer,
} from "../../../Utils/Snmp/SnmpTrapForwarder";
import SnmpTrap from "Common/Types/Monitor/SnmpMonitor/SnmpTrap";
import logger from "Common/Server/Utils/Logger";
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
 * THE TRAPS A PROBE TAKES, ON THEIR WAY TO ONEUPTIME IN BATCHES (#12315).
 *
 * Every trap used to be a request of its own, 300 a minute from a probe
 * that hears a storm. These hold the forwarder to the issue's terms - at
 * 300 traps a minute no more than 60 requests a minute, a sender's traps in
 * order, a second at most added to a trap's way - and to what it does when
 * OneUptime is slow, refuses a batch, or is older than the probe.
 *
 * OneUptime is scripted here (ScriptedOneUptime): it answers each request
 * after answerInMs, on the fake clock, which the tests move.
 */

const SOURCE_A: string = "10.0.0.1";
const SOURCE_B: string = "10.0.0.2";

// A trap whose OID says which it is: "<source>#<sequence>".
function trap(sequence: number, source: string = SOURCE_A): SnmpTrap {
  return {
    sourceIpAddress: source,
    trapOid: `1.3.6.1.4.1.9.9.41.2.0.${sequence}`,
    snmpVersion: "v2c",
    community: "public",
    receivedAt: new Date(),
    varbinds: [],
  };
}

function nameOf(sent: SnmpTrap): string {
  return `${sent.sourceIpAddress}#${sent.trapOid.split(".").pop()}`;
}

function names(
  sequences: Array<number>,
  source: string = SOURCE_A,
): Array<string> {
  return sequences.map((sequence: number): string => {
    return `${source}#${sequence}`;
  });
}

function range(from: number, to: number): Array<number> {
  return Array.from(
    { length: to - from + 1 },
    (_value: unknown, index: number) => {
      return from + index;
    },
  );
}

interface SentRequest {
  route: "batch" | "one";
  traps: Array<string>;
  sentAtMs: number;
}

class ScriptedOneUptime {
  public readonly requests: Array<SentRequest> = [];
  public answerInMs: number = 50;
  public mostOutAtOnce: number = 0;
  // What OneUptime makes of a batch: taken, no such route, or an error.
  public answerBatch: (traps: Array<SnmpTrap>) => SnmpTrapBatchAnswer | Error =
    (): SnmpTrapBatchAnswer => {
      return SnmpTrapBatchAnswer.Taken;
    };
  public answerOne: (sent: SnmpTrap) => Error | null = (): null => {
    return null;
  };
  // While set, nothing is answered until it is released.
  public hold: Promise<void> | null = null;

  private out: number = 0;

  public readonly sendBatch: (
    traps: Array<SnmpTrap>,
  ) => Promise<SnmpTrapBatchAnswer> = async (
    traps: Array<SnmpTrap>,
  ): Promise<SnmpTrapBatchAnswer> => {
    await this.receive("batch", traps);

    const answer: SnmpTrapBatchAnswer | Error = this.answerBatch(traps);

    if (answer instanceof Error) {
      throw answer;
    }

    return answer;
  };

  public readonly sendOne: (sent: SnmpTrap) => Promise<void> = async (
    sent: SnmpTrap,
  ): Promise<void> => {
    await this.receive("one", [sent]);

    const error: Error | null = this.answerOne(sent);

    if (error) {
      throw error;
    }
  };

  public requestsBefore(ms: number): Array<SentRequest> {
    return this.requests.filter((request: SentRequest): boolean => {
      return request.sentAtMs < ms;
    });
  }

  private async receive(
    route: "batch" | "one",
    traps: Array<SnmpTrap>,
  ): Promise<void> {
    this.requests.push({
      route: route,
      traps: traps.map(nameOf),
      sentAtMs: Date.now(),
    });
    this.out++;
    this.mostOutAtOnce = Math.max(this.mostOutAtOnce, this.out);

    try {
      await new Promise<void>((resolve: () => void) => {
        setTimeout(resolve, this.answerInMs);
      });

      if (this.hold) {
        await this.hold;
      }
    } finally {
      this.out--;
    }
  }
}

let oneUptime: ScriptedOneUptime;
/*
 * How far the system clock was set back: the process's monotonic clock, the
 * forwarder's, was not.
 */
let clockSetBackByMs: number;
let warnSpy: SpyInstance<typeof logger.warn>;
let errorSpy: SpyInstance<typeof logger.error>;
// When each trap was handed to the forwarder, by name.
let takenAtMs: Map<string, number>;

function forwarder(
  options: {
    maxTraps?: number;
    maxWaiting?: number;
  } = {},
): SnmpTrapForwarder {
  return new SnmpTrapForwarder({
    sendBatch: oneUptime.sendBatch,
    sendOne: oneUptime.sendOne,
    ...options,
  });
}

function add(to: SnmpTrapForwarder, sent: SnmpTrap): void {
  takenAtMs.set(nameOf(sent), Date.now());
  to.add(sent);
}

// Lets what the fake clock settled run: answers, and the sends after them.
async function settle(): Promise<void> {
  for (let turn: number = 0; turn < 30; turn++) {
    await Promise.resolve();
  }
}

/*
 * Moves the fake clock, ten milliseconds at a time, settling in between.
 * This package's Jest has no advanceTimersByTimeAsync.
 */
async function advance(ms: number): Promise<void> {
  const until: number = Date.now() + ms;

  while (Date.now() < until) {
    jest.advanceTimersByTime(Math.min(10, until - Date.now()));
    await settle();
  }
}

// The traps sent, every request's in the order sent.
function sentTraps(): Array<string> {
  return oneUptime.requests.flatMap((request: SentRequest): Array<string> => {
    return request.traps;
  });
}

// How long each trap waited before the request that carried it was sent.
function waitsInMs(): Array<number> {
  return oneUptime.requests.flatMap((request: SentRequest): Array<number> => {
    return request.traps.map((name: string): number => {
      return request.sentAtMs - (takenAtMs.get(name) as number);
    });
  });
}

// A storm at `perMinute`, evenly spaced, for a minute; then time to send it all.
async function storm(
  to: SnmpTrapForwarder,
  perMinute: number,
  sources: Array<string> = [SOURCE_A],
): Promise<Array<string>> {
  const spacingMs: number = 60000 / perMinute;
  const taken: Array<string> = [];

  for (let index: number = 0; index < perMinute; index++) {
    const sent: SnmpTrap = trap(
      index + 1,
      sources[index % sources.length] as string,
    );
    taken.push(nameOf(sent));
    add(to, sent);
    await advance(spacingMs);
  }

  await advance(5000);

  return taken;
}

beforeEach(() => {
  // This Jest cannot replace Node's performance: its now() is spied on instead.
  jest.useFakeTimers({ doNotFake: ["performance"] });
  clockSetBackByMs = 0;
  // The forwarder's clock moves with the fake one, and only forward.
  jest.spyOn(performance, "now").mockImplementation((): number => {
    return Date.now() + clockSetBackByMs;
  });
  oneUptime = new ScriptedOneUptime();
  takenAtMs = new Map<string, number>();
  warnSpy = jest.spyOn(logger, "warn").mockImplementation(() => {
    return logger;
  });
  errorSpy = jest.spyOn(logger, "error").mockImplementation(() => {
    return logger;
  });
});

afterEach(() => {
  jest.useRealTimers();
  jest.restoreAllMocks();
});

describe("a trap storm at the receiver's rate limit, 300 traps a minute", () => {
  test("goes in no more than 60 requests a minute, every trap once, in the order taken", async () => {
    const startedAtMs: number = Date.now();
    const taken: Array<string> = await storm(forwarder(), 300);

    /*
     * A request a second at most: a batch that is not full takes every trap
     * waiting, so the next one's oldest came after it, and waits its second.
     */
    const inTheMinute: Array<SentRequest> = oneUptime.requestsBefore(
      startedAtMs + 60000,
    );
    expect(inTheMinute.length).toBeLessThanOrEqual(60);
    expect(inTheMinute.length).toBeGreaterThanOrEqual(40);

    expect(sentTraps()).toEqual(taken);
    expect(
      oneUptime.requests.every((request: SentRequest): boolean => {
        return request.route === "batch";
      }),
    ).toBe(true);
  });

  test("still no more than 60 when OneUptime takes longer to answer than traps take to come", async () => {
    // 300 ms to answer, a trap every 200 ms: traps keep arriving while a batch is out.
    oneUptime.answerInMs = 300;
    const startedAtMs: number = Date.now();

    const taken: Array<string> = await storm(forwarder(), 300);

    expect(
      oneUptime.requestsBefore(startedAtMs + 60000).length,
    ).toBeLessThanOrEqual(60);
    expect(sentTraps()).toEqual(taken);
  });

  test("adds no more than a second to any trap's way", async () => {
    await storm(forwarder(), 300);

    expect(waitsInMs()).toHaveLength(300);
    expect(Math.max(...waitsInMs())).toBeLessThanOrEqual(
      SNMP_TRAP_BATCH_MAX_WAIT_MS,
    );
  });

  test("adds no more than a second when OneUptime is slower than the traps come, either", async () => {
    oneUptime.answerInMs = 300;

    await storm(forwarder(), 300);

    expect(Math.max(...waitsInMs())).toBeLessThanOrEqual(
      SNMP_TRAP_BATCH_MAX_WAIT_MS,
    );
  });

  test("keeps each sender's traps in order, and has one batch out at a time", async () => {
    oneUptime.answerInMs = 300;

    const taken: Array<string> = await storm(forwarder(), 300, [
      SOURCE_A,
      SOURCE_B,
    ]);

    for (const source of [SOURCE_A, SOURCE_B]) {
      const ofSource: (name: string) => boolean = (name: string): boolean => {
        return name.startsWith(`${source}#`);
      };

      expect(sentTraps().filter(ofSource)).toEqual(taken.filter(ofSource));
    }

    expect(oneUptime.mostOutAtOnce).toBe(1);
  });

  test("300 traps at once go in six full batches, one after another, without waiting out a second", async () => {
    const to: SnmpTrapForwarder = forwarder();

    for (let sequence: number = 1; sequence <= 300; sequence++) {
      add(to, trap(sequence));
    }

    await advance(6 * oneUptime.answerInMs);

    expect(
      oneUptime.requests.map((request: SentRequest): number => {
        return request.traps.length;
      }),
    ).toEqual([50, 50, 50, 50, 50, 50]);
    expect(sentTraps()).toEqual(names(range(1, 300)));
    expect(oneUptime.mostOutAtOnce).toBe(1);
    expect(Math.max(...waitsInMs())).toBeLessThan(SNMP_TRAP_BATCH_MAX_WAIT_MS);
  });
});

describe("when a batch goes", () => {
  test("a trap alone waits out its second, then goes", async () => {
    const to: SnmpTrapForwarder = forwarder();

    add(to, trap(1));
    await advance(SNMP_TRAP_BATCH_MAX_WAIT_MS - 10);
    expect(oneUptime.requests).toHaveLength(0);

    await advance(10);
    expect(oneUptime.requests).toEqual([
      { route: "batch", traps: names([1]), sentAtMs: expect.any(Number) },
    ]);
    expect(waitsInMs()).toEqual([SNMP_TRAP_BATCH_MAX_WAIT_MS]);
  });

  test("traps taken within the second go together, with the first", async () => {
    const to: SnmpTrapForwarder = forwarder();

    add(to, trap(1));
    await advance(300);
    add(to, trap(2));
    await advance(300);
    add(to, trap(3));
    await advance(400);

    expect(oneUptime.requests).toHaveLength(1);
    expect(sentTraps()).toEqual(names([1, 2, 3]));
    expect(waitsInMs()).toEqual([1000, 700, 400]);
  });

  test(`a full batch of ${SNMP_TRAP_BATCH_MAX_TRAPS} goes at once`, async () => {
    const to: SnmpTrapForwarder = forwarder();

    for (
      let sequence: number = 1;
      sequence < SNMP_TRAP_BATCH_MAX_TRAPS;
      sequence++
    ) {
      add(to, trap(sequence));
    }

    expect(oneUptime.requests).toHaveLength(0);

    add(to, trap(SNMP_TRAP_BATCH_MAX_TRAPS));

    expect(oneUptime.requests).toHaveLength(1);
    expect(oneUptime.requests[0]!.traps).toHaveLength(
      SNMP_TRAP_BATCH_MAX_TRAPS,
    );
    expect(Math.max(...waitsInMs())).toBe(0);
  });

  test("a trap taken while a batch is out goes when its own second is up, not as soon as the batch is answered", async () => {
    const to: SnmpTrapForwarder = forwarder();

    add(to, trap(1));
    await advance(1000); // Batch [1] out, answered 50 ms later.
    add(to, trap(2)); // Taken while it is out.
    await advance(500);

    expect(oneUptime.requests).toHaveLength(1);

    await advance(500);

    expect(sentTraps()).toEqual(names([1, 2]));
    expect(waitsInMs()).toEqual([1000, 1000]);
  });

  test("a trap whose second ran out while the batch before it was out goes as soon as that batch is answered", async () => {
    oneUptime.answerInMs = 1500;
    const to: SnmpTrapForwarder = forwarder();

    add(to, trap(1));
    await advance(1000); // Batch [1] out until 2500.
    await advance(100);
    add(to, trap(2)); // At 1100: due at 2100, while [1] is still out.
    await advance(100);
    add(to, trap(3)); // At 1200.

    await advance(1200); // 2400: still out.
    expect(oneUptime.requests).toHaveLength(1);

    await advance(100); // 2500: answered; [2, 3] go at once.
    expect(oneUptime.requests).toHaveLength(2);
    expect(oneUptime.requests[1]!.traps).toEqual(names([2, 3]));
    // Behind a batch OneUptime took 1.5 seconds over: the wait is OneUptime's.
    expect(waitsInMs()).toEqual([1000, 1400, 1300]);
    expect(oneUptime.mostOutAtOnce).toBe(1);
  });

  test("flush sends what waits at once, and resolves once OneUptime answered", async () => {
    const to: SnmpTrapForwarder = forwarder();

    add(to, trap(1));
    add(to, trap(2));

    let flushed: boolean = false;
    const flushing: Promise<void> = to.flush().then(() => {
      flushed = true;
    });

    expect(sentTraps()).toEqual(names([1, 2]));
    expect(flushed).toBe(false);

    await advance(oneUptime.answerInMs);
    await flushing;

    expect(flushed).toBe(true);
    expect(to.getWaitingCount()).toBe(0);
  });

  test("flush while a batch is out sends after it, not beside it", async () => {
    const to: SnmpTrapForwarder = forwarder({ maxTraps: 2 });

    add(to, trap(1));
    add(to, trap(2)); // Full: out at once.
    add(to, trap(3));

    const flushing: Promise<void> = to.flush();
    await advance(2 * oneUptime.answerInMs);
    await flushing;

    expect(oneUptime.mostOutAtOnce).toBe(1);
    expect(
      oneUptime.requests.map((request: SentRequest): Array<string> => {
        return request.traps;
      }),
    ).toEqual([names([1, 2]), names([3])]);
  });

  test("flush also sends what is taken while it waits for an answer", async () => {
    const to: SnmpTrapForwarder = forwarder({ maxTraps: 2 });

    add(to, trap(1));
    const flushing: Promise<void> = to.flush();
    add(to, trap(2));
    add(to, trap(3));
    add(to, trap(4));

    await advance(3 * oneUptime.answerInMs);
    await flushing;

    expect(
      oneUptime.requests.map((request: SentRequest): Array<string> => {
        return request.traps;
      }),
    ).toEqual([names([1]), names([2, 3]), names([4])]);
  });
});

describe("when OneUptime does not take a batch", () => {
  test("the batch is logged and let go, not sent again, and the next batch goes in its turn", async () => {
    oneUptime.answerBatch = (
      traps: Array<SnmpTrap>,
    ): SnmpTrapBatchAnswer | Error => {
      return traps.some((sent: SnmpTrap): boolean => {
        return nameOf(sent) === `${SOURCE_A}#2`;
      })
        ? new Error(
            "OneUptime did not record a batch of 2 trap(s): it answered HTTP 503.",
          )
        : SnmpTrapBatchAnswer.Taken;
    };
    const to: SnmpTrapForwarder = forwarder({ maxTraps: 2 });

    for (let sequence: number = 1; sequence <= 6; sequence++) {
      add(to, trap(sequence));
    }

    await advance(1000);

    expect(sentTraps()).toEqual(names(range(1, 6)));
    expect(oneUptime.requests).toHaveLength(3);
    expect(errorSpy).toHaveBeenCalledTimes(1);
    expect(String(errorSpy.mock.calls[0]![0])).toBe(
      "SNMP trap forward failed: Error: OneUptime did not record a batch of 2 trap(s): it answered HTTP 503.",
    );
  });

  test("a sender's traps after a lost batch still arrive in order", async () => {
    let batches: number = 0;
    oneUptime.answerBatch = (): SnmpTrapBatchAnswer | Error => {
      batches++;
      return batches === 2
        ? new Error("timeout of 30000ms exceeded")
        : SnmpTrapBatchAnswer.Taken;
    };
    const to: SnmpTrapForwarder = forwarder({ maxTraps: 3 });

    for (let sequence: number = 1; sequence <= 9; sequence++) {
      add(to, trap(sequence, sequence % 2 === 0 ? SOURCE_B : SOURCE_A));
    }

    await advance(1000);

    const taken: Array<string> = oneUptime.requests
      .filter((_request: SentRequest, index: number): boolean => {
        return index !== 1;
      })
      .flatMap((request: SentRequest): Array<string> => {
        return request.traps;
      });

    expect(taken).toEqual([
      `${SOURCE_A}#1`,
      `${SOURCE_B}#2`,
      `${SOURCE_A}#3`,
      `${SOURCE_A}#7`,
      `${SOURCE_B}#8`,
      `${SOURCE_A}#9`,
    ]);
  });
});

describe("a OneUptime older than the probe, with no batch route", () => {
  beforeEach(() => {
    oneUptime.answerBatch = (): SnmpTrapBatchAnswer => {
      return SnmpTrapBatchAnswer.NoBatchRoute;
    };
  });

  test("gets the batch's traps one at a time, in order, and the warning once", async () => {
    const to: SnmpTrapForwarder = forwarder();

    add(to, trap(1));
    add(to, trap(2, SOURCE_B));
    add(to, trap(3));
    await advance(1500);

    expect(
      oneUptime.requests.map((request: SentRequest): string => {
        return `${request.route} ${request.traps.join(",")}`;
      }),
    ).toEqual([
      `batch ${SOURCE_A}#1,${SOURCE_B}#2,${SOURCE_A}#3`,
      `one ${SOURCE_A}#1`,
      `one ${SOURCE_B}#2`,
      `one ${SOURCE_A}#3`,
    ]);
    expect(oneUptime.mostOutAtOnce).toBe(1);
    expect(warnSpy).toHaveBeenCalledTimes(1);
    expect(String(warnSpy.mock.calls[0]![0])).toContain(
      "Traps are sent one at a time for the next 5 minutes.",
    );
  });

  test("is not asked for the batch route again for five minutes, then is", async () => {
    const to: SnmpTrapForwarder = forwarder();

    add(to, trap(1));
    await advance(1500);

    add(to, trap(2));
    await advance(1500);

    expect(
      oneUptime.requests.map((request: SentRequest): string => {
        return request.route;
      }),
    ).toEqual(["batch", "one", "one"]);

    await advance(SNMP_TRAP_BATCH_ROUTE_RETRY_AFTER_MS);
    oneUptime.answerBatch = (): SnmpTrapBatchAnswer => {
      return SnmpTrapBatchAnswer.Taken;
    };

    add(to, trap(3));
    await advance(1500);

    expect(oneUptime.requests[3]).toEqual({
      route: "batch",
      traps: names([3]),
      sentAtMs: expect.any(Number),
    });
    expect(oneUptime.requests).toHaveLength(4);
  });

  test("a trap it refuses is logged, and the rest of the batch still goes", async () => {
    oneUptime.answerOne = (sent: SnmpTrap): Error | null => {
      return nameOf(sent) === `${SOURCE_A}#2`
        ? new Error("OneUptime did not record the trap: it answered HTTP 503.")
        : null;
    };
    const to: SnmpTrapForwarder = forwarder();

    add(to, trap(1));
    add(to, trap(2));
    add(to, trap(3));
    await advance(1500);

    expect(
      oneUptime.requests
        .filter((request: SentRequest): boolean => {
          return request.route === "one";
        })
        .flatMap((request: SentRequest): Array<string> => {
          return request.traps;
        }),
    ).toEqual(names([1, 2, 3]));
    expect(errorSpy).toHaveBeenCalledTimes(1);
    expect(String(errorSpy.mock.calls[0]![0])).toContain(
      "SNMP trap forward failed: Error: OneUptime did not record the trap",
    );
  });
});

describe("while OneUptime is slow to answer", () => {
  test("no more than maxWaiting traps wait: the oldest are let go, and counted once in the log", async () => {
    let release: () => void = (): void => {};
    oneUptime.hold = new Promise<void>((resolve: () => void) => {
      release = resolve;
    });
    const to: SnmpTrapForwarder = forwarder({ maxTraps: 50, maxWaiting: 100 });

    for (let sequence: number = 1; sequence <= 300; sequence++) {
      add(to, trap(sequence));
    }

    // The first 50 are out; of the 250 after them the newest 100 wait.
    expect(oneUptime.requests).toHaveLength(1);
    expect(to.getWaitingCount()).toBe(100);

    oneUptime.hold = null;
    release();
    await advance(1000);

    expect(sentTraps()).toEqual([
      ...names(range(1, 50)),
      ...names(range(201, 300)),
    ]);
    expect(warnSpy).toHaveBeenCalledTimes(1);
    expect(String(warnSpy.mock.calls[0]![0])).toBe(
      "SNMP trap receiver: more than 100 traps were waiting for OneUptime, so the oldest 150 were not forwarded.",
    );
  });

  test("traps keep their order behind a batch OneUptime is slow over", async () => {
    oneUptime.answerInMs = 5000;
    const to: SnmpTrapForwarder = forwarder();

    for (let sequence: number = 1; sequence <= 20; sequence++) {
      add(to, trap(sequence, sequence % 3 === 0 ? SOURCE_B : SOURCE_A));
      await advance(250);
    }

    await advance(20000);

    expect(sentTraps()).toEqual(
      range(1, 20).map((sequence: number): string => {
        return `${sequence % 3 === 0 ? SOURCE_B : SOURCE_A}#${sequence}`;
      }),
    );
    expect(oneUptime.mostOutAtOnce).toBe(1);
  });
});

describe("its bounds", () => {
  test(`waits for ${MAX_SNMP_TRAPS_WAITING_TO_FORWARD} traps by default, and never fewer than a batch`, () => {
    const byDefault: SnmpTrapForwarder = forwarder();
    const tooFew: SnmpTrapForwarder = forwarder({
      maxTraps: 10,
      maxWaiting: 3,
    });

    // No time passes: each one's first batch stays out.
    for (let sequence: number = 1; sequence <= 5000; sequence++) {
      byDefault.add(trap(sequence));
      tooFew.add(trap(sequence));
    }

    // One batch out from each; the rest wait up to the bound.
    expect(byDefault.getWaitingCount()).toBe(MAX_SNMP_TRAPS_WAITING_TO_FORWARD);
    expect(tooFew.getWaitingCount()).toBe(10);
  });
});

describe("its clock", () => {
  test("a wall clock set back an hour holds no trap back: the batch still goes a second after its oldest trap", async () => {
    const to: SnmpTrapForwarder = forwarder();

    add(to, trap(1));
    await advance(500);

    // NTP steps the system clock back an hour; the monotonic clock goes on.
    jest.setSystemTime(Date.now() - 60 * 60 * 1000);
    clockSetBackByMs += 60 * 60 * 1000;

    add(to, trap(2));
    await advance(500);

    expect(sentTraps()).toEqual(names([1, 2]));
  });
});
