import GlobalCache from "../../../Server/Infrastructure/GlobalCache";
import AccessTokenService, {
  AccessTokenService as AccessTokenServiceClass,
} from "../../../Server/Services/AccessTokenService";
import TeamMemberService from "../../../Server/Services/TeamMemberService";
import TeamPermissionService from "../../../Server/Services/TeamPermissionService";
import PermissionNamespace from "../../../Server/Types/Permission/PermissionNamespace";
import { OnDelete, OnUpdate } from "../../../Server/Types/Database/Hooks";
import DeleteBy from "../../../Server/Types/Database/DeleteBy";
import UpdateBy from "../../../Server/Types/Database/UpdateBy";
import logger from "../../../Server/Utils/Logger";
import RealtimeAccessChanges, {
  RealtimeAccessChangeKind,
} from "../../../Server/Utils/Realtime/RealtimeAccessChanges";
import RealtimeReaders from "../../../Server/Utils/Realtime/RealtimeReaders";
import UserPermissionUtil from "../../../Server/Utils/UserPermission/UserPermission";
import TeamMember from "../../../Models/DatabaseModels/TeamMember";
import TeamPermission from "../../../Models/DatabaseModels/TeamPermission";
import ObjectID from "../../../Types/ObjectID";
import { getJestSpyOn } from "../../Spy";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

const PROJECT_A: ObjectID = new ObjectID(
  "10000000-0000-4000-8000-000000000001",
);
const PROJECT_B: ObjectID = new ObjectID(
  "10000000-0000-4000-8000-000000000002",
);
const TEAM_A: ObjectID = new ObjectID("20000000-0000-4000-8000-000000000001");
const USER_1: ObjectID = new ObjectID("30000000-0000-4000-8000-000000000001");
const USER_2: ObjectID = new ObjectID("30000000-0000-4000-8000-000000000002");

type HookService = Record<
  string,
  (...args: Array<unknown>) => Promise<unknown>
>;

function callHook(
  service: unknown,
  hook: string,
  ...args: Array<unknown>
): Promise<unknown> {
  return (service as HookService)[hook]!.apply(service, args);
}

describe("batched team permission invalidation (#11748)", () => {
  beforeEach(() => {
    getJestSpyOn(logger, "error").mockImplementation(() => {
      return undefined;
    });
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("invalidateUserTenantAccessPermissions deduplicates pairs, deletes Redis keys in parallel chunks, and emits one project-scoped broadcast per project", async () => {
    const deletedKeys: Array<string> = [];
    getJestSpyOn(GlobalCache, "deleteKey").mockImplementation(
      async (namespace: string, key: string): Promise<void> => {
        expect(namespace).toBe(PermissionNamespace.ProjectPermission);
        deletedKeys.push(key);
      },
    );
    const announceSpy: jest.SpyInstance = getJestSpyOn(
      RealtimeAccessChanges,
      "announce",
    ).mockImplementation(() => {
      return undefined;
    });

    const totalUnique: number =
      AccessTokenServiceClass.INVALIDATION_CHUNK_SIZE + 25;
    const targets: Array<{ userId: ObjectID; projectId: ObjectID }> = [];

    for (let i: number = 0; i < totalUnique; i++) {
      const uid: ObjectID = ObjectID.generate();
      const pid: ObjectID = i % 2 === 0 ? PROJECT_A : PROJECT_B;
      targets.push({ userId: uid, projectId: pid });
      // Duplicate with different casing should be collapsed.
      targets.push({
        userId: new ObjectID(uid.toString().toUpperCase()),
        projectId: new ObjectID(pid.toString().toUpperCase()),
      });
    }

    await AccessTokenService.invalidateUserTenantAccessPermissions(targets);

    expect(deletedKeys).toHaveLength(totalUnique);
    expect(announceSpy).toHaveBeenCalledTimes(2);
    expect(announceSpy).toHaveBeenCalledWith({
      kind: RealtimeAccessChangeKind.PermissionsChanged,
      projectId: PROJECT_A.toString(),
    });
    expect(announceSpy).toHaveBeenCalledWith({
      kind: RealtimeAccessChangeKind.PermissionsChanged,
      projectId: PROJECT_B.toString(),
    });
  });

  test("invalidateUserTenantAccessPermissions logs individual Redis delete errors and still invalidates remaining members and broadcasts", async () => {
    const deleteKeySpy: jest.SpyInstance = getJestSpyOn(
      GlobalCache,
      "deleteKey",
    )
      .mockRejectedValueOnce(new Error("redis hiccup"))
      .mockResolvedValue(undefined);
    const announceSpy: jest.SpyInstance = getJestSpyOn(
      RealtimeAccessChanges,
      "announce",
    ).mockImplementation(() => {
      return undefined;
    });

    await AccessTokenService.invalidateUserTenantAccessPermissions([
      { userId: USER_1, projectId: PROJECT_A },
      { userId: USER_2, projectId: PROJECT_A },
    ]);

    expect(deleteKeySpy).toHaveBeenCalledTimes(2);
    expect(deleteKeySpy).toHaveBeenCalledWith(
      PermissionNamespace.ProjectPermission,
      UserPermissionUtil.buildTenantPermissionCacheKey(USER_2, PROJECT_A),
    );
    expect(logger.error).toHaveBeenCalled();
    expect(announceSpy).toHaveBeenCalledWith({
      kind: RealtimeAccessChangeKind.PermissionsChanged,
      projectId: PROJECT_A.toString(),
    });
  });

  test("project-scoped RealtimeAccessChanges.PermissionsChanged forgets the project's RealtimeReaders", () => {
    const forgetProjectSpy: jest.SpyInstance = getJestSpyOn(
      RealtimeReaders,
      "forgetProject",
    ).mockImplementation(() => {
      return undefined;
    });

    RealtimeAccessChanges.apply({
      kind: RealtimeAccessChangeKind.PermissionsChanged,
      projectId: PROJECT_A.toString(),
    });

    expect(forgetProjectSpy).toHaveBeenCalledWith(PROJECT_A.toString());
  });

  test("TeamPermissionService.onUpdateSuccess deduplicates team lookups across modified rows and never refreshes global permissions", async () => {
    const perm1: TeamPermission = new TeamPermission(ObjectID.generate());
    perm1.teamId = TEAM_A;
    perm1.projectId = PROJECT_A;

    const perm2: TeamPermission = new TeamPermission(ObjectID.generate());
    perm2.teamId = TEAM_A;
    perm2.projectId = PROJECT_A;

    const m1: TeamMember = new TeamMember();
    m1.userId = USER_1;
    m1.projectId = PROJECT_A;
    const m2: TeamMember = new TeamMember();
    m2.userId = USER_2;
    m2.projectId = PROJECT_A;

    const findMembersSpy: jest.SpyInstance = getJestSpyOn(
      TeamMemberService,
      "findBy",
    ).mockResolvedValue([m1, m2]);
    const refreshGlobalSpy: jest.SpyInstance = getJestSpyOn(
      AccessTokenService,
      "refreshUserGlobalAccessPermission",
    );
    const refreshTenantSpy: jest.SpyInstance = getJestSpyOn(
      AccessTokenService,
      "refreshUserTenantAccessPermission",
    );
    const invalidateSpy: jest.SpyInstance = getJestSpyOn(
      AccessTokenService,
      "invalidateUserTenantAccessPermissions",
    ).mockResolvedValue(undefined);

    const onUpdate: OnUpdate<TeamPermission> = {
      updateBy: {
        query: {},
        data: {},
        props: { isRoot: true },
        skip: 0,
        limit: 10,
      } as unknown as UpdateBy<TeamPermission>,
      carryForward: [perm1, perm2],
    };

    await callHook(TeamPermissionService, "onUpdateSuccess", onUpdate, []);

    expect(findMembersSpy).toHaveBeenCalledTimes(1);
    expect(refreshGlobalSpy).not.toHaveBeenCalled();
    expect(refreshTenantSpy).not.toHaveBeenCalled();
    expect(invalidateSpy).toHaveBeenCalledWith([
      { userId: USER_1, projectId: PROJECT_A },
      { userId: USER_2, projectId: PROJECT_A },
    ]);
  });

  test("TeamPermissionService.onDeleteSuccess invalidates members without global or synchronous tenant rebuilds", async () => {
    const m1: TeamMember = new TeamMember();
    m1.userId = USER_1;
    m1.projectId = PROJECT_A;

    const refreshGlobalSpy: jest.SpyInstance = getJestSpyOn(
      AccessTokenService,
      "refreshUserGlobalAccessPermission",
    );
    const refreshTenantSpy: jest.SpyInstance = getJestSpyOn(
      AccessTokenService,
      "refreshUserTenantAccessPermission",
    );
    const invalidateSpy: jest.SpyInstance = getJestSpyOn(
      AccessTokenService,
      "invalidateUserTenantAccessPermissions",
    ).mockResolvedValue(undefined);

    const onDelete: OnDelete<TeamPermission> = {
      deleteBy: {
        query: {},
        props: { isRoot: true },
        skip: 0,
        limit: 1,
      } as unknown as DeleteBy<TeamPermission>,
      carryForward: [m1],
    };

    await callHook(TeamPermissionService, "onDeleteSuccess", onDelete, []);

    expect(refreshGlobalSpy).not.toHaveBeenCalled();
    expect(refreshTenantSpy).not.toHaveBeenCalled();
    expect(invalidateSpy).toHaveBeenCalledWith([
      { userId: USER_1, projectId: PROJECT_A },
    ]);
  });
});
