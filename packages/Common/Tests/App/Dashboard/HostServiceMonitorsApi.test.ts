import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import HostServiceMonitorsApi from "../../../../App/FeatureSet/Dashboard/src/Components/Host/HostServiceMonitorsApi";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import Color from "../../../Types/Color";
import { JSONObject } from "../../../Types/JSON";
import {
  HostServiceKind,
  HostServiceMonitorSubject,
} from "../../../Types/Monitor/HostServiceMonitors";
import API from "../../../UI/Utils/API/API";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import { HostServiceMonitorMatch } from "../../../Utils/Monitor/HostServiceMonitorMatch";

/*
 * THE MONITORS THAT WATCH A SERVICE ON A HOST, ASKED OF THE SERVER
 * (#12433): the Dashboard's side of POST /monitor/host-service-monitors. A
 * service's page sends the service and its host, and reads back each
 * monitor that watches it as the list route would have written it - its
 * status, pause flags, whether it names the service, and what the page
 * cannot check - without its steps.
 *
 * Every other suite is answered without a request (Tests/jest.setup.ts);
 * this one tests the real client, and the request it sends.
 */
jest.unmock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Host/HostServiceMonitorsApi",
);

const MONITOR_ID: string = "12433000-0000-4000-8000-000000000001";
const OTHER_MONITOR_ID: string = "12433000-0000-4000-8000-000000000002";

const SPOOLER: HostServiceMonitorSubject = {
  kind: HostServiceKind.WindowsService,
  serviceName: "MSSQL$SQL EXPRESS",
  hostId: "12433000-0000-4000-8000-0000000000a1",
  hostIdentifier: "web-01",
};

let postSpy: SpyInstance<typeof API.post>;
let answer: unknown;

beforeEach(() => {
  jest.spyOn(ModelAPI, "getCommonHeaders").mockReturnValue({
    tenantid: "12433000-0000-4000-8000-000000000000",
  });
  answer = { matches: [] };
  postSpy = jest
    .spyOn(API, "post")
    .mockImplementation((async (): Promise<unknown> => {
      return answer instanceof HTTPErrorResponse
        ? answer
        : new HTTPResponse<JSONObject>(200, answer as JSONObject, {});
    }) as never) as unknown as SpyInstance<typeof API.post>;
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("asking which monitors watch a service on a host", () => {
  test("posts the service and its host to the monitors' route, once, with the project's headers", async () => {
    await HostServiceMonitorsApi.findMonitors(SPOOLER);

    expect(postSpy).toHaveBeenCalledTimes(1);

    const request: { url: unknown; data: unknown; headers: unknown } = postSpy
      .mock.calls[0]![0] as unknown as {
      url: unknown;
      data: unknown;
      headers: unknown;
    };

    expect(String(request.url)).toMatch(/\/monitor\/host-service-monitors$/);
    expect(request.data).toEqual({
      kind: HostServiceKind.WindowsService,
      serviceName: "MSSQL$SQL EXPRESS",
      hostId: "12433000-0000-4000-8000-0000000000a1",
      hostIdentifier: "web-01",
    });
    expect(request.headers).toEqual({
      tenantid: "12433000-0000-4000-8000-000000000000",
    });
  });

  test("says how Windows starts the service when the page knows it", async () => {
    await HostServiceMonitorsApi.findMonitors({
      ...SPOOLER,
      startupMode: "auto_start",
    });

    expect(postSpy.mock.calls[0]![0]).toMatchObject({
      data: { ...SPOOLER, startupMode: "auto_start" },
    });
  });

  test("each monitor is read back as the list route writes one: its link, status and pause flags", async () => {
    answer = {
      matches: [
        {
          monitor: {
            _id: MONITOR_ID,
            name: "Spooler on web-01",
            disableActiveMonitoring: false,
            currentMonitorStatus: {
              _id: "12433000-0000-4000-8000-0000000000c1",
              name: "Operational",
              color: { _type: "Color", value: "#22c55e" },
            },
          },
          isForThisService: true,
        },
        {
          monitor: {
            _id: OTHER_MONITOR_ID,
            name: "Spooler, started automatically",
            disableActiveMonitoring: true,
          },
          isForThisService: false,
          doubt: { uncertainLabels: ["startup_mode"] },
        },
      ],
    };

    const matches: Array<HostServiceMonitorMatch> =
      await HostServiceMonitorsApi.findMonitors(SPOOLER);

    expect(matches).toHaveLength(2);

    const first: Monitor = matches[0]!.monitor;

    expect(first).toBeInstanceOf(Monitor);
    expect(first._id).toBe(MONITOR_ID);
    expect(first.name).toBe("Spooler on web-01");
    expect(first.disableActiveMonitoring).toBe(false);
    expect(first.currentMonitorStatus?.name).toBe("Operational");
    expect(first.currentMonitorStatus?.color).toBeInstanceOf(Color);
    expect(first.currentMonitorStatus?.color?.toString()).toBe("#22c55e");
    expect(first.monitorSteps).toBeUndefined();
    expect(matches[0]!.isForThisService).toBe(true);
    expect(matches[0]!.doubt).toBeUndefined();

    expect(matches[1]!.monitor._id).toBe(OTHER_MONITOR_ID);
    expect(matches[1]!.monitor.disableActiveMonitoring).toBe(true);
    expect(matches[1]!.isForThisService).toBe(false);
    expect(matches[1]!.doubt).toEqual({ uncertainLabels: ["startup_mode"] });
  });

  test("no monitor watches it: none", async () => {
    expect(await HostServiceMonitorsApi.findMonitors(SPOOLER)).toEqual([]);
  });

  test("a refusal is thrown, for the card to say why", async () => {
    const refusal: HTTPErrorResponse = new HTTPErrorResponse(
      403,
      {
        message: "You do not have permission to read this project's monitors.",
      },
      {},
    );
    answer = refusal;

    await expect(HostServiceMonitorsApi.findMonitors(SPOOLER)).rejects.toBe(
      refusal,
    );
  });
});
