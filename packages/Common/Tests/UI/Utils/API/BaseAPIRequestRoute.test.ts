// Must stay the first import: the client's URLs are built from HOST on load.
import "./DashboardHost";
import FakeAxiosServer, { FakeTransport } from "./FakeAxiosServer";
import Label from "../../../../Models/DatabaseModels/Label";
import HTTPErrorResponse from "../../../../Types/API/HTTPErrorResponse";
import HTTPMethod from "../../../../Types/API/HTTPMethod";
import HTTPResponse from "../../../../Types/API/HTTPResponse";
import URL from "../../../../Types/API/URL";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import { APP_API_URL } from "../../../../UI/Config";
import BaseAPI from "../../../../UI/Utils/API/API";
import ModelAPI from "../../../../UI/Utils/ModelAPI/ModelAPI";
import { beforeEach, describe, expect, test } from "@jest/globals";
import axios from "axios";

jest.mock("axios", () => {
  // Keep the real helpers (axios.isAxiosError, AxiosError) and fake only the call.
  return Object.assign(jest.fn(), jest.requireActual("axios"));
});

/*
 * A REQUEST GOES TO THE ROUTE ITS PAGE WROTE, WHATEVER THE ID IN IT SAYS
 * (UI/Utils/API/API.ts).
 *
 * A page takes the id of its record from its address and puts it into the
 * route of its request, and whoever wrote the link chose that text. The
 * browser and the ingress resolve a path before picking who answers it, so a
 * path where the id goes would send the request, with the session of the
 * person who opened the link, to another route than the page's. The client
 * sends no such request: it answers as the server does for a record that is
 * not there.
 *
 * Everything runs through the real clients, down to where axios would open a
 * socket (FakeAxiosServer).
 */

const mockedAxios: FakeTransport = axios as unknown as FakeTransport;

const ID: string = "5f8a1c2e-3b4d-4e6f-8a9b-0c1d2e3f4a5b";

const API: string = APP_API_URL.toString();

let server: FakeAxiosServer;

const urlOf: (route: string) => URL = (route: string): URL => {
  return URL.fromString(API).addRoute(route);
};

beforeEach(() => {
  server = new FakeAxiosServer(mockedAxios);
});

describe("text in a route that would reach another one", () => {
  test.each([
    ["a step up", `../elsewhere/${ID}`],
    ["steps up after an id", `${ID}/../../elsewhere/${ID}`],
    ["a step up alone", ".."],
    ["a step to where it is", `./${ID}`],
    ["a step up, encoded", `%2e%2e/elsewhere/${ID}`],
    ["a step up, half encoded", `.%2E/elsewhere/${ID}`],
    ["an encoded slash", `..%2Felsewhere%2F${ID}`],
    ["an encoded slash after an id", `${ID}%2felsewhere`],
    ["a slash encoded twice", `..%252Felsewhere%252F${ID}`],
    ["a query that cuts off the rest of the route", `${ID}/elsewhere?`],
    ["a query with a value, cutting it off", `${ID}/elsewhere?a=b`],
    ["a fragment that cuts it off", `${ID}/elsewhere#`],
  ])("%s is no record, and sends nothing", async (_: string, id: string) => {
    expect(
      await ModelAPI.getItem<Label>({
        modelType: Label,
        id: new ObjectID(id),
        select: { _id: true },
      }),
    ).toBeNull();

    expect(server.sent).toEqual([]);
  });

  // A browser reads a backslash as "/", and leaves out tabs and line breaks.
  test.each([
    ["a backslash", `..\\elsewhere\\${ID}`],
    ["a tab", `.\t./elsewhere/${ID}`],
    ["a line break", `.\n./elsewhere/${ID}`],
  ])("%s cannot be in a route at all", async (_: string, id: string) => {
    await expect(
      ModelAPI.getItem<Label>({
        modelType: Label,
        id: new ObjectID(id),
        select: { _id: true },
      }),
    ).rejects.toThrow("Invalid route");

    expect(server.sent).toEqual([]);
  });

  test.each([
    HTTPMethod.GET,
    HTTPMethod.POST,
    HTTPMethod.PUT,
    HTTPMethod.DELETE,
  ])("a %s is answered not found", async (method: HTTPMethod) => {
    const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
      await BaseAPI.fetch<JSONObject>({
        method: method,
        url: urlOf(`/label/../elsewhere/${ID}`),
      });

    expect(response).toBeInstanceOf(HTTPErrorResponse);
    expect(response.statusCode).toBe(404);
    expect(BaseAPI.getFriendlyMessage(response)).toBe("Not found.");
    expect(server.sent).toEqual([]);
  });
});

describe("a route that only looks unusual is sent as it is written", () => {
  test.each([
    `/label/${ID}/get-item`,
    `/label/${ID.toUpperCase()}/get-item`,
    // Names with dots: no step up, whatever their number.
    "/kubernetes/node/ip-10-0-0-1.ec2.internal/summary",
    "/kubernetes/node/..node../summary",
    "/kubernetes/node/.../summary",
    "/kubernetes/node/.hidden",
    // An encoded character that is neither a dot nor a slash.
    "/queue/orders%20and%20refunds%3Anew/count",
    // A query of the page's own, in the route's text: its value may hold both.
    "/microsoft-teams/channels?teamId=..%2F19%3Ateam%2e",
    "/network-device-discovery-import/import/1?results=all",
  ])("%s", async (route: string) => {
    server.on(HTTPMethod.GET, `${API}${route}`, [
      { status: 200, data: { ok: true } },
    ]);

    const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
      await BaseAPI.get<JSONObject>({ url: urlOf(route) });

    expect(response.isSuccess()).toBe(true);
    expect(server.sent).toHaveLength(1);
  });

  test("a query given beside the route may hold anything", async () => {
    const query: string = "redirect=..%2F..%2Fdashboard%2F&path=../x/";

    server.on(HTTPMethod.GET, `${API}/label/${ID}?${query}`, [
      { status: 200, data: { ok: true } },
    ]);

    const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
      await BaseAPI.get<JSONObject>({
        url: URL.fromString(`${API}/label/${ID}?${query}`),
      });

    expect(response.isSuccess()).toBe(true);
    expect(server.sent).toHaveLength(1);
  });
});
