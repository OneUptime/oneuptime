import Host from "../../../Models/DatabaseModels/Host";
import HostCredentialProfile, {
  HOST_CREDENTIAL_PROFILE_BOOKKEEPING_COLUMNS,
} from "../../../Models/DatabaseModels/HostCredentialProfile";
import HostCredentialProfileService from "../../../Server/Services/HostCredentialProfileService";
import HostService from "../../../Server/Services/HostService";
import CreateBy from "../../../Server/Types/Database/CreateBy";
import DeleteBy from "../../../Server/Types/Database/DeleteBy";
import { OnCreate, OnUpdate } from "../../../Server/Types/Database/Hooks";
import ModelPermission from "../../../Server/Types/Database/Permissions/Index";
import UpdateBy from "../../../Server/Types/Database/UpdateBy";
import ProbePendingWorkHints from "../../../Server/Utils/Probe/ProbePendingWorkHints";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import HostCollectionProtocol from "../../../Types/HostCollection/HostCollectionProtocol";
import HostCollectionStatus from "../../../Types/HostCollection/HostCollectionStatus";
import HostCredentialAuthMethod from "../../../Types/HostCollection/HostCredentialAuthMethod";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import PositiveNumber from "../../../Types/PositiveNumber";
import { ProbePendingWorkFeature } from "../../../Types/Probe/ProbePendingWork";
import UserType from "../../../Types/UserType";
import { columnsTheCreateWrote } from "../TestingUtils/ColumnsSetByServer";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

describe("HostCredentialProfileService", () => {
  const projectId: ObjectID = ObjectID.generate();
  const profileId: ObjectID = ObjectID.generate();
  const hostId: ObjectID = ObjectID.generate();
  const probeId: ObjectID = ObjectID.generate();

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("onBeforeCreate normalizes name and validates required secrets, and the presence flags are written once its project owner's create is permitted", async () => {
    const profile: HostCredentialProfile = new HostCredentialProfile();
    profile.projectId = projectId;
    profile.name = "  Linux Prod SSH  ";
    profile.protocol = HostCollectionProtocol.SSH;
    profile.authMethod = HostCredentialAuthMethod.SshKey;
    profile.username = " oneuptime ";
    profile.sshPrivateKey =
      "-----BEGIN OPENSSH PRIVATE KEY-----\ntest\n-----END OPENSSH PRIVATE KEY-----";

    // A signed-in member of the project, holding Project Owner there.
    const owner: DatabaseCommonInteractionProps = {
      tenantId: projectId,
      userId: ObjectID.generate(),
      userType: UserType.User,
      userTenantAccessPermission: {
        [projectId.toString()]: {
          _type: "UserTenantAccessPermission",
          projectId: projectId,
          permissions: [
            {
              _type: "UserPermission",
              permission: Permission.ProjectOwner,
              labelIds: [],
              isBlockPermission: false,
            },
          ],
        },
      },
    };
    const createBy: CreateBy<HostCredentialProfile> = {
      data: profile,
      props: owner,
    };
    const service: {
      onBeforeCreate: (
        cb: CreateBy<HostCredentialProfile>,
      ) => Promise<OnCreate<HostCredentialProfile>>;
      onCreatePermitted: (
        onCreate: OnCreate<HostCredentialProfile>,
      ) => Promise<void>;
    } = HostCredentialProfileService as unknown as {
      onBeforeCreate: (
        cb: CreateBy<HostCredentialProfile>,
      ) => Promise<OnCreate<HostCredentialProfile>>;
      onCreatePermitted: (
        onCreate: OnCreate<HostCredentialProfile>,
      ) => Promise<void>;
    };

    const onCreate: OnCreate<HostCredentialProfile> =
      await service.onBeforeCreate(createBy);

    expect(profile.name).toBe("Linux Prod SSH");
    expect(profile.username).toBe("oneuptime");

    /*
     * DatabaseService checks the record against the caller's column
     * permissions after onBeforeCreate: it holds nothing the project owner
     * may not create. The presence flags, which no caller may, were stamped
     * here once, and every profile the dashboard saved was refused on them.
     */
    expect(profile.isSshPrivateKeySet).toBeUndefined();
    expect(profile.credentialsUpdatedAt).toBeUndefined();
    expect(() => {
      ModelPermission.checkCreatePermissions(
        HostCredentialProfile,
        onCreate.createBy.data,
        owner,
        columnsTheCreateWrote(onCreate.createBy.data),
      );
    }).not.toThrow();

    await service.onCreatePermitted(onCreate);

    expect(profile.isSshPrivateKeySet).toBe(true);
    expect(profile.isPasswordSet).toBe(false);
    expect(profile.isSshPassphraseSet).toBe(false);
    expect(profile.isSnmpCommunitySet).toBe(false);
    expect(profile.isSnmpV3AuthKeySet).toBe(false);
    expect(profile.isSnmpV3PrivKeySet).toBe(false);
    expect(profile.credentialsUpdatedAt).toBeInstanceOf(Date);
  });

  test("onBeforeCreate rejects missing SSH private key for SshKey auth method", async () => {
    const profile: HostCredentialProfile = new HostCredentialProfile();
    profile.projectId = projectId;
    profile.name = "Broken SSH";
    profile.protocol = HostCollectionProtocol.SSH;
    profile.authMethod = HostCredentialAuthMethod.SshKey;
    profile.username = "oneuptime";

    await expect(
      (
        HostCredentialProfileService as unknown as {
          onBeforeCreate: (
            cb: CreateBy<HostCredentialProfile>,
          ) => Promise<unknown>;
        }
      ).onBeforeCreate({
        data: profile,
        props: { tenantId: projectId },
      }),
    ).rejects.toThrow("SSH private key is required");
  });

  test("onBeforeDelete refuses deletion when hosts still reference the profile", async () => {
    jest
      .spyOn(
        HostCredentialProfileService as unknown as {
          findRowsAndHoldDeleteToThem: () => Promise<
            Array<HostCredentialProfile>
          >;
        },
        "findRowsAndHoldDeleteToThem",
      )
      .mockResolvedValue([
        {
          id: profileId,
          _id: profileId.toString(),
          name: "Corp WinRM",
          projectId,
        } as HostCredentialProfile,
      ]);

    jest.spyOn(HostService, "countBy").mockResolvedValue(new PositiveNumber(3));

    const deleteBy: DeleteBy<HostCredentialProfile> = {
      query: { _id: profileId.toString() },
      limit: 1,
      skip: 0,
      props: { tenantId: projectId },
    };

    await expect(
      (
        HostCredentialProfileService as unknown as {
          onBeforeDelete: (
            db: DeleteBy<HostCredentialProfile>,
          ) => Promise<unknown>;
        }
      ).onBeforeDelete(deleteBy),
    ).rejects.toThrow('"Corp WinRM" is still used by 3 hosts');
  });

  test("rotating credentials resumes AuthFailed hosts and nudges their probe", async () => {
    jest
      .spyOn(HostCredentialProfileService, "updateColumnsByIdWithoutHooks")
      .mockResolvedValue(undefined);

    jest.spyOn(HostService, "findBy").mockResolvedValue([
      {
        id: hostId,
        _id: hostId.toString(),
        collectionProbeId: probeId,
        collectionSettingsVersion: 5,
      } as Host,
    ]);

    const updateHostSpy: jest.SpiedFunction<
      typeof HostService.updateColumnsByIdWithoutHooks
    > = jest
      .spyOn(HostService, "updateColumnsByIdWithoutHooks")
      .mockResolvedValue(undefined);

    const nudgeSpy: jest.SpiedFunction<
      typeof ProbePendingWorkHints.markPendingWithoutWaiting
    > = jest
      .spyOn(ProbePendingWorkHints, "markPendingWithoutWaiting")
      .mockImplementation(() => {});

    await (
      HostCredentialProfileService as unknown as {
        onUpdateSuccess: (
          onUpdate: unknown,
          updatedIds: Array<ObjectID>,
        ) => Promise<unknown>;
      }
    ).onUpdateSuccess(
      {
        updateBy: { query: {}, data: { password: "rotated" }, props: {} },
        carryForward: {
          flagUpdates: [
            {
              profileId,
              credentialsChanged: true,
              flags: { isPasswordSet: true },
            },
          ],
        },
      },
      [profileId],
    );

    expect(updateHostSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        id: hostId,
        data: expect.objectContaining({
          collectionStatus: HostCollectionStatus.Pending,
          collectionSettingsVersion: 6,
        }),
      }),
    );

    expect(nudgeSpy).toHaveBeenCalledWith(
      probeId,
      ProbePendingWorkFeature.HostCollection,
    );
  });
});

/*
 * HookFreeWritesAreRecorded decides the profile's write round the hooks
 * after an update as following from the person's update (#13621): the scan
 * cannot read the columns it builds. They are held here instead - only
 * those the profile's audit configuration ignores, whether each secret is
 * set and when the credentials last changed - and, for a host that halted
 * on the old credentials, only OneUptime's scheduling columns of the host.
 */
describe("HostCredentialProfileService: what an update writes round the hooks is never what an audit entry holds", () => {
  const projectId: ObjectID = ObjectID.generate();
  const profileId: ObjectID = ObjectID.generate();
  const hostId: ObjectID = ObjectID.generate();
  const probeId: ObjectID = ObjectID.generate();

  type Writes = Array<Record<string, unknown>>;

  type ServiceInternals = {
    onBeforeUpdate: (
      updateBy: UpdateBy<HostCredentialProfile>,
    ) => Promise<OnUpdate<HostCredentialProfile>>;
    onUpdateSuccess: (
      onUpdate: OnUpdate<HostCredentialProfile>,
      updatedItemIds: Array<ObjectID>,
    ) => Promise<unknown>;
  };

  type HookFreeWriter = {
    updateColumnsByIdWithoutHooks: (input: {
      data: Record<string, unknown>;
    }) => Promise<void>;
  };

  // The service's hook-free writes, each one's data.
  function captureWrites(service: unknown): Writes {
    const writes: Writes = [];

    jest
      .spyOn(service as HookFreeWriter, "updateColumnsByIdWithoutHooks")
      .mockImplementation(
        async (input: { data: Record<string, unknown> }): Promise<void> => {
          writes.push(input.data);
        },
      );

    return writes;
  }

  function untracked(
    columns: Array<string>,
    model: Host | HostCredentialProfile,
  ): Array<string> {
    const ignored: ReadonlySet<string> = new Set<string>(
      model.enableAuditLogOn?.ignoreColumns || [],
    );

    return columns.filter((column: string): boolean => {
      return !ignored.has(column);
    });
  }

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("a person's change of a profile's password", async () => {
    const saved: HostCredentialProfile = new HostCredentialProfile(profileId);
    saved.projectId = projectId;
    saved.protocol = HostCollectionProtocol.SSH;
    saved.authMethod = HostCredentialAuthMethod.SshPassword;
    saved.username = "monitor";
    saved.isPasswordSet = true;

    // The profiles the update writes, as the update path reads and holds them.
    jest
      .spyOn(HostCredentialProfileService, "findRowsAndHoldUpdateToThem")
      .mockResolvedValue([saved]);
    jest.spyOn(HostService, "findBy").mockResolvedValue([
      {
        id: hostId,
        _id: hostId.toString(),
        collectionProbeId: probeId,
        collectionSettingsVersion: 5,
      } as Host,
    ]);
    jest
      .spyOn(ProbePendingWorkHints, "markPendingWithoutWaiting")
      .mockImplementation((): void => {
        // The probe is not asked here.
      });

    const profileWrites: Writes = captureWrites(HostCredentialProfileService);
    const hostWrites: Writes = captureWrites(HostService);

    const internals: ServiceInternals =
      HostCredentialProfileService as unknown as ServiceInternals;

    const onUpdate: OnUpdate<HostCredentialProfile> =
      await internals.onBeforeUpdate({
        query: { _id: profileId.toString() },
        data: { password: "rotated-password" },
        limit: 1,
        skip: 0,
        props: { tenantId: projectId },
      } as unknown as UpdateBy<HostCredentialProfile>);

    await internals.onUpdateSuccess(onUpdate, [profileId]);

    expect(profileWrites).toHaveLength(1);
    expect(Object.keys(profileWrites[0]!).sort()).toEqual(
      [...HOST_CREDENTIAL_PROFILE_BOOKKEEPING_COLUMNS].sort(),
    );
    expect(
      untracked(Object.keys(profileWrites[0]!), new HostCredentialProfile()),
    ).toEqual([]);

    expect(hostWrites).toHaveLength(1);
    expect(untracked(Object.keys(hostWrites[0]!), new Host())).toEqual([]);
  });
});
