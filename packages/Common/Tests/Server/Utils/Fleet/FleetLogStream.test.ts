import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { Mock, SpyInstance } from "jest-mock";
import ConfigLogLevel from "../../../../Server/Types/ConfigLogLevel";
import {
  FLEET_LOG_FLUSH_EVERY_MS,
  FLEET_LOG_MAX_PENDING_LINES,
  FLEET_LOG_MAX_PENDING_RAISED_LINES,
  FLEET_LOG_RAISED_STREAM_MAX_LENGTH,
  FLEET_LOG_REPLICAS_KEY,
  FLEET_LOG_STREAM_MAX_LENGTH,
  FLEET_LOG_WRITE_TIMEOUT_MS,
  FleetLogClient,
  FleetLogPipeline,
  FleetLogStream,
  fleetLogStreamKey,
  previousStreamId,
} from "../../../../Server/Utils/Fleet/FleetLogStream";
import GracefulShutdown, {
  ShutdownPriority,
} from "../../../../Server/Utils/GracefulShutdown";
import logger, {
  RecentLogEntry,
  RecentLogListener,
} from "../../../../Server/Utils/Logger";
import {
  DEFAULT_FLEET_LOG_QUERY,
  FLEET_LOG_KEPT_FOR_MS,
  FleetLogAnswer,
  FleetLogLevelFilter,
  FleetLogQuery,
  FleetLogRecord,
  FleetLogSource,
} from "../../../../Types/Fleet/FleetLog";
import { FleetRole } from "../../../../Types/Fleet/FleetRole";

/*
 * EVERY ONEUPTIME PROCESS'S WARNINGS AND ERRORS, KEPT IN VALKEY FOR A DAY
 * (#12827), against a Valkey of the test's own that answers as Valkey does.
 *
 * A worker's error is in Valkey within a flush (seconds), under its role
 * and its pod's name, with its reference and its stack; a restart of the
 * app pod loses none of it, since it is kept in Valkey, not in the pod.
 * When Valkey cannot be reached, logging never waits for it: lines are
 * held, the process says so once, and a reader gets the lines of the
 * process that answered, said to be only those.
 */

const NOW_MS: number = Date.parse("2026-12-04T12:00:00.000Z");
const WORKER_POD: string = "oneuptime-worker-7d9f8-abcde";

type Reply = [Error | null, unknown];
type StreamEntry = [string, Array<string>];
type Line = Record<string, unknown>;

// A stream id's time and sequence: an id without one is the first of its time, or the last as an end.
const idParts: (id: string, isEnd: boolean) => [number, number] = (
  id: string,
  isEnd: boolean,
): [number, number] => {
  const [ms, seq] = id.split("-");

  return [
    Number(ms),
    seq === undefined ? (isEnd ? Number.MAX_VALUE : 0) : Number(seq),
  ];
};

const compareIds: (
  left: [number, number],
  right: [number, number],
) => number = (left: [number, number], right: [number, number]): number => {
  return left[0] !== right[0] ? left[0] - right[0] : left[1] - right[1];
};

/*
 * Valkey, as the stream uses it: streams with their ids, capped by MAXLEN,
 * read backwards by XREVRANGE a page at a time, the replicas' hash and
 * the keys' lives - and its failures, when a test asks for them.
 */
class FakeValkey implements FleetLogClient {
  public readonly streams: Map<string, Array<StreamEntry>> = new Map();
  public readonly replicas: Record<string, string> = {};
  public readonly expiries: Map<string, number> = new Map();
  public readonly xadds: Array<Array<string | number>> = [];
  public readonly xtrims: Array<Array<string | number>> = [];
  public readonly reads: Array<string> = [];
  public readonly forgotten: Array<string> = [];
  public execs: number = 0;
  // Each command of a kind answers this error, as Valkey answers a refused one.
  public readonly failing: Partial<Record<"xadd" | "xtrim", Error>> = {};
  public readError: Error | null = null;
  // A pipeline that is never answered.
  public hangs: boolean = false;

  public constructor(private readonly now: () => number) {}

  // A line as a process kept it at `ms`: its id.
  public append(key: string, ms: number, value: string): string {
    const entries: Array<StreamEntry> = this.entriesOf(key);
    const last: StreamEntry | undefined = entries[entries.length - 1];
    const lastParts: [number, number] | null = last
      ? idParts(last[0], false)
      : null;
    const id: string =
      lastParts && lastParts[0] >= ms
        ? `${lastParts[0]}-${lastParts[1] + 1}`
        : `${ms}-0`;

    entries.push([id, ["line", value]]);

    return id;
  }

  public linesOf(key: string): Array<Line> {
    return this.entriesOf(key).map((entry: StreamEntry): Line => {
      return JSON.parse(entry[1][1]!) as Line;
    });
  }

  public messagesOf(key: string): Array<unknown> {
    return this.linesOf(key).map((line: Line): unknown => {
      return line["message"];
    });
  }

  public pipeline(): FleetLogPipeline {
    const replies: Array<() => Reply> = [];
    const pipeline: FleetLogPipeline = {
      xadd: (key: string, ...args: Array<string | number>): unknown => {
        replies.push((): Reply => {
          return this.xadd(key, args);
        });
        return pipeline;
      },
      xtrim: (key: string, ...args: Array<string | number>): unknown => {
        replies.push((): Reply => {
          this.xtrims.push([key, ...args]);
          return this.failing.xtrim ? [this.failing.xtrim, null] : [null, 0];
        });
        return pipeline;
      },
      expire: (key: string, seconds: number): unknown => {
        replies.push((): Reply => {
          this.expiries.set(key, seconds);
          return [null, 1];
        });
        return pipeline;
      },
      hset: (key: string, field: string, value: string): unknown => {
        replies.push((): Reply => {
          expect(key).toBe(FLEET_LOG_REPLICAS_KEY);
          this.replicas[field] = value;
          return [null, 1];
        });
        return pipeline;
      },
      exec: (): Promise<Array<Reply> | null> => {
        this.execs++;

        if (this.hangs) {
          return new Promise<Array<Reply> | null>((): void => {});
        }

        return Promise.resolve(
          replies.map((reply: () => Reply): Reply => {
            return reply();
          }),
        );
      },
    };

    return pipeline;
  }

  public async xrevrange(
    key: string,
    end: string,
    start: string,
    _countToken: "COUNT",
    count: number,
  ): Promise<Array<StreamEntry>> {
    this.reads.push(key);

    if (this.readError) {
      throw this.readError;
    }

    const from: [number, number] = idParts(start, false);
    const to: [number, number] | null = end === "+" ? null : idParts(end, true);

    return this.entriesOf(key)
      .filter((entry: StreamEntry): boolean => {
        const at: [number, number] = idParts(entry[0], false);

        return compareIds(at, from) >= 0 && (!to || compareIds(at, to) <= 0);
      })
      .reverse()
      .slice(0, count);
  }

  public async hgetall(key: string): Promise<Record<string, string> | null> {
    expect(key).toBe(FLEET_LOG_REPLICAS_KEY);

    return { ...this.replicas };
  }

  public async hdel(key: string, ...fields: Array<string>): Promise<unknown> {
    expect(key).toBe(FLEET_LOG_REPLICAS_KEY);

    for (const field of fields) {
      delete this.replicas[field];
      this.forgotten.push(field);
    }

    return fields.length;
  }

  private xadd(key: string, args: Array<string | number>): Reply {
    this.xadds.push([key, ...args]);

    if (this.failing.xadd) {
      return [this.failing.xadd, null];
    }

    // MAXLEN ~ <most> * line <value>
    const id: string = this.append(key, this.now(), String(args[5]));
    const entries: Array<StreamEntry> = this.entriesOf(key);
    const most: number = Number(args[2]);

    if (entries.length > most) {
      entries.splice(0, entries.length - most);
    }

    return [null, id];
  }

  private entriesOf(key: string): Array<StreamEntry> {
    let entries: Array<StreamEntry> | undefined = this.streams.get(key);

    if (!entries) {
      entries = [];
      this.streams.set(key, entries);
    }

    return entries;
  }
}

const entry: (patch?: Partial<RecentLogEntry>) => RecentLogEntry = (
  patch?: Partial<RecentLogEntry>,
): RecentLogEntry => {
  return {
    time: "2026-12-04T11:59:58.000Z",
    level: "ERROR",
    message: "Could not send the SMS for incident 42",
    reference: "1a2b3c4d",
    stack: "Error: Twilio answered 503\n    at send (Sms.ts:10:5)",
    ...patch,
  };
};

// A line a process kept in its role's stream `agoMs` before now.
const keepLine: (data: {
  valkey: FakeValkey;
  role: FleetRole;
  agoMs: number;
  line?: Line;
  isRaised?: boolean;
}) => void = (data: {
  valkey: FakeValkey;
  role: FleetRole;
  agoMs: number;
  line?: Line;
  isRaised?: boolean;
}): void => {
  const ms: number = NOW_MS - data.agoMs;

  data.valkey.append(
    fleetLogStreamKey(data.role, Boolean(data.isRaised)),
    ms,
    JSON.stringify({
      time: new Date(ms).toISOString(),
      level: "ERROR",
      role: data.role,
      replica: `oneuptime-${data.role}-1`,
      reference: null,
      message: `a ${data.role} line`,
      stack: null,
      ...data.line,
    }),
  );
};

const messagesOf: (answer: FleetLogAnswer) => Array<string> = (
  answer: FleetLogAnswer,
): Array<string> => {
  return answer.records.map((record: FleetLogRecord): string => {
    return record.message;
  });
};

const query: (patch?: Partial<FleetLogQuery>) => FleetLogQuery = (
  patch?: Partial<FleetLogQuery>,
): FleetLogQuery => {
  return { ...DEFAULT_FLEET_LOG_QUERY, ...patch };
};

const now: () => number = (): number => {
  return NOW_MS;
};

// Let what was scheduled and not awaited run.
const settle: () => Promise<void> = async (): Promise<void> => {
  await new Promise<void>((resolve: () => void): void => {
    setTimeout(resolve, 0);
  });
};

let listenerSpy: SpyInstance<typeof logger.setRecentLogListener>;
let warnSpy: SpyInstance<typeof logger.warn>;
let started: Array<FleetLogStream> = [];

// A stream started as `role`'s process on `replica`, stopped after the test.
const startStream: (data: {
  client: () => FleetLogClient | null;
  role?: FleetRole;
  replica?: string;
}) => FleetLogStream = (data: {
  client: () => FleetLogClient | null;
  role?: FleetRole;
  replica?: string;
}): FleetLogStream => {
  const stream: FleetLogStream = new FleetLogStream(data.client, now);

  stream.start({
    role: data.role || FleetRole.Worker,
    replica: data.replica || WORKER_POD,
  });
  started.push(stream);

  return stream;
};

// What start() told the logger to hand each line to.
const listener: () => RecentLogListener = (): RecentLogListener => {
  const calls: Array<Parameters<typeof logger.setRecentLogListener>> =
    listenerSpy.mock.calls.filter(
      (call: Parameters<typeof logger.setRecentLogListener>): boolean => {
        return call[0] !== null;
      },
    );

  return calls[calls.length - 1]![0]!;
};

beforeEach((): void => {
  started = [];
  listenerSpy = jest
    .spyOn(logger, "setRecentLogListener")
    .mockImplementation((): void => {});
  warnSpy = jest.spyOn(logger, "warn").mockImplementation((): void => {});
  jest.spyOn(logger, "debug").mockImplementation((): void => {});
  jest.spyOn(logger, "getRecentLogs").mockReturnValue([]);
  jest
    .spyOn(logger, "getConfiguredLogLevel")
    .mockReturnValue(ConfigLogLevel.INFO);
  jest.spyOn(logger, "getLogLevel").mockReturnValue(ConfigLogLevel.INFO);
  jest
    .spyOn(GracefulShutdown, "registerHandler")
    .mockImplementation((): void => {});
});

afterEach(async (): Promise<void> => {
  for (const stream of started) {
    await stream.stop();
  }

  jest.useRealTimers();
  jest.restoreAllMocks();
});

describe("writing a process's lines", () => {
  test("a worker's error is in its role's stream within one flush, under its pod's name, with its reference and its stack", async () => {
    jest.useFakeTimers();

    const valkey: FakeValkey = new FakeValkey(now);
    const stream: FleetLogStream = startStream({
      client: (): FleetLogClient => {
        return valkey;
      },
    });

    listener()(entry());
    expect(valkey.xadds).toEqual([]);

    jest.advanceTimersByTime(FLEET_LOG_FLUSH_EVERY_MS);
    await stream.flush();

    // Well within the ten seconds an operator waits for it.
    expect(FLEET_LOG_FLUSH_EVERY_MS).toBeLessThanOrEqual(10_000);
    expect(valkey.xadds).toEqual([
      [
        "fleet-logs:worker",
        "MAXLEN",
        "~",
        FLEET_LOG_STREAM_MAX_LENGTH,
        "*",
        "line",
        expect.any(String),
      ],
    ]);
    expect(valkey.linesOf("fleet-logs:worker")).toEqual([
      {
        time: "2026-12-04T11:59:58.000Z",
        level: "ERROR",
        role: "worker",
        replica: WORKER_POD,
        reference: "1a2b3c4d",
        message: "Could not send the SMS for incident 42",
        stack: "Error: Twilio answered 503\n    at send (Sms.ts:10:5)",
      },
    ]);

    // Trimmed to the last day, and the key lives a little longer than its lines.
    expect(valkey.xtrims).toEqual([
      [
        "fleet-logs:worker",
        "MINID",
        "~",
        String(NOW_MS - FLEET_LOG_KEPT_FOR_MS),
      ],
    ]);
    expect(valkey.expiries.get("fleet-logs:worker")).toBe(25 * 60 * 60);
    expect(valkey.expiries.get(FLEET_LOG_REPLICAS_KEY)).toBe(25 * 60 * 60);
    expect(valkey.replicas).toEqual({
      [JSON.stringify(["worker", WORKER_POD])]: String(NOW_MS),
    });
  });

  test("start() keeps what the process logged before Valkey connected, registers its shutdown flush, and stop() sends what it holds", async () => {
    jest
      .spyOn(logger, "getRecentLogs")
      .mockReturnValue([
        entry({ level: "WARN", message: "boot warning" }),
        entry({ level: "INFO", message: "boot info" }),
      ]);

    const valkey: FakeValkey = new FakeValkey(now);
    const stream: FleetLogStream = startStream({
      client: (): FleetLogClient => {
        return valkey;
      },
      role: FleetRole.Ingest,
      replica: "  oneuptime-ingest-55f-x1  ",
    });

    expect(GracefulShutdown.registerHandler).toHaveBeenCalledWith(
      "fleet-log-stream",
      ShutdownPriority.Buffers,
      expect.any(Function),
    );
    expect(stream.getReplica()).toEqual({
      role: FleetRole.Ingest,
      replica: "oneuptime-ingest-55f-x1",
    });

    await stream.stop();

    expect(valkey.messagesOf("fleet-logs:ingest")).toEqual(["boot warning"]);
    expect(listenerSpy).toHaveBeenLastCalledWith(null);
  });

  test("a line heard before start() is not kept, and hearing never asks for Valkey", () => {
    const client: Mock<() => FleetLogClient | null> = jest.fn(
      (): FleetLogClient | null => {
        return null;
      },
    );
    const stream: FleetLogStream = new FleetLogStream(client, now);

    stream.hear(entry());
    stream.start({ role: FleetRole.Worker, replica: WORKER_POD });
    started.push(stream);

    for (let i: number = 0; i < 50; i++) {
      stream.hear(entry());
    }

    // Logging only holds the line: the round trip is the flush's.
    expect(client).not.toHaveBeenCalled();
  });

  test("lines below WARN are kept only while the log level is raised, in a smaller stream of their own", async () => {
    const valkey: FakeValkey = new FakeValkey(now);
    const stream: FleetLogStream = startStream({
      client: (): FleetLogClient => {
        return valkey;
      },
    });

    stream.hear(entry({ level: "INFO", message: "not raised" }));
    jest.spyOn(logger, "getLogLevel").mockReturnValue(ConfigLogLevel.DEBUG);
    stream.hear(entry({ level: "DEBUG", message: "raised debug" }));
    stream.hear(entry({ level: "TRACE", message: "raised trace" }));

    for (let i: number = 0; i < FLEET_LOG_MAX_PENDING_RAISED_LINES; i++) {
      stream.hear(entry({ level: "INFO", message: `flood ${i}` }));
    }

    await stream.flush();

    expect(valkey.xadds[0]).toEqual([
      "fleet-logs-raised:worker",
      "MAXLEN",
      "~",
      FLEET_LOG_RAISED_STREAM_MAX_LENGTH,
      "*",
      "line",
      expect.any(String),
    ]);

    const raised: Array<Line> = valkey.linesOf("fleet-logs-raised:worker");

    expect(raised).toHaveLength(FLEET_LOG_MAX_PENDING_RAISED_LINES);
    expect(
      raised.slice(0, 2).map((line: Line): Array<unknown> => {
        return [line["level"], line["message"]];
      }),
    ).toEqual([
      ["DEBUG", "raised debug"],
      ["DEBUG", "raised trace"],
    ]);
    // A raised level's extra lines are best-effort: no warning of them.
    expect(valkey.linesOf("fleet-logs:worker")).toEqual([]);
  });

  test("holds at most FLEET_LOG_MAX_PENDING_LINES between two writes, and the write says how many it did not keep", async () => {
    const valkey: FakeValkey = new FakeValkey(now);
    const stream: FleetLogStream = startStream({
      client: (): FleetLogClient => {
        return valkey;
      },
    });

    for (let i: number = 0; i < FLEET_LOG_MAX_PENDING_LINES + 7; i++) {
      stream.hear(entry({ message: `error ${i}` }));
    }

    await stream.flush();

    const kept: Array<Line> = valkey.linesOf("fleet-logs:worker");

    expect(kept).toHaveLength(FLEET_LOG_MAX_PENDING_LINES + 1);
    expect(kept[0]!["message"]).toBe("error 0");
    expect(kept[kept.length - 1]).toEqual({
      time: new Date(NOW_MS).toISOString(),
      level: "WARN",
      role: "worker",
      replica: WORKER_POD,
      reference: null,
      message: expect.stringContaining(
        "Diagnostic Logs did not keep 7 warning and error lines this process logged since 2026-12-04T11:59:58.000Z",
      ),
      stack: null,
    });

    stream.hear(entry({ message: "after" }));
    await stream.flush();

    expect(valkey.messagesOf("fleet-logs:worker").slice(-1)).toEqual(["after"]);
  });

  test("while Valkey cannot be reached, lines are held, the process says so once, and they are sent once it is back", async () => {
    const valkey: FakeValkey = new FakeValkey(now);
    let connected: FakeValkey | null = null;
    const stream: FleetLogStream = startStream({
      client: (): FleetLogClient | null => {
        return connected;
      },
    });

    stream.hear(entry({ message: "while down 1" }));
    await stream.flush();
    stream.hear(entry({ message: "while down 2" }));
    await stream.flush();

    expect(warnSpy).toHaveBeenCalledTimes(1);
    expect(warnSpy.mock.calls[0]![0]).toContain(
      "cannot keep this process's warnings and errors in Valkey (Valkey is not connected)",
    );

    connected = valkey;
    await stream.flush();

    expect(valkey.messagesOf("fleet-logs:worker")).toEqual([
      "while down 1",
      "while down 2",
    ]);

    // A later outage is said again.
    connected = null;
    stream.hear(entry({ message: "down again" }));
    await stream.flush();

    expect(warnSpy).toHaveBeenCalledTimes(2);
  });

  test("a Valkey that never answers holds no one up: the write gives up after FLEET_LOG_WRITE_TIMEOUT_MS and counts its lines", async () => {
    jest.useFakeTimers();

    const valkey: FakeValkey = new FakeValkey(now);
    valkey.hangs = true;

    const stream: FleetLogStream = startStream({
      client: (): FleetLogClient => {
        return valkey;
      },
    });

    stream.hear(entry({ message: "one" }));
    stream.hear(entry({ message: "two" }));

    const flushing: Promise<void> = stream.flush();

    // A line logged meanwhile is held for the next write.
    stream.hear(entry({ message: "meanwhile" }));

    jest.advanceTimersByTime(FLEET_LOG_WRITE_TIMEOUT_MS);
    await flushing;

    expect(warnSpy).toHaveBeenCalledWith(
      expect.stringContaining(
        `did not answer within ${FLEET_LOG_WRITE_TIMEOUT_MS}\u00A0ms`,
      ),
    );

    valkey.hangs = false;
    await stream.flush();

    expect(valkey.messagesOf("fleet-logs:worker")).toEqual([
      "meanwhile",
      expect.stringContaining("did not keep 2 warning and error lines"),
    ]);
  });

  test("a write Valkey refuses counts its lines as not kept, and the next write says how many", async () => {
    const valkey: FakeValkey = new FakeValkey(now);
    const stream: FleetLogStream = startStream({
      client: (): FleetLogClient => {
        return valkey;
      },
    });

    valkey.failing.xadd = new Error(
      "OOM command not allowed when used memory > 'maxmemory'.",
    );
    stream.hear(entry({ message: "one" }));
    stream.hear(entry({ message: "two" }));
    await stream.flush();

    expect(warnSpy).toHaveBeenCalledWith(
      expect.stringContaining("OOM command not allowed"),
    );

    delete valkey.failing.xadd;
    await stream.flush();

    expect(valkey.messagesOf("fleet-logs:worker")).toEqual([
      expect.stringContaining(
        "did not keep 2 warning and error lines this process logged since 2026-12-04T11:59:58.000Z",
      ),
    ]);
  });

  test("an XTRIM an older Redis refuses never fails the write", async () => {
    const valkey: FakeValkey = new FakeValkey(now);
    const stream: FleetLogStream = startStream({
      client: (): FleetLogClient => {
        return valkey;
      },
    });

    valkey.failing.xtrim = new Error("ERR syntax error");
    stream.hear(entry({ message: "one" }));
    await stream.flush();
    stream.hear(entry({ message: "two" }));
    await stream.flush();

    expect(warnSpy).not.toHaveBeenCalled();
    expect(valkey.messagesOf("fleet-logs:worker")).toEqual(["one", "two"]);
  });

  test("one write at a time: a flush while one runs waits for it", async () => {
    const valkey: FakeValkey = new FakeValkey(now);
    const stream: FleetLogStream = startStream({
      client: (): FleetLogClient => {
        return valkey;
      },
    });

    stream.hear(entry());

    await Promise.all([stream.flush(), stream.flush()]);

    expect(valkey.execs).toBe(1);
    expect(valkey.messagesOf("fleet-logs:worker")).toHaveLength(1);
  });
});

describe("keeping a global probe's or the global Runner's check-in lines", () => {
  const sent: Record<string, unknown> = {
    hostname: "oneuptime-probe-1-6c9d",
    lines: [
      {
        time: "2026-12-04T11:58:00.000Z",
        level: "ERROR",
        reference: null,
        message: "Could not reach the ingest endpoint",
        stack: null,
      },
      {
        time: "2026-12-04T11:58:01.000Z",
        level: "INFO",
        reference: null,
        message: "an info line is never kept",
        stack: null,
      },
    ],
  };

  test("keeps them under the role and the host that sent them", async () => {
    const valkey: FakeValkey = new FakeValkey(now);
    const stream: FleetLogStream = new FleetLogStream((): FleetLogClient => {
      return valkey;
    }, now);

    stream.keepSentLines(FleetRole.Probe, sent);
    await settle();

    expect(valkey.linesOf("fleet-logs:probe")).toEqual([
      {
        time: "2026-12-04T11:58:00.000Z",
        level: "ERROR",
        role: "probe",
        replica: "oneuptime-probe-1-6c9d",
        reference: null,
        message: "Could not reach the ingest endpoint",
        stack: null,
      },
    ]);
    expect(valkey.replicas).toEqual({
      [JSON.stringify(["probe", "oneuptime-probe-1-6c9d"])]: String(NOW_MS),
    });
  });

  test("keeps nothing of what it cannot read, and never throws", async () => {
    const valkey: FakeValkey = new FakeValkey(now);
    const stream: FleetLogStream = new FleetLogStream((): FleetLogClient => {
      return valkey;
    }, now);

    stream.keepSentLines(FleetRole.Runner, "not lines");
    stream.keepSentLines(FleetRole.Runner, undefined);
    await settle();

    expect(valkey.execs).toBe(0);

    const broken: FleetLogStream = new FleetLogStream(
      (): FleetLogClient | null => {
        throw new Error("no client");
      },
      now,
    );
    const failing: FakeValkey = new FakeValkey(now);
    failing.failing.xadd = new Error(
      "READONLY You can't write against a read only replica.",
    );
    const refused: FleetLogStream = new FleetLogStream((): FleetLogClient => {
      return failing;
    }, now);

    expect((): void => {
      broken.keepSentLines(FleetRole.Probe, sent);
      refused.keepSentLines(FleetRole.Probe, sent);
    }).not.toThrow();
    await settle();
    expect(failing.execs).toBe(1);
  });
});

describe("reading every process's lines", () => {
  let valkey: FakeValkey;
  let stream: FleetLogStream;

  beforeEach((): void => {
    valkey = new FakeValkey(now);
    stream = new FleetLogStream((): FleetLogClient => {
      return valkey;
    }, now);
  });

  test("every role's lines, newest first, each with its role and replica, and the replicas that wrote", async () => {
    keepLine({
      valkey,
      role: FleetRole.Worker,
      agoMs: 60_000,
      line: { message: "worker error", replica: WORKER_POD },
    });
    keepLine({
      valkey,
      role: FleetRole.App,
      agoMs: 30_000,
      line: { level: "WARN", message: "app warning" },
    });
    keepLine({
      valkey,
      role: FleetRole.Probe,
      agoMs: 90_000,
      line: { message: "probe error", replica: "probe-host-1" },
    });

    valkey.replicas[JSON.stringify(["worker", WORKER_POD])] = String(
      NOW_MS - 60_000,
    );
    valkey.replicas[JSON.stringify(["app", "oneuptime-app-1"])] = String(
      NOW_MS - 30_000,
    );
    valkey.replicas[JSON.stringify(["probe", "probe-host-1"])] = String(
      NOW_MS - 90_000,
    );
    const stale: string = JSON.stringify(["worker", "oneuptime-worker-gone"]);
    valkey.replicas[stale] = String(NOW_MS - FLEET_LOG_KEPT_FOR_MS - 1);
    valkey.replicas["not a replica"] = String(NOW_MS);

    const answer: FleetLogAnswer = await stream.read(DEFAULT_FLEET_LOG_QUERY);

    expect(answer.source).toBe(FleetLogSource.Fleet);
    expect(answer.unavailableReason).toBeNull();
    expect(answer.isTruncated).toBe(false);
    expect(
      answer.records.map((record: FleetLogRecord): Array<string> => {
        return [record.role, record.replica, record.message];
      }),
    ).toEqual([
      ["app", "oneuptime-app-1", "app warning"],
      ["worker", WORKER_POD, "worker error"],
      ["probe", "probe-host-1", "probe error"],
    ]);
    expect(answer.records[1]!.id).toBe(`worker-${NOW_MS - 60_000}-0`);
    expect(answer.replicas).toEqual([
      { role: FleetRole.App, replica: "oneuptime-app-1" },
      { role: FleetRole.Worker, replica: WORKER_POD },
      { role: FleetRole.Probe, replica: "probe-host-1" },
    ]);
    expect(valkey.forgotten.sort()).toEqual(["not a replica", stale].sort());

    // Warnings and errors never read the raised lines' streams.
    expect(
      valkey.reads.filter((key: string): boolean => {
        return key.startsWith("fleet-logs-raised:");
      }),
    ).toEqual([]);
  });

  test("a line is the role's whose stream keeps it, and a line it cannot read is left out", async () => {
    valkey.append(
      "fleet-logs:worker",
      NOW_MS - 3000,
      JSON.stringify({ message: "no time, level or replica" }),
    );
    valkey.append("fleet-logs:worker", NOW_MS - 2000, "{not json");
    keepLine({
      valkey,
      role: FleetRole.Worker,
      agoMs: 1000,
      line: { role: "app", message: "kept in the worker's stream" },
    });

    const answer: FleetLogAnswer = await stream.read(DEFAULT_FLEET_LOG_QUERY);

    expect(
      answer.records.map((record: FleetLogRecord): Array<string> => {
        return [record.role, record.message];
      }),
    ).toEqual([["worker", "kept in the worker's stream"]]);
  });

  test("picks lines by level, role, replica, time and an error reference", async () => {
    keepLine({
      valkey,
      role: FleetRole.Worker,
      agoMs: 20 * 60_000,
      line: {
        message: "failed job",
        reference: "1a2b3c4d",
        replica: "worker-2",
      },
    });
    keepLine({
      valkey,
      role: FleetRole.Worker,
      agoMs: 10 * 60_000,
      line: { level: "WARN", message: "slow job", replica: "worker-1" },
    });
    keepLine({
      valkey,
      role: FleetRole.App,
      agoMs: 2 * 60 * 60_000,
      line: { message: "old app error" },
    });

    expect(
      messagesOf(
        await stream.read(query({ levelFilter: FleetLogLevelFilter.Errors })),
      ),
    ).toEqual(["failed job", "old app error"]);

    valkey.reads.length = 0;
    expect(
      messagesOf(await stream.read(query({ roles: [FleetRole.App] }))),
    ).toEqual(["old app error"]);
    expect(valkey.reads).toEqual(["fleet-logs:app"]);

    expect(
      messagesOf(await stream.read(query({ replica: "worker-1" }))),
    ).toEqual(["slow job"]);
    expect(
      messagesOf(await stream.read(query({ windowInMinutes: 60 }))),
    ).toEqual(["slow job", "failed job"]);
    expect(
      messagesOf(await stream.read(query({ search: "1A2B3C4D" }))),
    ).toEqual(["failed job"]);
    expect(messagesOf(await stream.read(query({ search: "SLOW" })))).toEqual([
      "slow job",
    ]);
  });

  test("the lines kept while a level was raised are read only when every level is asked for", async () => {
    keepLine({
      valkey,
      role: FleetRole.Worker,
      agoMs: 2000,
      line: { message: "an error" },
    });
    keepLine({
      valkey,
      role: FleetRole.Worker,
      agoMs: 1000,
      line: { level: "DEBUG", message: "raised debug" },
      isRaised: true,
    });

    expect(messagesOf(await stream.read(DEFAULT_FLEET_LOG_QUERY))).toEqual([
      "an error",
    ]);

    const everything: FleetLogAnswer = await stream.read(
      query({ levelFilter: FleetLogLevelFilter.Everything }),
    );

    expect(messagesOf(everything)).toEqual(["raised debug", "an error"]);
    expect(everything.records[0]!.id).toBe(`worker-raised-${NOW_MS - 1000}-0`);
  });

  test("answers the newest lines up to the limit and says there were more; the support bundle's limit per role keeps every role's", async () => {
    // Kept oldest first, as a stream keeps them.
    for (let i: number = 4; i >= 0; i--) {
      keepLine({
        valkey,
        role: FleetRole.Worker,
        agoMs: (i + 1) * 1000,
        line: { message: `worker ${i}` },
      });
    }

    keepLine({
      valkey,
      role: FleetRole.Runner,
      agoMs: 60_000,
      line: { message: "the runner's only line" },
    });

    const limited: FleetLogAnswer = await stream.read(query({ limit: 3 }));

    expect(messagesOf(limited)).toEqual(["worker 0", "worker 1", "worker 2"]);
    expect(limited.isTruncated).toBe(true);

    const perRole: FleetLogAnswer = await stream.read(DEFAULT_FLEET_LOG_QUERY, {
      limitPerRole: 2,
    });

    expect(messagesOf(perRole)).toEqual([
      "worker 0",
      "worker 1",
      "the runner's only line",
    ]);
    expect(perRole.isTruncated).toBe(true);
  });

  test("reads a stream longer than a page a page at a time, each from where the last ended", async () => {
    const total: number = 1200;

    for (let i: number = 0; i < total; i++) {
      keepLine({
        valkey,
        role: FleetRole.Worker,
        agoMs: (total - i) * 10,
        line:
          i === 0
            ? { message: "the oldest error" }
            : { level: "WARN", message: `warning ${i}` },
      });
    }

    const answer: FleetLogAnswer = await stream.read(
      query({
        roles: [FleetRole.Worker],
        levelFilter: FleetLogLevelFilter.Errors,
      }),
    );

    expect(messagesOf(answer)).toEqual(["the oldest error"]);
    expect(valkey.reads).toEqual([
      "fleet-logs:worker",
      "fleet-logs:worker",
      "fleet-logs:worker",
    ]);
  });

  test("when Valkey is not connected, or cannot be read, answers with this process's own recent lines and says so", async () => {
    jest.spyOn(logger, "getRecentLogs").mockReturnValue([
      entry({
        time: "2026-12-04T11:59:00.000Z",
        level: "WARN",
        message: "own warning",
        reference: undefined,
        stack: undefined,
      }),
      entry({
        time: "2026-12-04T11:59:30.000Z",
        level: "INFO",
        message: "own info",
      }),
      entry({ time: "2026-12-04T11:59:40.000Z", message: "own error" }),
      entry({ time: "2026-12-03T09:00:00.000Z", message: "too old" }),
    ]);

    const disconnected: FleetLogStream = startStream({
      client: (): FleetLogClient | null => {
        return null;
      },
      role: FleetRole.App,
      replica: "oneuptime-app-6f7-q2",
    });
    const answer: FleetLogAnswer = await disconnected.read(
      DEFAULT_FLEET_LOG_QUERY,
    );
    const self: { role: FleetRole; replica: string } = {
      role: FleetRole.App,
      replica: "oneuptime-app-6f7-q2",
    };

    expect(answer.source).toBe(FleetLogSource.ThisProcess);
    expect(answer.unavailableReason).toContain("Valkey is not connected");
    expect(answer.answeredBy).toEqual(self);
    expect(answer.replicas).toEqual([self]);
    expect(answer.records).toEqual([
      {
        id: expect.stringMatching(/^this-process-/),
        time: "2026-12-04T11:59:40.000Z",
        level: "ERROR",
        role: FleetRole.App,
        replica: "oneuptime-app-6f7-q2",
        reference: "1a2b3c4d",
        message: "own error",
        stack: "Error: Twilio answered 503\n    at send (Sms.ts:10:5)",
      },
      {
        id: expect.stringMatching(/^this-process-/),
        time: "2026-12-04T11:59:00.000Z",
        level: "WARN",
        role: FleetRole.App,
        replica: "oneuptime-app-6f7-q2",
        reference: null,
        message: "own warning",
        stack: null,
      },
    ]);

    valkey.readError = new Error("connect ECONNREFUSED");

    const unreadable: FleetLogAnswer = await stream.read(
      query({ search: "own" }),
    );

    expect(unreadable.source).toBe(FleetLogSource.ThisProcess);
    expect(unreadable.unavailableReason).toContain("connect ECONNREFUSED");
    expect(messagesOf(unreadable)).toEqual(["own error", "own warning"]);

    const throwing: FleetLogStream = new FleetLogStream(
      (): FleetLogClient | null => {
        throw new Error("no client");
      },
      now,
    );

    expect((await throwing.read(DEFAULT_FLEET_LOG_QUERY)).source).toBe(
      FleetLogSource.ThisProcess,
    );
  });
});

describe("previousStreamId", () => {
  test("is the id just before, across a millisecond, and none before the first", () => {
    expect(previousStreamId("1764849600000-5")).toBe("1764849600000-4");
    expect(previousStreamId("1764849600000-0")).toBe(
      "1764849599999-18446744073709551615",
    );
    expect(previousStreamId("0-0")).toBeNull();
    expect(previousStreamId("not-an-id")).toBeNull();
    expect(previousStreamId("1764849600000")).toBeNull();
  });
});
