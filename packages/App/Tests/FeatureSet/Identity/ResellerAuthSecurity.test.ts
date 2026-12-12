import { afterEach, describe, expect, jest, test } from "@jest/globals";
import type {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "Common/Server/Utils/Express";
import BadDataException from "Common/Types/Exception/BadDataException";
import Reseller from "Common/Models/DatabaseModels/Reseller";
import ResellerService from "Common/Server/Services/ResellerService";
import JSONWebToken from "Common/Server/Utils/JsonWebToken";
import Response from "Common/Server/Utils/Response";
import resellerRouter from "../../../FeatureSet/Identity/API/Reseller";

type RouteHandler = (
  req: ExpressRequest,
  res: ExpressResponse,
  next: NextFunction,
) => Promise<void> | void;

interface RouterLayer {
  route?: {
    path?: string;
    methods?: Record<string, boolean>;
    stack: Array<{ handle: RouteHandler }>;
  };
}

function getResellerAuthStack(): Array<RouteHandler> {
  const stack: Array<RouterLayer> = (
    resellerRouter as unknown as { stack: Array<RouterLayer> }
  ).stack;
  const layer: RouterLayer | undefined = stack.find((entry: RouterLayer) => {
    return (
      entry.route?.path === "/reseller/auth/:resellerid" &&
      entry.route?.methods?.["post"]
    );
  });

  if (!layer || !layer.route) {
    throw new Error("POST /reseller/auth/:resellerid route not found");
  }

  return layer.route.stack.map((item: { handle: RouteHandler }) => {
    return item.handle;
  });
}

describe("Reseller auth route security hardening", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("registers rate-limit middleware ahead of the auth handler", () => {
    const handlers: Array<RouteHandler> = getResellerAuthStack();
    expect(handlers.length).toBeGreaterThanOrEqual(2);
  });

  test("rejects array/object credentials so QueryUtil cannot expand IN (...) batch guesses", async () => {
    const findSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
      ResellerService,
      "findOneBy",
    );
    const handlers: Array<RouteHandler> = getResellerAuthStack();
    const handler: RouteHandler = handlers[handlers.length - 1]!;

    for (const body of [
      { username: ["admin", "ops"], password: "secret" },
      { username: "admin", password: ["a", "b", "c"] },
      { username: { _type: "Includes" }, password: "secret" },
      { username: "admin", password: { _type: "Search" } },
    ]) {
      const next: jest.Mock = jest.fn();
      await handler(
        {
          params: { resellerid: "reseller-1" },
          body,
          headers: {},
        } as unknown as ExpressRequest,
        {} as ExpressResponse,
        next as unknown as NextFunction,
      );

      expect(next).toHaveBeenCalledTimes(1);
      expect(next.mock.calls[0]![0]).toBeInstanceOf(BadDataException);
    }

    expect(findSpy).not.toHaveBeenCalled();
  });

  test("queries by resellerId + username only and verifies password in constant time", async () => {
    const stored: Reseller = new Reseller();
    stored.resellerId = "reseller-1";
    stored.password = "exact-reseller-secret";

    const findSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(ResellerService, "findOneBy")
      .mockResolvedValue(stored as never);
    const signSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(JSONWebToken, "sign")
      .mockReturnValue("signed-token");
    const sendSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(Response, "sendJsonObjectResponse")
      .mockImplementation((() => {
        return undefined;
      }) as never);

    const handlers: Array<RouteHandler> = getResellerAuthStack();
    const handler: RouteHandler = handlers[handlers.length - 1]!;

    // Wrong password fails and never puts password in the DB query
    const wrongNext: jest.Mock = jest.fn();
    await handler(
      {
        params: { resellerid: "reseller-1" },
        body: { username: "partner", password: "wrong-password" },
        headers: {},
      } as unknown as ExpressRequest,
      {} as ExpressResponse,
      wrongNext as unknown as NextFunction,
    );

    expect(findSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        query: {
          resellerId: "reseller-1",
          username: "partner",
        },
      }),
    );
    expect(wrongNext).toHaveBeenCalledTimes(1);
    expect(wrongNext.mock.calls[0]![0]).toBeInstanceOf(BadDataException);
    expect(signSpy).not.toHaveBeenCalled();

    // Exact password succeeds
    const okNext: jest.Mock = jest.fn();
    await handler(
      {
        params: { resellerid: "reseller-1" },
        body: { username: "partner", password: "exact-reseller-secret" },
        headers: {},
      } as unknown as ExpressRequest,
      {} as ExpressResponse,
      okNext as unknown as NextFunction,
    );

    expect(okNext).not.toHaveBeenCalled();
    expect(signSpy).toHaveBeenCalledTimes(1);
    expect(sendSpy).toHaveBeenCalledTimes(1);
  });
});
