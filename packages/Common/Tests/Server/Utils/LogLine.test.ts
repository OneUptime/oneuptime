import ConfigLogFormat, {
  CONFIG_LOG_FORMATS,
  parseConfigLogFormat,
} from "../../../Server/Types/ConfigLogFormat";
import {
  formatJsonLogLine,
  formatLogLine,
  formatPlainLogLine,
  formatTextLogLine,
} from "../../../Server/Utils/LogLine";
import { describe, expect, test } from "@jest/globals";
import { inspect } from "util";

/*
 * The line a log record is printed as (#12829): LOG_FORMAT=text, the
 * default, puts the time, the level and the request's reference before the
 * message as it always read; LOG_FORMAT=json prints one JSON object a
 * record, an Error's stack trace in one field.
 */

const TIME: string = "2026-12-04T03:12:09.120Z";

describe("LOG_FORMAT", () => {
  test("names text or json, in any case and with any space around it", () => {
    expect(CONFIG_LOG_FORMATS).toEqual(["text", "json"]);
    expect(parseConfigLogFormat("text")).toBe(ConfigLogFormat.TEXT);
    expect(parseConfigLogFormat(" JSON ")).toBe(ConfigLogFormat.JSON);
    expect(parseConfigLogFormat("Json")).toBe(ConfigLogFormat.JSON);
  });

  test("anything else names none: the caller logs as text then", () => {
    for (const value of ["", "  ", "logfmt", "jsonl", undefined, null]) {
      expect(parseConfigLogFormat(value)).toBeNull();
    }
  });
});

describe("a text line", () => {
  test("the time, the level and the request's reference, then the message as it reads", () => {
    expect(
      formatTextLogLine({
        time: TIME,
        level: "ERROR",
        body: "Queue job failed: connection refused",
        message: "Queue job failed: connection refused",
        reference: "1a2b3c4d",
      }),
    ).toBe(
      "2026-12-04T03:12:09.120Z ERROR [ref 1a2b3c4d] Queue job failed: connection refused",
    );
  });

  test("outside a request, no reference", () => {
    expect(
      formatTextLogLine({
        time: TIME,
        level: "INFO",
        body: "Applying schema migration AddFoo1 (1 of 2).",
        message: "Applying schema migration AddFoo1 (1 of 2).",
        reference: null,
      }),
    ).toBe(
      "2026-12-04T03:12:09.120Z INFO Applying schema migration AddFoo1 (1 of 2).",
    );
  });

  test("an Error or an object reads as console printed it", () => {
    const error: Error = new Error("boom");
    const object: Record<string, unknown> = { a: 1, nested: { b: "two" } };

    expect(
      formatTextLogLine({
        time: TIME,
        level: "ERROR",
        body: error,
        message: "boom",
      }),
    ).toBe(`${TIME} ERROR ${inspect(error)}`);
    expect(
      formatTextLogLine({
        time: TIME,
        level: "DEBUG",
        body: object,
        message: JSON.stringify(object),
      }),
    ).toBe(`${TIME} DEBUG ${inspect(object)}`);
  });
});

describe("a JSON line", () => {
  test("is one object: time, level, service, message, reference and the record's attributes", () => {
    const line: string = formatJsonLogLine({
      time: TIME,
      level: "ERROR",
      body: "Queue job failed",
      message: "Queue job failed",
      reference: "1a2b3c4d",
      service: "api",
      attributes: {
        requestId: "1a2b3c4d-5e6f-4a1b-8c2d-3e4f5a6b7c8d",
        projectId: "p1",
        monitorId: "m1",
        "error.class": "code-fault",
      },
    });

    expect(line).not.toContain("\n");
    expect(JSON.parse(line)).toEqual({
      time: TIME,
      level: "ERROR",
      service: "api",
      message: "Queue job failed",
      reference: "1a2b3c4d",
      requestId: "1a2b3c4d-5e6f-4a1b-8c2d-3e4f5a6b7c8d",
      projectId: "p1",
      monitorId: "m1",
      "error.class": "code-fault",
    });
    expect(Object.keys(JSON.parse(line)).slice(0, 4)).toEqual([
      "time",
      "level",
      "service",
      "message",
    ]);
  });

  test("an Error's stack trace is one field, and the record one line", () => {
    const error: TypeError = new TypeError("Cannot read properties of null");
    const line: string = formatJsonLogLine({
      time: TIME,
      level: "ERROR",
      body: error,
      message: error.message,
    });

    expect(line.split("\n")).toHaveLength(1);

    const record: Record<string, unknown> = JSON.parse(line);

    expect(record["message"]).toBe("Cannot read properties of null");
    expect(record["exception.type"]).toBe("TypeError");
    expect(record["exception.stacktrace"]).toBe(error.stack);
    expect(String(record["exception.stacktrace"])).toContain("\n    at ");
  });

  test("the exception fields the record carries already are kept", () => {
    const record: Record<string, unknown> = JSON.parse(
      formatJsonLogLine({
        time: TIME,
        level: "ERROR",
        body: new Error("boom"),
        message: "boom",
        attributes: {
          "exception.type": "QueueError",
          "exception.stacktrace": "QueueError: boom\n    at here",
        },
      }),
    );

    expect(record["exception.type"]).toBe("QueueError");
    expect(record["exception.stacktrace"]).toBe(
      "QueueError: boom\n    at here",
    );
  });

  test("an attribute never replaces the line's own fields", () => {
    const record: Record<string, unknown> = JSON.parse(
      formatJsonLogLine({
        time: TIME,
        level: "WARN",
        body: "refused",
        message: "refused",
        attributes: { time: "then", level: "DEBUG", message: "other" },
      }),
    );

    expect(record).toEqual({ time: TIME, level: "WARN", message: "refused" });
  });

  test("a message of many lines, or with quotes, is still one line of JSON", () => {
    const message: string = 'first "quoted"\nsecond\tline';
    const line: string = formatJsonLogLine({
      time: TIME,
      level: "INFO",
      body: message,
      message: message,
    });

    expect(line.split("\n")).toHaveLength(1);
    expect(JSON.parse(line).message).toBe(message);
  });
});

describe("formatLogLine and formatPlainLogLine", () => {
  test("formatLogLine prints the format it is given", () => {
    const record: Parameters<typeof formatLogLine>[1] = {
      time: TIME,
      level: "INFO",
      body: "ready",
      message: "ready",
    };

    expect(formatLogLine(ConfigLogFormat.TEXT, record)).toBe(
      `${TIME} INFO ready`,
    );
    expect(JSON.parse(formatLogLine(ConfigLogFormat.JSON, record))).toEqual({
      time: TIME,
      level: "INFO",
      message: "ready",
    });
  });

  test("a line printed before the logger can be used has the same shape, in LOG_FORMAT's format", () => {
    expect(
      formatPlainLogLine("WARN", "Invalid environment variable X", {}),
    ).toMatch(
      /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{3}Z WARN Invalid environment variable X$/,
    );

    const record: Record<string, unknown> = JSON.parse(
      formatPlainLogLine("WARN", "Invalid environment variable X", {
        LOG_FORMAT: " json ",
      }),
    );

    expect(record["level"]).toBe("WARN");
    expect(record["message"]).toBe("Invalid environment variable X");
    expect(Number.isNaN(Date.parse(String(record["time"])))).toBe(false);
  });
});
