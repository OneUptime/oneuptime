import DatabaseService from "./DatabaseService";
import HostService from "./HostService";
import CreateBy from "../Types/Database/CreateBy";
import DeleteBy from "../Types/Database/DeleteBy";
import { OnCreate, OnDelete, OnUpdate } from "../Types/Database/Hooks";
import QueryHelper from "../Types/Database/QueryHelper";
import UpdateBy from "../Types/Database/UpdateBy";
import ProbePendingWorkHints from "../Utils/Probe/ProbePendingWorkHints";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import Host from "../../Models/DatabaseModels/Host";
import Model from "../../Models/DatabaseModels/HostCredentialProfile";
import LIMIT_MAX from "../../Types/Database/LimitMax";
import OneUptimeDate from "../../Types/Date";
import BadDataException from "../../Types/Exception/BadDataException";
import HostCollectionMethod from "../../Types/HostCollection/HostCollectionMethod";
import HostCollectionProtocol, {
  HostCollectionProtocolUtil,
} from "../../Types/HostCollection/HostCollectionProtocol";
import HostCollectionStatus from "../../Types/HostCollection/HostCollectionStatus";
import HostCredentialAuthMethod, {
  HostCredentialAuthMethodUtil,
} from "../../Types/HostCollection/HostCredentialAuthMethod";
import ObjectID from "../../Types/ObjectID";
import { ProbePendingWorkFeature } from "../../Types/Probe/ProbePendingWork";
import HostCollectionSettings from "../../Utils/HostCollection/HostCollectionSettings";

/*
 * Write-only encrypted secret columns that must never be returned by create()
 * or update() API responses.
 */
const SECRET_COLUMNS: ReadonlyArray<string> = [
  "password",
  "sshPrivateKey",
  "sshPassphrase",
  "snmpCommunity",
  "snmpV3AuthKey",
  "snmpV3PrivKey",
];

const LABEL_ONLY_COLUMNS: ReadonlyArray<string> = ["name", "description"];

interface SecretFlagsUpdate {
  profileId: ObjectID;
  flags: Partial<Model>;
  credentialsChanged: boolean;
}

interface ProfileWriteCarryForward {
  flagUpdates?: Array<SecretFlagsUpdate> | undefined;
  /*
   * A create's presence flags, decided from the secrets as sent (by the
   * time the record is written they are encrypted) and written once the
   * create has passed its permission checks (onCreatePermitted).
   */
  createFlags?: Partial<Model> | undefined;
}

type DataRecord = Record<string, unknown>;

function isNonEmptyString(value: unknown): value is string {
  return typeof value === "string" && value.length > 0;
}

function stripSecrets(row: Model): Model {
  const rec: DataRecord = row as unknown as DataRecord;

  for (const column of SECRET_COLUMNS) {
    rec[column] = undefined;
  }

  return row;
}

export class Service extends DatabaseService<Model> {
  public constructor() {
    super(Model);
  }

  private normalizeName(name: string | undefined): string {
    const trimmed: string = (name || "").trim();

    if (!trimmed) {
      throw new BadDataException("Credential profile name is required.");
    }

    return trimmed;
  }

  /*
   * Create returns the created entity; strip encrypted secret fields before
   * returning so write-only credentials never echo back to the caller.
   */
  @CaptureSpan()
  public override async create(createBy: CreateBy<Model>): Promise<Model> {
    const created: Model = await super.create(createBy);
    return stripSecrets(created);
  }

  @CaptureSpan()
  protected override async onBeforeCreate(
    createBy: CreateBy<Model>,
  ): Promise<OnCreate<Model>> {
    createBy.data.name = this.normalizeName(createBy.data.name);

    const protocol: HostCollectionProtocol | undefined = createBy.data.protocol;

    if (!protocol || !HostCollectionProtocolUtil.isValid(protocol)) {
      throw new BadDataException(
        "Protocol is required (SSH, WinRM, SNMP, or Redfish).",
      );
    }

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

    /*
     * The server-maintained presence flags, decided here from the secrets as
     * sent and written in onCreatePermitted: no caller may create them, and
     * stamped here they were held against the caller's column permissions,
     * refusing every profile the dashboard saved, its project owner's
     * included (HookWritesCallersMayMake).
     */
    const carryForward: ProfileWriteCarryForward = {
      createFlags: {
        isPasswordSet: isNonEmptyString(createBy.data.password),
        isSshPrivateKeySet: isNonEmptyString(createBy.data.sshPrivateKey),
        isSshPassphraseSet: isNonEmptyString(createBy.data.sshPassphrase),
        isSnmpCommunitySet: isNonEmptyString(createBy.data.snmpCommunity),
        isSnmpV3AuthKeySet: isNonEmptyString(createBy.data.snmpV3AuthKey),
        isSnmpV3PrivKeySet: isNonEmptyString(createBy.data.snmpV3PrivKey),
        credentialsUpdatedAt: OneUptimeDate.getCurrentDate(),
      },
    };

    return { createBy, carryForward };
  }

  // The presence flags onBeforeCreate decided, once the create is permitted.
  @CaptureSpan()
  protected override async onCreatePermitted(
    onCreate: OnCreate<Model>,
  ): Promise<void> {
    const carry: ProfileWriteCarryForward | null =
      (onCreate.carryForward as ProfileWriteCarryForward | null) || null;

    Object.assign(onCreate.createBy.data, carry?.createFlags || {});
  }

  @CaptureSpan()
  protected override async onBeforeUpdate(
    updateBy: UpdateBy<Model>,
  ): Promise<OnUpdate<Model>> {
    const data: DataRecord = updateBy.data as unknown as DataRecord;

    if (data["name"] !== undefined) {
      updateBy.data.name = this.normalizeName(data["name"] as string);
    }

    if (typeof data["username"] === "string") {
      updateBy.data.username = (data["username"] as string).trim();
    }

    if (typeof data["winRmDomain"] === "string") {
      const trimmedDomain: string = (data["winRmDomain"] as string).trim();
      data["winRmDomain"] = trimmedDomain.length > 0 ? trimmedDomain : null;
    }

    const keys: Array<string> = Object.keys(data).filter(
      (k: string): boolean => {
        return data[k] !== undefined;
      },
    );

    const isLabelOnly: boolean = keys.every((key: string): boolean => {
      return LABEL_ONLY_COLUMNS.includes(key);
    });

    if (isLabelOnly) {
      return { updateBy, carryForward: null };
    }

    /*
     * Validate against each profile the update writes - the ones its caller
     * may write, read and held to (findRowsAndHoldUpdateToThem) - so the
     * profiles checked are the profiles written.
     */
    const existingProfiles: Array<Model> =
      await this.findRowsAndHoldUpdateToThem(updateBy, {
        _id: true,
        protocol: true,
        authMethod: true,
        username: true,
        winRmDomain: true,
        isPasswordSet: true,
        isSshPrivateKeySet: true,
        isSshPassphraseSet: true,
        isSnmpCommunitySet: true,
        snmpV3SecurityLevel: true,
        snmpV3AuthProtocol: true,
        isSnmpV3AuthKeySet: true,
        snmpV3PrivProtocol: true,
        isSnmpV3PrivKeySet: true,
      });

    const flagUpdates: Array<SecretFlagsUpdate> = [];

    for (const saved of existingProfiles) {
      if (!saved.id || !saved.protocol) {
        continue;
      }

      const nextAuthMethod: HostCredentialAuthMethod =
        (data["authMethod"] as HostCredentialAuthMethod | undefined) ||
        saved.authMethod!;

      if (!HostCredentialAuthMethodUtil.isValid(nextAuthMethod)) {
        throw new BadDataException("Invalid authentication method.");
      }

      const nextHasPassword: boolean =
        data["password"] !== undefined
          ? isNonEmptyString(data["password"])
          : Boolean(saved.isPasswordSet);

      const nextHasSshKey: boolean =
        data["sshPrivateKey"] !== undefined
          ? isNonEmptyString(data["sshPrivateKey"])
          : Boolean(saved.isSshPrivateKeySet);

      const nextHasSshPassphrase: boolean =
        data["sshPassphrase"] !== undefined
          ? isNonEmptyString(data["sshPassphrase"])
          : Boolean(saved.isSshPassphraseSet);

      const nextHasSnmpCommunity: boolean =
        data["snmpCommunity"] !== undefined
          ? isNonEmptyString(data["snmpCommunity"])
          : Boolean(saved.isSnmpCommunitySet);

      const nextHasSnmpV3AuthKey: boolean =
        data["snmpV3AuthKey"] !== undefined
          ? isNonEmptyString(data["snmpV3AuthKey"])
          : Boolean(saved.isSnmpV3AuthKeySet);

      const nextHasSnmpV3PrivKey: boolean =
        data["snmpV3PrivKey"] !== undefined
          ? isNonEmptyString(data["snmpV3PrivKey"])
          : Boolean(saved.isSnmpV3PrivKeySet);

      const validationError: string | null =
        HostCollectionSettings.validateCredentialProfile({
          protocol: saved.protocol,
          authMethod: nextAuthMethod,
          username:
            data["username"] !== undefined
              ? (data["username"] as string | null)
              : saved.username,
          winRmDomain:
            data["winRmDomain"] !== undefined
              ? (data["winRmDomain"] as string | null)
              : saved.winRmDomain,
          hasPassword: nextHasPassword,
          passwordLength:
            typeof data["password"] === "string"
              ? data["password"].length
              : undefined,
          hasSshPrivateKey: nextHasSshKey,
          sshPrivateKeyLength:
            typeof data["sshPrivateKey"] === "string"
              ? data["sshPrivateKey"].length
              : undefined,
          sshPassphraseLength:
            typeof data["sshPassphrase"] === "string"
              ? data["sshPassphrase"].length
              : undefined,
          hasSnmpCommunity: nextHasSnmpCommunity,
          snmpCommunityLength:
            typeof data["snmpCommunity"] === "string"
              ? data["snmpCommunity"].length
              : undefined,
          snmpV3SecurityLevel:
            data["snmpV3SecurityLevel"] !== undefined
              ? (data["snmpV3SecurityLevel"] as Model["snmpV3SecurityLevel"])
              : saved.snmpV3SecurityLevel,
          snmpV3AuthProtocol:
            data["snmpV3AuthProtocol"] !== undefined
              ? (data["snmpV3AuthProtocol"] as string | null)
              : saved.snmpV3AuthProtocol,
          hasSnmpV3AuthKey: nextHasSnmpV3AuthKey,
          snmpV3AuthKeyLength:
            typeof data["snmpV3AuthKey"] === "string"
              ? data["snmpV3AuthKey"].length
              : undefined,
          snmpV3PrivProtocol:
            data["snmpV3PrivProtocol"] !== undefined
              ? (data["snmpV3PrivProtocol"] as string | null)
              : saved.snmpV3PrivProtocol,
          hasSnmpV3PrivKey: nextHasSnmpV3PrivKey,
          snmpV3PrivKeyLength:
            typeof data["snmpV3PrivKey"] === "string"
              ? data["snmpV3PrivKey"].length
              : undefined,
        });

      if (validationError) {
        throw new BadDataException(validationError);
      }

      flagUpdates.push({
        profileId: saved.id,
        credentialsChanged: true,
        flags: {
          isPasswordSet: nextHasPassword,
          isSshPrivateKeySet: nextHasSshKey,
          isSshPassphraseSet: nextHasSshPassphrase,
          isSnmpCommunitySet: nextHasSnmpCommunity,
          isSnmpV3AuthKeySet: nextHasSnmpV3AuthKey,
          isSnmpV3PrivKeySet: nextHasSnmpV3PrivKey,
          credentialsUpdatedAt: OneUptimeDate.getCurrentDate(),
        },
      });
    }

    const carryForward: ProfileWriteCarryForward = { flagUpdates };

    return { updateBy, carryForward };
  }

  /*
   * Persist updated presence flags and wake up any hosts halted on AuthFailed
   * that rely on this rotated credential profile so polling resumes right away.
   */
  @CaptureSpan()
  protected override async onUpdateSuccess(
    onUpdate: OnUpdate<Model>,
    updatedItemIds: Array<ObjectID>,
  ): Promise<OnUpdate<Model>> {
    const carry: ProfileWriteCarryForward | null =
      (onUpdate.carryForward as ProfileWriteCarryForward | null) || null;
    const flagUpdates: Array<SecretFlagsUpdate> = carry?.flagUpdates || [];
    const updatedIdSet: Set<string> = new Set<string>(
      updatedItemIds.map((id: ObjectID): string => {
        return id.toString();
      }),
    );

    const rotatedProfileIds: Array<ObjectID> = [];

    for (const item of flagUpdates) {
      if (!updatedIdSet.has(item.profileId.toString())) {
        continue;
      }

      await this.updateColumnsByIdWithoutHooks({
        id: item.profileId,
        data: item.flags as never,
      });

      if (item.credentialsChanged) {
        rotatedProfileIds.push(item.profileId);
      }
    }

    if (rotatedProfileIds.length > 0) {
      await this.resumeAuthFailedHostsForProfiles(rotatedProfileIds);
    }

    return onUpdate;
  }

  private async resumeAuthFailedHostsForProfiles(
    profileIds: Array<ObjectID>,
  ): Promise<void> {
    const affectedHosts: Array<Host> = await HostService.findBy({
      query: {
        hostCredentialProfileId: QueryHelper.any(profileIds),
        collectionMethod: HostCollectionMethod.Probe,
        collectionStatus: HostCollectionStatus.AuthFailed,
      },
      select: {
        _id: true,
        collectionProbeId: true,
        collectionSettingsVersion: true,
      },
      limit: LIMIT_MAX,
      skip: 0,
      props: {
        isRoot: true,
      },
    });

    const now: Date = OneUptimeDate.getCurrentDate();
    const probeIdsToNudge: Set<string> = new Set<string>();

    for (const host of affectedHosts) {
      if (!host.id) {
        continue;
      }

      await HostService.updateColumnsByIdWithoutHooks({
        id: host.id,
        data: {
          collectionStatus: HostCollectionStatus.Pending,
          collectionErrorCode: null,
          collectionErrorMessage: null,
          nextCollectionAt: now,
          collectionClaimedAt: null,
          collectionClaimedByProbeId: null,
          collectionSettingsVersion: (host.collectionSettingsVersion || 0) + 1,
        } as never,
      });

      if (host.collectionProbeId) {
        probeIdsToNudge.add(host.collectionProbeId.toString());
      }
    }

    for (const probeIdStr of probeIdsToNudge) {
      ProbePendingWorkHints.markPendingWithoutWaiting(
        new ObjectID(probeIdStr),
        ProbePendingWorkFeature.HostCollection,
      );
    }
  }

  /*
   * Refuse to delete a credential profile that hosts still reference so
   * deleting a profile never silently breaks agentless host collection.
   */
  @CaptureSpan()
  protected override async onBeforeDelete(
    deleteBy: DeleteBy<Model>,
  ): Promise<OnDelete<Model>> {
    const profilesToDelete: Array<Model> =
      await this.findRowsAndHoldDeleteToThem(deleteBy, {
        _id: true,
        name: true,
        projectId: true,
      });

    for (const profile of profilesToDelete) {
      if (!profile.id || !profile.projectId) {
        continue;
      }

      const linkedHostCount: number = (
        await HostService.countBy({
          query: {
            projectId: profile.projectId,
            hostCredentialProfileId: profile.id,
          },
          props: {
            isRoot: true,
          },
        })
      ).toNumber();

      if (linkedHostCount > 0) {
        const label: string = profile.name
          ? `"${profile.name}"`
          : "This credential profile";
        const noun: string = linkedHostCount === 1 ? "host" : "hosts";

        throw new BadDataException(
          `${label} is still used by ${linkedHostCount} ${noun}. Reassign or switch those ${noun} before deleting this credential profile.`,
        );
      }
    }

    return { deleteBy, carryForward: null };
  }
}

export default new Service();
