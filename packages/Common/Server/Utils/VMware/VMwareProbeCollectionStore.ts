import { IsBillingEnabled } from "../../EnvironmentConfig";
import DatabaseService from "../../Services/DatabaseService";
import QueryHelper from "../../Types/Database/QueryHelper";
import logger from "../Logger";
import VMwareVCenter from "../../../Models/DatabaseModels/VMwareVCenter";
import { SubscriptionStatusUtil } from "../../../Types/Billing/SubscriptionStatus";
import ColumnLength from "../../../Types/Database/ColumnLength";
import OneUptimeDate from "../../../Types/Date";
import ObjectID from "../../../Types/ObjectID";
import VMwareCollectionErrorCode, {
  VMwareCollectionErrorUtil,
} from "../../../Types/VMware/VMwareCollectionError";
import VMwareCollectionMethod from "../../../Types/VMware/VMwareCollectionMethod";
import VMwareCollectionStatus from "../../../Types/VMware/VMwareCollectionStatus";
import {
  VMwareCollectionJob,
  VMwareCollectionReport,
  VMwareCollectionSummary,
  VMwarePresentedCertificate,
} from "../../../Types/VMware/VMwareProbeCollection";
import VMwareCertificateFingerprint from "../../../Utils/VMware/VMwareCertificateFingerprint";
import VMwareCollectionSettings, {
  DEFAULT_VMWARE_COLLECTION_INTERVAL_IN_MINUTES,
  MAX_VMWARE_COLLECTION_INTERVAL_IN_MINUTES,
  MIN_VMWARE_COLLECTION_INTERVAL_IN_MINUTES,
} from "../../../Utils/VMware/VMwareCollectionSettings";
import {
  SetAsideCounts,
  getClaimSetAsideParameters,
  getClaimSetAsideStatement,
  readSetAsideCounts,
  setAsideAfterClaim,
} from "../Probe/ClaimSetAside";
import {
  getClaimNextDueParameters,
  getClaimNextDueStatement,
  readClaimNextDue,
} from "../Probe/ClaimNextDue";

/*
 * The database half of probe collection: which vCenters a probe collects
 * now, and what it found.
 *
 * Claiming is one statement (FOR NO KEY UPDATE SKIP LOCKED) that moves each
 * claimed vCenter's nextCollectionAt an interval on, so two work requests -
 * the same probe's overlapping ticks, or two server replicas - never hand
 * one vCenter out twice, and no claim holds a vCenter longer than that
 * statement runs. The vCenters a probe says it is still collecting are left
 * out, so a collection slower than its interval is skipped, not stacked.
 * After each claim, the due vCenters it stepped over because nothing may
 * collect them are set aside for a quarter of an hour
 * (Utils/Probe/ClaimSetAside), so no claim steps over them again and
 * again; a write that makes one collectable makes it due at once
 * (VMwareVCenterConnection.afterWrite).
 *
 * Only a probe that may collect a vCenter is ever handed one: the vCenter
 * names it, and it is the project's own probe - or, on a self-hosted
 * install, one of the instance's own (VMwareCollectionSettings.
 * getProbeRefusal). The save hooks hold every write to this; the claim
 * holds rows written before them to it as well, so a stale row can be made
 * uncollectable but never hand its password to the wrong probe.
 */

// What recordCollectionReport made of a report.
export interface VMwareCollectionReportOutcome {
  accepted: boolean;
  // Why a report was not accepted, for the probe's log.
  reason?: string | undefined;
  projectId?: ObjectID | undefined;
  vcenterName?: string | undefined;
  /*
   * The report is for the vCenter's current settings, so its status is the
   * vCenter's status now. A report for older settings still delivers its
   * data, but leaves the status to the collection of the new ones.
   */
  isCurrent?: boolean | undefined;
}

const MAX_SUMMARY_WARNINGS: number = 20;
const MAX_TEXT_LENGTH: number = 1000;

export default class VMwareProbeCollectionStore {
  public static async claimDueVCenters(
    service: DatabaseService<VMwareVCenter>,
    data: {
      probeId: ObjectID;
      runningVMwareVCenterIds: Array<string>;
      limit: number;
    },
  ): Promise<Array<VMwareCollectionJob>> {
    if (data.limit <= 0) {
      return [];
    }

    const currentDate: Date = OneUptimeDate.getCurrentDate();

    const runningIds: Array<string> = data.runningVMwareVCenterIds.filter(
      (id: string): boolean => {
        return ObjectID.isValidUUID(id);
      },
    );

    /*
     * One self-committing statement (OneUptime issue #7194). The due
     * vCenters are locked FOR NO KEY UPDATE SKIP LOCKED, and the same
     * statement moves their next collection an interval on, so the locks
     * last only as long as it runs. FOR NO KEY UPDATE is the lock the
     * UPDATE takes anyway, and the foreign-key check of a row that names a
     * vCenter - a feed entry, an incident, an alert, a monitor, a
     * connection test - does not wait for it.
     *
     * It used to be a transaction: a SELECT ... FOR UPDATE, the next times
     * worked out here, an UPDATE, then COMMIT. Every claimed vCenter stayed
     * locked FOR UPDATE across those round trips - and for as long as a
     * busy pod took to come back to its connection - and every write about
     * those vCenters waited for it: on a busy database, past lock_timeout.
     *
     * `nextCollectionAt <= now`, oldest first, is a range of the
     * (collectionProbeId, nextCollectionAt) index in its own order, which
     * stops at the limit. It read `(nextCollectionAt IS NULL OR ...)`
     * ordered `ASC NULLS FIRST`, which no btree serves: every claim read
     * and sorted every due vCenter of the probe. A vCenter with no
     * nextCollectionAt is made due by the set-aside below.
     *
     * The vCenters the probe is still collecting are left out, but they
     * may be collected, so the set-aside leaves them alone too: that rule
     * is not part of getCollectableSql.
     *
     * The interval is held to getSafeInterval's bounds in SQL (the last
     * three parameters). The column is a NOT NULL integer, so it is the
     * same rule. The ids come back in claim order, the longest overdue
     * first.
     */
    const claimedRows: unknown = await service.getRepository().manager.query(
      `
      WITH "due" AS (
        SELECT vc."_id", vc."nextCollectionAt" AS "dueAt"
        FROM "VMwareVCenter" vc
        INNER JOIN "Project" p ON vc."projectId" = p."_id"
        INNER JOIN "Probe" pr ON vc."collectionProbeId" = pr."_id"
        WHERE vc."collectionProbeId" = $1
          AND NOT (vc."_id" = ANY($6::uuid[]))
          AND vc."nextCollectionAt" <= $2
          AND ${VMwareProbeCollectionStore.getCollectableSql({
            collectionMethodParameter: "$5",
            statusesParameter: "$4",
            isBillingEnabledParameter: "$7",
          })}
        ORDER BY vc."nextCollectionAt" ASC
        LIMIT $3
        FOR NO KEY UPDATE OF vc SKIP LOCKED
      ),
      "claimed" AS (
        -- ::timestamptz - see NetworkDeviceService.claimDevicesForPolling
        -- for why a ::timestamp cast skews the schedule.
        UPDATE "VMwareVCenter" AS vc
        SET "nextCollectionAt" = $2::timestamptz + (
            CASE
              WHEN vc."collectionIntervalInMinutes" IS NULL
                OR vc."collectionIntervalInMinutes" <= 0
                THEN $8::int
              ELSE LEAST(GREATEST(vc."collectionIntervalInMinutes", $9::int), $10::int)
            END
          ) * INTERVAL '1 minute'
        FROM "due"
        WHERE vc."_id" = "due"."_id"
        RETURNING vc."_id"
      )
      SELECT "due"."_id"
      FROM "due"
      INNER JOIN "claimed" ON "claimed"."_id" = "due"."_id"
      ORDER BY "due"."dueAt" ASC
    `,
      [
        data.probeId.toString(),
        currentDate,
        data.limit,
        SubscriptionStatusUtil.getActiveSubscriptionStatuses(),
        VMwareCollectionMethod.Probe,
        runningIds,
        IsBillingEnabled,
        DEFAULT_VMWARE_COLLECTION_INTERVAL_IN_MINUTES,
        MIN_VMWARE_COLLECTION_INTERVAL_IN_MINUTES,
        MAX_VMWARE_COLLECTION_INTERVAL_IN_MINUTES,
      ],
    );

    const claimedIds: Array<string> = Array.isArray(claimedRows)
      ? claimedRows.map((row: { _id: string }): string => {
          return row._id;
        })
      : [];

    /*
     * The due vCenters the claim stepped over - nothing may collect them
     * now - are set aside, so the next claim does not step over them again
     * (Utils/Probe/ClaimSetAside).
     */
    await setAsideAfterClaim({
      claim: "claimDueVCenters",
      probeId: data.probeId,
      rows: "vCenters nothing may collect now",
      round: async (): Promise<SetAsideCounts> => {
        return await VMwareProbeCollectionStore.setAsideUncollectable(service, {
          probeId: data.probeId,
          currentDate: currentDate,
        });
      },
    });

    if (claimedIds.length === 0) {
      return [];
    }

    // Read as OneUptime: the password is decrypted on read.
    const vcenters: Array<VMwareVCenter> = await service.findBy({
      query: {
        _id: QueryHelper.any(claimedIds),
      },
      select: {
        _id: true,
        name: true,
        vcenterUrl: true,
        vcenterUsername: true,
        vcenterPassword: true,
        trustedCertificateFingerprint: true,
        collectionIntervalInMinutes: true,
        collectionSettingsVersion: true,
      },
      limit: claimedIds.length,
      skip: 0,
      props: {
        isRoot: true,
      },
    });

    const jobs: Array<VMwareCollectionJob> = [];

    // In the order they were claimed: the longest overdue first.
    for (const vcenter of VMwareProbeCollectionStore.inClaimOrder(
      vcenters,
      claimedIds,
    )) {
      if (
        !vcenter._id ||
        !vcenter.vcenterUrl ||
        !vcenter.vcenterUsername ||
        !vcenter.vcenterPassword
      ) {
        continue;
      }

      const job: VMwareCollectionJob = {
        vmwareVCenterId: vcenter._id.toString(),
        vcenterName: vcenter.name || "",
        vcenterUrl: vcenter.vcenterUrl,
        username: vcenter.vcenterUsername,
        password: vcenter.vcenterPassword,
        collectionIntervalInMinutes: VMwareProbeCollectionStore.getSafeInterval(
          vcenter.collectionIntervalInMinutes,
        ),
        settingsVersion: vcenter.collectionSettingsVersion || 0,
      };

      const fingerprint: string | null = VMwareCertificateFingerprint.normalize(
        vcenter.trustedCertificateFingerprint,
      );

      if (fingerprint) {
        job.trustedCertificateFingerprint = fingerprint;
      }

      jobs.push(job);
    }

    return jobs;
  }

  /*
   * Sets aside the probe's due vCenters that nothing may collect now
   * (Utils/Probe/ClaimSetAside): collected by the VMware agent - switching
   * to it clears nextCollectionAt and keeps the probe - without a password,
   * an address or a user name, on a probe that may not collect it, or of a
   * suspended, blocked or deleted project. Each is judged again by
   * the claim's own rule (getCollectableSql, IS NOT TRUE), so a vCenter the
   * claim would hand out is never moved. Makes due the probe's vCenters
   * with no nextCollectionAt at all.
   *
   * Returns how many it set aside, and how many it made due.
   */
  public static async setAsideUncollectable(
    service: DatabaseService<VMwareVCenter>,
    data: {
      probeId: ObjectID;
      currentDate: Date;
    },
  ): Promise<SetAsideCounts> {
    const rows: unknown = await service.getRepository().manager.query(
      getClaimSetAsideStatement({
        table: "VMwareVCenter",
        alias: "vc",
        dueColumn: "nextCollectionAt",
        sources: [
          {
            from: `"VMwareVCenter" vc`,
            where: `vc."collectionProbeId" = $1`,
          },
        ],
        joins: `LEFT JOIN "Project" p ON vc."projectId" = p."_id"
        LEFT JOIN "Probe" pr ON vc."collectionProbeId" = pr."_id"`,
        isProbesRow: `vc."collectionProbeId" = $1`,
        claimable: VMwareProbeCollectionStore.getCollectableSql({
          collectionMethodParameter: "$6",
          statusesParameter: "$7",
          isBillingEnabledParameter: "$8",
        }),
      }),
      getClaimSetAsideParameters({
        probeId: data.probeId,
        currentDate: data.currentDate,
        ruleParameters: [
          VMwareCollectionMethod.Probe,
          SubscriptionStatusUtil.getActiveSubscriptionStatuses(),
          IsBillingEnabled,
        ],
      }),
    );

    return readSetAsideCounts(rows);
  }

  /*
   * When the first vCenter this probe may collect comes due after `after`,
   * by the claim's own rule (getCollectableSql); null when none of the next
   * ones read may be (Utils/Probe/ClaimNextDue). Read after a claim that
   * handed out nothing, so the probe's pending-work hints can say when to
   * ask again (#12300).
   */
  public static async getNextCollectionDueAt(
    service: DatabaseService<VMwareVCenter>,
    data: {
      probeId: ObjectID;
      after: Date;
    },
  ): Promise<Date | null> {
    const rows: unknown = await service.getRepository().manager.query(
      getClaimNextDueStatement({
        due: `vc."nextCollectionAt"`,
        sources: [
          {
            from: `"VMwareVCenter" vc
            INNER JOIN "Project" p ON vc."projectId" = p."_id"
            INNER JOIN "Probe" pr ON vc."collectionProbeId" = pr."_id"`,
            where: `vc."collectionProbeId" = $1`,
          },
        ],
        claimable: VMwareProbeCollectionStore.getCollectableSql({
          collectionMethodParameter: "$4",
          statusesParameter: "$5",
          isBillingEnabledParameter: "$6",
        }),
      }),
      getClaimNextDueParameters({
        probeId: data.probeId,
        after: data.after,
        ruleParameters: [
          VMwareCollectionMethod.Probe,
          SubscriptionStatusUtil.getActiveSubscriptionStatuses(),
          IsBillingEnabled,
        ],
      }),
    );

    return readClaimNextDue(rows);
  }

  /*
   * Whether a vCenter may be handed to its probe to collect now, as SQL over
   * the aliases the claim's statements use - `vc` (the VMwareVCenter), `p`
   * (its Project) and `pr` (its collection Probe) - with the Probe
   * collection method, the served subscription statuses and whether
   * billing is on bound as the parameters named. The claim keeps the
   * vCenters it is true for and the set-aside moves the ones it is not
   * true for: one definition, so a vCenter the claim would hand out is
   * never one the set-aside moves. Read through LEFT JOINs, a missing
   * project or probe is NULL here, never true.
   *
   * - Collected by a probe, not deleted, with the password, address and
   *   user name a collection needs.
   * - The tenancy backstop: the project's own probe, or a global probe on
   *   an instance where those are the operator's own (billing off).
   * - The project is served (ProjectService.getActiveProjectStatusQuery):
   *   not deleted, not blocked by a master admin - it is not collected
   *   until it is unblocked - and its subscriptions not inactive.
   */
  public static getCollectableSql(parameters: {
    collectionMethodParameter: string;
    statusesParameter: string;
    isBillingEnabledParameter: string;
  }): string {
    return [
      `vc."collectionMethod" = ${parameters.collectionMethodParameter}`,
      `vc."deletedAt" IS NULL`,
      `vc."isVCenterPasswordSet" = true`,
      `vc."vcenterUrl" IS NOT NULL`,
      `vc."vcenterUsername" IS NOT NULL`,
      `((pr."isGlobalProbe" = false AND pr."projectId" = vc."projectId") OR (pr."isGlobalProbe" = true AND ${parameters.isBillingEnabledParameter}::boolean = false))`,
      `pr."deletedAt" IS NULL`,
      `p."deletedAt" IS NULL`,
      `p."isBlocked" = false`,
      `(p."paymentProviderSubscriptionStatus" IS NULL OR p."paymentProviderSubscriptionStatus" = ANY(${parameters.statusesParameter}::text[]))`,
      `(p."paymentProviderMeteredSubscriptionStatus" IS NULL OR p."paymentProviderMeteredSubscriptionStatus" = ANY(${parameters.statusesParameter}::text[]))`,
    ].join("\n          AND ");
  }

  /*
   * Record what a probe found for a vCenter it collected: the status, and -
   * for a report of the current settings - the error, the certificate it
   * did not trust, and the summary. Only the vCenter's own probe is heard,
   * and only while the vCenter is collected by a probe.
   */
  public static async recordCollectionReport(
    service: DatabaseService<VMwareVCenter>,
    data: {
      probeId: ObjectID;
      report: VMwareCollectionReport;
    },
  ): Promise<VMwareCollectionReportOutcome> {
    const report: VMwareCollectionReport = data.report;

    if (
      !report.vmwareVCenterId ||
      !ObjectID.isValidUUID(report.vmwareVCenterId)
    ) {
      return { accepted: false, reason: "The report names no vCenter." };
    }

    const vcenter: VMwareVCenter | null = await service.findOneById({
      id: new ObjectID(report.vmwareVCenterId),
      select: {
        _id: true,
        projectId: true,
        name: true,
        collectionMethod: true,
        collectionProbeId: true,
        collectionSettingsVersion: true,
        collectionProbe: {
          _id: true,
          isGlobalProbe: true,
          projectId: true,
        },
      },
      props: {
        isRoot: true,
      },
    });

    if (
      !vcenter ||
      !vcenter.projectId ||
      vcenter.collectionMethod !== VMwareCollectionMethod.Probe ||
      !vcenter.collectionProbeId ||
      vcenter.collectionProbeId.toString().toLowerCase() !==
        data.probeId.toString().toLowerCase()
    ) {
      return {
        accepted: false,
        reason:
          "This probe does not collect that vCenter (any more): it was deleted, switched to the VMware agent, or moved to another probe.",
      };
    }

    const refusal: string | null = VMwareCollectionSettings.getProbeRefusal({
      probe: {
        isGlobalProbe: vcenter.collectionProbe?.isGlobalProbe,
        projectId: vcenter.collectionProbe?.projectId?.toString() || null,
      },
      projectId: vcenter.projectId.toString(),
      isBillingEnabled: IsBillingEnabled,
    });

    if (refusal) {
      return { accepted: false, reason: refusal };
    }

    const isCurrent: boolean =
      Number(report.settingsVersion) ===
      Number(vcenter.collectionSettingsVersion || 0);

    const now: Date = OneUptimeDate.getCurrentDate();
    const isSuccess: boolean =
      report.status === VMwareCollectionStatus.Succeeded;

    const values: Record<string, unknown> = {
      lastCollectionAt: now,
    };

    if (isCurrent) {
      values["collectionStatus"] = isSuccess
        ? VMwareCollectionStatus.Succeeded
        : VMwareCollectionStatus.Failed;

      if (isSuccess) {
        values["collectionErrorCode"] = null;
        values["collectionError"] = null;
        values["presentedCertificate"] = null;
        values["lastSuccessfulCollectionAt"] = now;

        const summary: VMwareCollectionSummary | null =
          VMwareProbeCollectionStore.sanitizeSummary(report.summary);

        if (summary) {
          values["collectionSummary"] = summary;
        }
      } else {
        const errorCode: VMwareCollectionErrorCode =
          VMwareCollectionErrorUtil.isValid(report.errorCode)
            ? report.errorCode
            : VMwareCollectionErrorCode.Internal;

        values["collectionErrorCode"] = errorCode;
        values["collectionError"] = VMwareProbeCollectionStore.getErrorText({
          errorCode: errorCode,
          errorMessage: report.errorMessage,
        });
        values["presentedCertificate"] =
          VMwareCollectionErrorUtil.isCertificateTrustProblem(errorCode)
            ? VMwareProbeCollectionStore.sanitizePresentedCertificate(
                report.presentedCertificate,
              )
            : null;
      }
    }

    try {
      await service.updateColumnsByIdWithoutHooks({
        id: vcenter.id!,
        data: values as never,
      });
    } catch (error) {
      logger.error(
        `Could not record the collection of vCenter ${report.vmwareVCenterId}: ${
          error instanceof Error ? error.message : String(error)
        }`,
      );
      throw error;
    }

    return {
      accepted: true,
      projectId: vcenter.projectId,
      vcenterName: vcenter.name || undefined,
      isCurrent: isCurrent,
    };
  }

  public static getSafeInterval(value: number | null | undefined): number {
    const interval: number = Number(value);

    if (!Number.isFinite(interval) || interval <= 0) {
      return DEFAULT_VMWARE_COLLECTION_INTERVAL_IN_MINUTES;
    }

    return Math.min(
      Math.max(Math.round(interval), MIN_VMWARE_COLLECTION_INTERVAL_IN_MINUTES),
      MAX_VMWARE_COLLECTION_INTERVAL_IN_MINUTES,
    );
  }

  /*
   * Rows read back by id, in the order their ids were claimed (a read by
   * id comes back in whatever order Postgres finds them). Rows whose id was
   * not claimed are left out.
   */
  public static inClaimOrder<T extends { _id?: string | undefined }>(
    rows: Array<T>,
    claimedIds: Array<string>,
  ): Array<T> {
    const byId: Map<string, T> = new Map();

    for (const row of rows) {
      if (row._id) {
        byId.set(row._id.toString().toLowerCase(), row);
      }
    }

    const ordered: Array<T> = [];

    for (const id of claimedIds) {
      const row: T | undefined = byId.get(id.toLowerCase());

      if (row) {
        ordered.push(row);
      }
    }

    return ordered;
  }

  /*
   * The sentence stored for a failure: the probe's own, bounded - or, when
   * it sent none (or only blanks), the code's title.
   */
  public static getErrorText(data: {
    errorCode: VMwareCollectionErrorCode;
    errorMessage: unknown;
  }): string | null {
    return (
      VMwareProbeCollectionStore.boundText(
        data.errorMessage,
        ColumnLength.LongText,
      ) ||
      VMwareProbeCollectionStore.boundText(
        VMwareCollectionErrorUtil.getAdvice(data.errorCode).title,
        ColumnLength.LongText,
      )
    );
  }

  public static boundText(value: unknown, maxLength: number): string | null {
    if (typeof value !== "string") {
      return null;
    }

    const trimmed: string = value.trim();

    if (!trimmed) {
      return null;
    }

    return trimmed.length > maxLength
      ? `${trimmed.substring(0, maxLength - 1)}…`
      : trimmed;
  }

  /*
   * A presented certificate as the probe reported it, held to the shape the
   * dashboard reads: a fingerprint in the canonical spelling, and bounded
   * strings. Null when the fingerprint is not one.
   */
  public static sanitizePresentedCertificate(
    value: unknown,
  ): VMwarePresentedCertificate | null {
    if (!value || typeof value !== "object") {
      return null;
    }

    const raw: Record<string, unknown> = value as Record<string, unknown>;

    const fingerprint: string | null = VMwareCertificateFingerprint.normalize(
      typeof raw["fingerprint256"] === "string"
        ? (raw["fingerprint256"] as string)
        : null,
    );

    if (!fingerprint) {
      return null;
    }

    const certificate: VMwarePresentedCertificate = {
      fingerprint256: fingerprint,
      subject:
        VMwareProbeCollectionStore.boundText(raw["subject"], MAX_TEXT_LENGTH) ||
        "",
      issuer:
        VMwareProbeCollectionStore.boundText(raw["issuer"], MAX_TEXT_LENGTH) ||
        "",
      isSelfSigned: raw["isSelfSigned"] === true,
    };

    for (const key of [
      "validFrom",
      "validTo",
      "subjectAltName",
      "verificationError",
    ] as const) {
      const text: string | null = VMwareProbeCollectionStore.boundText(
        raw[key],
        MAX_TEXT_LENGTH,
      );

      if (text) {
        certificate[key] = text;
      }
    }

    return certificate;
  }

  // A summary as the probe reported it: whole counts, bounded strings.
  public static sanitizeSummary(
    value: unknown,
  ): VMwareCollectionSummary | null {
    if (!value || typeof value !== "object") {
      return null;
    }

    const raw: Record<string, unknown> = value as Record<string, unknown>;

    const count: (key: string) => number = (key: string): number => {
      const number: number = Number(raw[key]);
      return Number.isFinite(number) && number >= 0 ? Math.floor(number) : 0;
    };

    const summary: VMwareCollectionSummary = {
      datacenterCount: count("datacenterCount"),
      clusterCount: count("clusterCount"),
      hostCount: count("hostCount"),
      vmCount: count("vmCount"),
      poweredOnVmCount: count("poweredOnVmCount"),
      templateCount: count("templateCount"),
      datastoreCount: count("datastoreCount"),
      resourcePoolCount: count("resourcePoolCount"),
      warnings: (Array.isArray(raw["warnings"]) ? raw["warnings"] : [])
        .map((warning: unknown): string | null => {
          return VMwareProbeCollectionStore.boundText(warning, MAX_TEXT_LENGTH);
        })
        .filter((warning: string | null): warning is string => {
          return warning !== null;
        })
        .slice(0, MAX_SUMMARY_WARNINGS),
    };

    for (const key of [
      "productName",
      "fullName",
      "version",
      "build",
      "apiType",
      "apiVersion",
      "instanceUuid",
    ] as const) {
      const text: string | null = VMwareProbeCollectionStore.boundText(
        raw[key],
        ColumnLength.ShortText * 2,
      );

      if (text) {
        summary[key] = text;
      }
    }

    if (raw["resourceCount"] !== undefined) {
      summary.resourceCount = count("resourceCount");
    }

    if (raw["datapointCount"] !== undefined) {
      summary.datapointCount = count("datapointCount");
    }

    return summary;
  }
}
