import { beforeEach, describe, expect, jest, test } from "@jest/globals";
import { Mock, SpyInstance } from "jest-mock";
import CommonAPI from "../../../Server/API/CommonAPI";
import MemberOnboardingRouter from "../../../Server/API/MemberOnboardingAPI";
import MemberOnboardingService from "../../../Server/Services/MemberOnboardingService";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../../../Server/Utils/Express";
import Response from "../../../Server/Utils/Response";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import BadDataException from "../../../Types/Exception/BadDataException";
import NotAuthorizedException from "../../../Types/Exception/NotAuthorizedException";
import {
  MEMBER_ONBOARDING_COMPLETE_ROUTE,
  MEMBER_ONBOARDING_CONFIG_ROUTE,
  MEMBER_ONBOARDING_DEFER_ROUTE,
  MEMBER_ONBOARDING_ROUTE,
  MemberOnboardingAnswer,
  MemberOnboardingConfig,
  MemberOnboardingStepMode,
  getDefaultMemberOnboardingConfig,
  getEmptyMemberOnboardingAnswer,
} from "../../../Types/MemberOnboarding/MemberOnboarding";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";

interface LayerMatch {
  route?: {
    path: string;
    methods: Record<string, boolean>;
    stack: Array<{
      handle: (
        req: ExpressRequest,
        res: ExpressResponse,
        next: NextFunction,
      ) => Promise<void> | void;
    }>;
  };
}

function getRouteHandler(
  method: "get" | "post",
  routePath: string,
): (
  req: ExpressRequest,
  res: ExpressResponse,
  next: NextFunction,
) => Promise<void> | void {
  const stack: Array<LayerMatch> = (
    MemberOnboardingRouter as unknown as { stack: Array<LayerMatch> }
  ).stack;

  const layer: LayerMatch | undefined = stack.find((item: LayerMatch) => {
    return item.route?.path === routePath && item.route?.methods[method];
  });

  if (!layer?.route) {
    throw new Error(`Route ${method.toUpperCase()} ${routePath} not found`);
  }

  return layer.route.stack[layer.route.stack.length - 1]!.handle;
}

const PROJECT_ID: ObjectID = new ObjectID(
  "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
);
const USER_ID: ObjectID = new ObjectID("bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb");

function makeDbProps(
  permissions: Array<Permission>,
): DatabaseCommonInteractionProps {
  return {
    tenantId: PROJECT_ID,
    userId: USER_ID,
    userTenantAccessPermission: {
      [PROJECT_ID.toString()]: {
        projectId: PROJECT_ID,
        permissions: permissions.map((permission: Permission) => {
          return {
            permission: permission,
            labelIds: [],
            _type: "UserPermission",
          };
        }),
        _type: "UserTenantAccessPermission",
      },
    },
  } as unknown as DatabaseCommonInteractionProps;
}

function createRequest(body: unknown = {}): ExpressRequest {
  return {
    body: body,
  } as unknown as ExpressRequest;
}

describe("MemberOnboardingAPI", () => {
  beforeEach(() => {
    jest.restoreAllMocks();
  });

  test("GET /member-onboarding returns the member onboarding answer", async () => {
    const answer: MemberOnboardingAnswer = {
      ...getEmptyMemberOnboardingAnswer(),
      canEditConfig: true,
    };

    jest
      .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
      .mockResolvedValue(makeDbProps([Permission.ProjectAdmin]));
    jest
      .spyOn(CommonAPI, "assertAuthenticatedProjectMember")
      .mockReturnValue(PROJECT_ID);
    jest.spyOn(MemberOnboardingService, "getAnswer").mockResolvedValue(answer);
    const sendSpy: SpyInstance<typeof Response.sendJsonObjectResponse> = jest
      .spyOn(Response, "sendJsonObjectResponse")
      .mockImplementation(() => {});

    const next: Mock<(err?: unknown) => void> =
      jest.fn<(err?: unknown) => void>();
    await getRouteHandler("get", MEMBER_ONBOARDING_ROUTE)(
      createRequest(),
      {} as ExpressResponse,
      next,
    );

    expect(next).not.toHaveBeenCalled();
    expect(sendSpy).toHaveBeenCalledTimes(1);
    expect(sendSpy.mock.calls[0]![2]).toMatchObject({
      canEditConfig: true,
      shouldAutoOpen: false,
    });
  });

  test("GET /member-onboarding forwards auth errors to next()", async () => {
    jest
      .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
      .mockResolvedValue({} as DatabaseCommonInteractionProps);
    jest
      .spyOn(CommonAPI, "assertAuthenticatedProjectMember")
      .mockImplementation(() => {
        throw new NotAuthorizedException("Not signed in");
      });

    const next: Mock<(err?: unknown) => void> =
      jest.fn<(err?: unknown) => void>();
    await getRouteHandler("get", MEMBER_ONBOARDING_ROUTE)(
      createRequest(),
      {} as ExpressResponse,
      next,
    );

    expect(next).toHaveBeenCalledWith(expect.any(NotAuthorizedException));
  });

  test("POST /member-onboarding/config checks edit permission, updates config, and sends fresh answer", async () => {
    const updatedConfig: MemberOnboardingConfig = {
      ...getDefaultMemberOnboardingConfig(),
      openForNewMembersOnJoin: true,
      phoneStepMode: MemberOnboardingStepMode.Required,
    };

    jest
      .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
      .mockResolvedValue(makeDbProps([Permission.ProjectAdmin]));
    jest
      .spyOn(CommonAPI, "assertAuthenticatedProjectMember")
      .mockReturnValue(PROJECT_ID);
    jest
      .spyOn(CommonAPI, "assertPermittedInProject")
      .mockImplementation(() => {});
    const updateSpy: SpyInstance<typeof MemberOnboardingService.updateConfig> =
      jest
        .spyOn(MemberOnboardingService, "updateConfig")
        .mockResolvedValue(updatedConfig);
    jest.spyOn(MemberOnboardingService, "getAnswer").mockResolvedValue({
      ...getEmptyMemberOnboardingAnswer(),
      config: updatedConfig,
      effectivePhoneStepMode: MemberOnboardingStepMode.Required,
      canEditConfig: true,
    });
    const sendSpy: SpyInstance<typeof Response.sendJsonObjectResponse> = jest
      .spyOn(Response, "sendJsonObjectResponse")
      .mockImplementation(() => {});

    const next: Mock<(err?: unknown) => void> =
      jest.fn<(err?: unknown) => void>();
    await getRouteHandler("post", MEMBER_ONBOARDING_CONFIG_ROUTE)(
      createRequest({ openForNewMembersOnJoin: true }),
      {} as ExpressResponse,
      next,
    );

    expect(next).not.toHaveBeenCalled();
    expect(updateSpy).toHaveBeenCalledTimes(1);
    expect(sendSpy.mock.calls[0]![2]).toMatchObject({
      config: updatedConfig,
      canEditConfig: true,
    });
  });

  test("POST /member-onboarding/config forwards validation errors to next()", async () => {
    jest
      .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
      .mockResolvedValue(makeDbProps([Permission.ProjectAdmin]));
    jest
      .spyOn(CommonAPI, "assertAuthenticatedProjectMember")
      .mockReturnValue(PROJECT_ID);
    jest
      .spyOn(CommonAPI, "assertPermittedInProject")
      .mockImplementation(() => {});
    jest
      .spyOn(MemberOnboardingService, "updateConfig")
      .mockRejectedValue(new BadDataException("Invalid config"));

    const next: Mock<(err?: unknown) => void> =
      jest.fn<(err?: unknown) => void>();
    await getRouteHandler("post", MEMBER_ONBOARDING_CONFIG_ROUTE)(
      createRequest({}),
      {} as ExpressResponse,
      next,
    );

    expect(next).toHaveBeenCalledWith(expect.any(BadDataException));
  });

  test("POST /member-onboarding/complete and /defer update member state and return answer", async () => {
    jest
      .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
      .mockResolvedValue(makeDbProps([Permission.ProjectMember]));
    jest
      .spyOn(CommonAPI, "assertAuthenticatedProjectMember")
      .mockReturnValue(PROJECT_ID);

    const completeSpy: SpyInstance<
      typeof MemberOnboardingService.markCompleted
    > = jest
      .spyOn(MemberOnboardingService, "markCompleted")
      .mockResolvedValue(undefined);
    const deferSpy: SpyInstance<typeof MemberOnboardingService.markDeferred> =
      jest
        .spyOn(MemberOnboardingService, "markDeferred")
        .mockResolvedValue(undefined);
    jest
      .spyOn(MemberOnboardingService, "getAnswer")
      .mockResolvedValueOnce({
        ...getEmptyMemberOnboardingAnswer(),
        userState: {
          completedAt: "2026-12-01T12:00:00.000Z",
          deferredAt: null,
        },
      })
      .mockResolvedValueOnce({
        ...getEmptyMemberOnboardingAnswer(),
        userState: {
          completedAt: null,
          deferredAt: "2026-12-01T13:00:00.000Z",
        },
      });

    const sendSpy: SpyInstance<typeof Response.sendJsonObjectResponse> = jest
      .spyOn(Response, "sendJsonObjectResponse")
      .mockImplementation(() => {});

    const next: Mock<(err?: unknown) => void> =
      jest.fn<(err?: unknown) => void>();

    await getRouteHandler("post", MEMBER_ONBOARDING_COMPLETE_ROUTE)(
      createRequest(),
      {} as ExpressResponse,
      next,
    );
    expect(completeSpy).toHaveBeenCalledTimes(1);
    expect(sendSpy.mock.calls[0]![2]).toMatchObject({
      userState: {
        completedAt: "2026-12-01T12:00:00.000Z",
        deferredAt: null,
      },
    });

    await getRouteHandler("post", MEMBER_ONBOARDING_DEFER_ROUTE)(
      createRequest(),
      {} as ExpressResponse,
      next,
    );
    expect(deferSpy).toHaveBeenCalledTimes(1);
    expect(sendSpy.mock.calls[1]![2]).toMatchObject({
      userState: {
        completedAt: null,
        deferredAt: "2026-12-01T13:00:00.000Z",
      },
    });
    expect(next).not.toHaveBeenCalled();
  });
});
