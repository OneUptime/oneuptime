import {
  INCOMING_REQUEST_ROUTES,
  INVALID_CRON_JOB_EVENT_MESSAGE,
  readCronJobPing,
} from "../../FeatureSet/Telemetry/API/IncomingRequestIngest/IncomingRequest";
import { CronJobPingEvent } from "Common/Types/Monitor/CronJobMonitor/CronJobRunState";
import BadDataException from "Common/Types/Exception/BadDataException";

/*
 * A Cron Job pings its heartbeat URL with what happened at the end -
 * /start, /success or /fail - and may add ?exitCode=. The endpoint reads
 * both before the request is queued, and refuses a URL that ends in
 * anything else rather than count it as a heartbeat.
 */
const request: (data: {
  cronJobEvent?: string;
  exitCode?: unknown;
}) => any = (data: { cronJobEvent?: string; exitCode?: unknown }): any => {
  return {
    params: {
      secretkey: "a-key",
      ...(data.cronJobEvent !== undefined
        ? { cronJobEvent: data.cronJobEvent }
        : {}),
    },
    query: data.exitCode !== undefined ? { exitCode: data.exitCode } : {},
  };
};

describe("Cron Job pings at the incoming request endpoint", () => {
  test("serves the plain heartbeat URL and the one with an event", () => {
    expect(INCOMING_REQUEST_ROUTES).toEqual([
      "/incoming-request/:secretkey",
      "/incoming-request/:secretkey/:cronJobEvent(start|success|fail)",
    ]);
  });

  test("a plain heartbeat says nothing", () => {
    expect(readCronJobPing(request({}))).toEqual({
      cronJobEvent: undefined,
      exitCode: undefined,
    });
  });

  test.each([
    ["start", CronJobPingEvent.Start],
    ["success", CronJobPingEvent.Success],
    ["fail", CronJobPingEvent.Fail],
    ["FAIL", CronJobPingEvent.Fail],
  ])("reads /%s", (event: string, expected: CronJobPingEvent) => {
    expect(readCronJobPing(request({ cronJobEvent: event })).cronJobEvent).toBe(
      expected,
    );
  });

  test("reads the exit code from the query", () => {
    expect(
      readCronJobPing(request({ cronJobEvent: "success", exitCode: "3" }))
        .exitCode,
    ).toBe(3);
    expect(readCronJobPing(request({ exitCode: ["1", "2"] })).exitCode).toBe(1);
    expect(readCronJobPing(request({ exitCode: "oops" })).exitCode).toBe(
      undefined,
    );
  });

  test("refuses any other event", () => {
    expect(() => {
      return readCronJobPing(request({ cronJobEvent: "finish" }));
    }).toThrow(new BadDataException(INVALID_CRON_JOB_EVENT_MESSAGE));
  });
});
