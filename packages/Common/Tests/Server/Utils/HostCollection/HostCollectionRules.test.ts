import Host from "../../../../Models/DatabaseModels/Host";
import HostConnectionTest from "../../../../Models/DatabaseModels/HostConnectionTest";
import HostCredentialProfile from "../../../../Models/DatabaseModels/HostCredentialProfile";
import Probe from "../../../../Models/DatabaseModels/Probe";
import { IsBillingEnabled } from "../../../../Server/EnvironmentConfig";
import HostCredentialProfileService from "../../../../Server/Services/HostCredentialProfileService";
import HostService from "../../../../Server/Services/HostService";
import ProbeService from "../../../../Server/Services/ProbeService";
import CreateBy from "../../../../Server/Types/Database/CreateBy";
import { OnUpdate } from "../../../../Server/Types/Database/Hooks";
import UpdateBy from "../../../../Server/Types/Database/UpdateBy";
import HostCollectionRules, {
  HOST_COLLECTION_SAVED_SELECT,
  HostCollectionWriteChange,
  SavedHostCollectionState,
} from "../../../../Server/Utils/HostCollection/HostCollectionRules";
import { ColumnAccessControl } from "../../../../Types/BaseDatabase/AccessControl";
import { TableColumnMetadata } from "../../../../Types/Database/TableColumn";
import BadDataException from "../../../../Types/Exception/BadDataException";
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

/*
 * HostService leaves a host's collection probe to these rules
 * (getRelationsCheckedByService), so the project check skips it. They hold
 * every probe a write names to the host's project - the project's own, or
 * a self-hosted instance's global probe, never a OneUptime Cloud shared one
 * - whatever the host's collection method (#13621). Before, a host its own
 * collector reports from could name another project's probe unchecked, and
 * show its name through the relation.
 */
describe("HostCollectionRules: the collection probe a write names is the host's project's", () => {
  const PROJECT_ID: ObjectID = new ObjectID(
    "11111111-1111-4111-8111-111111111111",
  );
  const OTHER_PROJECT_ID: ObjectID = new ObjectID(
    "22222222-2222-4222-8222-222222222222",
  );
  const PROBE_ID: ObjectID = new ObjectID(
    "33333333-3333-4333-8333-333333333333",
  );
  const HOST_ID: ObjectID = new ObjectID(
    "44444444-4444-4444-8444-444444444444",
  );
  const PROFILE_ID: ObjectID = new ObjectID(
    "55555555-5555-4555-8555-555555555555",
  );

  const ANOTHER_PROJECTS_PROBE: string =
    "This probe belongs to another project. Pick one of this project's probes.";
  const NO_SUCH_PROBE: string = "The selected probe does not exist.";

  type Spy = { mock: { calls: Array<Array<unknown>> } };

  function probeOf(data: {
    projectId?: ObjectID | undefined;
    isGlobalProbe?: boolean | undefined;
  }): Probe {
    const probe: Probe = new Probe(PROBE_ID);
    probe.isGlobalProbe = Boolean(data.isGlobalProbe);

    if (data.projectId) {
      probe.projectId = data.projectId;
    }

    return probe;
  }

  function stubProbe(probe: Probe | null): Spy {
    return jest
      .spyOn(ProbeService, "findOneById")
      .mockResolvedValue(probe as never) as unknown as Spy;
  }

  // A host its own collector reports from, and whatever else it names.
  function collectorHost(extra: Record<string, unknown> = {}): CreateBy<Host> {
    const host: Host = new Host();
    host.projectId = PROJECT_ID;
    host.name = "app-01";
    Object.assign(host, extra);

    return { data: host, props: { tenantId: PROJECT_ID } };
  }

  function savedHost(method: HostCollectionMethod): SavedHostCollectionState {
    return {
      _id: HOST_ID.toString(),
      projectId: PROJECT_ID,
      collectionMethod: method,
      collectionProtocol: HostCollectionProtocol.SSH,
      collectionAddress: "10.0.1.10",
      collectionPort: 22,
      collectionProbeId:
        method === HostCollectionMethod.Probe ? PROBE_ID : undefined,
      hostCredentialProfileId:
        method === HostCollectionMethod.Probe ? PROFILE_ID : undefined,
      collectionSettingsVersion: 2,
    };
  }

  function updateOf(data: Record<string, unknown>): UpdateBy<Host> {
    return {
      query: { _id: HOST_ID.toString() },
      data: data,
      limit: 1,
      skip: 0,
      props: { tenantId: PROJECT_ID },
    } as unknown as UpdateBy<Host>;
  }

  async function refusalOf(promise: Promise<unknown>): Promise<string> {
    try {
      await promise;
    } catch (err) {
      expect(err).toBeInstanceOf(BadDataException);
      return (err as Error).message;
    }

    throw new Error("Expected the write to be refused.");
  }

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test.each([
    ["by its ID", { collectionProbeId: PROBE_ID }],
    ["by the relation", { collectionProbe: new Probe(PROBE_ID) }],
  ])(
    "a host its own collector reports from may not name another project's probe (%s)",
    async (_spelling: string, extra: Record<string, unknown>) => {
      stubProbe(probeOf({ projectId: OTHER_PROJECT_ID }));

      expect(
        await refusalOf(HostCollectionRules.checkCreate(collectorHost(extra))),
      ).toBe(ANOTHER_PROJECTS_PROBE);
    },
  );

  test("a host its own collector reports from may not name a probe that does not exist", async () => {
    stubProbe(null);

    expect(
      await refusalOf(
        HostCollectionRules.checkCreate(
          collectorHost({ collectionProbeId: PROBE_ID }),
        ),
      ),
    ).toBe(NO_SUCH_PROBE);
  });

  test("a host its own collector reports from may name the project's own probe, and stays its collector's", async () => {
    const lookup: Spy = stubProbe(probeOf({ projectId: PROJECT_ID }));
    const createBy: CreateBy<Host> = collectorHost({
      collectionProbe: new Probe(PROBE_ID),
    });

    expect(await HostCollectionRules.checkCreate(createBy)).toBeNull();
    expect(lookup.mock.calls).toHaveLength(1);
    expect(createBy.data.collectionProbeId?.toString()).toBe(
      PROBE_ID.toString(),
    );
    expect(createBy.data.collectionStatus).toBeUndefined();
    expect(createBy.data.nextCollectionAt).toBeUndefined();
  });

  test("a host that names no probe reads none", async () => {
    const lookup: Spy = stubProbe(null);

    expect(await HostCollectionRules.checkCreate(collectorHost())).toBeNull();
    expect(lookup.mock.calls).toHaveLength(0);
  });

  test("a self-hosted instance's global probe may be named, a OneUptime Cloud shared probe may not", async () => {
    stubProbe(probeOf({ isGlobalProbe: true }));

    const createBy: CreateBy<Host> = collectorHost({
      collectionProbeId: PROBE_ID,
    });

    if (IsBillingEnabled) {
      expect(
        await refusalOf(HostCollectionRules.checkCreate(createBy)),
      ).toContain(
        "Shared OneUptime Cloud probes never receive host credentials",
      );
    } else {
      expect(await HostCollectionRules.checkCreate(createBy)).toBeNull();
    }
  });

  test("a host collected by a probe may not name another project's probe, or one that does not exist", async () => {
    const probeHost: () => CreateBy<Host> = (): CreateBy<Host> => {
      return collectorHost({
        collectionMethod: HostCollectionMethod.Probe,
        collectionProtocol: HostCollectionProtocol.SSH,
        collectionAddress: "10.0.1.5",
        collectionProbeId: PROBE_ID,
        hostCredentialProfileId: PROFILE_ID,
      });
    };

    stubProbe(probeOf({ projectId: OTHER_PROJECT_ID }));
    expect(await refusalOf(HostCollectionRules.checkCreate(probeHost()))).toBe(
      ANOTHER_PROJECTS_PROBE,
    );

    jest.restoreAllMocks();
    stubProbe(null);
    expect(await refusalOf(HostCollectionRules.checkCreate(probeHost()))).toBe(
      NO_SUCH_PROBE,
    );
  });

  test.each([
    [
      "while the host stays on its collector",
      HostCollectionMethod.Collector,
      { collectionProbeId: PROBE_ID },
    ],
    [
      "as the host switches back to its collector",
      HostCollectionMethod.Probe,
      {
        collectionMethod: HostCollectionMethod.Collector,
        collectionProbe: new Probe(PROBE_ID),
      },
    ],
  ])(
    "an update may not name another project's probe %s",
    async (
      _when: string,
      savedMethod: HostCollectionMethod,
      data: Record<string, unknown>,
    ) => {
      stubProbe(probeOf({ projectId: OTHER_PROJECT_ID }));

      expect(
        await refusalOf(
          HostCollectionRules.checkUpdate({
            updateBy: updateOf(data),
            savedHosts: [savedHost(savedMethod)],
          }),
        ),
      ).toBe(ANOTHER_PROJECTS_PROBE);
    },
  );

  test("an update of a host on its collector that clears the probe reads none, and one naming the project's own is let through", async () => {
    const lookup: Spy = stubProbe(probeOf({ projectId: PROJECT_ID }));

    const cleared: Array<HostCollectionWriteChange> =
      await HostCollectionRules.checkUpdate({
        updateBy: updateOf({ collectionProbeId: null }),
        savedHosts: [savedHost(HostCollectionMethod.Collector)],
      });

    expect(lookup.mock.calls).toHaveLength(0);
    expect(cleared).toHaveLength(1);
    expect(cleared[0]?.isProbeCollectionChanged).toBe(false);

    const named: Array<HostCollectionWriteChange> =
      await HostCollectionRules.checkUpdate({
        updateBy: updateOf({ collectionProbeId: PROBE_ID }),
        savedHosts: [savedHost(HostCollectionMethod.Collector)],
      });

    expect(lookup.mock.calls).toHaveLength(1);
    expect(named).toHaveLength(1);
    expect(named[0]?.probeId).toBeNull();
  });

  /*
   * HookFreeWritesAreRecorded decides HostService's write of these fields
   * round the hooks, after a person's change of a host's probe settings, as
   * following from that change (#13621): the scan cannot read the columns
   * they build. They are held here instead: only columns the audit log
   * ignores on a host, OneUptime's own.
   */
  test.each([
    ["back on its collector", { switchedToCollector: true }],
    ["moved to another address", { isAddressChanged: true }],
    ["with other settings changed", {}],
  ])(
    "what a host's settings change schedules (%s) is never what an audit entry holds",
    (_change: string, change: Partial<HostCollectionWriteChange>) => {
      const ignored: ReadonlySet<string> = new Set<string>(
        new Host().enableAuditLogOn?.ignoreColumns || [],
      );

      const fields: Record<string, unknown> =
        HostCollectionRules.buildPostUpdateServerFields({
          hostId: HOST_ID,
          projectId: PROJECT_ID,
          probeId: PROBE_ID,
          switchedToCollector: false,
          isProbeCollectionChanged: true,
          isAddressChanged: false,
          nextSettingsVersion: 3,
          ...change,
        });

      expect(Object.keys(fields).length).toBeGreaterThan(0);
      expect(
        Object.keys(fields).filter((column: string): boolean => {
          return !ignored.has(column);
        }),
      ).toEqual([]);
    },
  );

  test("HostService leaves only the collection probe to these rules", () => {
    expect(
      (
        HostService as unknown as {
          getRelationsCheckedByService: () => Array<string>;
        }
      ).getRelationsCheckedByService(),
    ).toEqual(["collectionProbe"]);
  });
});

/*
 * HostService checks a write of a host's probe settings against the hosts
 * the update writes: the rows its caller may write, read and held to by the
 * update path (findRowsAndHoldUpdateToThem). Before, the hook read the hosts
 * by the update's own query, as OneUptime, before the update's permission
 * check narrowed it: it could check hosts the update never writes, and miss
 * ones it does (UpdateChecksReadHeldRows).
 */
describe("HostService: a write of a host's probe settings is checked against the hosts the update writes", () => {
  const projectId: ObjectID = ObjectID.generate();
  const hostId: ObjectID = ObjectID.generate();
  const probeId: ObjectID = ObjectID.generate();
  const profileId: ObjectID = ObjectID.generate();
  const userId: ObjectID = ObjectID.generate();

  type HostServiceInternals = {
    onBeforeUpdate: (updateBy: UpdateBy<Host>) => Promise<OnUpdate<Host>>;
  };

  const internals: HostServiceInternals =
    HostService as unknown as HostServiceInternals;

  const updateOf: (data: Record<string, unknown>) => UpdateBy<Host> = (
    data: Record<string, unknown>,
  ): UpdateBy<Host> => {
    return {
      query: { _id: hostId.toString() },
      data,
      limit: 1,
      skip: 0,
      props: { tenantId: projectId, userId },
    } as unknown as UpdateBy<Host>;
  };

  const changesOf: (
    onUpdate: OnUpdate<Host>,
  ) => Array<HostCollectionWriteChange> | undefined = (
    onUpdate: OnUpdate<Host>,
  ): Array<HostCollectionWriteChange> | undefined => {
    return (
      onUpdate.carryForward as {
        hostCollectionChanges?: Array<HostCollectionWriteChange>;
      } | null
    )?.hostCollectionChanges;
  };

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("the hosts checked are the ones the update path read and held the update to, and the hook reads none by the update's query of its own", async () => {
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

    const saved: Host = new Host(hostId);
    saved.projectId = projectId;
    saved.collectionMethod = HostCollectionMethod.Probe;
    saved.collectionProtocol = HostCollectionProtocol.SSH;
    saved.collectionAddress = "10.0.1.10";
    saved.collectionPort = 22;
    saved.collectionProbeId = probeId;
    saved.hostCredentialProfileId = profileId;
    saved.collectionSettingsVersion = 3;

    const held: ReturnType<typeof jest.spyOn> = jest
      .spyOn(HostService, "findRowsAndHoldUpdateToThem")
      .mockResolvedValue([saved]);
    const ownRead: ReturnType<typeof jest.spyOn> = jest.spyOn(
      HostService,
      "findBy",
    );

    const updateBy: UpdateBy<Host> = updateOf({
      collectionAddress: "10.0.1.99",
    });

    const changes: Array<HostCollectionWriteChange> | undefined = changesOf(
      await internals.onBeforeUpdate(updateBy),
    );

    expect(held).toHaveBeenCalledTimes(1);
    expect(held.mock.calls[0]?.[0]).toBe(updateBy);
    expect(
      Object.keys(held.mock.calls[0]?.[1] as Record<string, true>).sort(),
    ).toEqual(Object.keys(HOST_COLLECTION_SAVED_SELECT).sort());
    expect(ownRead).not.toHaveBeenCalled();

    expect(changes).toHaveLength(1);
    expect(changes?.[0]?.hostId?.toString()).toBe(hostId.toString());
    expect(changes?.[0]?.isAddressChanged).toBe(true);
    expect(changes?.[0]?.nextSettingsVersion).toBe(4);
  });

  test("a host the update path did not hold the update to is never checked: none held, no change", async () => {
    const held: ReturnType<typeof jest.spyOn> = jest
      .spyOn(HostService, "findRowsAndHoldUpdateToThem")
      .mockResolvedValue([]);
    const ownRead: ReturnType<typeof jest.spyOn> = jest.spyOn(
      HostService,
      "findBy",
    );

    const changes: Array<HostCollectionWriteChange> | undefined = changesOf(
      await internals.onBeforeUpdate(
        updateOf({ collectionAddress: "10.0.1.99" }),
      ),
    );

    expect(held).toHaveBeenCalledTimes(1);
    expect(ownRead).not.toHaveBeenCalled();
    expect(changes).toEqual([]);
  });

  test("a write of no probe setting reads no host", async () => {
    const held: ReturnType<typeof jest.spyOn> = jest.spyOn(
      HostService,
      "findRowsAndHoldUpdateToThem",
    );
    const ownRead: ReturnType<typeof jest.spyOn> = jest.spyOn(
      HostService,
      "findBy",
    );

    const onUpdate: OnUpdate<Host> = await internals.onBeforeUpdate(
      updateOf({ description: "Rack 4, top shelf" }),
    );

    expect(held).not.toHaveBeenCalled();
    expect(ownRead).not.toHaveBeenCalled();
    expect(changesOf(onUpdate)).toBeUndefined();
  });
});
