import {
  buildRequest,
  buildResponse,
  createMockIdentityRouter,
  MockIdentityRouter,
  RouteHandler,
} from "./IdentityRouterTestUtil";
import BadDataException from "Common/Types/Exception/BadDataException";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "Common/Server/Utils/Express";
import { beforeEach, describe, expect, it } from "@jest/globals";

const mockRouter: MockIdentityRouter = createMockIdentityRouter();

jest.mock("Common/Server/Utils/Express", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "Common/Server/Utils/Express",
  ) as Record<string, unknown>;

  return {
    ...actual,
    __esModule: true,
    default: {
      getRouter: (): MockIdentityRouter => {
        return mockRouter;
      },
    },
  };
});

const findOneByReseller: jest.Mock = jest.fn();

jest.mock("Common/Server/Services/ResellerService", () => {
  return {
    __esModule: true,
    default: {
      findOneBy: (...args: Array<unknown>): unknown => {
        return findOneByReseller(...args);
      },
    },
  };
});

import "../../../FeatureSet/Identity/API/Reseller";

describe("POST /reseller/auth/:resellerid credential validation", () => {
  const handler: RouteHandler = mockRouter.match(
    "POST",
    "/reseller/auth/:resellerid",
  );

  beforeEach(() => {
    findOneByReseller.mockReset();
  });

  const invoke: (
    body: unknown,
    resellerId?: string,
  ) => Promise<unknown> = async (
    body: unknown,
    resellerId: string = "appsumo",
  ): Promise<unknown> => {
    const req: ExpressRequest = buildRequest(body);
    req.params = { resellerid: resellerId };
    const res: ExpressResponse = buildResponse();
    let forwardedError: unknown = undefined;
    const next: NextFunction = (err?: unknown): void => {
      forwardedError = err;
    };

    await handler(req, res, next);
    return forwardedError;
  };

  it("rejects non-string TypeORM/QueryOperator payloads before querying the database", async () => {
    const attackBodies: Array<unknown> = [
      {
        username: { _type: "not", _value: "" },
        password: { _type: "not", _value: "" },
      },
      {
        username: { "@instanceof": "FindOperator", _type: "not", _value: "" },
        password: "secret",
      },
      { username: ["admin"], password: ["secret"] },
      { username: 123, password: 456 },
      { username: "   ", password: "secret" },
      { username: "admin", password: "   " },
      {},
      null,
      ["unexpected"],
    ];

    for (const payload of attackBodies) {
      const err: unknown = await invoke(payload);
      expect(err).toBeInstanceOf(BadDataException);
      expect(findOneByReseller).not.toHaveBeenCalled();
    }
  });

  it("queries ResellerService only when username and password are non-empty strings", async () => {
    findOneByReseller.mockResolvedValue(null);

    const err: unknown = await invoke({
      username: "partner-user",
      password: "wrong-password",
    });

    expect(err).toBeInstanceOf(BadDataException);
    expect(findOneByReseller).toHaveBeenCalledTimes(1);
    expect(findOneByReseller).toHaveBeenCalledWith(
      expect.objectContaining({
        query: {
          resellerId: "appsumo",
          username: "partner-user",
          password: "wrong-password",
        },
      }),
    );
  });
});
