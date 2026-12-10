import Host from "../../../Models/DatabaseModels/Host";
import HostCredentialProfile from "../../../Models/DatabaseModels/HostCredentialProfile";
import HostCredentialProfileService from "../../../Server/Services/HostCredentialProfileService";
import HostService from "../../../Server/Services/HostService";
import CreateBy from "../../../Server/Types/Database/CreateBy";
import DeleteBy from "../../../Server/Types/Database/DeleteBy";
import ProbePendingWorkHints from "../../../Server/Utils/Probe/ProbePendingWorkHints";
import HostCollectionProtocol from "../../../Types/HostCollection/HostCollectionProtocol";
import HostCollectionStatus from "../../../Types/HostCollection/HostCollectionStatus";
import HostCredentialAuthMethod from "../../../Types/HostCollection/HostCredentialAuthMethod";
import ObjectID from "../../../Types/ObjectID";
import PositiveNumber from "../../../Types/PositiveNumber";
import { ProbePendingWorkFeature } from "../../../Types/Probe/ProbePendingWork";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

describe("HostCredentialProfileService", () => {
  const projectId: ObjectID = ObjectID.generate();
  const profileId: ObjectID = ObjectID.generate();
  const hostId: ObjectID = ObjectID.generate();
  const probeId: ObjectID = ObjectID.generate();

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("onBeforeCreate normalizes name, validates required secrets, and sets presence flags", async () => {
    const profile: HostCredentialProfile = new HostCredentialProfile();
    profile.projectId = projectId;
    profile.name = "  Linux Prod SSH  ";
    profile.protocol = HostCollectionProtocol.SSH;
    profile.authMethod = HostCredentialAuthMethod.SshKey;
    profile.username = " oneuptime ";
    profile.sshPrivateKey =
      "-----BEGIN OPENSSH PRIVATE KEY-----\ntest\n-----END OPENSSH PRIVATE KEY-----";

    const createBy: CreateBy<HostCredentialProfile> = {
      data: profile,
      props: { tenantId: projectId },
    };

    await (
      HostCredentialProfileService as unknown as {
        onBeforeCreate: (
          cb: CreateBy<HostCredentialProfile>,
        ) => Promise<unknown>;
      }
    ).onBeforeCreate(createBy);

    expect(profile.name).toBe("Linux Prod SSH");
    expect(profile.username).toBe("oneuptime");
    expect(profile.isSshPrivateKeySet).toBe(true);
    expect(profile.isPasswordSet).toBe(false);
    expect(profile.isSshPassphraseSet).toBe(false);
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
