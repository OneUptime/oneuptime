import HostConnectionTest from "../../../Models/DatabaseModels/HostConnectionTest";
import HostConnectionTestService from "../../../Server/Services/HostConnectionTestService";
import HostCredentialProfileService from "../../../Server/Services/HostCredentialProfileService";
import ProbeService from "../../../Server/Services/ProbeService";
import CreateBy from "../../../Server/Types/Database/CreateBy";
import HostCollectionErrorCode from "../../../Types/HostCollection/HostCollectionErrorCode";
import HostCollectionProtocol from "../../../Types/HostCollection/HostCollectionProtocol";
import HostConnectionTestStatus, {
  MAX_ACTIVE_HOST_CONNECTION_TESTS_PER_PROJECT,
} from "../../../Types/HostCollection/HostConnectionTestStatus";
import HostCredentialAuthMethod from "../../../Types/HostCollection/HostCredentialAuthMethod";
import ObjectID from "../../../Types/ObjectID";
import PositiveNumber from "../../../Types/PositiveNumber";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

describe("HostConnectionTestService", () => {
  const projectId: ObjectID = ObjectID.generate();
  const probeId: ObjectID = ObjectID.generate();
  const profileId: ObjectID = ObjectID.generate();
  const testId: ObjectID = ObjectID.generate();

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("onBeforeCreate rejects when active connection test limit is reached", async () => {
    jest
      .spyOn(HostConnectionTestService, "countBy")
      .mockResolvedValue(
        new PositiveNumber(MAX_ACTIVE_HOST_CONNECTION_TESTS_PER_PROJECT),
      );

    const row: HostConnectionTest = new HostConnectionTest();
    row.projectId = projectId;
    row.probeId = probeId;
    row.protocol = HostCollectionProtocol.SSH;
    row.address = "10.0.0.10";

    await expect(
      (
        HostConnectionTestService as unknown as {
          onBeforeCreate: (
            cb: CreateBy<HostConnectionTest>,
          ) => Promise<unknown>;
        }
      ).onBeforeCreate({
        data: row,
        props: { tenantId: projectId },
      }),
    ).rejects.toThrow("may run at once per project");
  });

  test("onBeforeCreate validates saved credential profile, normalizes address, and sets Pending status", async () => {
    jest
      .spyOn(HostConnectionTestService, "countBy")
      .mockResolvedValue(new PositiveNumber(0));

    jest.spyOn(ProbeService, "findOneById").mockResolvedValue({
      _id: probeId.toString(),
      id: probeId,
      isGlobalProbe: false,
      projectId,
    } as never);

    jest.spyOn(HostCredentialProfileService, "findOneById").mockResolvedValue({
      _id: profileId.toString(),
      id: profileId,
      projectId,
      protocol: HostCollectionProtocol.WinRM,
      authMethod: HostCredentialAuthMethod.WinRmNtlm,
    } as never);

    const row: HostConnectionTest = new HostConnectionTest();
    row.projectId = projectId;
    row.probeId = probeId;
    row.hostCredentialProfileId = profileId;
    row.protocol = HostCollectionProtocol.WinRM;
    row.address = "WIN-DC01.CORP.LOCAL";

    await (
      HostConnectionTestService as unknown as {
        onBeforeCreate: (cb: CreateBy<HostConnectionTest>) => Promise<unknown>;
      }
    ).onBeforeCreate({
      data: row,
      props: { tenantId: projectId },
    });

    expect(row.address).toBe("win-dc01.corp.local");
    expect(row.port).toBe(5986);
    expect(row.useTls).toBe(true);
    expect(row.authMethod).toBe(HostCredentialAuthMethod.WinRmNtlm);
    expect(row.status).toBe(HostConnectionTestStatus.Pending);
  });

  test("recordTestReport ignores reports from a different probe and records valid failures", async () => {
    const otherProbeId: ObjectID = ObjectID.generate();

    jest.spyOn(HostConnectionTestService, "findOneById").mockResolvedValue({
      id: testId,
      _id: testId.toString(),
      probeId,
      status: HostConnectionTestStatus.Running,
    } as HostConnectionTest);

    const updateSpy: jest.SpiedFunction<
      typeof HostConnectionTestService.updateColumnsByIdWithoutHooks
    > = jest
      .spyOn(HostConnectionTestService, "updateColumnsByIdWithoutHooks")
      .mockResolvedValue(undefined);

    const wrongProbeResult: boolean =
      await HostConnectionTestService.recordTestReport({
        probeId: otherProbeId,
        report: {
          hostConnectionTestId: testId.toString(),
          succeeded: true,
          durationMs: 120,
        },
      });

    expect(wrongProbeResult).toBe(false);
    expect(updateSpy).not.toHaveBeenCalled();

    const validResult: boolean =
      await HostConnectionTestService.recordTestReport({
        probeId,
        report: {
          hostConnectionTestId: testId.toString(),
          succeeded: false,
          durationMs: 250,
          errorCode: HostCollectionErrorCode.HostKeyUntrusted,
          errorMessage: "SSH host key is not trusted yet.",
          presentedIdentity: {
            kind: "ssh-host-key",
            fingerprint256:
              "AA:BB:CC:DD:EE:FF:00:11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF:00:11:22:33:44:55:66:77:88:99",
            keyType: "ssh-ed25519",
          },
        },
      });

    expect(validResult).toBe(true);
    expect(updateSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        id: testId,
        data: expect.objectContaining({
          status: HostConnectionTestStatus.Failed,
          errorCode: HostCollectionErrorCode.HostKeyUntrusted,
        }),
      }),
    );
  });
});
