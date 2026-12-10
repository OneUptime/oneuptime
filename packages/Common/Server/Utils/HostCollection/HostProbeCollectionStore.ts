import { IsBillingEnabled } from "../../EnvironmentConfig";
import HostCredentialProfileService from "../../Services/HostCredentialProfileService";
import ProbeService from "../../Services/ProbeService";
import DatabaseService from "../../Services/DatabaseService";
import QueryHelper from "../../Types/Database/QueryHelper";
import ProbePendingWorkHints from "../Probe/ProbePendingWorkHints";
import Host from "../../../Models/DatabaseModels/Host";
import HostCredentialProfile from "../../../Models/DatabaseModels/HostCredentialProfile";
import Probe from "../../../Models/DatabaseModels/Probe";
import OneUptimeDate from "../../../Types/Date";
import HostCollectionErrorCode, {
  HostCollectionErrorUtil,
} from "../../../Types/HostCollection/HostCollectionErrorCode";
import HostCollectionMethod from "../../../Types/HostCollection/HostCollectionMethod";
import HostCollectionProtocol, {
  HostCollectionProtocolUtil,
} from "../../../Types/HostCollection/HostCollectionProtocol";
import HostCollectionStatus from "../../../Types/HostCollection/HostCollectionStatus";
import {
  HostCollectionCredentials,
  HostCollectionJob,
  HostCollectionReport,
  HostCollectionSummary,
} from "../../../Types/HostCollection/HostProbeCollection";
import ObjectID from "../../../Types/ObjectID";
import { ProbePendingWorkFeature } from "../../../Types/Probe/ProbePendingWork";
import HostCollectionSettings, {
  DEFAULT_HOST_COLLECTION_INTERVAL_IN_MINUTES,
} from "../../../Utils/HostCollection/HostCollectionSettings";

/*
 * Server-side claiming, state transitions, and lockout protection for
 * agentless (probe-based) host monitoring.
 *
 * Key invariants:
 *   - OneUptime Cloud shared/global probes NEVER receive host credentials.
 *   - Claims use atomic `FOR UPDATE SKIP LOCKED` with stale-claim recovery
 *     (5 minutes) so crashed probes never permanently wedge a host.
 *   - `collectionSettingsVersion` fencing ensures an in-flight report started
 *     before settings changed never overwrites newer status.
 *   - Active Directory & SSH lockout protection: `AuthenticationFailed`
 *     immediately sets `collectionStatus = AuthFailed` and clears
 *     `nextCollectionAt` so OneUptime stops polling until credentials rotate or
 *     the operator clicks Try again.
 *   - Identity pinning protection: `HostKeyUntrusted`, `HostKeyChanged`,
 *     `CertificateUntrusted`, and `CertificateChanged` store `presentedIdentity`
 *     and halt scheduling until the operator explicitly trusts the fingerprint.
 */

export const HOST_COLLECTION_STALE_CLAIM_MINUTES: number = 5;

export interface HostCollectionReportOutcome {
  accepted: boolean;
  isCurrent: boolean;
  reason?: string | undefined;
  projectId?: ObjectID | undefined;
  hostIdentifier?: string | undefined;
  osType?: string | undefined;
}

function buildCredentialsFromProfile(
  profile: HostCredentialProfile,
): HostCollectionCredentials | null {
  if (!profile.protocol || !profile.authMethod) {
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

export default class HostProbeCollectionStore {
  private static async isProbeAllowedToClaim(
    probeId: ObjectID,
  ): Promise<boolean> {
    if (!IsBillingEnabled) {
      return true;
    }

    const probe: Probe | null = await ProbeService.findOneById({
      id: probeId,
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
      return false;
    }

    return probe.isGlobalProbe !== true && Boolean(probe.projectId);
  }

  public static async claimDueHosts(
    hostService: DatabaseService<Host>,
    data: {
      probeId: ObjectID;
      runningHostIds: Array<string>;
      limit: number;
    },
  ): Promise<Array<HostCollectionJob>> {
    if (data.limit <= 0) {
      return [];
    }

    const allowed: boolean =
      await HostProbeCollectionStore.isProbeAllowedToClaim(data.probeId);

    if (!allowed) {
      return [];
    }

    const now: Date = OneUptimeDate.getCurrentDate();
    const staleClaimCutoff: Date = OneUptimeDate.addRemoveMinutes(
      now,
      -HOST_COLLECTION_STALE_CLAIM_MINUTES,
    );

    const runningIds: Array<string> = data.runningHostIds.filter(
      (id: string): boolean => {
        return ObjectID.isValidUUID(id);
      },
    );

    const params: Array<unknown> = [
      now,
      data.probeId.toString(),
      HostCollectionMethod.Probe,
      [
        HostCollectionStatus.AuthFailed,
        HostCollectionStatus.UntrustedIdentity,
        HostCollectionStatus.Paused,
      ],
      staleClaimCutoff,
      data.limit,
    ];

    let runningClause: string = "";

    if (runningIds.length > 0) {
      params.push(runningIds);
      runningClause = `AND "_id" <> ALL($${params.length}::uuid[])`;
    }

    const claimedRows: Array<{ _id: string }> = await hostService
      .getRepository()
      .manager.query(
        `UPDATE "Host"
          SET "collectionClaimedAt" = $1,
              "collectionClaimedByProbeId" = $2,
              "updatedAt" = CURRENT_TIMESTAMP
          WHERE "_id" IN (
            SELECT "_id" FROM "Host"
            WHERE "collectionProbeId" = $2
              AND "collectionMethod" = $3
              AND ("collectionStatus" IS NULL OR NOT ("collectionStatus" = ANY($4::text[])))
              AND "nextCollectionAt" IS NOT NULL
              AND "nextCollectionAt" <= $1
              AND ("collectionClaimedAt" IS NULL OR "collectionClaimedAt" < $5)
              AND ("isArchived" IS NULL OR "isArchived" = false)
              AND "deletedAt" IS NULL
              ${runningClause}
            ORDER BY "nextCollectionAt" ASC
            LIMIT $6
            FOR UPDATE SKIP LOCKED
          )
          RETURNING "_id"`,
        params,
      );

    if (!claimedRows || claimedRows.length === 0) {
      return [];
    }

    const claimedIds: Array<ObjectID> = claimedRows.map(
      (r: { _id: string }): ObjectID => {
        return new ObjectID(r._id);
      },
    );

    const hosts: Array<Host> = await hostService.findBy({
      query: {
        _id: QueryHelper.any(claimedIds),
      },
      select: {
        _id: true,
        projectId: true,
        name: true,
        hostIdentifier: true,
        collectionProtocol: true,
        collectionAddress: true,
        collectionPort: true,
        collectionUseTls: true,
        hostCredentialProfileId: true,
        trustedIdentityFingerprint: true,
        collectionIntervalInMinutes: true,
        collectionOptions: true,
        collectionSettingsVersion: true,
      },
      limit: claimedIds.length,
      skip: 0,
      props: {
        isRoot: true,
      },
    });

    const profileIds: Array<ObjectID> = [];
    const seenProfileIds: Set<string> = new Set<string>();

    for (const host of hosts) {
      if (host.hostCredentialProfileId) {
        const key: string = host.hostCredentialProfileId.toString();

        if (!seenProfileIds.has(key)) {
          seenProfileIds.add(key);
          profileIds.push(host.hostCredentialProfileId);
        }
      }
    }

    const profileMap: Map<string, HostCredentialProfile> = new Map<
      string,
      HostCredentialProfile
    >();

    if (profileIds.length > 0) {
      const profiles: Array<HostCredentialProfile> =
        await HostCredentialProfileService.findBy({
          query: {
            _id: QueryHelper.any(profileIds),
          },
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
          limit: profileIds.length,
          skip: 0,
          props: {
            isRoot: true,
          },
        });

      for (const profile of profiles) {
        if (profile.id) {
          profileMap.set(profile.id.toString(), profile);
        }
      }
    }

    const jobs: Array<HostCollectionJob> = [];

    for (const host of hosts) {
      if (!host.id || !host.collectionProtocol || !host.collectionAddress) {
        continue;
      }

      const profile: HostCredentialProfile | undefined =
        host.hostCredentialProfileId
          ? profileMap.get(host.hostCredentialProfileId.toString())
          : undefined;

      const isProfileValid: boolean = Boolean(
        profile &&
          host.projectId &&
          profile.projectId?.toString() === host.projectId.toString() &&
          profile.protocol === host.collectionProtocol,
      );

      const credentials: HostCollectionCredentials | null =
        isProfileValid && profile ? buildCredentialsFromProfile(profile) : null;

      if (!credentials) {
        await hostService.updateColumnsByIdWithoutHooks({
          id: host.id,
          data: {
            collectionStatus: HostCollectionStatus.AuthFailed,
            collectionErrorCode: HostCollectionErrorCode.AuthenticationFailed,
            collectionErrorMessage:
              "No valid host credential profile is attached to this host. Attach a matching credential profile to resume collection.",
            nextCollectionAt: null,
            collectionClaimedAt: null,
            collectionClaimedByProbeId: null,
          } as never,
        });
        continue;
      }

      const protocol: HostCollectionProtocol = host.collectionProtocol;
      const useTls: boolean =
        typeof host.collectionUseTls === "boolean"
          ? host.collectionUseTls
          : HostCollectionProtocolUtil.getDefaultUseTls(protocol);
      const port: number =
        typeof host.collectionPort === "number"
          ? host.collectionPort
          : HostCollectionProtocolUtil.getDefaultPort({ protocol, useTls });

      jobs.push({
        hostId: host.id.toString(),
        hostIdentifier: host.hostIdentifier || host.collectionAddress,
        hostName: host.name || host.hostIdentifier || host.collectionAddress,
        protocol,
        address: host.collectionAddress,
        port,
        useTls,
        credentials,
        trustedIdentityFingerprint:
          host.trustedIdentityFingerprint || undefined,
        collectionIntervalInMinutes:
          host.collectionIntervalInMinutes ||
          DEFAULT_HOST_COLLECTION_INTERVAL_IN_MINUTES,
        options: host.collectionOptions || undefined,
        settingsVersion: host.collectionSettingsVersion || 0,
      });
    }

    return jobs;
  }

  public static async getNextCollectionDueAt(
    hostService: DatabaseService<Host>,
    data: {
      probeId: ObjectID;
      after: Date;
    },
  ): Promise<Date | null> {
    const rows: Array<{ nextDue: Date | string | null }> = await hostService
      .getRepository()
      .manager.query(
        `SELECT MIN("nextCollectionAt") AS "nextDue"
          FROM "Host"
          WHERE "collectionProbeId" = $1
            AND "collectionMethod" = $2
            AND ("collectionStatus" IS NULL OR NOT ("collectionStatus" = ANY($3::text[])))
            AND "nextCollectionAt" IS NOT NULL
            AND "nextCollectionAt" > $4
            AND ("isArchived" IS NULL OR "isArchived" = false)
            AND "deletedAt" IS NULL`,
        [
          data.probeId.toString(),
          HostCollectionMethod.Probe,
          [
            HostCollectionStatus.AuthFailed,
            HostCollectionStatus.UntrustedIdentity,
            HostCollectionStatus.Paused,
          ],
          data.after,
        ],
      );

    const value: Date | string | null | undefined = rows?.[0]?.nextDue;

    if (!value) {
      return null;
    }

    return value instanceof Date ? value : new Date(value);
  }

  public static async recordCollectionReport(
    hostService: DatabaseService<Host>,
    data: {
      probeId: ObjectID;
      report: HostCollectionReport;
    },
  ): Promise<HostCollectionReportOutcome> {
    if (!ObjectID.isValidUUID(data.report.hostId)) {
      return {
        accepted: false,
        isCurrent: false,
        reason: "Invalid hostId.",
      };
    }

    const hostId: ObjectID = new ObjectID(data.report.hostId);
    const host: Host | null = await hostService.findOneById({
      id: hostId,
      select: {
        _id: true,
        projectId: true,
        hostIdentifier: true,
        osType: true,
        collectionMethod: true,
        collectionProbeId: true,
        collectionIntervalInMinutes: true,
        collectionSettingsVersion: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!host || !host.projectId) {
      return {
        accepted: false,
        isCurrent: false,
        reason: "Host not found.",
      };
    }

    if (host.collectionMethod !== HostCollectionMethod.Probe) {
      return {
        accepted: false,
        isCurrent: false,
        reason: "Host is no longer collected by a probe.",
      };
    }

    if (
      !host.collectionProbeId ||
      host.collectionProbeId.toString() !== data.probeId.toString()
    ) {
      return {
        accepted: false,
        isCurrent: false,
        reason: "Host is assigned to a different probe.",
      };
    }

    const currentVersion: number = host.collectionSettingsVersion || 0;
    const isCurrent: boolean = data.report.settingsVersion === currentVersion;

    if (!isCurrent) {
      // Clear stale claim if held by this probe, without overwriting newer status.
      await hostService.updateColumnsByIdWithoutHooks({
        id: hostId,
        data: {
          collectionClaimedAt: null,
          collectionClaimedByProbeId: null,
        } as never,
      });

      return {
        accepted: false,
        isCurrent: false,
        reason: "Report settingsVersion is older than current host settings.",
      };
    }

    const now: Date = OneUptimeDate.getCurrentDate();
    const intervalMinutes: number =
      host.collectionIntervalInMinutes ||
      DEFAULT_HOST_COLLECTION_INTERVAL_IN_MINUTES;
    const nextDue: Date = OneUptimeDate.addRemoveMinutes(now, intervalMinutes);

    if (data.report.succeeded) {
      const summary: HostCollectionSummary | undefined = data.report.summary;
      const updateFields: Record<string, unknown> = {
        collectionStatus: HostCollectionStatus.Succeeded,
        collectionErrorCode: null,
        collectionErrorMessage: null,
        presentedIdentity: null,
        collectionSummary: summary || null,
        lastCollectionAt: now,
        lastSuccessfulCollectionAt: now,
        nextCollectionAt: nextDue,
        collectionClaimedAt: null,
        collectionClaimedByProbeId: null,
        lastSeenAt: now,
        otelCollectorStatus: "connected",
      };

      if (summary?.osType) {
        updateFields["osType"] = summary.osType;
      }

      if (summary?.osVersion || summary?.osDescription) {
        updateFields["osVersion"] = summary.osDescription || summary.osVersion;
      }

      if (summary?.arch) {
        updateFields["hostArch"] = summary.arch;
      }

      if (summary?.ipAddresses && summary.ipAddresses.length > 0) {
        updateFields["hostIpAddresses"] = summary.ipAddresses.join(", ");
      }

      if (typeof summary?.cpuCores === "number" && summary.cpuCores > 0) {
        updateFields["cpuCores"] = summary.cpuCores;
      }

      if (
        typeof summary?.totalMemoryBytes === "number" &&
        summary.totalMemoryBytes > 0
      ) {
        updateFields["totalMemoryBytes"] = summary.totalMemoryBytes;
      }

      await hostService.updateColumnsByIdWithoutHooks({
        id: hostId,
        data: updateFields as never,
      });

      return {
        accepted: true,
        isCurrent: true,
        projectId: host.projectId,
        hostIdentifier: host.hostIdentifier || hostId.toString(),
        osType: summary?.osType || host.osType,
      };
    }

    // Collection failed: classify for lockout / identity pinning protection.
    const errorCode: HostCollectionErrorCode =
      HostCollectionErrorUtil.normalize(data.report.errorCode);
    const errorMessage: string = (
      data.report.errorMessage || "Agentless host collection failed."
    ).slice(0, 500);

    let nextStatus: HostCollectionStatus = HostCollectionStatus.Failed;
    let scheduledNextAt: Date | null = nextDue;

    if (HostCollectionErrorUtil.isAuthError(errorCode)) {
      // Halt immediately to prevent AD account lockouts or SSH fail2ban bans.
      nextStatus = HostCollectionStatus.AuthFailed;
      scheduledNextAt = null;
    } else if (HostCollectionErrorUtil.isIdentityError(errorCode)) {
      // Halt immediately until operator explicitly trusts the new identity fingerprint.
      nextStatus = HostCollectionStatus.UntrustedIdentity;
      scheduledNextAt = null;
    }

    const failureFields: Record<string, unknown> = {
      collectionStatus: nextStatus,
      collectionErrorCode: errorCode,
      collectionErrorMessage: errorMessage,
      lastCollectionAt: now,
      nextCollectionAt: scheduledNextAt,
      collectionClaimedAt: null,
      collectionClaimedByProbeId: null,
    };

    if (data.report.presentedIdentity) {
      failureFields["presentedIdentity"] = data.report.presentedIdentity;
    }

    await hostService.updateColumnsByIdWithoutHooks({
      id: hostId,
      data: failureFields as never,
    });

    return {
      accepted: true,
      isCurrent: true,
      projectId: host.projectId,
      hostIdentifier: host.hostIdentifier || hostId.toString(),
      osType: host.osType,
    };
  }

  public static async retryHostCollection(
    hostService: DatabaseService<Host>,
    data: {
      hostId: ObjectID;
      projectId: ObjectID;
    },
  ): Promise<boolean> {
    const host: Host | null = await hostService.findOneById({
      id: data.hostId,
      select: {
        _id: true,
        projectId: true,
        collectionMethod: true,
        collectionProbeId: true,
        collectionSettingsVersion: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (
      !host ||
      !host.projectId ||
      host.projectId.toString() !== data.projectId.toString() ||
      host.collectionMethod !== HostCollectionMethod.Probe ||
      !host.collectionProbeId
    ) {
      return false;
    }

    const refusal: string | null =
      await HostProbeCollectionStore.getProbeRetryRefusal(
        host.collectionProbeId,
        host.projectId,
      );

    if (refusal) {
      return false;
    }

    await hostService.updateColumnsByIdWithoutHooks({
      id: data.hostId,
      data: {
        collectionStatus: HostCollectionStatus.Pending,
        collectionErrorCode: null,
        collectionErrorMessage: null,
        nextCollectionAt: OneUptimeDate.getCurrentDate(),
        collectionClaimedAt: null,
        collectionClaimedByProbeId: null,
        collectionSettingsVersion: (host.collectionSettingsVersion || 0) + 1,
      } as never,
    });

    ProbePendingWorkHints.markPendingWithoutWaiting(
      host.collectionProbeId,
      ProbePendingWorkFeature.HostCollection,
    );

    return true;
  }

  private static async getProbeRetryRefusal(
    probeId: ObjectID,
    projectId: ObjectID,
  ): Promise<string | null> {
    const probe: Probe | null = await ProbeService.findOneById({
      id: probeId,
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
      return "Probe not found.";
    }

    return HostCollectionSettings.getProbeRefusal({
      probe: {
        isGlobalProbe: probe.isGlobalProbe,
        projectId: probe.projectId?.toString() || null,
      },
      projectId: projectId.toString(),
      isBillingEnabled: IsBillingEnabled,
    });
  }
}
