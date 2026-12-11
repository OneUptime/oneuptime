import { IsBillingEnabled } from "../../EnvironmentConfig";
import HostCredentialProfileService from "../../Services/HostCredentialProfileService";
import ProbeService from "../../Services/ProbeService";
import CreateBy from "../../Types/Database/CreateBy";
import UpdateBy from "../../Types/Database/UpdateBy";
import RelationIdUtil from "../Database/RelationIdUtil";
import Host from "../../../Models/DatabaseModels/Host";
import HostCredentialProfile from "../../../Models/DatabaseModels/HostCredentialProfile";
import Probe from "../../../Models/DatabaseModels/Probe";
import OneUptimeDate from "../../../Types/Date";
import BadDataException from "../../../Types/Exception/BadDataException";
import HostCollectionMethod, {
  HostCollectionMethodUtil,
} from "../../../Types/HostCollection/HostCollectionMethod";
import HostCollectionProtocol, {
  HostCollectionProtocolUtil,
} from "../../../Types/HostCollection/HostCollectionProtocol";
import HostCollectionStatus from "../../../Types/HostCollection/HostCollectionStatus";
import { HostCollectionOptions } from "../../../Types/HostCollection/HostProbeCollection";
import ObjectID from "../../../Types/ObjectID";
import HostCollectionAddress, {
  HostAddressParseOutcome,
} from "../../../Utils/HostCollection/HostCollectionAddress";
import HostCollectionSettings, {
  DEFAULT_HOST_COLLECTION_INTERVAL_IN_MINUTES,
} from "../../../Utils/HostCollection/HostCollectionSettings";
import HostIdentityFingerprint from "../../../Utils/HostCollection/HostIdentityFingerprint";

/*
 * Validation and state-transition rules for a Host's agentless (probe-based)
 * collection columns, invoked from HostService's create and update hooks.
 *
 * Security & operational invariants:
 *   - On OneUptime Cloud (billing enabled), global/shared probes are refused;
 *     only a probe owned by the host's project may poll it.
 *   - Credentials come from a HostCredentialProfile belonging to the same
 *     project whose protocol matches `collectionProtocol`.
 *   - Addresses, ports, intervals, options, and SHA-256 identity fingerprints
 *     (SSH host key or TLS certificate) are validated and normalized before
 *     saving.
 *   - Changing any probe-collection setting increments
 *     `collectionSettingsVersion` (fencing stale in-flight reports), resets
 *     `collectionStatus` to Pending, and schedules immediate polling.
 *   - Switching `collectionMethod` back to Collector clears probe scheduling
 *     state so no probe polls the host again.
 */

export const HOST_PROBE_SETTING_COLUMNS: ReadonlyArray<string> = [
  "collectionMethod",
  "collectionProtocol",
  "collectionAddress",
  "collectionPort",
  "collectionUseTls",
  "collectionProbeId",
  "collectionProbe",
  "hostCredentialProfileId",
  "hostCredentialProfile",
  "trustedIdentityFingerprint",
  "collectionIntervalInMinutes",
  "collectionOptions",
];

const PROBE_KEYS: Array<string> = ["collectionProbeId", "collectionProbe"];
const PROFILE_KEYS: Array<string> = [
  "hostCredentialProfileId",
  "hostCredentialProfile",
];

export interface SavedHostCollectionState {
  _id?: string | undefined;
  projectId?: ObjectID | undefined;
  collectionMethod?: HostCollectionMethod | undefined;
  collectionProtocol?: HostCollectionProtocol | undefined;
  collectionAddress?: string | undefined;
  collectionPort?: number | undefined;
  collectionUseTls?: boolean | undefined;
  collectionProbeId?: ObjectID | undefined;
  hostCredentialProfileId?: ObjectID | undefined;
  trustedIdentityFingerprint?: string | undefined;
  collectionIntervalInMinutes?: number | undefined;
  collectionSettingsVersion?: number | undefined;
}

export const HOST_COLLECTION_SAVED_SELECT: Record<string, true> = {
  _id: true,
  projectId: true,
  collectionMethod: true,
  collectionProtocol: true,
  collectionAddress: true,
  collectionPort: true,
  collectionUseTls: true,
  collectionProbeId: true,
  hostCredentialProfileId: true,
  trustedIdentityFingerprint: true,
  collectionIntervalInMinutes: true,
  collectionSettingsVersion: true,
};

export interface HostCollectionWriteChange {
  hostId: ObjectID | null;
  projectId: ObjectID | null;
  probeId: ObjectID | null;
  switchedToCollector: boolean;
  isProbeCollectionChanged: boolean;
  isAddressChanged: boolean;
  nextSettingsVersion: number;
}

type DataRecord = Record<string, unknown>;

function hasAnyProbeSettingWrite(data: DataRecord): boolean {
  return HOST_PROBE_SETTING_COLUMNS.some((column: string): boolean => {
    return data[column] !== undefined;
  });
}

function readOptionalObjectId(value: unknown): ObjectID | null {
  if (value instanceof ObjectID) {
    return value;
  }

  if (typeof value === "string" && value.trim().length > 0) {
    return new ObjectID(value.trim());
  }

  return null;
}

export default class HostCollectionRules {
  public static hasProbeSettingWrite(data: unknown): boolean {
    if (!data || typeof data !== "object") {
      return false;
    }

    return hasAnyProbeSettingWrite(data as DataRecord);
  }

  public static async validateProbeForProject(data: {
    probeId: ObjectID;
    projectId: ObjectID;
  }): Promise<void> {
    const probe: Probe | null = await ProbeService.findOneById({
      id: data.probeId,
      select: {
        _id: true,
        isGlobalProbe: true,
        projectId: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!probe) {
      throw new BadDataException("The selected probe does not exist.");
    }

    const refusal: string | null = HostCollectionSettings.getProbeRefusal({
      probe: {
        isGlobalProbe: probe.isGlobalProbe,
        projectId: probe.projectId?.toString() || null,
      },
      projectId: data.projectId.toString(),
      isBillingEnabled: IsBillingEnabled,
    });

    if (refusal) {
      throw new BadDataException(refusal);
    }
  }

  /*
   * A collection probe a write names on a host that its own collector
   * reports from, held to the host's project as a probe-collected host's is
   * (#13621). HostService leaves collectionProbe to these rules
   * (getRelationsCheckedByService), so the project check skips it: without
   * this, such a host could name another project's probe and show its name
   * through the relation. A write that names none, or no project to hold it
   * to (left to the required project column), is let through.
   */
  public static async validateNamedProbeForProject(data: {
    probeId: ObjectID | null;
    projectId: ObjectID | null;
  }): Promise<void> {
    if (!data.probeId || !data.projectId) {
      return;
    }

    await HostCollectionRules.validateProbeForProject({
      probeId: data.probeId,
      projectId: data.projectId,
    });
  }

  public static async validateCredentialProfileForHost(data: {
    profileId: ObjectID;
    projectId: ObjectID;
    protocol: HostCollectionProtocol;
  }): Promise<HostCredentialProfile> {
    const profile: HostCredentialProfile | null =
      await HostCredentialProfileService.findOneById({
        id: data.profileId,
        select: {
          _id: true,
          projectId: true,
          protocol: true,
          authMethod: true,
        },
        props: {
          isRoot: true,
        },
      });

    if (
      !profile ||
      !profile.projectId ||
      profile.projectId.toString() !== data.projectId.toString()
    ) {
      throw new BadDataException(
        "The selected host credential profile does not exist in this project.",
      );
    }

    if (profile.protocol !== data.protocol) {
      throw new BadDataException(
        `The selected credential profile is for ${profile.protocol}, not ${data.protocol}. Pick a ${data.protocol} credential profile.`,
      );
    }

    return profile;
  }

  public static async checkCreate(
    createBy: CreateBy<Host>,
  ): Promise<HostCollectionWriteChange | null> {
    const data: DataRecord = createBy.data as unknown as DataRecord;

    if (
      data["collectionMethod"] !== undefined &&
      !HostCollectionMethodUtil.isValid(data["collectionMethod"])
    ) {
      throw new BadDataException(
        "Invalid collection method. Choose Collector or Probe.",
      );
    }

    const method: HostCollectionMethod =
      (data["collectionMethod"] as HostCollectionMethod | undefined) ||
      HostCollectionMethod.Collector;

    if (method === HostCollectionMethod.Collector) {
      // Leave Collector hosts untouched unless someone passed invalid probe fields.
      if (data["collectionIntervalInMinutes"] !== undefined) {
        const intervalRefusal: string | null =
          HostCollectionSettings.getIntervalRefusal(
            data["collectionIntervalInMinutes"],
          );

        if (intervalRefusal) {
          throw new BadDataException(intervalRefusal);
        }
      }

      await HostCollectionRules.validateNamedProbeForProject({
        probeId: RelationIdUtil.readIntoIdColumn(
          data,
          PROBE_KEYS,
          "collection probe",
        ),
        projectId:
          readOptionalObjectId(data["projectId"]) ||
          createBy.props.tenantId ||
          null,
      });

      return null;
    }

    // Method === Probe: validate all required agentless settings.
    const projectId: ObjectID | null =
      readOptionalObjectId(data["projectId"]) ||
      createBy.props.tenantId ||
      null;

    if (!projectId) {
      throw new BadDataException(
        "Project ID is required to configure agentless host collection.",
      );
    }

    const protocolRaw: unknown = data["collectionProtocol"];

    if (!HostCollectionProtocolUtil.isValid(protocolRaw)) {
      throw new BadDataException(
        "Collection protocol is required for agentless host monitoring (SSH, WinRM, SNMP, or Redfish).",
      );
    }

    const protocol: HostCollectionProtocol = protocolRaw;

    const parsedAddress: HostAddressParseOutcome = HostCollectionAddress.parse({
      rawAddress: data["collectionAddress"] as string | undefined,
      protocol,
      port: data["collectionPort"] as number | null | undefined,
      useTls: data["collectionUseTls"] as boolean | null | undefined,
    });

    if (!parsedAddress.result) {
      throw new BadDataException(
        parsedAddress.error || "Invalid host collection address.",
      );
    }

    data["collectionAddress"] = parsedAddress.result.address;
    data["collectionPort"] = parsedAddress.result.port;
    data["collectionUseTls"] = parsedAddress.result.useTls;

    // Default hostIdentifier to normalized address if caller did not supply one.
    if (
      !data["hostIdentifier"] ||
      (typeof data["hostIdentifier"] === "string" &&
        data["hostIdentifier"].trim().length === 0)
    ) {
      data["hostIdentifier"] = parsedAddress.result.address;
    }

    const probeId: ObjectID | null = RelationIdUtil.readIntoIdColumn(
      data,
      PROBE_KEYS,
      "collection probe",
    );

    if (!probeId) {
      throw new BadDataException(
        "A probe is required for agentless host monitoring.",
      );
    }

    await HostCollectionRules.validateProbeForProject({
      probeId,
      projectId,
    });

    const profileId: ObjectID | null = RelationIdUtil.readIntoIdColumn(
      data,
      PROFILE_KEYS,
      "host credential profile",
    );

    if (!profileId) {
      throw new BadDataException(
        "A host credential profile is required for agentless host monitoring.",
      );
    }

    await HostCollectionRules.validateCredentialProfileForHost({
      profileId,
      projectId,
      protocol,
    });

    const interval: number =
      data["collectionIntervalInMinutes"] !== undefined &&
      data["collectionIntervalInMinutes"] !== null
        ? (data["collectionIntervalInMinutes"] as number)
        : DEFAULT_HOST_COLLECTION_INTERVAL_IN_MINUTES;

    const intervalRefusal: string | null =
      HostCollectionSettings.getIntervalRefusal(interval);

    if (intervalRefusal) {
      throw new BadDataException(intervalRefusal);
    }

    data["collectionIntervalInMinutes"] = interval;

    const fpRefusal: string | null =
      HostCollectionSettings.getIdentityFingerprintRefusal(
        data["trustedIdentityFingerprint"] as string | null | undefined,
      );

    if (fpRefusal) {
      throw new BadDataException(fpRefusal);
    }

    if (data["trustedIdentityFingerprint"]) {
      data["trustedIdentityFingerprint"] = HostIdentityFingerprint.normalize(
        data["trustedIdentityFingerprint"] as string,
      );
    } else if (data["trustedIdentityFingerprint"] !== undefined) {
      data["trustedIdentityFingerprint"] = null;
    }

    if (data["collectionOptions"] !== undefined) {
      data["collectionOptions"] =
        HostCollectionSettings.normalizeOptions(
          data["collectionOptions"] as HostCollectionOptions | null | undefined,
        ) ?? null;
    }

    // Initial server-owned scheduling state for a new probe-collected host.
    data["collectionStatus"] = HostCollectionStatus.Pending;
    data["collectionSettingsVersion"] = 1;
    data["nextCollectionAt"] = OneUptimeDate.getCurrentDate();

    return {
      hostId: null,
      projectId,
      probeId,
      switchedToCollector: false,
      isProbeCollectionChanged: true,
      isAddressChanged: false,
      nextSettingsVersion: 1,
    };
  }

  public static async checkUpdate(data: {
    updateBy: UpdateBy<Host>;
    savedHosts: Array<SavedHostCollectionState>;
  }): Promise<Array<HostCollectionWriteChange>> {
    const updateData: DataRecord = data.updateBy.data as unknown as DataRecord;

    if (!hasAnyProbeSettingWrite(updateData)) {
      return [];
    }

    if (
      updateData["collectionMethod"] !== undefined &&
      !HostCollectionMethodUtil.isValid(updateData["collectionMethod"])
    ) {
      throw new BadDataException(
        "Invalid collection method. Choose Collector or Probe.",
      );
    }

    if (
      updateData["collectionProtocol"] !== undefined &&
      updateData["collectionProtocol"] !== null &&
      !HostCollectionProtocolUtil.isValid(updateData["collectionProtocol"])
    ) {
      throw new BadDataException(
        "Invalid collection protocol. Choose SSH, WinRM, SNMP, or Redfish.",
      );
    }

    if (
      updateData["collectionIntervalInMinutes"] !== undefined &&
      updateData["collectionIntervalInMinutes"] !== null
    ) {
      const intervalRefusal: string | null =
        HostCollectionSettings.getIntervalRefusal(
          updateData["collectionIntervalInMinutes"],
        );

      if (intervalRefusal) {
        throw new BadDataException(intervalRefusal);
      }
    }

    if (updateData["trustedIdentityFingerprint"] !== undefined) {
      const fpRefusal: string | null =
        HostCollectionSettings.getIdentityFingerprintRefusal(
          updateData["trustedIdentityFingerprint"] as string | null | undefined,
        );

      if (fpRefusal) {
        throw new BadDataException(fpRefusal);
      }

      updateData["trustedIdentityFingerprint"] = updateData[
        "trustedIdentityFingerprint"
      ]
        ? HostIdentityFingerprint.normalize(
            updateData["trustedIdentityFingerprint"] as string,
          )
        : null;
    }

    if (updateData["collectionOptions"] !== undefined) {
      updateData["collectionOptions"] =
        HostCollectionSettings.normalizeOptions(
          updateData["collectionOptions"] as
            | HostCollectionOptions
            | null
            | undefined,
        ) ?? null;
    }

    const changes: Array<HostCollectionWriteChange> = [];
    const probeKeyTouched: boolean =
      updateData["collectionProbeId"] !== undefined ||
      updateData["collectionProbe"] !== undefined;
    const profileKeyTouched: boolean =
      updateData["hostCredentialProfileId"] !== undefined ||
      updateData["hostCredentialProfile"] !== undefined;

    for (const saved of data.savedHosts) {
      const hostId: ObjectID | null = saved._id
        ? new ObjectID(saved._id)
        : null;
      const projectId: ObjectID | null = saved.projectId || null;

      if (!hostId || !projectId) {
        continue;
      }

      const prevMethod: HostCollectionMethod =
        saved.collectionMethod || HostCollectionMethod.Collector;
      const nextMethod: HostCollectionMethod =
        (updateData["collectionMethod"] as HostCollectionMethod | undefined) ||
        prevMethod;
      const nextVersion: number = (saved.collectionSettingsVersion || 0) + 1;

      if (nextMethod === HostCollectionMethod.Collector) {
        if (probeKeyTouched) {
          await HostCollectionRules.validateNamedProbeForProject({
            probeId: RelationIdUtil.readConsistent(
              updateData,
              PROBE_KEYS,
              "collection probe",
            ),
            projectId,
          });
        }

        changes.push({
          hostId,
          projectId,
          probeId: null,
          switchedToCollector: prevMethod === HostCollectionMethod.Probe,
          isProbeCollectionChanged: prevMethod === HostCollectionMethod.Probe,
          isAddressChanged: false,
          nextSettingsVersion: nextVersion,
        });
        continue;
      }

      // Effective state when collectionMethod === Probe:
      const nextProtocol: HostCollectionProtocol | undefined =
        updateData["collectionProtocol"] !== undefined
          ? (updateData["collectionProtocol"] as
              | HostCollectionProtocol
              | undefined)
          : saved.collectionProtocol;

      if (!nextProtocol || !HostCollectionProtocolUtil.isValid(nextProtocol)) {
        throw new BadDataException(
          "Collection protocol is required for agentless host monitoring (SSH, WinRM, SNMP, or Redfish).",
        );
      }

      const rawAddress: string | undefined =
        updateData["collectionAddress"] !== undefined
          ? (updateData["collectionAddress"] as string | undefined)
          : saved.collectionAddress;

      const rawPort: number | null | undefined =
        updateData["collectionPort"] !== undefined
          ? (updateData["collectionPort"] as number | null | undefined)
          : updateData["collectionProtocol"] !== undefined ||
              updateData["collectionUseTls"] !== undefined
            ? undefined
            : saved.collectionPort;

      const rawUseTls: boolean | null | undefined =
        updateData["collectionUseTls"] !== undefined
          ? (updateData["collectionUseTls"] as boolean | null | undefined)
          : updateData["collectionProtocol"] !== undefined
            ? undefined
            : saved.collectionUseTls;

      const parsedAddress: HostAddressParseOutcome =
        HostCollectionAddress.parse({
          rawAddress,
          protocol: nextProtocol,
          port: rawPort,
          useTls: rawUseTls,
        });

      if (!parsedAddress.result) {
        throw new BadDataException(
          parsedAddress.error || "Invalid host collection address.",
        );
      }

      // Normalize write fields on single-row updates.
      if (data.savedHosts.length === 1) {
        if (
          updateData["collectionAddress"] !== undefined ||
          updateData["collectionPort"] !== undefined ||
          updateData["collectionUseTls"] !== undefined ||
          updateData["collectionProtocol"] !== undefined
        ) {
          updateData["collectionAddress"] = parsedAddress.result.address;
          updateData["collectionPort"] = parsedAddress.result.port;
          updateData["collectionUseTls"] = parsedAddress.result.useTls;
        }
      }

      const nextProbeId: ObjectID | null = probeKeyTouched
        ? RelationIdUtil.readConsistent(
            updateData,
            PROBE_KEYS,
            "collection probe",
          )
        : saved.collectionProbeId || null;

      if (!nextProbeId) {
        throw new BadDataException(
          "A probe is required for agentless host monitoring.",
        );
      }

      await HostCollectionRules.validateProbeForProject({
        probeId: nextProbeId,
        projectId,
      });

      const nextProfileId: ObjectID | null = profileKeyTouched
        ? RelationIdUtil.readConsistent(
            updateData,
            PROFILE_KEYS,
            "host credential profile",
          )
        : saved.hostCredentialProfileId || null;

      if (!nextProfileId) {
        throw new BadDataException(
          "A host credential profile is required for agentless host monitoring.",
        );
      }

      await HostCollectionRules.validateCredentialProfileForHost({
        profileId: nextProfileId,
        projectId,
        protocol: nextProtocol,
      });

      const prevEndpointKey: string | null =
        saved.collectionAddress && saved.collectionPort
          ? HostCollectionAddress.getEndpointKey(
              saved.collectionAddress,
              saved.collectionPort,
            )
          : null;

      const isAddressChanged: boolean =
        prevEndpointKey !== null &&
        prevEndpointKey !== parsedAddress.result.endpointKey;

      /*
       * Destination-pinning safety: if the target address/port changed, clear
       * any old pinned identity fingerprint unless the caller explicitly passed
       * a new fingerprint for the new address.
       */
      if (
        isAddressChanged &&
        updateData["trustedIdentityFingerprint"] === undefined &&
        data.savedHosts.length === 1
      ) {
        updateData["trustedIdentityFingerprint"] = null;
      }

      changes.push({
        hostId,
        projectId,
        probeId: nextProbeId,
        switchedToCollector: false,
        isProbeCollectionChanged: true,
        isAddressChanged,
        nextSettingsVersion: nextVersion,
      });
    }

    return changes;
  }

  public static buildPostUpdateServerFields(
    change: HostCollectionWriteChange,
  ): Record<string, unknown> {
    if (change.switchedToCollector) {
      return {
        collectionStatus: null,
        collectionErrorCode: null,
        collectionErrorMessage: null,
        presentedIdentity: null,
        nextCollectionAt: null,
        collectionClaimedAt: null,
        collectionClaimedByProbeId: null,
        collectionSettingsVersion: change.nextSettingsVersion,
      };
    }

    const fields: Record<string, unknown> = {
      collectionStatus: HostCollectionStatus.Pending,
      collectionErrorCode: null,
      collectionErrorMessage: null,
      nextCollectionAt: OneUptimeDate.getCurrentDate(),
      collectionClaimedAt: null,
      collectionClaimedByProbeId: null,
      collectionSettingsVersion: change.nextSettingsVersion,
    };

    if (change.isAddressChanged) {
      fields["presentedIdentity"] = null;
    }

    return fields;
  }
}
