import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import SCIMMiddleware from "../../../Server/Identity/Middleware/SCIMAuthorization";
import ProjectSCIMService from "Common/Server/Services/ProjectSCIMService";
import ProjectService from "Common/Server/Services/ProjectService";
import StatusPageSCIMService from "Common/Server/Services/StatusPageSCIMService";
import {
  ExpressRequest,
  ExpressResponse,
  OneUptimeRequest,
} from "Common/Server/Utils/Express";
import ProjectSCIM from "Common/Models/DatabaseModels/ProjectSCIM";
import StatusPageSCIM from "Common/Models/DatabaseModels/StatusPageSCIM";
import ObjectID from "Common/Types/ObjectID";
import HashedString from "Common/Types/HashedString";
import PresentedKey from "Common/Server/Utils/PresentedKey/PresentedKey";
import { PlanType } from "Common/Types/Billing/SubscriptionPlan";

/*
 * This middleware is the entire authentication boundary for SCIM. Everything
 * behind it creates, updates and DEPROVISIONS users in a project, driven by an
 * identity provider that OneUptime never sees the inside of - so a caller that
 * gets past this gate can delete a customer's staff.
 *
 * The gate is one lookup, and the shape of that lookup is the security
 * property. The bearer token is part of the QUERY, not something compared
 * afterwards: a valid SCIM configuration id presented with the wrong token
 * matches no row, so there is no code path on which a correct id and an
 * incorrect token can meet. Tests that check "wrong token is rejected" against
 * a stubbed lookup would prove nothing about that, so the assertions below are
 * on the QUERY the middleware issues.
 *
 * A token is kept only as its hash (#9012: PresentedKey.toStoredHash), so the
 * query holds the hash of the token presented. A token stored as written
 * before it was kept hashed is found as written, by a second query, only
 * while one may still be stored so - and never a value shaped like a stored
 * hash, which a backup holds and no identity provider does.
 *
 * The other half is Express 4 mechanics. This is an async middleware, and
 * Express 4 does not catch a rejected promise from one - a throw here would
 * hang the request rather than answer it. So the middleware never rejects:
 * it answers every failure itself, in the SCIM error format an identity
 * provider reads (RFC 7644, section 3.12) - 401 for a credential it refuses,
 * which Express's error handler would have answered 422 in its own { error }
 * shape - and calls next only for a request it lets through.
 */

const SCIM_ID: string = "11111111-1111-4111-8111-111111111111";
const PROJECT_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const STATUS_PAGE_ID: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-333333333333",
);
const TOKEN: string = "the-identity-provider-secret";

interface FindSpy {
  mock: { calls: Array<Array<unknown>> };
}

type BuildRequestFunction = (data?: {
  params?: Record<string, string>;
  authorization?: string | undefined;
  noHeaders?: boolean;
}) => OneUptimeRequest;

const buildRequest: BuildRequestFunction = (data?: {
  params?: Record<string, string>;
  authorization?: string | undefined;
  noHeaders?: boolean;
}): OneUptimeRequest => {
  const headers: Record<string, string> = {};

  if (data?.authorization !== undefined) {
    headers["authorization"] = data.authorization;
  }

  return {
    params: data?.params ?? { projectScimId: SCIM_ID },
    headers: data?.noHeaders ? undefined : headers,
    query: {},
    method: "GET",
    url: "/scim/v2/Users",
  } as unknown as OneUptimeRequest;
};

// What the middleware answered a request with, when it answered it.
interface SentResponse {
  statusCode: number | undefined;
  headers: Record<string, string>;
  body: unknown;
  sends: number;
}

type BuildResponseFunction = () => {
  res: ExpressResponse;
  sent: SentResponse;
};

const buildResponse: BuildResponseFunction = (): {
  res: ExpressResponse;
  sent: SentResponse;
} => {
  const sent: SentResponse = {
    statusCode: undefined,
    headers: {},
    body: undefined,
    sends: 0,
  };

  const res: Record<string, unknown> = {
    headersSent: false,
    setHeader: (name: string, value: string): void => {
      sent.headers[name.toLowerCase()] = value;
    },
    status: (code: number): unknown => {
      sent.statusCode = code;
      return res;
    },
    send: (body: unknown): unknown => {
      sent.body = body;
      sent.sends++;
      return res;
    },
  };

  return { res: res as unknown as ExpressResponse, sent: sent };
};

// What a request came to: let through (next), or answered (response).
interface Outcome {
  passedToNext: unknown;
  nextCalls: number;
  response: SentResponse;
}

type RunFunction = (req: OneUptimeRequest) => Promise<Outcome>;

const run: RunFunction = async (req: OneUptimeRequest): Promise<Outcome> => {
  const outcome: Outcome = {
    passedToNext: "NEVER-CALLED",
    nextCalls: 0,
    response: buildResponse().sent,
  };
  const { res, sent } = buildResponse();
  outcome.response = sent;

  await SCIMMiddleware.isAuthorizedSCIMRequest(
    req as unknown as ExpressRequest,
    res,
    (err?: unknown): void => {
      outcome.passedToNext = err;
      outcome.nextCalls++;
    },
  );

  return outcome;
};

/*
 * The request was refused: answered once, with `statusCode` and the SCIM
 * error body, and never let through.
 */
const expectRefused: (
  outcome: Outcome,
  statusCode: number,
  detail?: string,
) => void = (outcome: Outcome, statusCode: number, detail?: string): void => {
  expect(outcome.nextCalls).toBe(0);
  expect(outcome.response.sends).toBe(1);
  expect(outcome.response.statusCode).toBe(statusCode);
  expect(outcome.response.headers["content-type"]).toContain(
    "application/scim+json",
  );

  const body: Record<string, unknown> = outcome.response.body as Record<
    string,
    unknown
  >;

  expect(body["schemas"]).toEqual([
    "urn:ietf:params:scim:api:messages:2.0:Error",
  ]);
  expect(body["status"]).toBe(String(statusCode));

  if (detail !== undefined) {
    expect(body["detail"]).toBe(detail);
  }

  if (statusCode === 401) {
    expect(outcome.response.headers["www-authenticate"]).toBe(
      'Bearer realm="OneUptime SCIM"',
    );
  }
};

// The request was let through, with no answer of the middleware's own.
const expectLetThrough: (outcome: Outcome) => void = (
  outcome: Outcome,
): void => {
  expect(outcome.nextCalls).toBe(1);
  expect(outcome.passedToNext).toBeUndefined();
  expect(outcome.response.sends).toBe(0);
};

type StubProjectFunction = (config: ProjectSCIM | null) => FindSpy;

const stubProjectLookup: StubProjectFunction = (
  config: ProjectSCIM | null,
): FindSpy => {
  return jest
    .spyOn(ProjectSCIMService, "findOneBy")
    .mockResolvedValue(config as never) as unknown as FindSpy;
};

type StubStatusPageFunction = (config: StatusPageSCIM | null) => FindSpy;

const stubStatusPageLookup: StubStatusPageFunction = (
  config: StatusPageSCIM | null,
): FindSpy => {
  return jest
    .spyOn(StatusPageSCIMService, "findOneBy")
    .mockResolvedValue(config as never) as unknown as FindSpy;
};

type BuildProjectConfigFunction = () => ProjectSCIM;

const buildProjectConfig: BuildProjectConfigFunction = (): ProjectSCIM => {
  const config: ProjectSCIM = new ProjectSCIM();
  config.id = new ObjectID(SCIM_ID);
  config.projectId = PROJECT_ID;
  config.autoProvisionUsers = true;
  config.autoDeprovisionUsers = false;

  return config;
};

type BuildStatusPageConfigFunction = () => StatusPageSCIM;

const buildStatusPageConfig: BuildStatusPageConfigFunction =
  (): StatusPageSCIM => {
    const config: StatusPageSCIM = new StatusPageSCIM();
    config.id = new ObjectID(SCIM_ID);
    config.projectId = PROJECT_ID;
    config.statusPageId = STATUS_PAGE_ID;

    return config;
  };

/*
 * A SCIM request that authenticates is held to its project's plan
 * (PlanCutoffCredentialAccess) when BILLING_ENABLED is set - as the ee CI
 * job sets it and a bare local run does not. Unstubbed, that is a real
 * ProjectService.findOneById. On a plan that includes SCIM the request goes
 * on, the same either way; SCIMPlanCutoff.test.ts covers the plans below.
 * Each describe restores its mocks after every test, so this re-stubs it.
 */
beforeEach(() => {
  jest.spyOn(ProjectService, "getCurrentPlan").mockResolvedValue({
    plan: PlanType.Scale,
    isSubscriptionUnpaid: false,
  });
  stubTokensAsWritten(false);
});

/*
 * Whether a token may still be stored as written, before it was kept hashed
 * (DatabaseService.mayHoldPresentedKeysAsWritten): no, unless a test says so.
 */
function stubTokensAsWritten(mayHold: boolean): void {
  jest
    .spyOn(ProjectSCIMService, "mayHoldPresentedKeysAsWritten")
    .mockResolvedValue(mayHold);
  jest
    .spyOn(StatusPageSCIMService, "mayHoldPresentedKeysAsWritten")
    .mockResolvedValue(mayHold);
}

// The query a lookup was made with.
function queryOf(spy: FindSpy, call: number = 0): Record<string, unknown> {
  return (spy.mock.calls[call]![0] as Record<string, Record<string, unknown>>)[
    "query"
  ]!;
}

// The token a query holds is the hash of `token`, as it is kept.
function expectQueryByHashOf(
  query: Record<string, unknown>,
  token: string,
): void {
  const value: unknown = query["bearerToken"];

  expect(value).toBeInstanceOf(HashedString);
  expect((value as HashedString).isValueHashed()).toBe(true);
  expect(value!.toString()).toBe(PresentedKey.toStoredHash(token));
}

describe("a request with no usable credential never reaches a lookup", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("refuses a route that carries no SCIM id", async () => {
    const projectSpy: FindSpy = stubProjectLookup(buildProjectConfig());
    const statusPageSpy: FindSpy = stubStatusPageLookup(null);

    const outcome: Outcome = await run(
      buildRequest({ params: {}, authorization: `Bearer ${TOKEN}` }),
    );

    expectRefused(outcome, 400, "SCIM ID is required");
    expect(projectSpy.mock.calls.length).toBe(0);
    expect(statusPageSpy.mock.calls.length).toBe(0);
  });

  test("refuses a request with no Authorization header at all", async () => {
    const projectSpy: FindSpy = stubProjectLookup(buildProjectConfig());

    const outcome: Outcome = await run(buildRequest());

    expectRefused(
      outcome,
      401,
      "Bearer token is required for SCIM authentication",
    );
    expect(projectSpy.mock.calls.length).toBe(0);
  });

  test("refuses a request with no headers object whatsoever", async () => {
    stubProjectLookup(buildProjectConfig());

    expectRefused(await run(buildRequest({ noHeaders: true })), 401);
  });

  test("refuses an empty Authorization header", async () => {
    stubProjectLookup(buildProjectConfig());

    expectRefused(await run(buildRequest({ authorization: "" })), 401);
  });

  /*
   * The scheme is required. A raw token pasted into the header - the mistake
   * every identity-provider configuration screen invites - must be refused
   * rather than quietly treated as a credential.
   */
  test("refuses a bare token with no Bearer scheme", async () => {
    const projectSpy: FindSpy = stubProjectLookup(buildProjectConfig());

    expectRefused(await run(buildRequest({ authorization: TOKEN })), 401);
    expect(projectSpy.mock.calls.length).toBe(0);
  });

  test("refuses a different auth scheme carrying the same token", async () => {
    stubProjectLookup(buildProjectConfig());

    expectRefused(
      await run(buildRequest({ authorization: `Basic ${TOKEN}` })),
      401,
    );
  });

  /*
   * "bearer" lowercase is what several HTTP clients emit. It is not accepted
   * here, and that is worth recording rather than discovering: the refusal is
   * a 401 an operator can act on, whereas silently accepting it would make
   * the scheme check decorative.
   */
  test("requires the scheme spelled with a capital B", async () => {
    stubProjectLookup(buildProjectConfig());

    expectRefused(
      await run(buildRequest({ authorization: `bearer ${TOKEN}` })),
      401,
    );
  });

  test("refuses the scheme with nothing after it", async () => {
    stubProjectLookup(buildProjectConfig());

    expectRefused(await run(buildRequest({ authorization: "Bearer " })), 401);
  });
});

describe("the lookup itself is the security boundary", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  /*
   * The token is a query TERM. That is the whole property: there is no branch
   * on which a correct id and an incorrect token can meet, because a wrong
   * token simply matches no row. A refactor that read the row by id and
   * compared the token afterwards would still pass a "wrong token is
   * rejected" test while introducing a timing oracle and a place to get the
   * comparison wrong.
   */
  test("queries on the id AND the token together - the token by its hash, as it is kept", async () => {
    const spy: FindSpy = stubProjectLookup(buildProjectConfig());

    await run(buildRequest({ authorization: `Bearer ${TOKEN}` }));

    const query: Record<string, unknown> = queryOf(spy);

    expect(String(query["_id"])).toBe(SCIM_ID);
    expectQueryByHashOf(query, TOKEN);
    expect(spy.mock.calls.length).toBe(1);
  });

  test("hashes the token verbatim, without trimming or decoding it", async () => {
    const spy: FindSpy = stubProjectLookup(buildProjectConfig());

    await run(buildRequest({ authorization: "Bearer  spaced+token/=" }));

    expectQueryByHashOf(queryOf(spy), " spaced+token/=");
  });

  test.each([
    ["a project's", { projectScimId: SCIM_ID }],
    ["a status page's", { statusPageScimId: SCIM_ID }],
  ])(
    "no query ever holds the token itself, once every token is hashed, on %s route",
    async (_route: string, params: Record<string, string>) => {
      const projectSpy: FindSpy = stubProjectLookup(null);
      const statusPageSpy: FindSpy = stubStatusPageLookup(null);

      expectRefused(
        await run(
          buildRequest({ params: params, authorization: `Bearer ${TOKEN}` }),
        ),
        401,
      );

      expect(
        projectSpy.mock.calls.length + statusPageSpy.mock.calls.length,
      ).toBe(1);
      expect(JSON.stringify(projectSpy.mock.calls)).not.toContain(TOKEN);
      expect(JSON.stringify(statusPageSpy.mock.calls)).not.toContain(TOKEN);
    },
  );

  /*
   * A token stored as written before it was kept hashed (#9012), until the
   * PresentedKeys:ProtectAtRest job hashes it: the identity provider that
   * holds it keeps provisioning, with no change.
   */
  test("finds a token stored as written, by the token, once its hash finds nothing", async () => {
    stubTokensAsWritten(true);

    const spy: FindSpy = jest
      .spyOn(ProjectSCIMService, "findOneBy")
      .mockResolvedValueOnce(null as never)
      .mockResolvedValueOnce(
        buildProjectConfig() as never,
      ) as unknown as FindSpy;

    expectLetThrough(
      await run(buildRequest({ authorization: `Bearer ${TOKEN}` })),
    );

    expect(spy.mock.calls.length).toBe(2);
    expectQueryByHashOf(queryOf(spy, 0), TOKEN);
    expect(String(queryOf(spy, 1)["_id"])).toBe(SCIM_ID);
    expect(queryOf(spy, 1)["bearerToken"]).toBe(TOKEN);
  });

  test("a wrong token finds nothing by its hash, nor as written", async () => {
    stubTokensAsWritten(true);
    const projectSpy: FindSpy = stubProjectLookup(null);
    stubStatusPageLookup(null);

    expectRefused(
      await run(buildRequest({ authorization: "Bearer not-the-token" })),
      401,
    );

    expect(projectSpy.mock.calls.length).toBe(2);
  });

  /*
   * A stored hash is what a backup or a database dump holds of a token. It
   * is never looked up as written, so presenting it signs in to nothing.
   */
  test("never looks a stored hash up as written: a hash from a backup is no token", async () => {
    stubTokensAsWritten(true);
    const projectSpy: FindSpy = stubProjectLookup(null);
    const statusPageSpy: FindSpy = stubStatusPageLookup(null);
    const storedHash: string = PresentedKey.toStoredHash(TOKEN);

    expectRefused(
      await run(buildRequest({ authorization: `Bearer ${storedHash}` })),
      401,
    );

    expect(projectSpy.mock.calls.length).toBe(1);
    expect(statusPageSpy).not.toHaveBeenCalled();
    expectQueryByHashOf(queryOf(projectSpy), storedHash);
  });

  /*
   * The SCIM caller holds no OneUptime permissions of its own - it is an
   * identity provider, not a project member - so the lookup has to run as
   * root. Anything narrower would find no configuration and lock out every
   * correctly configured customer.
   */
  test("reads as root, because the caller holds no project permissions", async () => {
    const spy: FindSpy = stubProjectLookup(buildProjectConfig());

    await run(buildRequest({ authorization: `Bearer ${TOKEN}` }));

    expect((spy.mock.calls[0]![0] as Record<string, unknown>)["props"]).toEqual(
      { isRoot: true },
    );
  });

  test("never selects the bearer token back out of the row", async () => {
    const spy: FindSpy = stubProjectLookup(buildProjectConfig());

    await run(buildRequest({ authorization: `Bearer ${TOKEN}` }));

    const select: Record<string, unknown> = (
      spy.mock.calls[0]![0] as Record<string, Record<string, unknown>>
    )["select"]!;

    expect(select["bearerToken"]).toBeUndefined();
  });

  test("refuses when no configuration matches the id and token", async () => {
    stubProjectLookup(null);
    stubStatusPageLookup(null);

    expectRefused(
      await run(buildRequest({ authorization: `Bearer ${TOKEN}` })),
      401,
    );
  });

  test("the refusal does not disclose whether the id or the token was wrong", async () => {
    stubProjectLookup(null);
    stubStatusPageLookup(null);

    expectRefused(
      await run(buildRequest({ authorization: `Bearer ${TOKEN}` })),
      401,
      "Invalid bearer token or SCIM configuration not found",
    );
  });
});

describe("a project SCIM caller that authenticates", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("is let through with no error", async () => {
    stubProjectLookup(buildProjectConfig());

    expectLetThrough(
      await run(buildRequest({ authorization: `Bearer ${TOKEN}` })),
    );
  });

  test("carries its project, its configuration and its type onward", async () => {
    stubProjectLookup(buildProjectConfig());

    const req: OneUptimeRequest = buildRequest({
      authorization: `Bearer ${TOKEN}`,
    });

    await run(req);

    const data: Record<string, unknown> =
      req.bearerTokenData as unknown as Record<string, unknown>;

    expect(data["type"]).toBe("project-scim");
    expect(String(data["projectId"])).toBe(PROJECT_ID.toString());
    expect(String(data["projectScimId"])).toBe(SCIM_ID);
    expect(data["scimConfig"]).toBeInstanceOf(ProjectSCIM);
  });

  test("does not go on to try the status page lookup", async () => {
    stubProjectLookup(buildProjectConfig());
    const statusPageSpy: FindSpy = stubStatusPageLookup(
      buildStatusPageConfig(),
    );

    await run(buildRequest({ authorization: `Bearer ${TOKEN}` }));

    expect(statusPageSpy.mock.calls.length).toBe(0);
  });
});

describe("a status page SCIM caller that authenticates", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("is the only lookup a status page's route makes", async () => {
    const projectSpy: FindSpy = stubProjectLookup(null);
    const statusPageSpy: FindSpy = stubStatusPageLookup(
      buildStatusPageConfig(),
    );

    const outcome: Outcome = await run(
      buildRequest({
        params: { statusPageScimId: SCIM_ID },
        authorization: `Bearer ${TOKEN}`,
      }),
    );

    expectLetThrough(outcome);
    expect(statusPageSpy.mock.calls.length).toBe(1);
    expect(projectSpy).not.toHaveBeenCalled();
  });

  test("carries its status page and its type onward", async () => {
    stubProjectLookup(null);
    stubStatusPageLookup(buildStatusPageConfig());

    const req: OneUptimeRequest = buildRequest({
      params: { statusPageScimId: SCIM_ID },
      authorization: `Bearer ${TOKEN}`,
    });

    await run(req);

    const data: Record<string, unknown> =
      req.bearerTokenData as unknown as Record<string, unknown>;

    expect(data["type"]).toBe("status-page-scim");
    expect(String(data["statusPageId"])).toBe(STATUS_PAGE_ID.toString());
    expect(String(data["statusPageScimId"])).toBe(SCIM_ID);
    expect(data["projectId"]).toBeDefined();
  });

  test("is looked up on the id and the token together too", async () => {
    stubProjectLookup(null);
    const spy: FindSpy = stubStatusPageLookup(buildStatusPageConfig());

    await run(
      buildRequest({
        params: { statusPageScimId: SCIM_ID },
        authorization: `Bearer ${TOKEN}`,
      }),
    );

    const query: Record<string, unknown> = queryOf(spy);

    expect(String(query["_id"])).toBe(SCIM_ID);
    expectQueryByHashOf(query, TOKEN);
  });

  test("also reads as root", async () => {
    stubProjectLookup(null);
    const spy: FindSpy = stubStatusPageLookup(buildStatusPageConfig());

    await run(
      buildRequest({
        params: { statusPageScimId: SCIM_ID },
        authorization: `Bearer ${TOKEN}`,
      }),
    );

    expect((spy.mock.calls[0]![0] as Record<string, unknown>)["props"]).toEqual(
      { isRoot: true },
    );
  });
});

describe("each route family takes its own kind of connection only", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  /*
   * A project's handlers act on the project's members with the connection
   * they are handed: a status page's credential, named on a project's
   * route, would read and provision them.
   */
  test("a project's route refuses a status page's connection and token", async () => {
    stubProjectLookup(null);
    const statusPageSpy: FindSpy = stubStatusPageLookup(
      buildStatusPageConfig(),
    );

    expectRefused(
      await run(
        buildRequest({
          params: { projectScimId: SCIM_ID },
          authorization: `Bearer ${TOKEN}`,
        }),
      ),
      401,
      "Invalid bearer token or SCIM configuration not found",
    );
    expect(statusPageSpy).not.toHaveBeenCalled();
  });

  test("a status page's route refuses a project's connection and token", async () => {
    const projectSpy: FindSpy = stubProjectLookup(buildProjectConfig());
    stubStatusPageLookup(null);

    expectRefused(
      await run(
        buildRequest({
          params: { statusPageScimId: SCIM_ID },
          authorization: `Bearer ${TOKEN}`,
        }),
      ),
      401,
      "Invalid bearer token or SCIM configuration not found",
    );
    expect(projectSpy).not.toHaveBeenCalled();
  });
});

describe("Express 4 does not catch a rejected async middleware", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  /*
   * So every failure is answered, never thrown. A middleware that threw would
   * leave the request hanging until the client gave up, which reads to an
   * identity provider as a timeout rather than as a refusal - and identity
   * providers retry timeouts. A database failure is answered 500 in the SCIM
   * error format, with no detail of the failure in it.
   */
  test("a database failure is answered with a SCIM 500, not thrown", async () => {
    jest
      .spyOn(ProjectSCIMService, "findOneBy")
      .mockRejectedValue(new Error("connection refused") as never);

    const outcome: Outcome = await run(
      buildRequest({ authorization: `Bearer ${TOKEN}` }),
    );

    expectRefused(outcome, 500);
    expect(JSON.stringify(outcome.response.body)).not.toContain(
      "connection refused",
    );
  });

  test("a failure in the status page lookup is answered too", async () => {
    stubProjectLookup(null);
    jest
      .spyOn(StatusPageSCIMService, "findOneBy")
      .mockRejectedValue(new Error("clickhouse is unhappy") as never);

    const outcome: Outcome = await run(
      buildRequest({
        params: { statusPageScimId: SCIM_ID },
        authorization: `Bearer ${TOKEN}`,
      }),
    );

    expectRefused(outcome, 500);
  });

  test("the middleware itself never rejects", async () => {
    jest
      .spyOn(ProjectSCIMService, "findOneBy")
      .mockRejectedValue(new Error("boom") as never);

    await expect(
      SCIMMiddleware.isAuthorizedSCIMRequest(
        buildRequest({
          authorization: `Bearer ${TOKEN}`,
        }) as unknown as ExpressRequest,
        buildResponse().res,
        (): void => {},
      ),
    ).resolves.toBeUndefined();
  });

  test("the refusal path answers exactly once and never calls next", async () => {
    stubProjectLookup(null);
    stubStatusPageLookup(null);

    const outcome: Outcome = await run(
      buildRequest({ authorization: `Bearer ${TOKEN}` }),
    );

    expect(outcome.nextCalls).toBe(0);
    expect(outcome.response.sends).toBe(1);
  });

  test("next is called exactly once on the success path", async () => {
    stubProjectLookup(buildProjectConfig());

    const outcome: Outcome = await run(
      buildRequest({ authorization: `Bearer ${TOKEN}` }),
    );

    expect(outcome.nextCalls).toBe(1);
    expect(outcome.response.sends).toBe(0);
  });

  test("an id that is not a UUID names no connection, and is never looked up", async () => {
    const projectSpy: FindSpy = stubProjectLookup(buildProjectConfig());

    expectRefused(
      await run(
        buildRequest({
          params: { projectScimId: "not-a-uuid" },
          authorization: `Bearer ${TOKEN}`,
        }),
      ),
      401,
      "Invalid bearer token or SCIM configuration not found",
    );
    expect(projectSpy.mock.calls.length).toBe(0);
  });
});
