import {
  executeApiRequest,
  getAdminDoctorHealth,
  getServerVersion,
  readAnswerHeader,
  ApiRequestError,
  ApiRequestOptions,
  AdminDoctorResult,
} from "../Core/ApiClient";
import API from "Common/Utils/API";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import { JSONValue } from "Common/Types/JSON";

// Mock the Common/Utils/API module
jest.mock("Common/Utils/API", () => {
  const mockPost: jest.Mock = jest.fn();
  const mockPut: jest.Mock = jest.fn();
  const mockDelete: jest.Mock = jest.fn();
  const mockGet: jest.Mock = jest.fn();

  function MockAPI(
    this: { protocol: string; hostname: string },
    protocol: string,
    hostname: string,
    _route: string,
  ): void {
    this.protocol = protocol;
    this.hostname = hostname;
  }

  MockAPI.post = mockPost;
  MockAPI.put = mockPut;
  MockAPI.delete = mockDelete;
  MockAPI.get = mockGet;

  return {
    __esModule: true,
    default: MockAPI,
  };
});

function createSuccessResponse(
  data: Record<string, unknown> | Record<string, unknown>[],
): {
  data: Record<string, unknown> | Record<string, unknown>[];
  statusCode: number;
} {
  return { data, statusCode: 200 };
}

function createErrorResponse(
  statusCode: number,
  message: string,
): HTTPErrorResponse {
  /*
   * HTTPErrorResponse computes `message` from `.data` via a getter.
   * We create a proper prototype chain and set data to contain the message.
   */
  const resp: HTTPErrorResponse = Object.create(HTTPErrorResponse.prototype);
  resp.statusCode = statusCode;
  /*
   * HTTPResponse stores data in _jsonData and exposes it via `data` getter
   * But since the prototype chain may not have full getters, we define them
   */
  Object.defineProperty(resp, "data", {
    get: (): { message: string } => {
      return { message: message };
    },
    configurable: true,
  });
  return resp;
}

describe("ApiClient", () => {
  let mockPost: jest.Mock;
  let mockPut: jest.Mock;
  let mockDelete: jest.Mock;

  beforeEach(() => {
    mockPost = API.post as jest.Mock;
    mockPut = API.put as jest.Mock;
    mockDelete = API.delete as jest.Mock;
    (mockPost as jest.Mock).mockReset();
    (mockPut as jest.Mock).mockReset();
    (mockDelete as jest.Mock).mockReset();
  });

  const baseOptions: ApiRequestOptions = {
    apiUrl: "https://oneuptime.com",
    apiKey: "test-api-key",
    apiPath: "/incident",
    operation: "create",
  };

  describe("create operation", () => {
    it("should make a POST request with data wrapped in { data: ... }", async () => {
      (mockPost as jest.Mock).mockResolvedValue(
        createSuccessResponse({ _id: "123" }),
      );

      const result: JSONValue = await executeApiRequest({
        ...baseOptions,
        operation: "create",
        data: { name: "Test Incident" },
      });

      expect(mockPost).toHaveBeenCalledTimes(1);
      // eslint-disable-next-line @typescript-eslint/no-explicit-any
      const callArgs: any = (mockPost as jest.Mock).mock.calls[0][0];
      expect(callArgs.data).toEqual({ data: { name: "Test Incident" } });
      expect(result).toEqual({ _id: "123" });
    });

    // A create names what it left out in a header (#10136): handed over as sent.
    it("hands the answer's headers to onAnswerHeaders", async () => {
      (mockPost as jest.Mock).mockResolvedValue({
        ...createSuccessResponse({ _id: "123" }),
        headers: { "x-oneuptime-fields-left-out": "lastRollupAt" },
      });
      const onAnswerHeaders: jest.Mock = jest.fn();

      const result: JSONValue = await executeApiRequest({
        ...baseOptions,
        operation: "create",
        data: { name: "Copied", lastRollupAt: "2026-11-19T10:00:00.000Z" },
        onAnswerHeaders: onAnswerHeaders,
      });

      expect(result).toEqual({ _id: "123" });
      expect(onAnswerHeaders).toHaveBeenCalledWith({
        "x-oneuptime-fields-left-out": "lastRollupAt",
      });
    });

    it("an answer without headers hands an empty set of them", async () => {
      (mockPost as jest.Mock).mockResolvedValue(
        createSuccessResponse({ _id: "123" }),
      );
      const onAnswerHeaders: jest.Mock = jest.fn();

      await executeApiRequest({
        ...baseOptions,
        operation: "create",
        onAnswerHeaders: onAnswerHeaders,
      });

      expect(onAnswerHeaders).toHaveBeenCalledWith({});
    });

    it("should use empty object when no data provided for create", async () => {
      (mockPost as jest.Mock).mockResolvedValue(
        createSuccessResponse({ _id: "123" }),
      );

      await executeApiRequest({
        ...baseOptions,
        operation: "create",
      });

      // eslint-disable-next-line @typescript-eslint/no-explicit-any
      const callArgs: any = (mockPost as jest.Mock).mock.calls[0][0];
      expect(callArgs.data).toEqual({ data: {} });
    });
  });

  describe("read operation", () => {
    it("should make a POST request with select and id in route", async () => {
      (mockPost as jest.Mock).mockResolvedValue(
        createSuccessResponse({ _id: "abc", name: "Test" }),
      );

      const result: JSONValue = await executeApiRequest({
        ...baseOptions,
        operation: "read",
        id: "abc-123",
        select: { _id: true, name: true },
      });

      expect(mockPost).toHaveBeenCalledTimes(1);
      // eslint-disable-next-line @typescript-eslint/no-explicit-any
      const callArgs: any = (mockPost as jest.Mock).mock.calls[0][0];
      expect(callArgs.url.toString()).toContain("abc-123/get-item");
      expect(callArgs.data).toEqual({ select: { _id: true, name: true } });
      expect(result).toEqual({ _id: "abc", name: "Test" });
    });

    it("should use empty select when none provided", async () => {
      (mockPost as jest.Mock).mockResolvedValue(createSuccessResponse({}));

      await executeApiRequest({
        ...baseOptions,
        operation: "read",
        id: "abc-123",
      });

      // eslint-disable-next-line @typescript-eslint/no-explicit-any
      const callArgs: any = (mockPost as jest.Mock).mock.calls[0][0];
      expect(callArgs.data).toEqual({ select: {} });
    });

    it("should build route without id when no id provided", async () => {
      (mockPost as jest.Mock).mockResolvedValue(createSuccessResponse({}));

      await executeApiRequest({
        ...baseOptions,
        operation: "read",
      });

      // eslint-disable-next-line @typescript-eslint/no-explicit-any
      const callArgs: any = (mockPost as jest.Mock).mock.calls[0][0];
      expect(callArgs.url.toString()).toContain("/api/incident");
      expect(callArgs.url.toString()).not.toContain("/get-item");
    });
  });

  describe("list operation", () => {
    it("should make a POST request with query, select, skip, limit, sort", async () => {
      (mockPost as jest.Mock).mockResolvedValue(
        createSuccessResponse({ data: [] }),
      );

      await executeApiRequest({
        ...baseOptions,
        operation: "list",
        query: { status: "active" },
        select: { _id: true },
        skip: 5,
        limit: 20,
        sort: { createdAt: -1 },
      });

      expect(mockPost).toHaveBeenCalledTimes(1);
      // eslint-disable-next-line @typescript-eslint/no-explicit-any
      const callArgs: any = (mockPost as jest.Mock).mock.calls[0][0];
      expect(callArgs.url.toString()).toContain("/get-list");
      expect(callArgs.data).toEqual({
        query: { status: "active" },
        select: { _id: true },
        skip: 5,
        limit: 20,
        sort: { createdAt: -1 },
      });
    });

    it("should use defaults when no query options provided", async () => {
      (mockPost as jest.Mock).mockResolvedValue(
        createSuccessResponse({ data: [] }),
      );

      await executeApiRequest({
        ...baseOptions,
        operation: "list",
      });

      // eslint-disable-next-line @typescript-eslint/no-explicit-any
      const callArgs: any = (mockPost as jest.Mock).mock.calls[0][0];
      expect(callArgs.data).toEqual({
        query: {},
        select: {},
        skip: 0,
        limit: 10,
        sort: {},
      });
    });
  });

  describe("count operation", () => {
    it("should make a POST request to /count path", async () => {
      (mockPost as jest.Mock).mockResolvedValue(
        createSuccessResponse({ count: 42 }),
      );

      const result: JSONValue = await executeApiRequest({
        ...baseOptions,
        operation: "count",
        query: { status: "active" },
      });

      expect(mockPost).toHaveBeenCalledTimes(1);
      // eslint-disable-next-line @typescript-eslint/no-explicit-any
      const callArgs: any = (mockPost as jest.Mock).mock.calls[0][0];
      expect(callArgs.url.toString()).toContain("/count");
      expect(result).toEqual({ count: 42 });
    });
  });

  describe("update operation", () => {
    it("should make a PUT request with data", async () => {
      (mockPut as jest.Mock).mockResolvedValue(
        createSuccessResponse({ _id: "abc" }),
      );

      const result: JSONValue = await executeApiRequest({
        ...baseOptions,
        operation: "update",
        id: "abc-123",
        data: { name: "Updated" },
      });

      expect(mockPut).toHaveBeenCalledTimes(1);
      // eslint-disable-next-line @typescript-eslint/no-explicit-any
      const callArgs: any = (mockPut as jest.Mock).mock.calls[0][0];
      expect(callArgs.url.toString()).toContain("abc-123");
      expect(callArgs.data).toEqual({ data: { name: "Updated" } });
      expect(result).toEqual({ _id: "abc" });
    });

    it("should use empty object when no data provided for update", async () => {
      (mockPut as jest.Mock).mockResolvedValue(createSuccessResponse({}));

      await executeApiRequest({
        ...baseOptions,
        operation: "update",
        id: "abc-123",
      });

      // eslint-disable-next-line @typescript-eslint/no-explicit-any
      const callArgs: any = (mockPut as jest.Mock).mock.calls[0][0];
      expect(callArgs.data).toEqual({ data: {} });
    });

    it("should build route without id when no id provided", async () => {
      (mockPut as jest.Mock).mockResolvedValue(createSuccessResponse({}));

      await executeApiRequest({
        ...baseOptions,
        operation: "update",
      });

      // eslint-disable-next-line @typescript-eslint/no-explicit-any
      const callArgs: any = (mockPut as jest.Mock).mock.calls[0][0];
      expect(callArgs.url.toString()).toContain("/api/incident");
    });
  });

  describe("delete operation", () => {
    it("should make a DELETE request", async () => {
      (mockDelete as jest.Mock).mockResolvedValue(createSuccessResponse({}));

      await executeApiRequest({
        ...baseOptions,
        operation: "delete",
        id: "abc-123",
      });

      expect(mockDelete).toHaveBeenCalledTimes(1);
      // eslint-disable-next-line @typescript-eslint/no-explicit-any
      const callArgs: any = (mockDelete as jest.Mock).mock.calls[0][0];
      expect(callArgs.url.toString()).toContain("abc-123");
      expect(callArgs.data).toBeUndefined();
    });

    it("should build route without id when no id provided", async () => {
      (mockDelete as jest.Mock).mockResolvedValue(createSuccessResponse({}));

      await executeApiRequest({
        ...baseOptions,
        operation: "delete",
      });

      // eslint-disable-next-line @typescript-eslint/no-explicit-any
      const callArgs: any = (mockDelete as jest.Mock).mock.calls[0][0];
      expect(callArgs.url.toString()).toContain("/api/incident");
    });

    /*
     * What a delete says besides the record (#9949): what the workflows
     * that run as a deleted custom role run as instead, in the body the
     * API reads it from.
     */
    it("sends what the delete says besides the record as miscDataProps", async () => {
      (mockDelete as jest.Mock).mockResolvedValue(createSuccessResponse({}));

      await executeApiRequest({
        ...baseOptions,
        apiPath: "/custom-role",
        operation: "delete",
        id: "5a0e0000-0000-4000-8000-0000000000aa",
        miscDataProps: {
          workflowsRunAs: "CustomRole",
          workflowsRunAsCustomRoleId: "5a0e0000-0000-4000-8000-0000000000bb",
        },
      });

      // eslint-disable-next-line @typescript-eslint/no-explicit-any
      const callArgs: any = (mockDelete as jest.Mock).mock.calls[0][0];
      expect(callArgs.url.toString()).toContain(
        "/api/custom-role/5a0e0000-0000-4000-8000-0000000000aa/",
      );
      expect(callArgs.data).toEqual({
        miscDataProps: {
          workflowsRunAs: "CustomRole",
          workflowsRunAsCustomRoleId: "5a0e0000-0000-4000-8000-0000000000bb",
        },
      });
    });

    it("sends no body for a delete that says nothing besides the record", async () => {
      for (const miscDataProps of [{}, undefined]) {
        (mockDelete as jest.Mock).mockReset();
        (mockDelete as jest.Mock).mockResolvedValue(createSuccessResponse({}));

        await executeApiRequest({
          ...baseOptions,
          apiPath: "/custom-role",
          operation: "delete",
          id: "5a0e0000-0000-4000-8000-0000000000aa",
          miscDataProps,
        });

        // eslint-disable-next-line @typescript-eslint/no-explicit-any
        const callArgs: any = (mockDelete as jest.Mock).mock.calls[0][0];
        expect(callArgs.data).toBeUndefined();
        expect("data" in callArgs).toBe(false);
      }
    });

    it("shows a refused delete as the API's own words", async () => {
      (mockDelete as jest.Mock).mockResolvedValue(
        createErrorResponse(
          400,
          'The workflow "Close stale incidents" runs as the custom role "Incident Responder".',
        ),
      );

      await expect(
        executeApiRequest({
          ...baseOptions,
          apiPath: "/custom-role",
          operation: "delete",
          id: "5a0e0000-0000-4000-8000-0000000000aa",
        }),
      ).rejects.toThrow(
        'API error (400): The workflow "Close stale incidents" runs as the custom role "Incident Responder".',
      );
    });
  });

  describe("error handling", () => {
    it("should throw on HTTPErrorResponse", async () => {
      (mockPost as jest.Mock).mockResolvedValue(
        createErrorResponse(500, "Server Error"),
      );

      await expect(
        executeApiRequest({ ...baseOptions, operation: "create", data: {} }),
      ).rejects.toThrow("API error");
    });

    it("should include status code in error message", async () => {
      (mockPost as jest.Mock).mockResolvedValue(
        createErrorResponse(403, "Forbidden"),
      );

      await expect(
        executeApiRequest({ ...baseOptions, operation: "list" }),
      ).rejects.toThrow("403");
    });

    it("should handle error response with no message", async () => {
      (mockPost as jest.Mock).mockResolvedValue(createErrorResponse(500, ""));

      await expect(
        executeApiRequest({ ...baseOptions, operation: "list" }),
      ).rejects.toThrow("API error");
    });

    /*
     * A read by id of a record that does not exist, is in another project or
     * is one the key may not read answers 404: the command fails with the
     * status in its message, which the error handler exits on with the
     * not-found code (3) - it never prints an empty record.
     */
    it("should fail a read by id that answers 404, naming the status", async () => {
      (mockPost as jest.Mock).mockResolvedValue(
        createErrorResponse(404, "Incident not found."),
      );

      await expect(
        executeApiRequest({
          ...baseOptions,
          operation: "read",
          id: "abc-123",
          select: { _id: true },
        }),
      ).rejects.toThrow("API error (404): Incident not found.");
    });

    /*
     * A refused answer keeps its status and the Retry-After it sent, for a
     * caller that waits and asks again (`oneuptime logs --follow`, #12464),
     * under the message every command has always printed.
     */
    it("keeps a refused answer's status and its Retry-After", async () => {
      const refused: HTTPErrorResponse = createErrorResponse(
        429,
        "Too many requests.",
      );
      refused.headers = { "Retry-After": "12" };
      (mockPost as jest.Mock).mockResolvedValue(refused);

      const error: unknown = await executeApiRequest({
        ...baseOptions,
        operation: "list",
      }).catch((caught: unknown) => {
        return caught;
      });

      expect(error).toBeInstanceOf(ApiRequestError);
      expect(error).toBeInstanceOf(Error);
      expect((error as ApiRequestError).message).toBe(
        "API error (429): Too many requests.",
      );
      expect((error as ApiRequestError).statusCode).toBe(429);
      expect((error as ApiRequestError).retryAfter).toBe("12");
    });

    it("has no Retry-After for a refused answer that sent none", async () => {
      (mockPost as jest.Mock).mockResolvedValue(
        createErrorResponse(500, "Server Error"),
      );

      const error: unknown = await executeApiRequest({
        ...baseOptions,
        operation: "list",
      }).catch((caught: unknown) => {
        return caught;
      });

      expect((error as ApiRequestError).statusCode).toBe(500);
      expect((error as ApiRequestError).retryAfter).toBeUndefined();
    });

    it("reads an answer's header whatever the case of its name", () => {
      expect(
        readAnswerHeader({ Date: "Thu, 03 Dec 2026 12:00:00 GMT" }, "date"),
      ).toBe("Thu, 03 Dec 2026 12:00:00 GMT");
      expect(readAnswerHeader({ "retry-after": ["5"] }, "Retry-After")).toBe(
        "5",
      );
      expect(readAnswerHeader({ date: 5 }, "date")).toBeUndefined();
      expect(readAnswerHeader(undefined, "date")).toBeUndefined();
    });
  });

  describe("headers", () => {
    it("should include APIKey, Content-Type, and Accept headers", async () => {
      (mockPost as jest.Mock).mockResolvedValue(createSuccessResponse({}));

      await executeApiRequest({
        ...baseOptions,
        operation: "create",
        data: { name: "Test" },
      });

      // eslint-disable-next-line @typescript-eslint/no-explicit-any
      const callArgs: any = (mockPost as jest.Mock).mock.calls[0][0];
      expect(callArgs.headers["APIKey"]).toBe("test-api-key");
      expect(callArgs.headers["Content-Type"]).toBe("application/json");
      expect(callArgs.headers["Accept"]).toBe("application/json");
    });
  });

  /*
   * GET /api/version answers {"version":"14.0.101","commit":"..."}, and a
   * OneUptime built without a release answers "unknown": whoami --check
   * compares only a release with the CLI's.
   */
  describe("the server's version", () => {
    let mockGet: jest.Mock;

    beforeEach(() => {
      mockGet = API.get as jest.Mock;
      mockGet.mockReset();
    });

    it("asks /api/version of the address, with no key", async () => {
      mockGet.mockResolvedValue(
        createSuccessResponse({ version: "14.0.101", commit: "abc123" }),
      );

      expect(await getServerVersion("https://oneuptime.example.com")).toBe(
        "14.0.101",
      );

      // eslint-disable-next-line @typescript-eslint/no-explicit-any
      const callArgs: any = mockGet.mock.calls[0][0];
      expect(callArgs.url.toString()).toBe(
        "https://oneuptime.example.com/api/version",
      );
      expect(callArgs.headers["APIKey"]).toBeUndefined();
    });

    it.each([
      [{ version: " 14.0.101 " }, "14.0.101"],
      [{ version: "1.0.0" }, "1.0.0"],
      [{ version: "unknown", commit: "unknown" }, null],
      [{ version: "" }, null],
      [{ version: "14.0" }, null],
      [{ version: 14 }, null],
      [{}, null],
    ])(
      "reads %j as %s",
      async (data: Record<string, unknown>, expected: string | null) => {
        mockGet.mockResolvedValue(createSuccessResponse(data));

        expect(await getServerVersion("https://oneuptime.com")).toBe(expected);
      },
    );

    it("is null when the address answers an error", async () => {
      mockGet.mockResolvedValue(createErrorResponse(404, "Not Found"));

      expect(await getServerVersion("https://oneuptime.com")).toBeNull();
    });

    it("passes sameServerRedirectsOnly: true on version requests", async () => {
      mockGet.mockResolvedValue(createSuccessResponse({ version: "18.1.0" }));

      await getServerVersion("https://oneuptime.com");

      // eslint-disable-next-line @typescript-eslint/no-explicit-any
      const callArgs: any = mockGet.mock.calls[0][0];
      expect(callArgs.options).toEqual({ sameServerRedirectsOnly: true });
    });
  });

  describe("same-server redirect protection", () => {
    it("passes sameServerRedirectsOnly: true on POST, PUT, and DELETE requests", async () => {
      (mockPost as jest.Mock).mockResolvedValue(
        createSuccessResponse({ data: [] }),
      );
      (mockPut as jest.Mock).mockResolvedValue(createSuccessResponse({}));
      (mockDelete as jest.Mock).mockResolvedValue(createSuccessResponse({}));

      await executeApiRequest({ ...baseOptions, operation: "list" });
      await executeApiRequest({
        ...baseOptions,
        operation: "update",
        id: "123",
        data: { title: "x" },
      });
      await executeApiRequest({
        ...baseOptions,
        operation: "delete",
        id: "123",
      });

      expect((mockPost as jest.Mock).mock.calls[0][0].options).toEqual({
        sameServerRedirectsOnly: true,
      });
      expect((mockPut as jest.Mock).mock.calls[0][0].options).toEqual({
        sameServerRedirectsOnly: true,
      });
      expect((mockDelete as jest.Mock).mock.calls[0][0].options).toEqual({
        sameServerRedirectsOnly: true,
      });
    });
  });

  describe("admin doctor health", () => {
    let mockGet: jest.Mock;

    beforeEach(() => {
      mockGet = API.get as jest.Mock;
      mockGet.mockReset();
    });

    it("queries /api/admin/health/doctor live, with APIKey and sameServerRedirectsOnly", async () => {
      // An InstallationHealthAnswer: what OneUptime Health lists (#12810).
      const answer: Record<string, unknown> = {
        findings: [],
        checked: ["postgres", "clickhouse", "valkey"],
        unchecked: [],
        version: {
          current: "14.0.100",
          latest: null,
          isUpdateAvailable: false,
          isUpdateCheckDisabled: false,
        },
        products: null,
        addressProof: null,
        checkedAt: "2026-12-04T10:00:00.000Z",
      };
      mockGet.mockResolvedValue(createSuccessResponse(answer));

      const result: AdminDoctorResult = await getAdminDoctorHealth({
        apiUrl: "https://oneuptime.example.com/",
        apiKey: "secret-key",
      });

      expect(result).toEqual({
        status: "ok",
        statusCode: 200,
        data: answer,
      });
      // eslint-disable-next-line @typescript-eslint/no-explicit-any
      const callArgs: any = mockGet.mock.calls[0][0];
      // Checked now, not the answer the Workers stored (#12786).
      expect(callArgs.url.toString()).toBe(
        "https://oneuptime.example.com/api/admin/health/doctor?live=true",
      );
      expect(callArgs.headers["APIKey"]).toBe("secret-key");
      expect(callArgs.options).toEqual({ sameServerRedirectsOnly: true });
    });

    it("marks 401/403 responses as skipped without throwing", async () => {
      mockGet.mockResolvedValue(createErrorResponse(403, "Forbidden"));

      const result: AdminDoctorResult = await getAdminDoctorHealth({
        apiUrl: "https://oneuptime.example.com",
        apiKey: "project-key",
      });

      expect(result).toEqual({
        status: "skipped",
        statusCode: 403,
        message: "Forbidden",
      });
    });

    it("returns error status on 500 server failures", async () => {
      mockGet.mockResolvedValue(
        createErrorResponse(500, "Internal Server Error"),
      );

      const result: AdminDoctorResult = await getAdminDoctorHealth({
        apiUrl: "https://oneuptime.example.com",
        apiKey: "project-key",
      });

      expect(result).toEqual({
        status: "error",
        statusCode: 500,
        message: "Internal Server Error",
      });
    });
  });

  describe("default/unknown operation", () => {
    it("should handle unknown operation in buildRequestData (falls to default)", async () => {
      // The "delete" case hits the default branch in buildRequestData returning undefined
      (mockDelete as jest.Mock).mockResolvedValue(createSuccessResponse({}));

      await executeApiRequest({
        ...baseOptions,
        operation: "delete",
        id: "123",
      });

      // Should not send data for delete
      // eslint-disable-next-line @typescript-eslint/no-explicit-any
      const callArgs: any = (mockDelete as jest.Mock).mock.calls[0][0];
      expect(callArgs.data).toBeUndefined();
    });
  });
});
