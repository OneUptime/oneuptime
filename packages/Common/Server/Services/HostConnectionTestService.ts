import ProjectReferencesService, {
  ProjectReferenceWrite,
} from "./ProjectReferencesService";
import HostCredentialProfileService from "./HostCredentialProfileService";
import HostService from "./HostService";
import CreateBy from "../Types/Database/CreateBy";
import { OnCreate } from "../Types/Database/Hooks";
import QueryHelper from "../Types/Database/QueryHelper";
import RelationIdUtil from "../Utils/Database/RelationIdUtil";
import HostCollectionRules from "../Utils/HostCollection/HostCollectionRules";
import ProbePendingWorkHints from "../Utils/Probe/ProbePendingWorkHints";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import Host from "../../Models/DatabaseModels/Host";
import HostCredentialProfile from "../../Models/DatabaseModels/HostCredentialProfile";
import Model from "../../Models/DatabaseModels/HostConnectionTest";
import OneUptimeDate from "../../Types/Date";
import BadDataException from "../../Types/Exception/BadDataException";
import HostCollectionErrorCode, {
  HostCollectionErrorUtil,
} from "../../Types/HostCollection/HostCollectionErrorCode";
import HostCollectionProtocol, {
  HostCollectionProtocolUtil,
} from "../../Types/HostCollection/HostCollectionProtocol";
import HostConnectionTestStatus, {
  HOST_CONNECTION_TEST_PICKUP_TIMEOUT_IN_SECONDS,
  HOST_CONNECTION_TEST_RUN_TIMEOUT_IN_SECONDS,
  MAX_ACTIVE_HOST_CONNECTION_TESTS_PER_PROJECT,
} from "../../Types/HostCollection/HostConnectionTestStatus";
import HostCredentialAuthMethod, {
  HostCredentialAuthMethodUtil,
} from "../../Types/HostCollection/HostCredentialAuthMethod";
import {
  HostCollectionCredentials,
  HostConnectionTestJob,
  HostConnectionTestReport,
} from "../../Types/HostCollection/HostProbeCollection";
import ObjectID from "../../Types/ObjectID";
import PositiveNumber from "../../Types/PositiveNumber";
import { ProbePendingWorkFeature } from "../../Types/Probe/ProbePendingWork";
import HostCollectionAddress, {
  HostAddressParseOutcome,
} from "../../Utils/HostCollection/HostCollectionAddress";
import HostCollectionSettings from "../../Utils/HostCollection/HostCollectionSettings";
import HostIdentityFingerprint from "../../Utils/HostCollection/HostIdentityFingerprint";

const PROBE_KEYS: Array<string> = ["probeId", "probe"];
const HOST_KEYS: Array<string> = ["hostId", "host"];
const PROFILE_KEYS: Array<string> = [
  "hostCredentialProfileId",
  "hostCredentialProfile",
];

const INLINE_SECRET_COLUMNS: ReadonlyArray<string> = [
  "password",
  "sshPrivateKey",
  "sshPassphrase",
  "snmpCommunity",
  "snmpV3AuthKey",
  "snmpV3PrivKey",
];

export const HOST_TEST_NOT_PICKED_UP_MESSAGE: string =
  "The probe did not pick up the test in time. It may be offline, or running a version older than agentless host monitoring.";

export const HOST_TEST_NOT_REPORTED_MESSAGE: string =
  "The probe did not report back in time.";

type DataRecord = Record<string, unknown>;

function isNonEmptyString(value: unknown): value is string {
  return typeof value === "string" && value.length > 0;
}

function stripInlineSecrets(row: Model): Model {
  const rec: DataRecord = row as unknown as DataRecord;

  for (const column of INLINE_SECRET_COLUMNS) {
    rec[column] = undefined;
  }

  return row;
}

export class Service extends ProjectReferencesService<Model> {
  public constructor() {
    super(Model);
    // Connection tests are short-lived; purge after 1 day.
    this.hardDeleteItemsOlderThanInDays("createdAt", 1);
  }

  /*
   * The probe and the host are checked in onBeforeCreate, in the service's
   * own words: the probe as a host's collection probe (HostCollectionRules:
   * the project's own, or a self-hosted instance's global probe, which has
   * no project), the host read within the test's project. A credential
   * profile the test names is left to ProjectReferencesService's check,
   * which runs first and holds it to the test's project on every create -
   * a profile named beside inline credentials too, which onBeforeCreate
   * never reads.
   */
  protected override getRelationsCheckedByService(
    _write?: ProjectReferenceWrite,
  ): Array<string> {
    return ["probe", "host"];
  }

  @CaptureSpan()
  public override async create(createBy: CreateBy<Model>): Promise<Model> {
    const created: Model = await super.create(createBy);
    return stripInlineSecrets(created);
  }

  @CaptureSpan()
  protected override async onBeforeCreate(
    createBy: CreateBy<Model>,
  ): Promise<OnCreate<Model>> {
    await super.onBeforeCreate(createBy);

    const data: DataRecord = createBy.data as unknown as DataRecord;
    const projectId: ObjectID | null =
      (createBy.data.projectId instanceof ObjectID
        ? createBy.data.projectId
        : null) ||
      createBy.props.tenantId ||
      null;

    if (!projectId) {
      throw new BadDataException("Project ID is required.");
    }

    const activeCount: PositiveNumber = await this.countBy({
      query: {
        projectId,
        status: QueryHelper.any([
          HostConnectionTestStatus.Pending,
          HostConnectionTestStatus.Running,
        ]),
      },
      props: {
        isRoot: true,
      },
    });

    if (
      activeCount.toNumber() >= MAX_ACTIVE_HOST_CONNECTION_TESTS_PER_PROJECT
    ) {
      throw new BadDataException(
        `At most ${MAX_ACTIVE_HOST_CONNECTION_TESTS_PER_PROJECT} host connection tests may run at once per project. Wait for an active test to finish and try again.`,
      );
    }

    const probeId: ObjectID | null = RelationIdUtil.readIntoIdColumn(
      data,
      PROBE_KEYS,
      "probe",
    );

    if (!probeId) {
      throw new BadDataException("Pick a probe to run the connection test.");
    }

    await HostCollectionRules.validateProbeForProject({
      probeId,
      projectId,
    });

    // Optional existing host: verify same project and fall back to its saved profile.
    const hostId: ObjectID | null = RelationIdUtil.readIntoIdColumn(
      data,
      HOST_KEYS,
      "host",
    );
    let existingHost: Host | null = null;

    if (hostId) {
      existingHost = await HostService.findOneById({
        id: hostId,
        select: {
          _id: true,
          projectId: true,
          collectionProtocol: true,
          collectionAddress: true,
          collectionPort: true,
          collectionUseTls: true,
          hostCredentialProfileId: true,
          trustedIdentityFingerprint: true,
        },
        props: {
          isRoot: true,
        },
      });

      if (
        !existingHost ||
        !existingHost.projectId ||
        existingHost.projectId.toString() !== projectId.toString()
      ) {
        throw new BadDataException("The selected host does not exist.");
      }
    }

    const protocol: HostCollectionProtocol | undefined =
      createBy.data.protocol || existingHost?.collectionProtocol;

    if (!protocol || !HostCollectionProtocolUtil.isValid(protocol)) {
      throw new BadDataException(
        "Protocol is required (SSH, WinRM, SNMP, or Redfish).",
      );
    }

    createBy.data.protocol = protocol;

    const parsedAddress: HostAddressParseOutcome = HostCollectionAddress.parse({
      rawAddress: createBy.data.address || existingHost?.collectionAddress,
      protocol,
      port:
        createBy.data.port !== undefined && createBy.data.port !== null
          ? createBy.data.port
          : existingHost?.collectionPort,
      useTls:
        createBy.data.useTls !== undefined && createBy.data.useTls !== null
          ? createBy.data.useTls
          : existingHost?.collectionUseTls,
    });

    if (!parsedAddress.result) {
      throw new BadDataException(
        parsedAddress.error || "Invalid host address.",
      );
    }

    createBy.data.address = parsedAddress.result.address;
    createBy.data.port = parsedAddress.result.port;
    createBy.data.useTls = parsedAddress.result.useTls;

    const fpRefusal: string | null =
      HostCollectionSettings.getIdentityFingerprintRefusal(
        createBy.data.trustedIdentityFingerprint,
      );

    if (fpRefusal) {
      throw new BadDataException(fpRefusal);
    }

    if (createBy.data.trustedIdentityFingerprint) {
      const normalizedFp: string | null = HostIdentityFingerprint.normalize(
        createBy.data.trustedIdentityFingerprint,
      );
      if (normalizedFp) {
        createBy.data.trustedIdentityFingerprint = normalizedFp;
      } else {
        delete createBy.data.trustedIdentityFingerprint;
      }
    }

    // Credentials: either a saved HostCredentialProfile OR inline test credentials.
    const profileId: ObjectID | null =
      RelationIdUtil.readIntoIdColumn(
        data,
        PROFILE_KEYS,
        "host credential profile",
      ) ||
      existingHost?.hostCredentialProfileId ||
      null;

    const hasInlineSecret: boolean = INLINE_SECRET_COLUMNS.some(
      (column: string): boolean => {
        return isNonEmptyString(data[column]);
      },
    );

    if (profileId && !hasInlineSecret) {
      const profile: HostCredentialProfile =
        await HostCollectionRules.validateCredentialProfileForHost({
          profileId,
          projectId,
          protocol,
        });

      RelationIdUtil.stamp(data, PROFILE_KEYS, profileId);
      if (profile.authMethod) {
        createBy.data.authMethod = profile.authMethod;
      }
    } else {
      const authMethod: HostCredentialAuthMethod =
        createBy.data.authMethod ||
        HostCredentialAuthMethodUtil.getDefaultForProtocol(protocol);

      if (!HostCredentialAuthMethodUtil.isValid(authMethod)) {
        throw new BadDataException("Invalid authentication method.");
      }

      createBy.data.authMethod = authMethod;

      if (typeof createBy.data.username === "string") {
        createBy.data.username = createBy.data.username.trim();
      }

      if (typeof createBy.data.winRmDomain === "string") {
        const trimmedDomain: string = createBy.data.winRmDomain.trim();
        if (trimmedDomain.length > 0) {
          createBy.data.winRmDomain = trimmedDomain;
        } else {
          delete createBy.data.winRmDomain;
        }
      }

      const validationError: string | null =
        HostCollectionSettings.validateCredentialProfile({
          protocol,
          authMethod,
          username: createBy.data.username,
          winRmDomain: createBy.data.winRmDomain,
          hasPassword: isNonEmptyString(createBy.data.password),
          passwordLength: createBy.data.password?.length,
          hasSshPrivateKey: isNonEmptyString(createBy.data.sshPrivateKey),
          sshPrivateKeyLength: createBy.data.sshPrivateKey?.length,
          sshPassphraseLength: createBy.data.sshPassphrase?.length,
          hasSnmpCommunity: isNonEmptyString(createBy.data.snmpCommunity),
          snmpCommunityLength: createBy.data.snmpCommunity?.length,
          snmpV3SecurityLevel: createBy.data.snmpV3SecurityLevel,
          snmpV3AuthProtocol: createBy.data.snmpV3AuthProtocol,
          hasSnmpV3AuthKey: isNonEmptyString(createBy.data.snmpV3AuthKey),
          snmpV3AuthKeyLength: createBy.data.snmpV3AuthKey?.length,
          snmpV3PrivProtocol: createBy.data.snmpV3PrivProtocol,
          hasSnmpV3PrivKey: isNonEmptyString(createBy.data.snmpV3PrivKey),
          snmpV3PrivKeyLength: createBy.data.snmpV3PrivKey?.length,
        });

      if (validationError) {
        throw new BadDataException(validationError);
      }
    }

    return { createBy, carryForward: null };
  }

  /*
   * A test starts Pending, whoever starts it. Written here, after every
   * permission check: status is OneUptime's to write, which no caller may
   * create, and stamped in onBeforeCreate it was held against the caller's
   * column permissions, refusing every test the dashboard started, its
   * project owner's included (HookWritesCallersMayMake).
   */
  @CaptureSpan()
  protected override async onCreatePermitted(
    onCreate: OnCreate<Model>,
  ): Promise<void> {
    onCreate.createBy.data.status = HostConnectionTestStatus.Pending;
  }

  @CaptureSpan()
  protected override async onCreateSuccess(
    onCreate: OnCreate<Model>,
    createdItem: Model,
  ): Promise<Model> {
    ProbePendingWorkHints.markPendingWithoutWaiting(
      createdItem.probeId,
      ProbePendingWorkFeature.HostCollection,
    );

    return await super.onCreateSuccess(onCreate, createdItem);
  }

  /*
   * Atomically claim up to `limit` Pending connection tests for `probeId`,
   * materialize their credentials (either from the inline row or from the
   * referenced HostCredentialProfile), and immediately wipe inline secrets from
   * the database row.
   */
  @CaptureSpan()
  public async claimPendingTests(data: {
    probeId: ObjectID;
    limit: number;
  }): Promise<Array<HostConnectionTestJob>> {
    if (data.limit <= 0) {
      return [];
    }

    const now: Date = OneUptimeDate.getCurrentDate();
    const claimedRows: Array<{ _id: string }> =
      await this.getRepository().manager.query(
        `UPDATE "HostConnectionTest"
          SET "status" = $1,
              "startedAt" = $2,
              "updatedAt" = CURRENT_TIMESTAMP
          WHERE "_id" IN (
            SELECT "_id" FROM "HostConnectionTest"
            WHERE "probeId" = $3
              AND "status" = $4
              AND "deletedAt" IS NULL
            ORDER BY "createdAt" ASC
            LIMIT $5
            FOR UPDATE SKIP LOCKED
          )
          RETURNING "_id"`,
        [
          HostConnectionTestStatus.Running,
          now,
          data.probeId.toString(),
          HostConnectionTestStatus.Pending,
          data.limit,
        ],
      );

    if (!claimedRows || claimedRows.length === 0) {
      return [];
    }

    const claimedIds: Array<ObjectID> = claimedRows.map(
      (r: { _id: string }): ObjectID => {
        return new ObjectID(r._id);
      },
    );

    const tests: Array<Model> = await this.findBy({
      query: {
        _id: QueryHelper.any(claimedIds),
      },
      select: {
        _id: true,
        projectId: true,
        protocol: true,
        authMethod: true,
        address: true,
        port: true,
        useTls: true,
        trustedIdentityFingerprint: true,
        hostCredentialProfileId: true,
        username: true,
        winRmDomain: true,
        password: true,
        sshPrivateKey: true,
        sshPassphrase: true,
        snmpCommunity: true,
        snmpV3SecurityLevel: true,
        snmpV3AuthProtocol: true,
        snmpV3AuthKey: true,
        snmpV3PrivProtocol: true,
        snmpV3PrivKey: true,
      },
      limit: claimedIds.length,
      skip: 0,
      props: {
        isRoot: true,
      },
    });

    const jobs: Array<HostConnectionTestJob> = [];

    for (const test of tests) {
      if (!test.id || !test.protocol || !test.address) {
        continue;
      }

      // Immediately wipe inline secrets from the test row now that it is claimed.
      await this.updateColumnsByIdWithoutHooks({
        id: test.id,
        data: {
          password: null,
          sshPrivateKey: null,
          sshPassphrase: null,
          snmpCommunity: null,
          snmpV3AuthKey: null,
          snmpV3PrivKey: null,
        } as never,
      });

      const credentials: HostCollectionCredentials | null =
        await this.resolveCredentialsForTest(test);

      if (!credentials) {
        await this.updateColumnsByIdWithoutHooks({
          id: test.id,
          data: {
            status: HostConnectionTestStatus.Failed,
            errorCode: HostCollectionErrorCode.AuthenticationFailed,
            errorMessage:
              "Credentials for this test are missing or the credential profile was deleted.",
            completedAt: OneUptimeDate.getCurrentDate(),
          } as never,
        });
        continue;
      }

      const useTls: boolean =
        typeof test.useTls === "boolean"
          ? test.useTls
          : HostCollectionProtocolUtil.getDefaultUseTls(test.protocol);

      const port: number =
        typeof test.port === "number"
          ? test.port
          : HostCollectionProtocolUtil.getDefaultPort({
              protocol: test.protocol,
              useTls,
            });

      jobs.push({
        hostConnectionTestId: test.id.toString(),
        protocol: test.protocol,
        address: test.address,
        port,
        useTls,
        credentials,
        trustedIdentityFingerprint:
          test.trustedIdentityFingerprint || undefined,
      });
    }

    return jobs;
  }

  private async resolveCredentialsForTest(
    test: Model,
  ): Promise<HostCollectionCredentials | null> {
    if (!test.protocol) {
      return null;
    }

    const hasInline: boolean =
      isNonEmptyString(test.password) ||
      isNonEmptyString(test.sshPrivateKey) ||
      isNonEmptyString(test.snmpCommunity) ||
      isNonEmptyString(test.snmpV3AuthKey) ||
      isNonEmptyString(test.snmpV3PrivKey);

    if (!hasInline && test.hostCredentialProfileId) {
      const profile: HostCredentialProfile | null =
        await HostCredentialProfileService.findOneById({
          id: test.hostCredentialProfileId,
          select: {
            _id: true,
            projectId: true,
            protocol: true,
            authMethod: true,
            username: true,
            winRmDomain: true,
            password: true,
            sshPrivateKey: true,
            sshPassphrase: true,
            snmpCommunity: true,
            snmpV3SecurityLevel: true,
            snmpV3AuthProtocol: true,
            snmpV3AuthKey: true,
            snmpV3PrivProtocol: true,
            snmpV3PrivKey: true,
          },
          props: {
            isRoot: true,
          },
        });

      if (
        !profile ||
        !profile.protocol ||
        !profile.authMethod ||
        (test.projectId &&
          profile.projectId?.toString() !== test.projectId.toString())
      ) {
        return null;
      }

      return {
        protocol: profile.protocol,
        authMethod: profile.authMethod,
        username: profile.username || undefined,
        winRmDomain: profile.winRmDomain || undefined,
        password: profile.password || undefined,
        sshPrivateKey: profile.sshPrivateKey || undefined,
        sshPassphrase: profile.sshPassphrase || undefined,
        snmpCommunity: profile.snmpCommunity || undefined,
        snmpV3SecurityLevel: profile.snmpV3SecurityLevel || undefined,
        snmpV3AuthProtocol: profile.snmpV3AuthProtocol || undefined,
        snmpV3AuthKey: profile.snmpV3AuthKey || undefined,
        snmpV3PrivProtocol: profile.snmpV3PrivProtocol || undefined,
        snmpV3PrivKey: profile.snmpV3PrivKey || undefined,
      };
    }

    const authMethod: HostCredentialAuthMethod =
      test.authMethod ||
      HostCredentialAuthMethodUtil.getDefaultForProtocol(test.protocol);

    return {
      protocol: test.protocol,
      authMethod,
      username: test.username || undefined,
      winRmDomain: test.winRmDomain || undefined,
      password: test.password || undefined,
      sshPrivateKey: test.sshPrivateKey || undefined,
      sshPassphrase: test.sshPassphrase || undefined,
      snmpCommunity: test.snmpCommunity || undefined,
      snmpV3SecurityLevel: test.snmpV3SecurityLevel || undefined,
      snmpV3AuthProtocol: test.snmpV3AuthProtocol || undefined,
      snmpV3AuthKey: test.snmpV3AuthKey || undefined,
      snmpV3PrivProtocol: test.snmpV3PrivProtocol || undefined,
      snmpV3PrivKey: test.snmpV3PrivKey || undefined,
    };
  }

  @CaptureSpan()
  public async recordTestReport(data: {
    probeId: ObjectID;
    report: HostConnectionTestReport;
  }): Promise<boolean> {
    if (!ObjectID.isValidUUID(data.report.hostConnectionTestId)) {
      return false;
    }

    const testId: ObjectID = new ObjectID(data.report.hostConnectionTestId);
    const existing: Model | null = await this.findOneById({
      id: testId,
      select: {
        _id: true,
        probeId: true,
        status: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (
      !existing ||
      !existing.probeId ||
      existing.probeId.toString() !== data.probeId.toString()
    ) {
      return false;
    }

    if (
      existing.status !== HostConnectionTestStatus.Pending &&
      existing.status !== HostConnectionTestStatus.Running
    ) {
      return false;
    }

    const errorCode: HostCollectionErrorCode | null = data.report.succeeded
      ? null
      : HostCollectionErrorUtil.normalize(data.report.errorCode);

    await this.updateColumnsByIdWithoutHooks({
      id: testId,
      data: {
        status: data.report.succeeded
          ? HostConnectionTestStatus.Succeeded
          : HostConnectionTestStatus.Failed,
        errorCode,
        errorMessage: data.report.succeeded
          ? null
          : (data.report.errorMessage || "Connection test failed.").slice(
              0,
              2000,
            ),
        presentedIdentity: data.report.presentedIdentity || null,
        summary: data.report.summary || null,
        completedAt: OneUptimeDate.getCurrentDate(),
      } as never,
    });

    return true;
  }

  @CaptureSpan()
  public async expireStaleTests(): Promise<void> {
    const now: Date = OneUptimeDate.getCurrentDate();
    const pickupCutoff: Date = OneUptimeDate.addRemoveSeconds(
      now,
      -HOST_CONNECTION_TEST_PICKUP_TIMEOUT_IN_SECONDS,
    );
    const runCutoff: Date = OneUptimeDate.addRemoveSeconds(
      now,
      -HOST_CONNECTION_TEST_RUN_TIMEOUT_IN_SECONDS,
    );

    await this.getRepository().manager.query(
      `UPDATE "HostConnectionTest"
        SET "status" = $1,
            "errorCode" = $2,
            "errorMessage" = $3,
            "completedAt" = $4,
            "password" = NULL,
            "sshPrivateKey" = NULL,
            "sshPassphrase" = NULL,
            "snmpCommunity" = NULL,
            "snmpV3AuthKey" = NULL,
            "snmpV3PrivKey" = NULL,
            "updatedAt" = CURRENT_TIMESTAMP
        WHERE "status" = $5
          AND "createdAt" < $6
          AND "deletedAt" IS NULL`,
      [
        HostConnectionTestStatus.Failed,
        HostCollectionErrorCode.Timeout,
        HOST_TEST_NOT_PICKED_UP_MESSAGE,
        now,
        HostConnectionTestStatus.Pending,
        pickupCutoff,
      ],
    );

    await this.getRepository().manager.query(
      `UPDATE "HostConnectionTest"
        SET "status" = $1,
            "errorCode" = $2,
            "errorMessage" = $3,
            "completedAt" = $4,
            "updatedAt" = CURRENT_TIMESTAMP
        WHERE "status" = $5
          AND "startedAt" < $6
          AND "deletedAt" IS NULL`,
      [
        HostConnectionTestStatus.Failed,
        HostCollectionErrorCode.Timeout,
        HOST_TEST_NOT_REPORTED_MESSAGE,
        now,
        HostConnectionTestStatus.Running,
        runCutoff,
      ],
    );
  }
}

export default new Service();
