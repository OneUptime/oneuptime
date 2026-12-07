import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../../../Server/Utils/Express";
import logger from "../../../Server/Utils/Logger";
import ResponseUtil from "../../../Server/Utils/Response";
import { expressErrorHandler } from "../../../Server/Utils/StartServer";
import ServiceUnavailableException from "../../../Types/Exception/ServiceUnavailableException";
import TooManyRequestsException from "../../../Types/Exception/TooManyRequestsException";

/*
 * #12925: a pod that started without ClickHouse answered what needed it with
 * a 500, which probes and collectors do not send again. While it connects
 * (ClickhouseReconnect), AnalyticsDatabaseService throws a 503 that says
 * when to try again, and both ways an error reaches the client - a route's
 * Response.sendErrorResponse and the error handler a route's next(err)
 * reaches - answer it with Retry-After.
 */

interface Captured {
  statusCode: number | null;
  body: unknown;
  headers: Map<string, string>;
}

const NOT_CONNECTED: string = "ClickHouse ingest client is not connected";

describe("a 503 that says when to try again carries Retry-After", () => {
  let captured: Captured;
  let response: ExpressResponse;
  let request: ExpressRequest;

  beforeEach(() => {
    jest.spyOn(logger, "error").mockImplementation((): void => {});
    jest.spyOn(logger, "debug").mockImplementation((): void => {});

    captured = { statusCode: null, body: undefined, headers: new Map() };

    response = {
      headersSent: false,
      status: (code: number): ExpressResponse => {
        captured.statusCode = code;
        return response;
      },
      send: (body: unknown): void => {
        captured.body = body;
      },
      setHeader: (name: string, value: string): void => {
        captured.headers.set(name.toLowerCase(), value);
      },
      getHeader: (name: string): string | undefined => {
        return captured.headers.get(name.toLowerCase());
      },
    } as unknown as ExpressResponse;

    request = {
      url: "/probe/network-flow",
      headers: {},
      socket: {},
    } as unknown as ExpressRequest;
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("Response.sendErrorResponse: 503, Retry-After and the message", () => {
    ResponseUtil.sendErrorResponse(
      request,
      response,
      new ServiceUnavailableException(NOT_CONNECTED, 10),
    );

    expect(captured.statusCode).toBe(503);
    expect(captured.headers.get("retry-after")).toBe("10");
    expect(captured.body).toEqual({ message: NOT_CONNECTED });
  });

  test("a route's next(err): 503, Retry-After and the message", () => {
    expressErrorHandler(
      new ServiceUnavailableException(NOT_CONNECTED, 10),
      request,
      response,
      (() => {}) as unknown as NextFunction,
    );

    expect(captured.statusCode).toBe(503);
    expect(captured.headers.get("retry-after")).toBe("10");
    expect(captured.body).toEqual({ error: NOT_CONNECTED });
  });

  test("a Retry-After the route set itself is kept", () => {
    response.setHeader("Retry-After", "30");

    ResponseUtil.sendErrorResponse(
      request,
      response,
      new ServiceUnavailableException(NOT_CONNECTED, 10),
    );

    expect(captured.headers.get("retry-after")).toBe("30");
  });

  test("a part of a second is rounded up", () => {
    ResponseUtil.setRetryAfterOf(
      response,
      new ServiceUnavailableException(NOT_CONNECTED, 2.5),
    );

    expect(captured.headers.get("retry-after")).toBe("3");
  });

  test("nothing is added where the exception does not say when, or is no 503", () => {
    ResponseUtil.sendErrorResponse(
      request,
      response,
      new ServiceUnavailableException("Try again later."),
    );
    expressErrorHandler(
      new TooManyRequestsException("Slow down."),
      request,
      response,
      (() => {}) as unknown as NextFunction,
    );
    ResponseUtil.setRetryAfterOf(
      response,
      Object.assign(new Error("not ours"), { retryAfterSeconds: 10 }),
    );
    ResponseUtil.setRetryAfterOf(
      response,
      new ServiceUnavailableException(NOT_CONNECTED, 0),
    );

    expect(captured.headers.has("retry-after")).toBe(false);
  });

  test("a response without headers to set, as some routes' stand-ins have, is answered as before", () => {
    const bare: ExpressResponse = {
      headersSent: false,
      status: (code: number): ExpressResponse => {
        captured.statusCode = code;
        return bare;
      },
      send: (body: unknown): void => {
        captured.body = body;
      },
    } as unknown as ExpressResponse;

    ResponseUtil.sendErrorResponse(
      request,
      bare,
      new ServiceUnavailableException(NOT_CONNECTED, 10),
    );

    expect(captured.statusCode).toBe(503);
    expect(captured.body).toEqual({ message: NOT_CONNECTED });
  });
});
