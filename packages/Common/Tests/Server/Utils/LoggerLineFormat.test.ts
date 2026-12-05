import ConfigLogFormat from "../../../Server/Types/ConfigLogFormat";
import ConfigLogLevel from "../../../Server/Types/ConfigLogLevel";
import { REDACTED } from "../../../Server/Utils/LogRedaction";
import ServiceUnavailableException from "../../../Types/Exception/ServiceUnavailableException";
import { SeverityNumber } from "@opentelemetry/api-logs";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { inspect } from "util";

/*
 * What each record looks like on stdout (#12829). LOG_FORMAT=text, the
 * default: the time, the level it was logged at and, inside a request, the
 * request's reference before the message as it always read. LOG_FORMAT=json:
 * one JSON object a record, with the request's attributes and an Error's
 * stack trace as fields, that jq can filter by level and requestId. Both are
 * redacted as the OpenTelemetry record is; the recent logs and the
 * OpenTelemetry record are as they were.
 */

interface EmittedRecord {
  body: string;
  severityNumber: SeverityNumber;
  severityText?: string;
  attributes?: Record<string, string | number | boolean> | undefined;
}

const mockEmitted: Array<EmittedRecord> = [];

jest.mock("../../../Server/Utils/Telemetry", () => {
  return {
    __esModule: true,
    default: {
      serviceName: "api",
      getLogger: (): unknown => {
        return {
          emit: (record: EmittedRecord): void => {
            mockEmitted.push(record);
          },
        };
      },
    },
  };
});

import logger, {
  EXTERNAL_FAULT,
  OPERATOR_NOTICE,
  RecentLogEntry,
} from "../../../Server/Utils/Logger";
import TelemetryContext from "../../../Server/Utils/Telemetry/TelemetryContext";

type Stream = "info" | "warn" | "error" | "debug" | "trace";

interface Printed {
  stream: Stream;
  line: string;
}

const NOW: Date = new Date("2026-12-04T03:12:09.120Z");
const TIME: string = NOW.toISOString();
const REQUEST_ID: string = "1a2b3c4d-5e6f-4a1b-8c2d-3e4f5a6b7c8d";

let printed: Array<Printed> = [];

// Each console method, as the stream it writes to.
function capture(stream: Stream): (line: unknown) => void {
  return (line: unknown): void => {
    printed.push({ stream, line: String(line) });
  };
}

function useFormat(format: ConfigLogFormat): void {
  jest.spyOn(logger, "getLogFormat").mockReturnValue(format);
}

function inRequest(fn: () => void): void {
  TelemetryContext.runWithContext(
    { requestId: REQUEST_ID, projectId: "project-1" },
    fn,
  );
}

beforeEach((): void => {
  jest.useFakeTimers({ doNotFake: ["performance", "hrtime"] });
  jest.setSystemTime(NOW);
  printed = [];
  mockEmitted.length = 0;
  (logger as unknown as { recentLogs: Array<RecentLogEntry> }).recentLogs = [];

  jest.spyOn(logger, "getLogLevel").mockReturnValue(ConfigLogLevel.DEBUG);
  useFormat(ConfigLogFormat.TEXT);

  jest.spyOn(console, "info").mockImplementation(capture("info"));
  jest.spyOn(console, "warn").mockImplementation(capture("warn"));
  jest.spyOn(console, "error").mockImplementation(capture("error"));
  jest.spyOn(console, "debug").mockImplementation(capture("debug"));
  jest.spyOn(console, "trace").mockImplementation(capture("trace"));
});

afterEach((): void => {
  jest.restoreAllMocks();
  jest.useRealTimers();
});

describe("LOG_FORMAT=text, the default", () => {
  test("is what the logger prints when LOG_FORMAT is not set", () => {
    jest.mocked(logger.getLogFormat).mockRestore();

    expect(logger.getLogFormat()).toBe(ConfigLogFormat.TEXT);
  });

  test("every line starts with an ISO-8601 time and the level it was logged at, then the message as it reads", () => {
    logger.debug("Debugging the queue");
    logger.info("Server started on port 3002");
    logger.warn("Telemetry could not be stored");
    logger.error("Queue job failed: connection refused");
    logger.error("Monitor ping failed: their endpoint is down", EXTERNAL_FAULT);
    logger.trace("Tracing a call");

    expect(printed.slice(0, 5)).toEqual([
      { stream: "debug", line: `${TIME} DEBUG Debugging the queue` },
      { stream: "info", line: `${TIME} INFO Server started on port 3002` },
      { stream: "warn", line: `${TIME} WARN Telemetry could not be stored` },
      {
        stream: "error",
        line: `${TIME} ERROR Queue job failed: connection refused`,
      },
      // A tenant's fault, demoted: printed, kept and exported as a warning.
      {
        stream: "warn",
        line: `${TIME} WARN Monitor ping failed: their endpoint is down`,
      },
    ]);
    expect(printed[5]).toEqual({
      stream: "trace",
      line: `${TIME} TRACE Tracing a call`,
    });

    for (const entry of printed) {
      expect(entry.line).toMatch(
        /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{3}Z (DEBUG|INFO|WARN|ERROR|TRACE) /,
      );
    }
  });

  test("a line logged inside a request carries its reference: the one the UI's error explanation shows", () => {
    inRequest((): void => {
      logger.info("Listing monitors");
      logger.error(new Error("Cannot read properties of null"));
    });
    logger.info("Outside any request");

    expect(printed[0]!.line).toBe(
      `${TIME} INFO [ref 1a2b3c4d] Listing monitors`,
    );
    expect(printed[1]!.line.startsWith(`${TIME} ERROR [ref 1a2b3c4d] `)).toBe(
      true,
    );
    expect(printed[2]!.line).toBe(`${TIME} INFO Outside any request`);
  });

  test("a reference passed with the line itself is used too", () => {
    logger.error("Unexplained error", { requestId: REQUEST_ID });

    expect(printed[0]!.line).toBe(
      `${TIME} ERROR [ref 1a2b3c4d] Unexplained error`,
    );
  });

  test("an Error prints its stack as before, and an object as console printed it", () => {
    const error: Error = new Error("boom");
    const object: Record<string, unknown> = { queue: "Workflow", depth: 3 };

    logger.error(error);
    logger.info(object);

    expect(printed[0]!.line).toBe(`${TIME} ERROR ${inspect(error)}`);
    expect(printed[0]!.line).toContain("\n    at ");
    expect(printed[1]!.line).toBe(`${TIME} INFO ${inspect(object)}`);
  });

  test("an Exception, which carries a field, prints its stack first, then the field: a search for the reference finds what failed (#12828)", () => {
    const exception: ServiceUnavailableException =
      new ServiceUnavailableException("The mail provider did not answer.");

    inRequest((): void => {
      logger.error(exception);
    });

    const [first, second] = printed[0]!.line.split("\n");

    expect(first).toBe(
      `${TIME} ERROR [ref 1a2b3c4d] ${exception.stack!.split("\n")[0]}`,
    );
    expect(first).toContain("The mail provider did not answer.");
    expect(second).toMatch(/^\s+at /);
    expect(printed[0]!.line).toContain("_code: 503");
  });

  test("an Exception's JSON line and its OpenTelemetry record are as they were", () => {
    const exception: ServiceUnavailableException =
      new ServiceUnavailableException("The mail provider did not answer.");

    useFormat(ConfigLogFormat.JSON);
    logger.error(exception);

    const line: Record<string, unknown> = JSON.parse(printed[0]!.line);
    const message: Record<string, unknown> = JSON.parse(
      String(line["message"]),
    );

    expect(Object.keys(message)).toEqual(["name", "message", "stack", "_code"]);
    expect(message["message"]).toBe("The mail provider did not answer.");
    expect(mockEmitted[0]!.body).toBe(line["message"]);
  });

  test("a line said at every level is shaped the same", () => {
    jest.mocked(logger.getLogLevel).mockReturnValue(ConfigLogLevel.ERROR);

    logger.info("Applying schema migration AddFoo1 (1 of 2).", OPERATOR_NOTICE);
    logger.info("Not printed at ERROR");

    expect(printed).toEqual([
      {
        stream: "info",
        line: `${TIME} INFO Applying schema migration AddFoo1 (1 of 2).`,
      },
    ]);
  });
});

describe("LOG_FORMAT=json", () => {
  beforeEach((): void => {
    useFormat(ConfigLogFormat.JSON);
  });

  const records: () => Array<Record<string, unknown>> = (): Array<
    Record<string, unknown>
  > => {
    return printed.map((entry: Printed): Record<string, unknown> => {
      // One record, one line.
      expect(entry.line.split("\n")).toHaveLength(1);
      return JSON.parse(entry.line) as Record<string, unknown>;
    });
  };

  test("each record is one line of valid JSON: time, level, service, message and the request's attributes", () => {
    inRequest((): void => {
      logger.info("Listing monitors", { monitorId: "monitor-1" });
    });

    expect(records()).toEqual([
      {
        time: TIME,
        level: "INFO",
        service: "api",
        message: "Listing monitors",
        reference: "1a2b3c4d",
        requestId: REQUEST_ID,
        projectId: "project-1",
        monitorId: "monitor-1",
      },
    ]);
  });

  test("an Error's stack trace is a field, and error.class says whose fault it was", () => {
    const error: TypeError = new TypeError("Cannot read properties of null");

    inRequest((): void => {
      logger.error(error);
      logger.error("Monitor ping failed", EXTERNAL_FAULT);
    });

    const [failure, refused] = records();

    expect(failure).toMatchObject({
      level: "ERROR",
      message: "Cannot read properties of null",
      requestId: REQUEST_ID,
      "exception.type": "TypeError",
    });
    expect(String(failure!["exception.stacktrace"])).toContain(
      "TypeError: Cannot read properties of null\n    at ",
    );
    expect(failure!["error.class"]).toEqual(expect.any(String));
    expect(refused).toMatchObject({
      level: "WARN",
      message: "Monitor ping failed",
      "error.class": EXTERNAL_FAULT["error.class"],
    });
    // A switch for the logger, never a field.
    expect(Object.keys(refused!)).not.toContain("oneuptime.log.notice");
  });

  test("jq can pick a request's errors out by level and requestId", () => {
    inRequest((): void => {
      logger.info("Listing monitors");
      logger.error("Queue job failed");
    });
    TelemetryContext.runWithContext(
      { requestId: "99999999-0000-4000-8000-000000000000" },
      (): void => {
        logger.error("Another request's failure");
      },
    );

    expect(
      records()
        .filter((record: Record<string, unknown>): boolean => {
          return (
            record["level"] === "ERROR" && record["requestId"] === REQUEST_ID
          );
        })
        .map((record: Record<string, unknown>): unknown => {
          return record["message"];
        }),
    ).toEqual(["Queue job failed"]);
  });

  test("trace stays one line", () => {
    logger.trace("Tracing a call");

    expect(printed).toEqual([
      {
        stream: "debug",
        line: JSON.stringify({
          time: TIME,
          level: "TRACE",
          service: "api",
          message: "Tracing a call",
        }),
      },
    ]);
  });
});

describe("redaction, in both formats", () => {
  const SECRET: string = "sentinel-secret-value-a1b2c3d4";

  test.each([ConfigLogFormat.TEXT, ConfigLogFormat.JSON])(
    "LOG_FORMAT=%s: a credential in the message or an attribute is never printed",
    (format: ConfigLogFormat) => {
      useFormat(format);

      logger.error(`Slack token exchange failed: client_secret=${SECRET}`, {
        password: SECRET,
        projectId: "project-1",
      });
      logger.info({ client_secret: SECRET, note: "kept" });
      logger.warn(new Error(`Token refused: client_secret=${SECRET}`));

      for (const entry of printed) {
        expect(entry.line).not.toContain(SECRET);
      }

      expect(
        printed
          .map((entry: Printed): string => {
            return entry.line;
          })
          .join("\n"),
      ).toContain(REDACTED);
    },
  );
});

describe("the recent logs and the OpenTelemetry record are as they were", () => {
  test.each([ConfigLogFormat.TEXT, ConfigLogFormat.JSON])(
    "LOG_FORMAT=%s",
    (format: ConfigLogFormat) => {
      useFormat(format);

      inRequest((): void => {
        logger.warn("Telemetry could not be stored", { monitorId: "m1" });
      });

      /*
       * The format does not change them. Since #12827 a recent log line
       * also keeps the reference of the request it was written in, so
       * OneUptime Health > Diagnostic Logs can find it by that reference.
       */
      expect(logger.getRecentLogs()).toEqual([
        {
          time: TIME,
          level: "WARN",
          message: "Telemetry could not be stored",
          reference: "1a2b3c4d",
        },
      ]);
      expect(mockEmitted).toEqual([
        {
          body: "Telemetry could not be stored",
          severityNumber: SeverityNumber.WARN,
          severityText: "WARN",
          attributes: {
            requestId: REQUEST_ID,
            projectId: "project-1",
            monitorId: "m1",
          },
        },
      ]);
    },
  );
});
