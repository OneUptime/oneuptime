import Host from "../../../Models/DatabaseModels/Host";
import HostConnectionTest from "../../../Models/DatabaseModels/HostConnectionTest";
import HostCredentialProfile from "../../../Models/DatabaseModels/HostCredentialProfile";
import Probe from "../../../Models/DatabaseModels/Probe";
import HostConnectionTestService from "../../../Server/Services/HostConnectionTestService";
import HostCredentialProfileService from "../../../Server/Services/HostCredentialProfileService";
import HostService from "../../../Server/Services/HostService";
import ProbeService from "../../../Server/Services/ProbeService";
import CreateBy from "../../../Server/Types/Database/CreateBy";
import { OnCreate } from "../../../Server/Types/Database/Hooks";
import ModelPermission from "../../../Server/Types/Database/Permissions/Index";
import ProjectReferenceCheck from "../../../Server/Utils/Database/ProjectReferenceCheck";
import { ProjectScopedReferenceException } from "../../../Server/Utils/Database/ProjectScopedReferenceValidator";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import BadDataException from "../../../Types/Exception/BadDataException";
import HostCollectionErrorCode from "../../../Types/HostCollection/HostCollectionErrorCode";
import HostCollectionProtocol from "../../../Types/HostCollection/HostCollectionProtocol";
import HostConnectionTestStatus, {
  MAX_ACTIVE_HOST_CONNECTION_TESTS_PER_PROJECT,
} from "../../../Types/HostCollection/HostConnectionTestStatus";
import HostCredentialAuthMethod from "../../../Types/HostCollection/HostCredentialAuthMethod";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import PositiveNumber from "../../../Types/PositiveNumber";
import UserType from "../../../Types/UserType";
import { columnsTheCreateWrote } from "../TestingUtils/ColumnsSetByServer";
import { stubProjectDirectory } from "../TestingUtils/ProjectDirectory";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

describe("HostConnectionTestService", () => {
  const projectId: ObjectID = ObjectID.generate();
  const probeId: ObjectID = ObjectID.generate();
  const profileId: ObjectID = ObjectID.generate();
  const testId: ObjectID = ObjectID.generate();

  // A credential profile the test names is looked up by the project check.
  beforeEach(() => {
    stubProjectDirectory({});
  });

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

  test("onBeforeCreate validates saved credential profile and normalizes address, and the test starts Pending once its project owner's create is permitted", async () => {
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
    const service: {
      onBeforeCreate: (
        cb: CreateBy<HostConnectionTest>,
      ) => Promise<OnCreate<HostConnectionTest>>;
      onCreatePermitted: (
        onCreate: OnCreate<HostConnectionTest>,
      ) => Promise<void>;
    } = HostConnectionTestService as unknown as {
      onBeforeCreate: (
        cb: CreateBy<HostConnectionTest>,
      ) => Promise<OnCreate<HostConnectionTest>>;
      onCreatePermitted: (
        onCreate: OnCreate<HostConnectionTest>,
      ) => Promise<void>;
    };

    const onCreate: OnCreate<HostConnectionTest> = await service.onBeforeCreate(
      { data: row, props: owner },
    );

    expect(row.address).toBe("win-dc01.corp.local");
    expect(row.port).toBe(5986);
    expect(row.useTls).toBe(true);
    expect(row.authMethod).toBe(HostCredentialAuthMethod.WinRmNtlm);

    /*
     * DatabaseService checks the record against the caller's column
     * permissions after onBeforeCreate: it holds nothing the project owner
     * may not create. Status, which no caller may, was stamped here once,
     * and every test the dashboard started was refused on it.
     */
    expect(row.status).toBeUndefined();
    expect(() => {
      ModelPermission.checkCreatePermissions(
        HostConnectionTest,
        onCreate.createBy.data,
        owner,
        columnsTheCreateWrote(onCreate.createBy.data),
      );
    }).not.toThrow();

    await service.onCreatePermitted(onCreate);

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

/*
 * The records a connection test names are its project's (#13621): the
 * probe and the host by the service's own checks, the credential profile by
 * ProjectReferencesService's, which the service's create hook runs first.
 * Before, the hook skipped the base one and listed the profile as its own,
 * but read it only without inline credentials: a profile of another project
 * named beside them was stored on the test unchecked, its name readable
 * through the relation.
 */
describe("HostConnectionTestService: the records a test names are its project's", () => {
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
  const OWN_PROFILE_ID: string = "55555555-5555-4555-8555-555555555555";
  const FOREIGN_PROFILE_ID: string = "66666666-6666-4666-8666-666666666666";
  const MISSING_PROFILE_ID: string = "77777777-7777-4777-8777-777777777777";

  type Spy = {
    mock: {
      calls: Array<Array<unknown>>;
      invocationCallOrder: Array<number>;
    };
  };

  type ServiceInternals = {
    onBeforeCreate: (
      createBy: CreateBy<HostConnectionTest>,
    ) => Promise<unknown>;
    getRelationsCheckedByService: () => Array<string>;
  };

  const internals: ServiceInternals =
    HostConnectionTestService as unknown as ServiceInternals;

  function ownProbe(): Probe {
    const probe: Probe = new Probe(PROBE_ID);
    probe.projectId = PROJECT_ID;
    probe.isGlobalProbe = false;
    return probe;
  }

  function stubProbe(probe: Probe | null): Spy {
    return jest
      .spyOn(ProbeService, "findOneById")
      .mockResolvedValue(probe as never) as unknown as Spy;
  }

  function stubActiveTests(count: number): Spy {
    return jest
      .spyOn(HostConnectionTestService, "countBy")
      .mockResolvedValue(new PositiveNumber(count)) as unknown as Spy;
  }

  // A test with inline SSH credentials, and whatever else it names.
  function inlineTest(
    extra: Record<string, unknown> = {},
  ): CreateBy<HostConnectionTest> {
    const row: HostConnectionTest = new HostConnectionTest();
    row.projectId = PROJECT_ID;
    row.probeId = PROBE_ID;
    row.protocol = HostCollectionProtocol.SSH;
    row.address = "10.0.0.10";
    row.authMethod = HostCredentialAuthMethod.SshPassword;
    row.username = "monitor";
    row.password = "typed-password";
    Object.assign(row, extra);

    return { data: row, props: { tenantId: PROJECT_ID } };
  }

  async function refusalOf(promise: Promise<unknown>): Promise<Error> {
    try {
      await promise;
    } catch (err) {
      return err as Error;
    }

    throw new Error("Expected the create to be refused.");
  }

  beforeEach(() => {
    stubProjectDirectory({
      projectId: PROJECT_ID,
      records: { HostCredentialProfile: [OWN_PROFILE_ID] },
      elsewhere: [FOREIGN_PROFILE_ID],
    });
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("ProjectReferencesService's check runs first, before the service reads anything of its own", async () => {
    const check: Spy = jest.spyOn(
      ProjectReferenceCheck,
      "validateCreate",
    ) as unknown as Spy;
    const count: Spy = stubActiveTests(0);
    const probe: Spy = stubProbe(ownProbe());

    await internals.onBeforeCreate(inlineTest());

    expect(check.mock.calls).toHaveLength(1);
    expect(check.mock.calls[0]![0]).toMatchObject({
      relationsCheckedByService: ["probe", "host"],
    });
    expect(check.mock.invocationCallOrder[0]!).toBeLessThan(
      count.mock.invocationCallOrder[0]!,
    );
    expect(check.mock.invocationCallOrder[0]!).toBeLessThan(
      probe.mock.invocationCallOrder[0]!,
    );
  });

  test.each([
    [
      "by its ID",
      { hostCredentialProfileId: new ObjectID(FOREIGN_PROFILE_ID) },
    ],
    [
      "by the relation",
      {
        hostCredentialProfile: new HostCredentialProfile(
          new ObjectID(FOREIGN_PROFILE_ID),
        ),
      },
    ],
  ])(
    "a credential profile of another project named beside inline credentials (%s) is refused, before anything is read",
    async (_spelling: string, extra: Record<string, unknown>) => {
      const count: Spy = stubActiveTests(0);
      const probe: Spy = stubProbe(ownProbe());
      const profile: Spy = jest.spyOn(
        HostCredentialProfileService,
        "findOneById",
      ) as unknown as Spy;

      const thrown: Error = await refusalOf(
        internals.onBeforeCreate(inlineTest(extra)),
      );

      expect(thrown).toBeInstanceOf(ProjectScopedReferenceException);
      expect(thrown.message).toContain(
        "references records that are not in this project",
      );
      expect(thrown.message).toContain(
        `Host Credential Profile "${FOREIGN_PROFILE_ID}"`,
      );
      expect(count.mock.calls).toHaveLength(0);
      expect(probe.mock.calls).toHaveLength(0);
      expect(profile.mock.calls).toHaveLength(0);
    },
  );

  test("a credential profile that does not exist gets the answer another project's would", async () => {
    stubActiveTests(0);
    stubProbe(ownProbe());

    const foreign: Error = await refusalOf(
      internals.onBeforeCreate(
        inlineTest({
          hostCredentialProfileId: new ObjectID(FOREIGN_PROFILE_ID),
        }),
      ),
    );
    const missing: Error = await refusalOf(
      internals.onBeforeCreate(
        inlineTest({
          hostCredentialProfileId: new ObjectID(MISSING_PROFILE_ID),
        }),
      ),
    );

    expect(missing).toBeInstanceOf(ProjectScopedReferenceException);
    expect(
      missing.message.split(MISSING_PROFILE_ID).join(FOREIGN_PROFILE_ID),
    ).toBe(foreign.message);
  });

  test("the project's own credential profile beside inline credentials is accepted, and the inline credentials are what is tested", async () => {
    stubActiveTests(0);
    stubProbe(ownProbe());
    const profile: Spy = jest.spyOn(
      HostCredentialProfileService,
      "findOneById",
    ) as unknown as Spy;

    const createBy: CreateBy<HostConnectionTest> = inlineTest({
      hostCredentialProfileId: new ObjectID(OWN_PROFILE_ID),
    });

    await internals.onBeforeCreate(createBy);

    expect(createBy.data.authMethod).toBe(HostCredentialAuthMethod.SshPassword);
    expect(createBy.data.password).toBe("typed-password");
    expect(profile.mock.calls).toHaveLength(0);
  });

  test("a probe of another project is refused, and one that does not exist is not found", async () => {
    stubActiveTests(0);

    const otherProjectsProbe: Probe = ownProbe();
    otherProjectsProbe.projectId = OTHER_PROJECT_ID;
    stubProbe(otherProjectsProbe);

    const foreign: Error = await refusalOf(
      internals.onBeforeCreate(inlineTest()),
    );

    expect(foreign).toBeInstanceOf(BadDataException);
    expect(foreign.message).toBe(
      "This probe belongs to another project. Pick one of this project's probes.",
    );

    jest.restoreAllMocks();
    stubProjectDirectory({});
    stubActiveTests(0);
    stubProbe(null);

    const missing: Error = await refusalOf(
      internals.onBeforeCreate(inlineTest()),
    );

    expect(missing).toBeInstanceOf(BadDataException);
    expect(missing.message).toBe("The selected probe does not exist.");
  });

  test("a host of another project is answered as one that does not exist", async () => {
    stubActiveTests(0);
    stubProbe(ownProbe());

    const otherProjectsHost: Host = new Host(HOST_ID);
    otherProjectsHost.projectId = OTHER_PROJECT_ID;

    const hostLookup: Spy = jest
      .spyOn(HostService, "findOneById")
      .mockResolvedValueOnce(otherProjectsHost as never)
      .mockResolvedValueOnce(null as never) as unknown as Spy;

    const foreign: Error = await refusalOf(
      internals.onBeforeCreate(inlineTest({ hostId: HOST_ID })),
    );
    const missing: Error = await refusalOf(
      internals.onBeforeCreate(inlineTest({ hostId: HOST_ID })),
    );

    expect(foreign).toBeInstanceOf(BadDataException);
    expect(foreign.message).toBe("The selected host does not exist.");
    expect(missing.message).toBe(foreign.message);
    expect(hostLookup.mock.calls).toHaveLength(2);
  });

  test("checks the probe and the host itself, and leaves the credential profile to the project check", () => {
    expect(internals.getRelationsCheckedByService()).toEqual(["probe", "host"]);
  });
});
