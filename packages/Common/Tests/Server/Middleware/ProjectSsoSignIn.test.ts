import UserMiddleware, {
  ProjectSsoSignIn,
} from "../../../Server/Middleware/UserAuthorization";
import GlobalConfigService from "../../../Server/Services/GlobalConfigService";
import ProjectService from "../../../Server/Services/ProjectService";
import { ExpressRequest } from "../../../Server/Utils/Express";
import ProjectGoneException from "../../../Types/Exception/ProjectGoneException";
import ObjectID from "../../../Types/ObjectID";
import { getJestSpyOn } from "../../Spy";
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
jest.mock("../../../Server/Services/AccessTokenService");
jest.mock("../../../Server/Services/GlobalConfigService");
jest.mock("../../../Server/Services/ProjectService");
jest.mock("../../../Server/Services/TeamMemberService");
jest.mock("../../../Server/Services/UserService");
// See UserAuthorizationSsoEnforcement: nothing password-related is under test.
jest.mock("../../../Server/Utils/PasswordHash", () => {
  return {
    __esModule: true,
    default: {
      hash: jest.fn(),
      verify: jest.fn(),
      generateSalt: jest.fn(),
      needsUpgrade: jest.fn(),
      applyPepper: jest.fn(),
    },
  };
});

/*
 * WHETHER A REQUEST HAS MET A PROJECT'S SSO REQUIREMENT, ACROSS PROJECTS
 * (#11653): UserMiddleware.getProjectSsoSignIn, which a request across
 * projects asks of each project it may open, and getProjectsAwaitingSsoSignIn,
 * which the Dashboard's project list asks of every project it lists - so a
 * project whose requirement is not met is told by its name alone. The rules
 * are read as on every other path: a read that fails refuses the request,
 * and only a project that no longer exists is an answer.
 */

const REQUIRES_SSO: ObjectID = new ObjectID(
  "6c000000-0000-4000-8000-0000000000a1",
);
const OPEN: ObjectID = new ObjectID("6c000000-0000-4000-8000-0000000000a2");
const PINNED: ObjectID = new ObjectID("6c000000-0000-4000-8000-0000000000a3");
const GONE: ObjectID = new ObjectID("6c000000-0000-4000-8000-0000000000a4");
const PROVIDER: ObjectID = new ObjectID("6c000000-0000-4000-8000-0000000000c1");
const USER_ID: ObjectID = new ObjectID("6c000000-0000-4000-8000-0000000000b1");

const userRequest: ExpressRequest = {} as ExpressRequest;
const masterAdminRequest: ExpressRequest = {
  userAuthorization: { isMasterAdmin: true },
} as unknown as ExpressRequest;

let projectRequireSso: SpyInstance;
let projectRequiredProvider: SpyInstance;
let globalRequireSso: SpyInstance;
let loadAccessRules: SpyInstance;
let ssoSatisfied: SpyInstance;

const key: (id: ObjectID) => string = (id: ObjectID): string => {
  return id.toString().toLowerCase();
};

beforeEach(() => {
  // The services are mocked whole: their calls are counted afresh for each test.
  jest.clearAllMocks();

  projectRequireSso = getJestSpyOn(
    ProjectService,
    "getRequireSsoForLogin",
  ).mockImplementation((async (id: ObjectID): Promise<boolean> => {
    if (key(id) === key(GONE)) {
      throw new ProjectGoneException(key(id));
    }

    return key(id) === key(REQUIRES_SSO) || key(id) === key(PINNED);
  }) as never);
  projectRequiredProvider = getJestSpyOn(
    ProjectService,
    "getRequireSsoWithSsoProviderId",
  ).mockImplementation((async (id: ObjectID): Promise<ObjectID | null> => {
    return key(id) === key(PINNED) ? PROVIDER : null;
  }) as never);
  globalRequireSso = getJestSpyOn(
    GlobalConfigService,
    "getRequireSsoForLogin",
  ).mockResolvedValue(false as never);
  loadAccessRules = getJestSpyOn(
    ProjectService,
    "loadAccessRules",
  ).mockResolvedValue(undefined as never);
  ssoSatisfied = getJestSpyOn(
    UserMiddleware,
    "isSsoSatisfiedForProject",
  ).mockResolvedValue(false as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

const signInFor: (
  projectId: ObjectID,
  globalRequireSsoForLogin?: boolean,
) => Promise<ProjectSsoSignIn> = async (
  projectId: ObjectID,
  globalRequireSsoForLogin: boolean = false,
): Promise<ProjectSsoSignIn> => {
  return await UserMiddleware.getProjectSsoSignIn({
    req: userRequest,
    projectId,
    userId: USER_ID,
    globalRequireSsoForLogin,
  });
};

describe("UserMiddleware.getProjectSsoSignIn", () => {
  test("a project that does not require SSO: not required, and nothing more is asked", async () => {
    await expect(signInFor(OPEN)).resolves.toBe("notRequired");
    expect(projectRequiredProvider).not.toHaveBeenCalled();
    expect(ssoSatisfied).not.toHaveBeenCalled();
  });

  test("a project that requires SSO, without a sign-in that satisfies it: awaited", async () => {
    await expect(signInFor(REQUIRES_SSO)).resolves.toBe("awaited");
    expect(ssoSatisfied).toHaveBeenCalledWith({
      req: userRequest,
      projectId: REQUIRES_SSO,
      userId: USER_ID,
      requiredSsoProviderId: undefined,
    });
  });

  test("with one: signed in", async () => {
    ssoSatisfied.mockResolvedValue(true as never);

    await expect(signInFor(REQUIRES_SSO)).resolves.toBe("signedIn");
  });

  test("the provider a project pins is the one the sign-in is held to", async () => {
    await signInFor(PINNED);

    expect(ssoSatisfied).toHaveBeenCalledWith(
      expect.objectContaining({
        projectId: PINNED,
        requiredSsoProviderId: PROVIDER,
      }),
    );
  });

  test("the whole server's requirement holds a project that does not require SSO itself", async () => {
    await expect(signInFor(OPEN, true)).resolves.toBe("awaited");

    ssoSatisfied.mockResolvedValue(true as never);

    await expect(signInFor(OPEN, true)).resolves.toBe("signedIn");
  });

  test("a project that no longer exists is an answer: unknown", async () => {
    await expect(signInFor(GONE)).resolves.toBe("unknownProject");
    expect(ssoSatisfied).not.toHaveBeenCalled();
  });

  test("any other failure to read its rule throws: it is never 'not required'", async () => {
    const failure: Error = new Error("Connection terminated unexpectedly");
    projectRequireSso.mockRejectedValue(failure as never);

    await expect(signInFor(REQUIRES_SSO)).rejects.toBe(failure);
  });

  test("a failure to read the provider it pins throws: it is never 'any provider will do'", async () => {
    const failure: Error = new Error("Connection terminated unexpectedly");
    projectRequiredProvider.mockRejectedValue(failure as never);

    await expect(signInFor(PINNED)).rejects.toBe(failure);
    expect(ssoSatisfied).not.toHaveBeenCalled();
  });
});

describe("UserMiddleware.getProjectsAwaitingSsoSignIn", () => {
  const awaitingOf: (
    projectIds: Array<ObjectID>,
    req?: ExpressRequest,
  ) => Promise<Array<string>> = async (
    projectIds: Array<ObjectID>,
    req: ExpressRequest = userRequest,
  ): Promise<Array<string>> => {
    return Array.from(
      await UserMiddleware.getProjectsAwaitingSsoSignIn({
        req,
        userId: USER_ID,
        projectIds,
      }),
    ).sort();
  };

  test("the projects whose requirement is not met, and one that no longer exists - by id, in lower case", async () => {
    await expect(
      awaitingOf([REQUIRES_SSO, OPEN, PINNED, GONE]),
    ).resolves.toEqual([key(REQUIRES_SSO), key(PINNED), key(GONE)].sort());
  });

  test("a project whose requirement is met is not among them", async () => {
    ssoSatisfied.mockImplementation((async (data: {
      projectId: ObjectID;
    }): Promise<boolean> => {
      return key(data.projectId) === key(REQUIRES_SSO);
    }) as never);

    await expect(awaitingOf([REQUIRES_SSO, OPEN, PINNED])).resolves.toEqual([
      key(PINNED),
    ]);
  });

  test("their rows are read in one statement first, and the server's rule once", async () => {
    await awaitingOf([REQUIRES_SSO, OPEN, PINNED]);

    expect(loadAccessRules).toHaveBeenCalledTimes(1);
    expect(loadAccessRules).toHaveBeenCalledWith([REQUIRES_SSO, OPEN, PINNED]);
    expect(globalRequireSso).toHaveBeenCalledTimes(1);
  });

  test("the whole server's requirement counts every project, master admins aside", async () => {
    globalRequireSso.mockResolvedValue(true as never);

    await expect(awaitingOf([OPEN])).resolves.toEqual([key(OPEN)]);

    globalRequireSso.mockClear();

    await expect(awaitingOf([OPEN], masterAdminRequest)).resolves.toEqual([]);
    expect(globalRequireSso).not.toHaveBeenCalled();
  });

  test("a master admin is held to a project's own requirement", async () => {
    await expect(
      awaitingOf([REQUIRES_SSO], masterAdminRequest),
    ).resolves.toEqual([key(REQUIRES_SSO)]);
  });

  test("no project: nothing is read", async () => {
    await expect(awaitingOf([])).resolves.toEqual([]);
    expect(globalRequireSso).not.toHaveBeenCalled();
    expect(loadAccessRules).not.toHaveBeenCalled();
  });

  test("a rule that cannot be read refuses the request: the server's, or a project's", async () => {
    const failure: Error = new Error("Connection terminated unexpectedly");

    globalRequireSso.mockRejectedValueOnce(failure as never);
    await expect(awaitingOf([OPEN])).rejects.toBe(failure);

    projectRequireSso.mockRejectedValueOnce(failure as never);
    await expect(awaitingOf([OPEN])).rejects.toBe(failure);

    loadAccessRules.mockRejectedValueOnce(failure as never);
    await expect(awaitingOf([OPEN])).rejects.toBe(failure);
  });
});
