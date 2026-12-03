import UserMiddleware from "../../../Server/Middleware/UserAuthorization";
import AccessTokenService from "../../../Server/Services/AccessTokenService";
import GlobalConfigService from "../../../Server/Services/GlobalConfigService";
import GlobalOidcProjectService from "../../../Server/Services/GlobalOidcProjectService";
import GlobalOidcService from "../../../Server/Services/GlobalOidcService";
import GlobalSsoProjectService from "../../../Server/Services/GlobalSsoProjectService";
import GlobalSsoService from "../../../Server/Services/GlobalSsoService";
import ProjectOidcService from "../../../Server/Services/ProjectOidcService";
import ProjectService from "../../../Server/Services/ProjectService";
import ProjectSsoService from "../../../Server/Services/ProjectSsoService";
import CookieUtil from "../../../Server/Utils/Cookie";
import { ExpressRequest } from "../../../Server/Utils/Express";
import { GlobalProviderTrust } from "../../../Server/Utils/GlobalSsoAuthorization";
import JSONWebToken from "../../../Server/Utils/JsonWebToken";
import logger from "../../../Server/Utils/Logger";
import { ProjectSsoProviderStandingValue } from "../../../Server/Utils/ProjectSsoProviderStanding";
import User from "../../../Models/DatabaseModels/User";
import Dictionary from "../../../Types/Dictionary";
import Email from "../../../Types/Email";
import { JSONObject } from "../../../Types/JSON";
import JSONWebTokenData from "../../../Types/JsonWebTokenData";
import JsonWebTokenPurpose from "../../../Types/JsonWebTokenPurpose";
import Name from "../../../Types/Name";
import ObjectID from "../../../Types/ObjectID";
import Permission, {
  UserTenantAccessPermission,
} from "../../../Types/Permission";
import SsoProviderType from "../../../Types/SSO/SsoProviderType";
import { getJestSpyOn } from "../../Spy";
import jwt from "jsonwebtoken";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

type SpyInstance = ReturnType<typeof getJestSpyOn>;

jest.mock("../../../Server/Utils/Logger");

/*
 * A REQUEST'S SSO SIGN-INS ARE DECODED ONCE, HOWEVER MANY PROJECTS IT
 * REACHES (#12171).
 *
 * A request across a person's projects checks the SSO requirement of each
 * project that has one (all of them, with the server's own Require SSO on).
 * Each check read every SSO sign-in the request carries, to learn which
 * project it is for, then the project's own sign-in again, then the Global
 * one: for 50 projects and 5 sso-* cookies, 350 signature checks for one
 * request. Now each token is decoded the first time it is asked for, and
 * every later check of the same request gets the same claims or the same
 * refusal.
 *
 * Real tokens, signed and checked for real (CookieUtil, JSONWebToken). Only
 * what reads the database is stubbed: the projects' sign-in rules, the
 * providers' standing and the permission sets.
 *
 * Pinned here:
 *   - one request across 50 projects, with 5 SSO cookies and a Global
 *     sign-in, calls JSONWebToken.decode 6 times; so do the server-wide
 *     requirement, the list of projects awaiting a sign-in, and the mobile
 *     app's headers;
 *   - each project is answered as when it is asked on its own: its own
 *     sign-in, the person's, from a provider still on; or the Global one,
 *     from a provider that still governs it; a provider the project pins;
 *   - no check is weakened: a forged sign-in is refused at every project,
 *     and a sign-in that expires while the request is answered is refused
 *     from that very moment, by decode itself;
 *   - a refusal is logged once per request, not once per project;
 *   - nothing is kept once the request is answered, or refused, and two
 *     requests never share what was decoded.
 */

const USER_ID: ObjectID = new ObjectID("5a000000-0000-4000-8000-000000000001");
const OTHER_USER_ID: ObjectID = new ObjectID(
  "5a000000-0000-4000-8000-000000000002",
);

// A project's SAML provider and OIDC provider, both on.
const SAML_PROVIDER: ObjectID = new ObjectID(
  "5a100000-0000-4000-8000-000000000001",
);
const OIDC_PROVIDER: ObjectID = new ObjectID(
  "5a100000-0000-4000-8000-000000000002",
);
// A project's SAML provider that was turned off after its sign-ins.
const TURNED_OFF_PROVIDER: ObjectID = new ObjectID(
  "5a100000-0000-4000-8000-000000000003",
);
// The server's Global SSO provider, which governs only the projects attached to it.
const GLOBAL_PROVIDER: ObjectID = new ObjectID(
  "5a100000-0000-4000-8000-000000000004",
);
// A provider a project pins, which nobody signed in with.
const PINNED_PROVIDER: ObjectID = new ObjectID(
  "5a100000-0000-4000-8000-000000000005",
);

const PROJECTS: Array<ObjectID> = Array.from(
  { length: 50 },
  (_value: unknown, index: number): ObjectID => {
    return new ObjectID(
      `5a200000-0000-4000-8000-${(index + 1).toString(16).padStart(12, "0")}`,
    );
  },
);

const project: (index: number) => ObjectID = (index: number): ObjectID => {
  return PROJECTS[index]!;
};

const key: (id: ObjectID) => string = (id: ObjectID): string => {
  return id.toString().toLowerCase();
};

const ON: ProjectSsoProviderStandingValue = {
  isOn: true,
  signInsEndedAtMs: null,
};

const GLOBAL_PROVIDER_TRUST: GlobalProviderTrust = {
  isUsable: true,
  restrictToAttachedProjects: true,
  signInsEndedAtMs: null,
};

const NOT_USABLE: GlobalProviderTrust = {
  isUsable: false,
  restrictToAttachedProjects: false,
  signInsEndedAtMs: null,
};

// The clock: Date.now, as jsonwebtoken and the middleware read it.
const START_MS: number = Date.UTC(2026, 11, 3, 9, 0, 0);
let clock: number = START_MS;

// Projects that require SSO themselves, and the provider some of them pin.
let requiresSso: Set<string>;
let pinned: Map<string, ObjectID>;
let serverRequiresSso: boolean;
// Projects attached to the Global provider.
let governed: Set<string>;
// Run at each look-up of the Global provider's trust, after it is counted.
let onTrustLookup: (() => void) | null;

let decode: SpyInstance;

const buildUser: (userId: ObjectID) => User = (userId: ObjectID): User => {
  const user: User = new User();
  user.id = userId;
  user.name = new Name("Many Projects");
  user.email = new Email("many-projects@oneuptime.com");
  return user;
};

// A project's SSO sign-in, as its SAML or OIDC sign-in sets it.
const projectSignIn: (data: {
  projectId: ObjectID;
  providerId: ObjectID;
  providerType?: SsoProviderType;
  userId?: ObjectID;
}) => string = (data: {
  projectId: ObjectID;
  providerId: ObjectID;
  providerType?: SsoProviderType;
  userId?: ObjectID;
}): string => {
  return CookieUtil.getSSOToken({
    user: buildUser(data.userId || USER_ID),
    projectId: data.projectId,
    ssoProviderId: data.providerId,
    ssoProviderType: data.providerType || SsoProviderType.ProjectSSO,
  });
};

// The Global sign-in, as a Global SSO login sets it.
const globalSignIn: (expiresInSeconds?: number) => string = (
  expiresInSeconds?: number,
): string => {
  return CookieUtil.getGlobalSSOToken({
    user: buildUser(USER_ID),
    ssoProviderId: GLOBAL_PROVIDER,
    ssoProviderType: SsoProviderType.GlobalSSO,
    expiresInSeconds: expiresInSeconds,
  });
};

// A sign-in's claims, read without checking anything.
const claimsOf: (token: string) => JSONObject = (token: string): JSONObject => {
  return JSON.parse(
    Buffer.from(token.split(".")[1]!, "base64url").toString("utf8"),
  ) as JSONObject;
};

// `token` with its claims re-pointed at another project, and its signature kept.
const repointed: (token: string, projectId: ObjectID) => string = (
  token: string,
  projectId: ObjectID,
): string => {
  const [header, , signature] = token.split(".");
  const claims: JSONObject = claimsOf(token);
  claims["projectId"] = projectId.toString();

  return `${header}.${Buffer.from(JSON.stringify(claims)).toString("base64url")}.${signature}`;
};

// `token`'s very claims, signed with a key that is not this server's.
const signedElsewhere: (token: string) => string = (token: string): string => {
  return jwt.sign(claimsOf(token), "a key that is not this server's");
};

/*
 * The request of the scenario most tests use: five sso-* cookies and the
 * Global sign-in.
 *
 *   - project 0: its own SAML sign-in - signed in;
 *   - project 1: its own OIDC sign-in - signed in;
 *   - project 2: a sign-in from a provider since turned off - awaited;
 *   - project 3: another person's sign-in - awaited;
 *   - project 4: project 0's sign-in, re-pointed at it - awaited;
 *   - projects 10 to 15: attached to the Global provider - signed in with
 *     it, but project 15, which pins another provider;
 *   - every other project: awaited.
 */
interface Scenario {
  tokens: {
    own: Array<string>;
    global: string;
  };
  request: ExpressRequest;
}

const SIGNED_IN: Set<string> = new Set<string>(
  [0, 1, 10, 11, 12, 13, 14].map((index: number): string => {
    return key(project(index));
  }),
);

const scenarioTokens: () => { own: Array<string>; global: string } = (): {
  own: Array<string>;
  global: string;
} => {
  const ownSamlSignIn: string = projectSignIn({
    projectId: project(0),
    providerId: SAML_PROVIDER,
  });

  return {
    own: [
      ownSamlSignIn,
      projectSignIn({
        projectId: project(1),
        providerId: OIDC_PROVIDER,
        providerType: SsoProviderType.ProjectOIDC,
      }),
      projectSignIn({
        projectId: project(2),
        providerId: TURNED_OFF_PROVIDER,
      }),
      projectSignIn({
        projectId: project(3),
        providerId: SAML_PROVIDER,
        userId: OTHER_USER_ID,
      }),
      repointed(ownSamlSignIn, project(4)),
    ],
    global: globalSignIn(),
  };
};

const cookieRequest: (data: {
  own: Array<string>;
  global?: string | undefined;
}) => ExpressRequest = (data: {
  own: Array<string>;
  global?: string | undefined;
}): ExpressRequest => {
  const cookies: Dictionary<string> = {};

  data.own.forEach((token: string, index: number): void => {
    cookies[CookieUtil.getUserSSOKey(project(index))] = token;
  });

  if (data.global) {
    cookies[CookieUtil.getGlobalSSOKey()] = data.global;
  }

  return { cookies: cookies, headers: {} } as unknown as ExpressRequest;
};

const scenario: () => Scenario = (): Scenario => {
  const tokens: { own: Array<string>; global: string } = scenarioTokens();

  return {
    tokens: tokens,
    request: cookieRequest(tokens),
  };
};

// A person's permission set in a project they may open.
const memberSet: (projectId: ObjectID) => UserTenantAccessPermission = (
  projectId: ObjectID,
): UserTenantAccessPermission => {
  return {
    _type: "UserTenantAccessPermission",
    projectId: projectId,
    permissions: [
      {
        _type: "UserPermission",
        permission: Permission.ProjectMember,
        labelIds: [],
        isBlockPermission: false,
      },
    ],
  };
};

type Answer = "member" | "awaited" | "leftOut";

// A request across `projectIds`, answered project by project.
const acrossProjects: (
  req: ExpressRequest,
  projectIds?: Array<ObjectID>,
) => Promise<Map<string, Answer>> = async (
  req: ExpressRequest,
  projectIds?: Array<ObjectID>,
): Promise<Map<string, Answer>> => {
  const ids: Array<ObjectID> = projectIds || PROJECTS;

  const result: Dictionary<UserTenantAccessPermission> | null =
    await UserMiddleware.getUserTenantAccessPermissionForMultiTenant(
      req,
      USER_ID,
      ids,
    );

  const answers: Map<string, Answer> = new Map<string, Answer>();

  for (const projectId of ids) {
    const permission: UserTenantAccessPermission | undefined =
      result?.[projectId.toString()];

    answers.set(
      key(projectId),
      !permission
        ? "leftOut"
        : permission.isSsoSignInAwaited
          ? "awaited"
          : "member",
    );
  }

  return answers;
};

// What each project answers when it is asked on its own, each in a check of its own.
const projectByProject: (
  req: ExpressRequest,
  projectIds?: Array<ObjectID>,
) => Promise<Map<string, Answer>> = async (
  req: ExpressRequest,
  projectIds?: Array<ObjectID>,
): Promise<Map<string, Answer>> => {
  const answers: Map<string, Answer> = new Map<string, Answer>();

  for (const projectId of projectIds || PROJECTS) {
    const signIn: string = await UserMiddleware.getProjectSsoSignIn({
      req: req,
      projectId: projectId,
      userId: USER_ID,
      globalRequireSsoForLogin: serverRequiresSso,
    });

    answers.set(key(projectId), signIn === "awaited" ? "awaited" : "member");
  }

  return answers;
};

// The SSO sign-ins JSONWebToken.decode was asked to read, in order.
const ssoDecodes: () => Array<string> = (): Array<string> => {
  return decode.mock.calls
    .filter((call: Array<unknown>): boolean => {
      return call[1] === JsonWebTokenPurpose.SsoSignIn;
    })
    .map((call: Array<unknown>): string => {
      return call[0] as string;
    });
};

// How many times each token was decoded.
const decodesPerToken: () => Map<string, number> = (): Map<string, number> => {
  const counts: Map<string, number> = new Map<string, number>();

  for (const token of ssoDecodes()) {
    counts.set(token, (counts.get(token) || 0) + 1);
  }

  return counts;
};

const expectEachDecodedOnce: (tokens: Array<string>) => void = (
  tokens: Array<string>,
): void => {
  const counts: Map<string, number> = decodesPerToken();

  for (const token of tokens) {
    expect(counts.get(token)).toBe(1);
  }

  expect(counts.size).toBe(tokens.length);
};

const expectAnswers: (
  answers: Map<string, Answer>,
  signedIn: Set<string>,
) => void = (answers: Map<string, Answer>, signedIn: Set<string>): void => {
  expect(answers.size).toBe(PROJECTS.length);

  for (const projectId of PROJECTS) {
    expect([key(projectId), answers.get(key(projectId))]).toEqual([
      key(projectId),
      signedIn.has(key(projectId)) ? "member" : "awaited",
    ]);
  }
};

beforeEach(() => {
  clock = START_MS;
  getJestSpyOn(Date, "now").mockImplementation((): number => {
    return clock;
  });

  requiresSso = new Set<string>(PROJECTS.map(key));
  pinned = new Map<string, ObjectID>([[key(project(15)), PINNED_PROVIDER]]);
  serverRequiresSso = false;
  governed = new Set<string>(
    [10, 11, 12, 13, 14, 15].map((index: number): string => {
      return key(project(index));
    }),
  );
  onTrustLookup = null;

  getJestSpyOn(ProjectService, "loadAccessRules").mockResolvedValue(undefined);
  getJestSpyOn(ProjectService, "isProjectBlocked").mockResolvedValue(false);
  getJestSpyOn(ProjectService, "getRequireSsoForLogin").mockImplementation(
    async (projectId: ObjectID): Promise<boolean> => {
      return requiresSso.has(key(projectId));
    },
  );
  getJestSpyOn(
    ProjectService,
    "getRequireSsoWithSsoProviderId",
  ).mockImplementation(
    async (projectId: ObjectID): Promise<ObjectID | null> => {
      return pinned.get(key(projectId)) || null;
    },
  );
  getJestSpyOn(GlobalConfigService, "getRequireSsoForLogin").mockImplementation(
    async (): Promise<boolean> => {
      return serverRequiresSso;
    },
  );
  getJestSpyOn(
    AccessTokenService,
    "getUserTenantAccessPermissions",
  ).mockImplementation(
    async (
      _userId: ObjectID,
      projectIds: Array<ObjectID>,
    ): Promise<Map<string, UserTenantAccessPermission | null>> => {
      const sets: Map<string, UserTenantAccessPermission | null> = new Map<
        string,
        UserTenantAccessPermission | null
      >();

      for (const projectId of projectIds) {
        sets.set(key(projectId), memberSet(projectId));
      }

      return sets;
    },
  );

  const standingOf: (data: {
    providerId: ObjectID;
  }) => Promise<ProjectSsoProviderStandingValue> = async (data: {
    providerId: ObjectID;
  }): Promise<ProjectSsoProviderStandingValue> => {
    if (key(data.providerId) === key(TURNED_OFF_PROVIDER)) {
      return { isOn: false, signInsEndedAtMs: START_MS };
    }

    return ON;
  };

  getJestSpyOn(ProjectSsoService, "getSignInStanding").mockImplementation(
    standingOf,
  );
  getJestSpyOn(ProjectOidcService, "getSignInStanding").mockImplementation(
    standingOf,
  );
  getJestSpyOn(GlobalSsoService, "getProviderTrust").mockImplementation(
    async (providerId: ObjectID): Promise<GlobalProviderTrust> => {
      onTrustLookup?.();

      return key(providerId) === key(GLOBAL_PROVIDER)
        ? GLOBAL_PROVIDER_TRUST
        : NOT_USABLE;
    },
  );
  getJestSpyOn(GlobalOidcService, "getProviderTrust").mockResolvedValue(
    NOT_USABLE,
  );
  getJestSpyOn(
    GlobalSsoProjectService,
    "doesProviderGovernProject",
  ).mockImplementation(
    async (data: {
      globalSsoId: ObjectID;
      projectId: ObjectID;
    }): Promise<boolean> => {
      return (
        key(data.globalSsoId) === key(GLOBAL_PROVIDER) &&
        governed.has(key(data.projectId))
      );
    },
  );
  getJestSpyOn(
    GlobalOidcProjectService,
    "doesProviderGovernProject",
  ).mockResolvedValue(false);

  // Counted, and read for real.
  decode = getJestSpyOn(JSONWebToken, "decode");
});

afterEach(() => {
  jest.restoreAllMocks();
  jest.clearAllMocks();
});

describe("a request across projects decodes each SSO sign-in it carries once", () => {
  test("50 projects that require SSO, 5 SSO cookies and a Global sign-in: JSONWebToken.decode is called 6 times", async () => {
    const { tokens, request }: Scenario = scenario();

    const answers: Map<string, Answer> = await acrossProjects(request);

    // The acceptance criterion of #12171: at most 6, every call an SSO sign-in's.
    expect(decode).toHaveBeenCalledTimes(6);
    expect(ssoDecodes()).toHaveLength(6);
    expectEachDecodedOnce([...tokens.own, tokens.global]);

    expectAnswers(answers, SIGNED_IN);
  });

  test("each project is answered as when it is asked on its own", async () => {
    const { request }: Scenario = scenario();

    const alone: Map<string, Answer> = await projectByProject(request);
    const decodesAlone: number = ssoDecodes().length;

    decode.mockClear();

    const together: Map<string, Answer> = await acrossProjects(request);

    expect(together).toEqual(alone);
    expectAnswers(together, SIGNED_IN);

    // Asked one at a time, each check reads every cookie again.
    expect(decodesAlone).toBeGreaterThanOrEqual(PROJECTS.length * 5);
    expect(ssoDecodes()).toHaveLength(6);
  });

  test("the server's own Require SSO: the same 6, for projects that do not require SSO themselves", async () => {
    requiresSso = new Set<string>();
    serverRequiresSso = true;

    const { tokens, request }: Scenario = scenario();

    const answers: Map<string, Answer> = await acrossProjects(request);

    expect(decode).toHaveBeenCalledTimes(6);
    expectEachDecodedOnce([...tokens.own, tokens.global]);
    expectAnswers(answers, SIGNED_IN);
    expect(answers).toEqual(await projectByProject(request));
  });

  test("the list of projects awaiting an SSO sign-in decodes each once too, and names the same projects", async () => {
    const { tokens, request }: Scenario = scenario();

    const awaiting: Set<string> =
      await UserMiddleware.getProjectsAwaitingSsoSignIn({
        req: request,
        userId: USER_ID,
        projectIds: PROJECTS,
      });

    expect(decode).toHaveBeenCalledTimes(6);
    expectEachDecodedOnce([...tokens.own, tokens.global]);

    expect(awaiting).toEqual(
      new Set<string>(
        PROJECTS.map(key).filter((projectId: string): boolean => {
          return !SIGNED_IN.has(projectId);
        }),
      ),
    );
  });

  test("the mobile app's headers: each sign-in decoded once, and one filed under another project is dropped at every project", async () => {
    const tokens: { own: Array<string>; global: string } = scenarioTokens();

    // Project 6's own sign-in, filed under project 5.
    const misfiled: string = projectSignIn({
      projectId: project(6),
      providerId: SAML_PROVIDER,
    });

    const entries: Dictionary<string> = {};

    tokens.own.forEach((token: string, index: number): void => {
      entries[project(index).toString()] = token;
    });

    entries[project(5).toString()] = misfiled;

    const request: ExpressRequest = {
      cookies: {},
      headers: {
        "x-sso-tokens": JSON.stringify(entries),
        "x-global-sso-token": tokens.global,
      },
    } as unknown as ExpressRequest;

    const answers: Map<string, Answer> = await acrossProjects(request);

    expect(decode).toHaveBeenCalledTimes(7);
    expectEachDecodedOnce([...tokens.own, misfiled, tokens.global]);

    // Neither project 5 nor project 6 takes it.
    expectAnswers(answers, SIGNED_IN);
    expect(answers).toEqual(await projectByProject(request));
  });

  test("no project requires SSO: nothing is decoded", async () => {
    requiresSso = new Set<string>();

    const answers: Map<string, Answer> = await acrossProjects(
      scenario().request,
    );

    expect(decode).not.toHaveBeenCalled();
    expectAnswers(answers, new Set<string>(PROJECTS.map(key)));
  });

  test("one project's own check decodes each sign-in at most once", async () => {
    const { request }: Scenario = scenario();

    for (const projectId of PROJECTS) {
      decode.mockClear();

      await UserMiddleware.isSsoSatisfiedForProject({
        req: request,
        projectId: projectId,
        userId: USER_ID,
        requiredSsoProviderId: pinned.get(key(projectId)),
      });

      for (const count of decodesPerToken().values()) {
        expect(count).toBe(1);
      }
    }
  });
});

describe("no check is weakened", () => {
  test("a sign-in signed with another key is refused at every project, and checked once", async () => {
    const forged: string = signedElsewhere(
      projectSignIn({ projectId: project(0), providerId: SAML_PROVIDER }),
    );

    const answers: Map<string, Answer> = await acrossProjects(
      cookieRequest({ own: [forged] }),
    );

    expectAnswers(answers, new Set<string>());
    expect(ssoDecodes()).toEqual([forged]);
    expect(decode.mock.results[0]?.type).toBe("throw");
  });

  test("a sign-in re-pointed at another project is refused there, and its own project still takes the genuine one", async () => {
    const { tokens, request }: Scenario = scenario();

    const answers: Map<string, Answer> = await acrossProjects(request);

    expect(answers.get(key(project(0)))).toBe("member");
    expect(answers.get(key(project(4)))).toBe("awaited");

    const forged: string = tokens.own[4]!;
    const forgedDecode: number = decode.mock.calls.findIndex(
      (call: Array<unknown>): boolean => {
        return call[0] === forged;
      },
    );

    expect(decode.mock.results[forgedDecode]?.type).toBe("throw");
  });

  test("a sign-in that expires while the request is answered is refused from that very moment, by decode itself", async () => {
    governed = new Set<string>(PROJECTS.map(key));
    pinned = new Map<string, ObjectID>();

    const token: string = globalSignIn(60);
    const expiresAtMs: number = (claimsOf(token)["exp"] as number) * 1000;

    // The second look-up of the provider's trust happens at the moment it expires.
    let lookups: number = 0;
    onTrustLookup = (): void => {
      lookups++;

      if (lookups === 2) {
        clock = expiresAtMs;
      }
    };

    // When each check read the Global sign-in, and whether it was taken.
    const reads: Array<{ atMs: number; taken: boolean }> = [];
    const read: typeof UserMiddleware.getStatelessValidGlobalSsoTokenData =
      UserMiddleware.getStatelessValidGlobalSsoTokenData.bind(UserMiddleware);

    getJestSpyOn(
      UserMiddleware,
      "getStatelessValidGlobalSsoTokenData",
    ).mockImplementation(
      (
        req: ExpressRequest,
        userId: ObjectID,
        requiredSsoProviderId?: ObjectID,
      ): JSONWebTokenData | null => {
        const atMs: number = clock;
        const data: JSONWebTokenData | null = read(
          req,
          userId,
          requiredSsoProviderId,
        );

        reads.push({ atMs: atMs, taken: data !== null });

        return data;
      },
    );

    const answers: Map<string, Answer> = await acrossProjects(
      cookieRequest({ own: [], global: token }),
      PROJECTS.slice(0, 12),
    );

    expect(reads).toHaveLength(12);
    expect(
      reads.some((entry: { atMs: number }): boolean => {
        return entry.atMs < expiresAtMs;
      }),
    ).toBe(true);
    expect(
      reads.some((entry: { atMs: number }): boolean => {
        return entry.atMs >= expiresAtMs;
      }),
    ).toBe(true);

    // Taken before the moment it expired, and never from that moment on.
    for (const entry of reads) {
      expect(entry).toEqual({
        atMs: entry.atMs,
        taken: entry.atMs < expiresAtMs,
      });
    }

    // Decoded while it was valid, and once more at its expiry, which refused it.
    expect(ssoDecodes()).toEqual([token, token]);
    expect(
      decode.mock.results.map((result: { type: string }): string => {
        return result.type;
      }),
    ).toEqual(["return", "throw"]);

    const members: number = [...answers.values()].filter(
      (answer: Answer): boolean => {
        return answer === "member";
      },
    ).length;

    expect(members).toBe(
      reads.filter((entry: { taken: boolean }): boolean => {
        return entry.taken;
      }).length,
    );
  });

  test("a sign-in read a millisecond before it expires is still taken, and decoded once", async () => {
    governed = new Set<string>(PROJECTS.map(key));
    pinned = new Map<string, ObjectID>();

    const token: string = globalSignIn(60);
    const expiresAtMs: number = (claimsOf(token)["exp"] as number) * 1000;

    let lookups: number = 0;
    onTrustLookup = (): void => {
      lookups++;

      if (lookups === 2) {
        clock = expiresAtMs - 1;
      }
    };

    const answers: Map<string, Answer> = await acrossProjects(
      cookieRequest({ own: [], global: token }),
      PROJECTS.slice(0, 12),
    );

    expect([...answers.values()]).toEqual(new Array(12).fill("member"));
    expect(ssoDecodes()).toEqual([token]);
  });

  test("a refused sign-in is logged as often for a request across 50 projects as for one project's check", async () => {
    const forged: string = signedElsewhere(
      projectSignIn({ projectId: project(0), providerId: SAML_PROVIDER }),
    );

    /*
     * Every line logged, at any level. A refused sign-in is the client's,
     * so its lines are debug ones, never an error (#12175).
     */
    const lines: Array<SpyInstance> = (
      ["error", "warn", "info", "debug"] as const
    ).map((level: "error" | "warn" | "info" | "debug"): SpyInstance => {
      return getJestSpyOn(logger, level).mockImplementation((): void => {});
    });
    const errors: SpyInstance = lines[0]!;
    const linesLogged: () => number = (): number => {
      return lines.reduce((count: number, spy: SpyInstance): number => {
        return count + spy.mock.calls.length;
      }, 0);
    };

    await UserMiddleware.isSsoSatisfiedForProject({
      req: cookieRequest({ own: [forged] }),
      projectId: project(0),
      userId: USER_ID,
    });

    const linesForOneCheck: number = linesLogged();

    expect(linesForOneCheck).toBeGreaterThan(0);
    expect(errors).not.toHaveBeenCalled();

    for (const spy of lines) {
      spy.mockClear();
    }

    await acrossProjects(cookieRequest({ own: [forged] }));

    // Before #12171: as many lines again for every project.
    expect(linesLogged()).toBe(linesForOneCheck);
    expect(errors).not.toHaveBeenCalled();
  });
});

describe("what was decoded is kept only while the request is being answered", () => {
  test("the next check of the same request decodes again", async () => {
    const { request }: Scenario = scenario();

    await acrossProjects(request);
    expect(ssoDecodes()).toHaveLength(6);

    decode.mockClear();

    await UserMiddleware.isSsoSatisfiedForProject({
      req: request,
      projectId: project(0),
      userId: USER_ID,
    });

    expect(ssoDecodes().length).toBeGreaterThan(0);
  });

  test("a request refused part way keeps nothing either", async () => {
    const { request }: Scenario = scenario();

    // The provider's standing cannot be read: the request is refused.
    getJestSpyOn(ProjectSsoService, "getSignInStanding").mockRejectedValue(
      new Error("The database is not answering."),
    );

    // One project, so no check of the request is left running.
    await expect(acrossProjects(request, [project(0)])).rejects.toThrow(
      "The database is not answering.",
    );

    decode.mockClear();

    await expect(
      UserMiddleware.isSsoSatisfiedForProject({
        req: request,
        projectId: project(0),
        userId: USER_ID,
      }),
    ).rejects.toThrow("The database is not answering.");

    expect(ssoDecodes().length).toBeGreaterThan(0);
  });

  test("two requests that carry the same sign-ins each check them", async () => {
    const tokens: { own: Array<string>; global: string } = scenarioTokens();

    await Promise.all([
      acrossProjects(cookieRequest(tokens)),
      acrossProjects(cookieRequest(tokens)),
    ]);

    const counts: Map<string, number> = decodesPerToken();

    expect(counts.size).toBe(6);

    for (const count of counts.values()) {
      expect(count).toBe(2);
    }
  });
});
