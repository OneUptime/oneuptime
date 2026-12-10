import Host from "../../../../Models/DatabaseModels/Host";
import HostConnectionTest from "../../../../Models/DatabaseModels/HostConnectionTest";
import HostCredentialProfile from "../../../../Models/DatabaseModels/HostCredentialProfile";
import HostCredentialProfileService from "../../../../Server/Services/HostCredentialProfileService";
import ProbeService from "../../../../Server/Services/ProbeService";
import CreateBy from "../../../../Server/Types/Database/CreateBy";
import UpdateBy from "../../../../Server/Types/Database/UpdateBy";
import HostCollectionRules, {
  HostCollectionWriteChange,
} from "../../../../Server/Utils/HostCollection/HostCollectionRules";
import { ColumnAccessControl } from "../../../../Types/BaseDatabase/AccessControl";
import { TableColumnMetadata } from "../../../../Types/Database/TableColumn";
import HostCollectionMethod from "../../../../Types/HostCollection/HostCollectionMethod";
import HostCollectionProtocol from "../../../../Types/HostCollection/HostCollectionProtocol";
import HostCollectionStatus from "../../../../Types/HostCollection/HostCollectionStatus";
import HostCredentialAuthMethod from "../../../../Types/HostCollection/HostCredentialAuthMethod";
import ObjectID from "../../../../Types/ObjectID";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import crypto from "crypto";

describe("HostCollectionRules and write-only secret metadata", () => {
  const projectId: ObjectID = ObjectID.generate();
  const probeId: ObjectID = ObjectID.generate();
  const profileId: ObjectID = ObjectID.generate();
  const hostId: ObjectID = ObjectID.generate();

  const sampleFingerprint: string = Array.from(
    crypto.createHash("sha256").update("host-key-1").digest(),
  )
    .map((b: number): string => {
      return b.toString(16).toUpperCase().padStart(2, "0");
    })
    .join(":");

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("marks every secret column on HostCredentialProfile and HostConnectionTest as encrypted and write-only (read: [])", () => {
    const secretColumns: Array<string> = [
      "password",
      "sshPrivateKey",
      "sshPassphrase",
      "snmpCommunity",
      "snmpV3AuthKey",
      "snmpV3PrivKey",
    ];

    for (const model of [
      new HostCredentialProfile(),
      new HostConnectionTest(),
    ]) {
      for (const col of secretColumns) {
        const acl: ColumnAccessControl | null =
          model.getColumnAccessControlFor(col);
        expect(acl).not.toBeNull();
        expect(acl?.read).toEqual([]);

        const meta: TableColumnMetadata | null =
          model.getTableColumnMetadata(col);
        expect(meta).not.toBeNull();
        expect(meta?.encrypted).toBe(true);
      }
    }
  });

  test("checkCreate validates probe, profile protocol match, normalizes address, and initializes Pending schedule", async () => {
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
      protocol: HostCollectionProtocol.SSH,
      authMethod: HostCredentialAuthMethod.SshKey,
    } as never);

    const host: Host = new Host();
    host.projectId = projectId;
    host.collectionMethod = HostCollectionMethod.Probe;
    host.collectionProtocol = HostCollectionProtocol.SSH;
    host.collectionAddress = "App-01.Internal:2222";
    host.collectionProbeId = probeId;
    host.hostCredentialProfileId = profileId;

    const createBy: CreateBy<Host> = {
      data: host,
      props: { tenantId: projectId },
    };

    const change: HostCollectionWriteChange | null =
      await HostCollectionRules.checkCreate(createBy);

    expect(change).not.toBeNull();
    expect(change?.probeId?.toString()).toBe(probeId.toString());
    expect(host.collectionAddress).toBe("app-01.internal");
    expect(host.collectionPort).toBe(2222);
    expect(host.hostIdentifier).toBe("app-01.internal");
    expect(host.collectionStatus).toBe(HostCollectionStatus.Pending);
    expect(host.collectionSettingsVersion).toBe(1);
    expect(host.nextCollectionAt).toBeInstanceOf(Date);
  });

  test("checkCreate refuses a credential profile whose protocol does not match the host protocol", async () => {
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

    const host: Host = new Host();
    host.projectId = projectId;
    host.collectionMethod = HostCollectionMethod.Probe;
    host.collectionProtocol = HostCollectionProtocol.SSH;
    host.collectionAddress = "10.0.1.5";
    host.collectionProbeId = probeId;
    host.hostCredentialProfileId = profileId;

    await expect(
      HostCollectionRules.checkCreate({
        data: host,
        props: { tenantId: projectId },
      }),
    ).rejects.toThrow("Pick a SSH credential profile");
  });

  test("checkUpdate clears pinned fingerprint when target address changes and increments settingsVersion", async () => {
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
      protocol: HostCollectionProtocol.SSH,
      authMethod: HostCredentialAuthMethod.SshKey,
    } as never);

    const updateBy: UpdateBy<Host> = {
      query: { _id: hostId.toString() },
      data: {
        collectionAddress: "10.0.1.99",
      },
      limit: 1,
      skip: 0,
      props: { tenantId: projectId },
    };

    const changes: Array<HostCollectionWriteChange> =
      await HostCollectionRules.checkUpdate({
        updateBy,
        savedHosts: [
          {
            _id: hostId.toString(),
            projectId,
            collectionMethod: HostCollectionMethod.Probe,
            collectionProtocol: HostCollectionProtocol.SSH,
            collectionAddress: "10.0.1.10",
            collectionPort: 22,
            collectionUseTls: false,
            collectionProbeId: probeId,
            hostCredentialProfileId: profileId,
            trustedIdentityFingerprint: sampleFingerprint,
            collectionSettingsVersion: 3,
          },
        ],
      });

    expect(changes).toHaveLength(1);
    expect(changes[0]?.isAddressChanged).toBe(true);
    expect(changes[0]?.nextSettingsVersion).toBe(4);
    expect(
      (updateBy.data as unknown as Record<string, unknown>)[
        "trustedIdentityFingerprint"
      ],
    ).toBeNull();
  });

  test("checkUpdate marks switchedToCollector when moving from Probe back to Collector", async () => {
    const changes: Array<HostCollectionWriteChange> =
      await HostCollectionRules.checkUpdate({
        updateBy: {
          query: { _id: hostId.toString() },
          data: {
            collectionMethod: HostCollectionMethod.Collector,
          },
          limit: 1,
          skip: 0,
          props: { tenantId: projectId },
        },
        savedHosts: [
          {
            _id: hostId.toString(),
            projectId,
            collectionMethod: HostCollectionMethod.Probe,
            collectionProtocol: HostCollectionProtocol.SSH,
            collectionAddress: "10.0.1.10",
            collectionPort: 22,
            collectionProbeId: probeId,
            hostCredentialProfileId: profileId,
            collectionSettingsVersion: 2,
          },
        ],
      });

    expect(changes).toHaveLength(1);
    expect(changes[0]?.switchedToCollector).toBe(true);
    const postFields: Record<string, unknown> =
      HostCollectionRules.buildPostUpdateServerFields(changes[0]!);
    expect(postFields["collectionSettingsVersion"]).toBe(3);
    expect(postFields["nextCollectionAt"]).toBeNull();
    expect(postFields["collectionStatus"]).toBeNull();
  });
});
