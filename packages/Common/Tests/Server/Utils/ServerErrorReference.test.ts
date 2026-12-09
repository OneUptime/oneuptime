import Response from "../../../Server/Utils/Response";
import {
  isServerErrorStatus,
  withServerErrorReference,
} from "../../../Server/Utils/ServerErrorReference";
import { expressErrorHandler } from "../../../Server/Utils/StartServer";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../../../Server/Utils/Express";
import logger, { LogAttributes } from "../../../Server/Utils/Logger";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import APIException from "../../../Types/Exception/ApiException";
import BadDataException from "../../../Types/Exception/BadDataException";
import BadDataExceptionWithDetails from "../../../Types/Exception/BadDataExceptionWithDetails";
import Exception from "../../../Types/Exception/Exception";
import QueryTimeoutException from "../../../Types/Exception/QueryTimeoutException";
import ServerException from "../../../Types/Exception/ServerException";
import ServiceUnavailableException from "../../../Types/Exception/ServiceUnavailableException";
import { getUnexplainedServerErrorMessage } from "../../../Types/Exception/UnexplainedError";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * EVERY SERVER FAILURE'S ANSWER NAMES ITS REFERENCE (#12828).
 *
 * Only a failure nobody explained named one (#6836). A statement timeout, a
 * ClickHouse error, an SMTP or LLM provider that did not answer, a
 * dependency that is down - each was answered with its message alone, so
 * the person who read it had nothing to give whoever runs the server. Now
 * every 5xx names the request's reference beside its message, and the line
 * that logged the error carries it; a refusal (4xx) is answered as it was.
 */

const REQUEST_ID: string = "7b3e1c90-1d2f-4e5a-8b6c-0a1b2c3d4e5f";
const REFERENCE: string = "7b3e1c90";

describe("withServerErrorReference", () => {
  test("names the reference beside what a 5xx says", () => {
    expect(
      withServerErrorReference(
        { message: "The query took too long." },
        { status: 504, requestId: REQUEST_ID },
      ),
    ).toEqual({ message: "The query took too long.", reference: REFERENCE });
  });

  test.each([400, 401, 403, 404, 413, 422, 429])(
    "leaves a %i as it was: a refusal is the client's",
    (status: number) => {
      const body: Record<string, string> = { message: "Refused." };

      expect(
        withServerErrorReference(body, {
          status: status,
          requestId: REQUEST_ID,
        }),
      ).toBe(body);
    },
  );

  test("keeps a reference the answer names already: another service's, passed on", () => {
    const body: Record<string, string> = { error: "x", reference: "0a0b0c0d" };

    expect(
      withServerErrorReference(body, { status: 500, requestId: REQUEST_ID }),
    ).toBe(body);
  });

  test("leaves a body that is no JSON object, and a request with no id, as they were", () => {
    const array: Array<string> = ["a"];
    const instance: Error = new Error("x");

    expect(
      withServerErrorReference("text", { status: 500, requestId: REQUEST_ID }),
    ).toBe("text");
    expect(
      withServerErrorReference(array, { status: 500, requestId: REQUEST_ID }),
    ).toBe(array);
    expect(
      withServerErrorReference(instance, {
        status: 500,
        requestId: REQUEST_ID,
      }),
    ).toBe(instance);
    expect(
      withServerErrorReference({ error: "x" }, { status: 500, requestId: "" }),
    ).toEqual({ error: "x" });
    expect(
      withServerErrorReference(
        { error: "x" },
        { status: 500, requestId: undefined },
      ),
    ).toEqual({ error: "x" });
  });

  test("never changes the body it was given", () => {
    const body: Record<string, string> = { error: "x" };

    withServerErrorReference(body, { status: 500, requestId: REQUEST_ID });

    expect(body).toEqual({ error: "x" });
  });

  test("a server failure's status is 500 to 599", () => {
    expect(
      [499, 500, 503, 599, 600, 500.5, "500", NaN].map(isServerErrorStatus),
    ).toEqual([false, true, true, true, false, false, false, false]);
  });
});

interface Captured {
  statuses: Array<number>;
  bodies: Array<Record<string, unknown>>;
  errorLines: Array<{ body: unknown; attributes: LogAttributes | undefined }>;
}

let captured: Captured;
let res: ExpressResponse;

const request: ExpressRequest = {
  requestId: REQUEST_ID,
  method: "POST",
  originalUrl: "/api/monitor",
  url: "/monitor",
} as unknown as ExpressRequest;

beforeEach(() => {
  captured = { statuses: [], bodies: [], errorLines: [] };

  jest
    .spyOn(logger, "error")
    .mockImplementation(
      (body: unknown, attributes?: LogAttributes | undefined): void => {
        captured.errorLines.push({ body, attributes });
      },
    );
  jest.spyOn(logger, "debug").mockImplementation((): void => {});
  jest.spyOn(logger, "warn").mockImplementation((): void => {});

  res = {
    headersSent: false,
    status: (code: number): ExpressResponse => {
      captured.statuses.push(code);
      return res;
    },
    send: (body: Record<string, unknown>): ExpressResponse => {
      captured.bodies.push(body);
      return res;
    },
  } as unknown as ExpressResponse;
});

afterEach(() => {
  jest.restoreAllMocks();
});

const handle: (err: unknown) => void = (err: unknown): void => {
  expressErrorHandler(
    err as Error,
    request,
    res,
    (() => {}) as unknown as NextFunction,
  );
};

// The line that logged `error`, with the request's attributes.
const lineOf: (
  error: unknown,
) => { body: unknown; attributes: LogAttributes | undefined } | undefined = (
  error: unknown,
) => {
  return captured.errorLines.find((line: { body: unknown }): boolean => {
    return line.body === error;
  });
};

describe("the error handler names the reference on every failure it answers", () => {
  test("an Exception's own words, with the reference, and the line that logged it carries the request's id", () => {
    const error: ServiceUnavailableException = new ServiceUnavailableException(
      "The mail provider did not answer.",
    );

    handle(error);

    expect(captured.statuses).toEqual([503]);
    expect(captured.bodies).toEqual([
      { error: "The mail provider did not answer.", reference: REFERENCE },
    ]);
    // Its own line: the logger prints the reference in front of it (#12829).
    expect(lineOf(error)?.attributes?.requestId).toBe(REQUEST_ID);
  });

  test("an Exception whose code is no status: a 500 with its words and the reference", () => {
    handle(new APIException("The LLM provider refused the connection."));

    expect(captured.statuses).toEqual([500]);
    expect(captured.bodies).toEqual([
      {
        error: "The LLM provider refused the connection.",
        reference: REFERENCE,
      },
    ]);
  });

  test("another service's words, passed on as they came, with this request's reference", () => {
    handle(
      new HTTPErrorResponse(
        502,
        { error: "The SMTP server refused the sender address." },
        {},
      ),
    );

    expect(captured.statuses).toEqual([502]);
    expect(captured.bodies).toEqual([
      {
        error: "The SMTP server refused the sender address.",
        reference: REFERENCE,
      },
    ]);
  });

  test("another service's answer that names its own reference keeps it", () => {
    const upstream: Record<string, string> = {
      error: getUnexplainedServerErrorMessage("0a0b0c0d"),
      reference: "0a0b0c0d",
    };

    handle(new HTTPErrorResponse(500, upstream, {}));

    expect(captured.bodies).toEqual([upstream]);
  });

  test("a rejected promise: what it was rejected with is logged, as itself, and answered with the reference", async () => {
    const error: QueryTimeoutException = new QueryTimeoutException(
      "This search took too long. Narrow the time range.",
    );
    const rejection: Promise<never> = Promise.reject(error);

    handle(rejection);

    await rejection.catch((): void => {});
    await new Promise<void>((resolve: () => void): void => {
      setTimeout(resolve, 0);
    });

    expect(captured.statuses).toEqual([504]);
    expect(captured.bodies).toEqual([
      {
        error: "This search took too long. Narrow the time range.",
        reference: REFERENCE,
      },
    ]);
    // Its line holds the error and its stack, never the promise.
    expect(lineOf(error)?.attributes?.requestId).toBe(REQUEST_ID);
    expect(lineOf(rejection)).toBeUndefined();
  });

  test("a refusal is answered as it was: its words, no reference, and no error line", () => {
    handle(new BadDataException("Pick at least one probe."));

    expect(captured.statuses).toEqual([400]);
    expect(captured.bodies).toEqual([{ error: "Pick at least one probe." }]);
    expect(captured.errorLines).toEqual([]);
  });
});

describe("Response.sendErrorResponse names the reference on every failure it answers", () => {
  test("a ServerException's words, with the reference, beside its details", () => {
    const error: ServerException = new ServerException(
      "The queue did not take the job.",
    );

    Response.sendErrorResponse(request, res, error);

    expect(captured.statuses).toEqual([500]);
    expect(captured.bodies).toEqual([
      { message: "The queue did not take the job.", reference: REFERENCE },
    ]);
    expect(lineOf(error)?.attributes?.requestId).toBe(REQUEST_ID);
  });

  test("a refusal's words and details, as they were, with no reference", () => {
    Response.sendErrorResponse(
      request,
      res,
      new BadDataExceptionWithDetails("The rule is not valid.", {
        field: "threshold",
      }),
    );

    expect(captured.statuses).toEqual([400]);
    expect(captured.bodies[0]?.["reference"]).toBeUndefined();
    expect(captured.bodies[0]?.["message"]).toBe("The rule is not valid.");
  });

  test("a failure with no words keeps the #6836 sentence and its reference", () => {
    Response.sendErrorResponse(
      request,
      res,
      new Exception(500 as never, "Server Error"),
    );

    expect(captured.bodies).toEqual([
      {
        message: getUnexplainedServerErrorMessage(REFERENCE),
        reference: REFERENCE,
      },
    ]);
  });
});
