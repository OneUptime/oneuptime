import RequestId, {
  isWellFormedRequestId,
  MAX_REQUEST_ID_LENGTH,
  REQUEST_ID_HEADER,
  resolveRequestId,
} from "../../../Server/Middleware/RequestId";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
  OneUptimeRequest,
} from "../../../Server/Utils/Express";
import { toErrorReference } from "../../../Types/Exception/UnexplainedError";
import { describe, expect, test } from "@jest/globals";

/*
 * ONE ID FOR A REQUEST, FROM THE INGRESS TO THE APP (#12828).
 *
 * The app made a new id for every request, whatever X-Request-Id it came
 * with, and no answer said it: the ingress's access line could not be tied
 * to the app's lines of the same request. Now an id that is well formed -
 * the ingress's always is - is kept, any other is replaced, and every answer
 * says the id in X-Request-Id.
 */

const UUID: RegExp =
  /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;

interface Handled {
  requestId: string | undefined;
  answeredWith: string | undefined;
  nextCalled: boolean;
}

// The middleware, run on a request with `headers`.
const handle: (headers: Record<string, string | undefined>) => Handled = (
  headers: Record<string, string | undefined>,
): Handled => {
  const answered: Record<string, string> = {};
  const req: ExpressRequest = { headers: headers } as unknown as ExpressRequest;
  const res: ExpressResponse = {
    setHeader: (name: string, value: string): void => {
      answered[name] = value;
    },
  } as unknown as ExpressResponse;
  let nextCalled: boolean = false;

  RequestId.middleware(req, res, ((): void => {
    nextCalled = true;
  }) as NextFunction);

  return {
    requestId: (req as OneUptimeRequest).requestId,
    answeredWith: answered[REQUEST_ID_HEADER],
    nextCalled: nextCalled,
  };
};

describe("the ids a request keeps", () => {
  test.each([
    // nginx's $request_id, and ingress-nginx's: 32 hex digits.
    ["nginx's", "3f2a9c41b07e4d6f8a1b2c3d4e5f6a7b"],
    ["a UUID", "1a2b3c4d-5e6f-4a1b-8c2d-3e4f5a6b7c8d"],
    ["upper-case hex", "1A2B3C4D-5E6F-4A1B-8C2D-3E4F5A6B7C8D"],
    [
      "a caller's own, with dots, underscores and colons",
      "1a2b3c4d.job_7:retry-2",
    ],
    ["the longest", `1a2b3c4d${"a".repeat(120)}`],
  ])("%s is kept, and the answer says it", (_kind: string, id: string) => {
    expect(handle({ "x-request-id": id })).toEqual({
      requestId: id,
      answeredWith: id,
      nextCalled: true,
    });
  });

  test("the reference a failure names is the id's own start, so a search for it finds the ingress's line too", () => {
    const id: string = "3f2a9c41b07e4d6f8a1b2c3d4e5f6a7b";

    expect(toErrorReference(handle({ "x-request-id": id }).requestId)).toBe(
      "3f2a9c41",
    );
    expect(id.startsWith(toErrorReference(id)!)).toBe(true);
  });
});

describe("the ids a request is given instead", () => {
  test("a request with none gets a UUID, which the answer says", () => {
    const handled: Handled = handle({});

    expect(handled.requestId).toMatch(UUID);
    expect(handled.answeredWith).toBe(handled.requestId);
    expect(handled.nextCalled).toBe(true);
  });

  test("each request one of its own", () => {
    expect(handle({}).requestId).not.toBe(handle({}).requestId);
  });

  test.each([
    ["empty", ""],
    ["not starting with eight hex digits", "request-1"],
    ["too short to name a reference", "1a2b3c4"],
    ["with a space", "1a2b3c4d x"],
    [
      "with a quote, which could forge a field of a line",
      '1a2b3c4d" level="INFO',
    ],
    ["with a tab", "1a2b3c4d\tx"],
    ["two ids, as Node joins a repeated header", "1a2b3c4d, 5e6f7a8b"],
    ["one character too long", `1a2b3c4d${"a".repeat(121)}`],
    ["far too long", `1a2b3c4d${"a".repeat(100000)}`],
  ])("%s: replaced whole, never trimmed", (_kind: string, sent: string) => {
    const handled: Handled = handle({ "x-request-id": sent });

    expect(handled.requestId).toMatch(UUID);
    expect(handled.requestId).not.toBe(sent);
    expect(handled.answeredWith).toBe(handled.requestId);
  });

  test("anything that is not a string is no id", () => {
    for (const value of [undefined, null, 12345678, ["1a2b3c4d"], {}]) {
      expect(isWellFormedRequestId(value)).toBe(false);
      expect(resolveRequestId(value)).toMatch(UUID);
    }
  });

  test("at most 128 characters", () => {
    expect(MAX_REQUEST_ID_LENGTH).toBe(128);
    expect(isWellFormedRequestId(`1a2b3c4d${"a".repeat(120)}`)).toBe(true);
    expect(isWellFormedRequestId(`1a2b3c4d${"a".repeat(121)}`)).toBe(false);
  });
});
