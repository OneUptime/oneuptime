import StatusPageAPI from "../../../Server/API/StatusPageAPI";
import CustomDomainServerReadiness from "../../../Server/Utils/CustomDomain/CustomDomainServerReadiness";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../../../Server/Utils/Express";
import Response from "../../../Server/Utils/Response";
import { LARGE_REQUEST_BODY_BYTES } from "../../../Server/Utils/RequestBodyLimit";
import BadDataException from "../../../Types/Exception/BadDataException";
import PayloadTooLargeException from "../../../Types/Exception/PayloadTooLargeException";
import { JSONObject } from "../../../Types/JSON";
import { mockRouter } from "./Helpers";
import {
  beforeAll,
  beforeEach,
  describe,
  expect,
  it,
  jest,
} from "@jest/globals";
import type { Mock } from "jest-mock";
import { EventEmitter } from "events";

// Avoid the unrelated PasswordHash TS5.9 Buffer/BinaryLike compile failure.
jest.mock("../../../Server/Utils/PasswordHash", () => {
  return {
    __esModule: true,
    default: class PasswordHashStub {},
  };
});

jest.mock("../../../Server/Utils/Express", () => {
  return {
    getRouter: () => {
      return mockRouter;
    },
  };
});

jest.mock("../../../Server/Utils/Response", () => {
  return {
    sendEntityArrayResponse: jest.fn(),
    sendJsonObjectResponse: jest.fn(),
    sendEmptySuccessResponse: jest.fn(),
    sendEntityResponse: jest.fn(),
    sendErrorResponse: jest.fn(),
    sendFileResponse: jest.fn(),
    setNoCacheHeaders: jest.fn(),
  };
});

/*
 * GET /status-page-api/custom-domain-readiness/:proof - what `npm run
 * doctor` and diagnose.sh ask HOST for, through whatever stands in front of
 * OneUptime (#7050, #7051). A proof only this installation made opens it;
 * the answer says how that request reached the app, so the tools can tell
 * whether a proxy passed on the host name and the scheme the browser used.
 * Anything else is refused, and says nothing of how it arrived.
 */

const READINESS_ROUTE: string = "/status-page/custom-domain-readiness/:proof";

/*
 * POST to the same address: the address check's bodies (#12976), 5 MB then
 * 50 MB through the proxy in front, counted and dropped, so a 413 is the
 * proxy's. Only with a proof made minutes ago, checked before a byte of
 * the body is read.
 */
async function send(data: {
  proof: string;
  chunks: Array<Buffer>;
}): Promise<Answer & { paused: boolean }> {
  const sendJson: Mock = Response.sendJsonObjectResponse as unknown as Mock;
  const sendError: Mock = Response.sendErrorResponse as unknown as Mock;
  const jsonBefore: number = sendJson.mock.calls.length;
  const errorsBefore: number = sendError.mock.calls.length;
  const body: EventEmitter & {
    params: Record<string, string>;
    headers: Record<string, string>;
    paused: boolean;
    pause: () => void;
  } = Object.assign(new EventEmitter(), {
    params: { proof: data.proof },
    headers: { host: "oneuptime.example.com" },
    paused: false,
    pause: (): void => {
      body.paused = true;
    },
  });

  // After the route listens, as a request's body comes.
  setTimeout(() => {
    for (const chunk of data.chunks) {
      body.emit("data", chunk);
    }

    body.emit("end");
  }, 0);

  await mockRouter.match("post", READINESS_ROUTE).handlerFunction(
    body as unknown as ExpressRequest,
    {
      send: jest.fn(),
      setHeader: jest.fn(),
      status: jest.fn().mockReturnThis(),
      headersSent: false,
    } as unknown as ExpressResponse,
    jest.fn() as unknown as NextFunction,
  );

  const sent: Array<unknown> | undefined = sendJson.mock.calls[jsonBefore];
  const refused: Array<unknown> | undefined =
    sendError.mock.calls[errorsBefore];

  return {
    sent: sent ? (sent[2] as JSONObject) : undefined,
    refused: refused ? refused[2] : undefined,
    paused: body.paused,
  };
}

interface Answer {
  sent: JSONObject | undefined;
  refused: unknown;
}

async function ask(data: {
  proof: string;
  headers: Record<string, string>;
  secure?: boolean;
}): Promise<Answer> {
  const sendJson: Mock = Response.sendJsonObjectResponse as unknown as Mock;
  const sendError: Mock = Response.sendErrorResponse as unknown as Mock;
  const jsonBefore: number = sendJson.mock.calls.length;
  const errorsBefore: number = sendError.mock.calls.length;

  await mockRouter.match("get", READINESS_ROUTE).handlerFunction(
    {
      params: { proof: data.proof },
      headers: data.headers,
      secure: data.secure === true,
      query: {},
      body: {},
    } as unknown as ExpressRequest,
    {
      send: jest.fn(),
      setHeader: jest.fn(),
      status: jest.fn().mockReturnThis(),
    } as unknown as ExpressResponse,
    jest.fn() as unknown as NextFunction,
  );

  const sent: Array<unknown> | undefined = sendJson.mock.calls[jsonBefore];
  const refused: Array<unknown> | undefined =
    sendError.mock.calls[errorsBefore];

  return {
    sent: sent ? (sent[2] as JSONObject) : undefined,
    refused: refused ? refused[2] : undefined,
  };
}

describe("the custom domain readiness route", () => {
  beforeAll(() => {
    mockRouter.routes.length = 0;
    new StatusPageAPI();
  });

  beforeEach(() => {
    jest.clearAllMocks();
  });

  it("is open to anyone: a proof is what lets a request through", () => {
    expect(mockRouter.match("get", READINESS_ROUTE).middlewares).toEqual([]);
  });

  it("answers a proof this installation made with the proof and how the request arrived, never kept by a cache", async () => {
    const proof: string = CustomDomainServerReadiness.createProof();
    const answer: Answer = await ask({
      proof: proof,
      headers: { host: "oneuptime.example.com" },
      secure: true,
    });

    expect(answer.refused).toBeUndefined();
    expect(answer.sent).toEqual({
      proof: proof,
      request: {
        host: "oneuptime.example.com",
        isHttps: true,
        forwardedFor: 0,
        proxyHeaders: [],
        via: null,
      },
    });
    expect(Response.setNoCacheHeaders).toHaveBeenCalled();
  });

  it("names the host a proxy rewrote the request to, and plain HTTP when the scheme was not passed on", async () => {
    const proof: string = CustomDomainServerReadiness.createProof();
    const answer: Answer = await ask({
      proof: proof,
      headers: {
        host: "127.0.0.1:8080",
        "x-forwarded-host": "oneuptime.example.com",
      },
    });

    expect(answer.sent).toEqual({
      proof: proof,
      request: {
        host: "127.0.0.1",
        isHttps: false,
        forwardedFor: 0,
        proxyHeaders: ["x-forwarded-host"],
        via: null,
      },
    });
  });

  it.each([
    ["a forged proof", `${"a".repeat(32)}.${"b".repeat(64)}`],
    ["no proof", ""],
    ["a proof cut short", "0123abcd.signature"],
  ])(
    "refuses %s, and says nothing of how the request arrived",
    async (_label: string, proof: string) => {
      const answer: Answer = await ask({
        proof: proof,
        headers: { host: "oneuptime.example.com" },
        secure: true,
      });

      expect(answer.sent).toBeUndefined();
      expect(answer.refused).toEqual(new BadDataException("Invalid proof."));
    },
  );

  it("counts a body sent with a proof made minutes ago, and keeps none of it", async () => {
    const proof: string = CustomDomainServerReadiness.createProof();
    const answer: Answer & { paused: boolean } = await send({
      proof: proof,
      chunks: [Buffer.alloc(64 * 1024), Buffer.alloc(1000)],
    });

    expect(answer.refused).toBeUndefined();
    expect(answer.sent).toEqual({ proof: proof, received: 64 * 1024 + 1000 });
    expect(Response.setNoCacheHeaders).toHaveBeenCalled();
    expect(mockRouter.match("post", READINESS_ROUTE).middlewares).toEqual([]);
  });

  it.each([
    [
      "a forged proof",
      (): string => {
        return `${"a".repeat(32)}.${"b".repeat(64)}`;
      },
    ],
    [
      "a proof made an hour ago",
      (): string => {
        return CustomDomainServerReadiness.createProof(
          new Date(Date.now() - 60 * 60 * 1000),
        );
      },
    ],
  ])(
    "refuses a body sent with %s, unread",
    async (_label: string, proofOf: () => string) => {
      const answer: Answer & { paused: boolean } = await send({
        proof: proofOf(),
        chunks: [Buffer.alloc(1000)],
      });

      expect(answer.sent).toBeUndefined();
      expect(answer.refused).toEqual(new BadDataException("Invalid proof."));
      expect(answer.paused).toBe(true);
    },
  );

  it("refuses a body past the 50 MB OneUptime takes in one request", async () => {
    const answer: Answer & { paused: boolean } = await send({
      proof: CustomDomainServerReadiness.createProof(),
      chunks: [Buffer.alloc(LARGE_REQUEST_BODY_BYTES), Buffer.alloc(1)],
    });

    expect(answer.sent).toBeUndefined();
    expect(answer.refused).toEqual(
      new PayloadTooLargeException(
        "What was sent is larger than the 50 MB OneUptime takes in one request.",
      ),
    );
  });
});
