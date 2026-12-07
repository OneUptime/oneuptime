import { describe, expect, test } from "@jest/globals";
import BadDataException from "../../../Types/Exception/BadDataException";
import {
  HOST_SERVICE_MONITORS_PATH,
  HOST_SERVICE_MONITOR_TYPES,
  HOST_SERVICE_STATES,
  HostServiceKind,
  HostServiceMonitorMatchJSON,
  HostServiceMonitorSubject,
  HostServiceMonitorsAnswerJSON,
  getHostServiceMonitorSearchTexts,
  readHostServiceMonitorsAnswer,
  readHostServiceMonitorsRequest,
} from "../../../Types/Monitor/HostServiceMonitors";
import MonitorType from "../../../Types/Monitor/MonitorType";

/*
 * WHICH MONITORS WATCH A SERVICE ON A HOST: THE QUESTION AND ITS ANSWER
 * (#12433). A service's page posts the service and its host to the Monitor
 * API's route and reads back the monitors that watch it; these hold what a
 * request may say, what an answer is read as, and the texts a candidate's
 * stored steps must hold.
 */

const SUBJECT: HostServiceMonitorSubject = {
  kind: HostServiceKind.SystemdUnit,
  serviceName: "nginx.service",
  hostId: "12433000-0000-4000-8000-0000000000a1",
  hostIdentifier: "web-01",
};

const MONITOR_ID: string = "12433000-0000-4000-8000-000000000001";

describe("where a service's page asks", () => {
  test("under the Monitor API, for Host and Metrics monitors", () => {
    expect(HOST_SERVICE_MONITORS_PATH).toBe("/host-service-monitors");
    expect(HOST_SERVICE_MONITOR_TYPES).toEqual([
      MonitorType.Host,
      MonitorType.Metrics,
    ]);
  });
});

describe("the texts a candidate's stored steps must hold", () => {
  test.each([
    [HostServiceKind.WindowsService, '"windows.service.status"'],
    [HostServiceKind.SystemdUnit, '"systemd.unit.state"'],
  ])(
    "%s: its state metric as JSON quotes it, or PromQL",
    (kind: HostServiceKind, metric: string) => {
      expect(getHostServiceMonitorSearchTexts(kind)).toEqual([
        metric,
        '"PromQL"',
      ]);
      expect(metric).toBe(`"${HOST_SERVICE_STATES[kind].metricName}"`);
    },
  );
});

describe("what a request may say", () => {
  test("the service and its host, as the page sends them", () => {
    expect(readHostServiceMonitorsRequest({ ...SUBJECT })).toEqual(SUBJECT);
  });

  test("a host the collector names with nothing is still asked about", () => {
    expect(
      readHostServiceMonitorsRequest({ ...SUBJECT, hostIdentifier: "" }),
    ).toEqual({ ...SUBJECT, hostIdentifier: "" });
  });

  test("nothing but the service and its host is kept", () => {
    expect(
      readHostServiceMonitorsRequest({
        ...SUBJECT,
        projectId: "12433000-0000-4000-8000-0000000000ff",
      }),
    ).toEqual(SUBJECT);
  });

  test.each([
    ["nothing", null],
    ["a string", "nginx.service"],
    ["an unknown kind", { ...SUBJECT, kind: "Launchd" }],
    ["a missing service", { ...SUBJECT, serviceName: undefined }],
    ["an empty service", { ...SUBJECT, serviceName: "" }],
    ["a host id that is not an id", { ...SUBJECT, hostId: "web-01" }],
    ["a host name that is not text", { ...SUBJECT, hostIdentifier: 1 }],
  ])("%s is refused", (_: string, body: unknown) => {
    expect(() => {
      return readHostServiceMonitorsRequest(body);
    }).toThrow(BadDataException);
  });
});

describe("what an answer is read as", () => {
  const MATCH: HostServiceMonitorMatchJSON = {
    monitor: { _id: MONITOR_ID, name: "nginx on web-01" },
    isForThisService: true,
  };

  test("its matches, in order, with what the page cannot check", () => {
    const answer: HostServiceMonitorsAnswerJSON = {
      matches: [
        MATCH,
        {
          monitor: { _id: MONITOR_ID, name: "Failed units" },
          isForThisService: false,
          doubt: { uncertainLabels: ["job"] },
        },
      ],
    };

    expect(
      readHostServiceMonitorsAnswer(JSON.parse(JSON.stringify(answer))),
    ).toEqual(answer.matches);
  });

  test.each([
    ["nothing", null],
    ["a list", [MATCH]],
    ["no matches", {}],
    ["matches that are not a list", { matches: MATCH }],
  ])("%s reads as no match", (_: string, data: unknown) => {
    expect(readHostServiceMonitorsAnswer(data)).toEqual([]);
  });

  test("an entry that is no monitor is left out, the rest kept", () => {
    expect(
      readHostServiceMonitorsAnswer({
        matches: [
          null,
          "nginx",
          { isForThisService: true },
          { monitor: { name: "no id" }, isForThisService: true },
          { monitor: { _id: "web-01", name: "not an id" } },
          MATCH,
        ],
      }),
    ).toEqual([MATCH]);
  });

  test("a doubt without its labels still says the page cannot be sure; a match that does not say it names the service does not", () => {
    expect(
      readHostServiceMonitorsAnswer({
        matches: [{ monitor: MATCH.monitor, doubt: {} }],
      }),
    ).toEqual([
      {
        monitor: MATCH.monitor,
        isForThisService: false,
        doubt: { uncertainLabels: [] },
      },
    ]);
  });
});
