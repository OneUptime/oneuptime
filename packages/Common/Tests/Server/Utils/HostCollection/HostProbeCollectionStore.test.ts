import Host from "../../../../Models/DatabaseModels/Host";
import HostService from "../../../../Server/Services/HostService";
import HostProbeCollectionStore, {
  HostCollectionReportOutcome,
} from "../../../../Server/Utils/HostCollection/HostProbeCollectionStore";
import HostCollectionErrorCode from "../../../../Types/HostCollection/HostCollectionErrorCode";
import HostCollectionMethod from "../../../../Types/HostCollection/HostCollectionMethod";
import HostCollectionStatus from "../../../../Types/HostCollection/HostCollectionStatus";
import ObjectID from "../../../../Types/ObjectID";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

describe("HostProbeCollectionStore", () => {
  const projectId: ObjectID = ObjectID.generate();
  const hostId: ObjectID = ObjectID.generate();
  const probeId: ObjectID = ObjectID.generate();
  const otherProbeId: ObjectID = ObjectID.generate();

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("rejects reports from an unassigned probe or stale settingsVersion", async () => {
    jest.spyOn(HostService, "findOneById").mockResolvedValue({
      _id: hostId.toString(),
      id: hostId,
      projectId,
      hostIdentifier: "web-01",
      collectionMethod: HostCollectionMethod.Probe,
      collectionProbeId: probeId,
      collectionIntervalInMinutes: 2,
      collectionSettingsVersion: 4,
    } as Host);

    const updateSpy: jest.SpiedFunction<
      typeof HostService.updateColumnsByIdWithoutHooks
    > = jest
      .spyOn(HostService, "updateColumnsByIdWithoutHooks")
      .mockResolvedValue(undefined);

    const wrongProbe: HostCollectionReportOutcome =
      await HostProbeCollectionStore.recordCollectionReport(HostService, {
        probeId: otherProbeId,
        report: {
          hostId: hostId.toString(),
          settingsVersion: 4,
          succeeded: true,
          collectedAt: new Date().toISOString(),
          durationMs: 100,
        },
      });

    expect(wrongProbe.accepted).toBe(false);
    expect(updateSpy).not.toHaveBeenCalled();

    const staleReport: HostCollectionReportOutcome =
      await HostProbeCollectionStore.recordCollectionReport(HostService, {
        probeId,
        report: {
          hostId: hostId.toString(),
          settingsVersion: 3,
          succeeded: false,
          collectedAt: new Date().toISOString(),
          durationMs: 100,
          errorCode: HostCollectionErrorCode.Unreachable,
        },
      });

    expect(staleReport.accepted).toBe(false);
    expect(staleReport.isCurrent).toBe(false);
  });

  test("halts scheduling immediately on AuthenticationFailed (Active Directory / SSH lockout protection)", async () => {
    jest.spyOn(HostService, "findOneById").mockResolvedValue({
      _id: hostId.toString(),
      id: hostId,
      projectId,
      hostIdentifier: "win-dc01.corp",
      collectionMethod: HostCollectionMethod.Probe,
      collectionProbeId: probeId,
      collectionIntervalInMinutes: 1,
      collectionSettingsVersion: 2,
    } as Host);

    const updateSpy: jest.SpiedFunction<
      typeof HostService.updateColumnsByIdWithoutHooks
    > = jest
      .spyOn(HostService, "updateColumnsByIdWithoutHooks")
      .mockResolvedValue(undefined);

    const outcome: HostCollectionReportOutcome =
      await HostProbeCollectionStore.recordCollectionReport(HostService, {
        probeId,
        report: {
          hostId: hostId.toString(),
          settingsVersion: 2,
          succeeded: false,
          collectedAt: new Date().toISOString(),
          durationMs: 85,
          errorCode: HostCollectionErrorCode.AuthenticationFailed,
          errorMessage: "HTTP 401 Unauthorized from WinRM endpoint",
        },
      });

    expect(outcome.accepted).toBe(true);
    expect(updateSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        id: hostId,
        data: expect.objectContaining({
          collectionStatus: HostCollectionStatus.AuthFailed,
          collectionErrorCode: HostCollectionErrorCode.AuthenticationFailed,
          nextCollectionAt: null,
        }),
      }),
    );
  });

  test("halts scheduling and stores presentedIdentity on HostKeyChanged", async () => {
    jest.spyOn(HostService, "findOneById").mockResolvedValue({
      _id: hostId.toString(),
      id: hostId,
      projectId,
      hostIdentifier: "db-01.internal",
      collectionMethod: HostCollectionMethod.Probe,
      collectionProbeId: probeId,
      collectionIntervalInMinutes: 1,
      collectionSettingsVersion: 1,
    } as Host);

    const updateSpy: jest.SpiedFunction<
      typeof HostService.updateColumnsByIdWithoutHooks
    > = jest
      .spyOn(HostService, "updateColumnsByIdWithoutHooks")
      .mockResolvedValue(undefined);

    const presented: {
      kind: "ssh-host-key";
      fingerprint256: string;
      keyType: string;
    } = {
      kind: "ssh-host-key",
      fingerprint256:
        "11:22:33:44:55:66:77:88:99:00:AA:BB:CC:DD:EE:FF:11:22:33:44:55:66:77:88:99:00:AA:BB:CC:DD:EE:FF",
      keyType: "ssh-ed25519",
    };

    const outcome: HostCollectionReportOutcome =
      await HostProbeCollectionStore.recordCollectionReport(HostService, {
        probeId,
        report: {
          hostId: hostId.toString(),
          settingsVersion: 1,
          succeeded: false,
          collectedAt: new Date().toISOString(),
          durationMs: 55,
          errorCode: HostCollectionErrorCode.HostKeyChanged,
          errorMessage: "SSH host key changed since it was trusted.",
          presentedIdentity: presented,
        },
      });

    expect(outcome.accepted).toBe(true);
    expect(updateSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        id: hostId,
        data: expect.objectContaining({
          collectionStatus: HostCollectionStatus.UntrustedIdentity,
          collectionErrorCode: HostCollectionErrorCode.HostKeyChanged,
          presentedIdentity: presented,
          nextCollectionAt: null,
        }),
      }),
    );
  });

  test("schedules next collection and updates host metadata on Succeeded report", async () => {
    jest.spyOn(HostService, "findOneById").mockResolvedValue({
      _id: hostId.toString(),
      id: hostId,
      projectId,
      hostIdentifier: "web-01.internal",
      collectionMethod: HostCollectionMethod.Probe,
      collectionProbeId: probeId,
      collectionIntervalInMinutes: 5,
      collectionSettingsVersion: 1,
    } as Host);

    const updateSpy: jest.SpiedFunction<
      typeof HostService.updateColumnsByIdWithoutHooks
    > = jest
      .spyOn(HostService, "updateColumnsByIdWithoutHooks")
      .mockResolvedValue(undefined);

    const outcome: HostCollectionReportOutcome =
      await HostProbeCollectionStore.recordCollectionReport(HostService, {
        probeId,
        report: {
          hostId: hostId.toString(),
          settingsVersion: 1,
          succeeded: true,
          collectedAt: new Date().toISOString(),
          durationMs: 240,
          summary: {
            osType: "linux",
            osDescription: "Ubuntu 24.04.1 LTS",
            arch: "x86_64",
            cpuCores: 8,
            totalMemoryBytes: 17179869184,
            ipAddresses: ["10.0.1.20", "10.0.1.21"],
          },
        },
      });

    expect(outcome.accepted).toBe(true);
    expect(outcome.osType).toBe("linux");
    expect(updateSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        id: hostId,
        data: expect.objectContaining({
          collectionStatus: HostCollectionStatus.Succeeded,
          osType: "linux",
          osVersion: "Ubuntu 24.04.1 LTS",
          hostArch: "x86_64",
          cpuCores: 8,
          hostIpAddresses: "10.0.1.20, 10.0.1.21",
          otelCollectorStatus: "connected",
          nextCollectionAt: expect.any(Date),
        }),
      }),
    );
  });
});
