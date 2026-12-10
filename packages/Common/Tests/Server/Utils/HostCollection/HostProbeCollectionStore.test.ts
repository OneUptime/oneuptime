import Host from "../../../../Models/DatabaseModels/Host";
import Probe from "../../../../Models/DatabaseModels/Probe";
import HostService from "../../../../Server/Services/HostService";
import ProbeService from "../../../../Server/Services/ProbeService";
import HostProbeCollectionStore, {
  HostCollectionReportOutcome,
} from "../../../../Server/Utils/HostCollection/HostProbeCollectionStore";
import ProbePendingWorkHints from "../../../../Server/Utils/Probe/ProbePendingWorkHints";
import HostCollectionErrorCode from "../../../../Types/HostCollection/HostCollectionErrorCode";
import HostCollectionMethod from "../../../../Types/HostCollection/HostCollectionMethod";
import HostCollectionProtocol from "../../../../Types/HostCollection/HostCollectionProtocol";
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

/*
 * HookFreeWritesAreRecorded decides the store's writes round the hooks as
 * OneUptime's own (#13621): handed the hosts' service, the scan cannot tell
 * their table, nor read the columns a report's write builds. What they
 * write is held here instead: only columns no audit entry of a host holds
 * (its audit configuration ignores them) - OneUptime's scheduling, and what
 * a probe reports.
 */
describe("HostProbeCollectionStore: what it writes round the hooks is never what an audit entry of a host holds", () => {
  const projectId: ObjectID = ObjectID.generate();
  const hostId: ObjectID = ObjectID.generate();
  const probeId: ObjectID = ObjectID.generate();

  const ignored: ReadonlySet<string> = new Set<string>(
    new Host().enableAuditLogOn?.ignoreColumns || [],
  );

  function captureWrites(): Array<Record<string, unknown>> {
    const writes: Array<Record<string, unknown>> = [];

    jest
      .spyOn(HostService, "updateColumnsByIdWithoutHooks")
      .mockImplementation((async (input: {
        data: Record<string, unknown>;
      }): Promise<void> => {
        writes.push(input.data);
      }) as never);

    return writes;
  }

  // The columns written that an entry would hold: none.
  function trackedColumnsOf(
    writes: Array<Record<string, unknown>>,
  ): Array<string> {
    return writes
      .flatMap((data: Record<string, unknown>): Array<string> => {
        return Object.keys(data);
      })
      .filter((column: string): boolean => {
        return !ignored.has(column);
      });
  }

  function assignedHost(): Host {
    const host: Host = new Host(hostId);
    host.projectId = projectId;
    host.hostIdentifier = "web-01.internal";
    host.collectionMethod = HostCollectionMethod.Probe;
    host.collectionProbeId = probeId;
    host.collectionIntervalInMinutes = 5;
    host.collectionSettingsVersion = 3;
    return host;
  }

  function stubOwnProbe(): void {
    const probe: Probe = new Probe(probeId);
    probe.projectId = projectId;
    probe.isGlobalProbe = false;

    jest.spyOn(ProbeService, "findOneById").mockResolvedValue(probe as never);
  }

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("a claimed host with no credential profile it can use is set aside", async () => {
    stubOwnProbe();

    jest.spyOn(HostService, "getRepository").mockReturnValue({
      manager: {
        query: async (): Promise<Array<{ _id: string }>> => {
          return [{ _id: hostId.toString() }];
        },
      },
    } as never);

    const host: Host = assignedHost();
    host.collectionProtocol = HostCollectionProtocol.SSH;
    host.collectionAddress = "10.0.1.20";
    jest.spyOn(HostService, "findBy").mockResolvedValue([host] as never);

    const writes: Array<Record<string, unknown>> = captureWrites();

    const jobs: Array<unknown> = await HostProbeCollectionStore.claimDueHosts(
      HostService,
      { probeId, runningHostIds: [], limit: 5 },
    );

    expect(jobs).toEqual([]);
    expect(writes).toHaveLength(1);
    expect(writes[0]!["collectionStatus"]).toBe(
      HostCollectionStatus.AuthFailed,
    );
    expect(trackedColumnsOf(writes)).toEqual([]);
  });

  test("a probe's report: one older than the host's settings, a failure and a success", async () => {
    jest
      .spyOn(HostService, "findOneById")
      .mockResolvedValue(assignedHost() as never);

    const writes: Array<Record<string, unknown>> = captureWrites();

    await HostProbeCollectionStore.recordCollectionReport(HostService, {
      probeId,
      report: {
        hostId: hostId.toString(),
        settingsVersion: 2,
        succeeded: true,
        collectedAt: new Date().toISOString(),
        durationMs: 80,
      },
    });

    await HostProbeCollectionStore.recordCollectionReport(HostService, {
      probeId,
      report: {
        hostId: hostId.toString(),
        settingsVersion: 3,
        succeeded: false,
        collectedAt: new Date().toISOString(),
        durationMs: 55,
        errorCode: HostCollectionErrorCode.HostKeyChanged,
        errorMessage: "SSH host key changed since it was trusted.",
        presentedIdentity: {
          kind: "ssh-host-key",
          fingerprint256:
            "11:22:33:44:55:66:77:88:99:00:AA:BB:CC:DD:EE:FF:11:22:33:44:55:66:77:88:99:00:AA:BB:CC:DD:EE:FF",
          keyType: "ssh-ed25519",
        },
      },
    });

    await HostProbeCollectionStore.recordCollectionReport(HostService, {
      probeId,
      report: {
        hostId: hostId.toString(),
        settingsVersion: 3,
        succeeded: true,
        collectedAt: new Date().toISOString(),
        durationMs: 240,
        summary: {
          osType: "linux",
          osDescription: "Ubuntu 24.04.1 LTS",
          osVersion: "24.04",
          arch: "x86_64",
          cpuCores: 8,
          totalMemoryBytes: 17179869184,
          ipAddresses: ["10.0.1.20"],
        },
      },
    });

    expect(writes).toHaveLength(3);
    expect(trackedColumnsOf(writes)).toEqual([]);
  });

  test("a halted host's polling made due again", async () => {
    stubOwnProbe();
    jest
      .spyOn(HostService, "findOneById")
      .mockResolvedValue(assignedHost() as never);
    jest
      .spyOn(ProbePendingWorkHints, "markPendingWithoutWaiting")
      .mockImplementation((): void => {
        // The probe is not asked here.
      });

    const writes: Array<Record<string, unknown>> = captureWrites();

    expect(
      await HostProbeCollectionStore.retryHostCollection(HostService, {
        hostId,
        projectId,
      }),
    ).toBe(true);
    expect(writes).toHaveLength(1);
    expect(trackedColumnsOf(writes)).toEqual([]);
  });
});
