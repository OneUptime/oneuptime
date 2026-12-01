import OldestKeyMap from "../../Utils/OldestKeyMap";
import { OnCreate, OnDelete, OnUpdate } from "../Types/Database/Hooks";
import CreateBy from "../Types/Database/CreateBy";
import Query from "../Types/Database/Query";
import QueryHelper from "../Types/Database/QueryHelper";
import Select from "../Types/Database/Select";
import UpdateBy from "../Types/Database/UpdateBy";
import ProjectScopedReferenceValidator, {
  HeldRelationIds,
  ProjectScopedRelation,
  resolveReferenceIds,
} from "../Utils/Database/ProjectScopedReferenceValidator";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import WriteOnlyCredentialChanges from "../Utils/AuditLog/WriteOnlyCredentialChanges";
import ProjectReferencesService from "./ProjectReferencesService";
import LabelService from "./LabelService";
import MonitorService from "./MonitorService";
import LIMIT_MAX, { LIMIT_PER_PROJECT } from "../../Types/Database/LimitMax";
import Dictionary from "../../Types/Dictionary";
import BadDataException from "../../Types/Exception/BadDataException";
import MonitorSecretAccess, {
  MonitorSecretAccessList,
  MonitorSecretAccessUtil,
  MonitorSecretGrantee,
} from "../../Types/Monitor/MonitorSecretAccess";
import MonitorSecretType, {
  MonitorSecretTypeUtil,
} from "../../Types/Monitor/MonitorSecretType";
import ObjectID from "../../Types/ObjectID";
import {
  TotpSecretReading,
  readTotpSecret,
  writeStoredTotpSecret,
  writeTotpSecretProblem,
} from "../../Utils/Totp/TotpSecret";
import Label from "../../Models/DatabaseModels/Label";
import Monitor from "../../Models/DatabaseModels/Monitor";
import MonitorSecret from "../../Models/DatabaseModels/MonitorSecret";

// The column the value is kept in: nobody reads it, and it is kept encrypted.
const MONITOR_SECRET_VALUE_COLUMN: string = "secretValue";

/*
 * Short-TTL (30s) in-process cache for decrypted MonitorSecret rows and
 * access-mode lookups, invalidated immediately on create/update/delete hooks
 * (#11745). Avoids re-querying and re-decrypting secrets on every /monitor/list
 * poll while keeping rotated/revoked secrets bounded across replicas.
 */
const MONITOR_SECRET_CACHE_TTL_MS: number = 30 * 1000;
const MAX_DECRYPTED_SECRET_CACHE_ENTRIES: number = 10000;
const MAX_ACCESS_INDEX_CACHE_ENTRIES: number = 20000;

interface CachedDecryptedSecret {
  secret: MonitorSecret;
  expiresAtMs: number;
}

interface CachedSecretKeys {
  secretKeys: Array<string>;
  expiresAtMs: number;
}

/*
 * Said when a write changes a secret's type without a new value, or with an
 * empty one, for the new type (issue #9760).
 */
export const TYPE_CHANGE_NEEDS_VALUE_MESSAGE: string =
  "A secret's type changes only together with a new value, because the value it holds means something else in the other type. Enter the new value along with the type.";

/*
 * Said when a one-time code secret would become Text with the setup key it
 * holds as its value: a Text secret is sent as written, so the key itself
 * would go where the code went.
 */
export const SETUP_KEY_AS_TEXT_MESSAGE: string =
  "This is the setup key the secret holds now. A Text secret is sent as written, so the key itself would be sent where the one-time code went. Enter the new text value, or keep the type One-time code (TOTP).";

export class Service extends ProjectReferencesService<MonitorSecret> {
  // Decrypted MonitorSecret cache keyed by "<projectId>:<secretId>".
  private decryptedSecretCache: OldestKeyMap<string, CachedDecryptedSecret> =
    new OldestKeyMap();
  // Project-wide AllMonitors secret keys keyed by "<projectId>".
  private allMonitorsCache: OldestKeyMap<string, CachedSecretKeys> =
    new OldestKeyMap();
  // SpecificMonitors secret keys keyed by "<projectId>:<monitorId>".
  private specificMonitorCache: OldestKeyMap<string, CachedSecretKeys> =
    new OldestKeyMap();
  // MonitorsWithLabels secret keys keyed by "<projectId>:<labelId>".
  private labelCache: OldestKeyMap<string, CachedSecretKeys> =
    new OldestKeyMap();

  public constructor() {
    super(MonitorSecret);
  }

  public clearSecretCache(): void {
    this.decryptedSecretCache.clear();
    this.allMonitorsCache.clear();
    this.specificMonitorCache.clear();
    this.labelCache.clear();
  }

  private invalidateSecretCacheForProject(
    projectId?: string | undefined,
  ): void {
    if (!projectId) {
      this.clearSecretCache();
      return;
    }

    const prefix: string = `${projectId}:`;
    this.allMonitorsCache.delete(projectId);

    for (const key of this.decryptedSecretCache.keys()) {
      if (key.startsWith(prefix)) {
        this.decryptedSecretCache.delete(key);
      }
    }

    for (const key of this.specificMonitorCache.keys()) {
      if (key.startsWith(prefix)) {
        this.specificMonitorCache.delete(key);
      }
    }

    for (const key of this.labelCache.keys()) {
      if (key.startsWith(prefix)) {
        this.labelCache.delete(key);
      }
    }
  }

  private invalidateSecretCacheBySecretIds(secretIds: Array<ObjectID>): void {
    if (secretIds.length === 0) {
      return;
    }

    const idSet: Set<string> = new Set(
      secretIds.map((id: ObjectID): string => {
        return id.toString();
      }),
    );

    const affectedProjects: Set<string> = new Set();
    let foundAll: boolean = true;

    for (const id of idSet) {
      let matchedAny: boolean = false;
      const suffix: string = `:${id}`;

      for (const key of this.decryptedSecretCache.keys()) {
        if (key.endsWith(suffix)) {
          matchedAny = true;
          const projectId: string = key.slice(0, key.length - suffix.length);
          affectedProjects.add(projectId);
        }
      }

      if (!matchedAny) {
        foundAll = false;
        break;
      }
    }

    if (!foundAll) {
      this.clearSecretCache();
      return;
    }

    for (const projectId of affectedProjects) {
      this.invalidateSecretCacheForProject(projectId);
    }
  }

  private setBoundedCache<T extends { expiresAtMs: number }>(
    map: OldestKeyMap<string, T>,
    key: string,
    value: T,
    maxSize: number,
    nowMs: number,
  ): void {
    if (!map.has(key) && map.size >= maxSize) {
      for (const [entryKey, entry] of map) {
        if (nowMs >= entry.expiresAtMs) {
          map.delete(entryKey);
        }
      }

      if (map.size >= maxSize) {
        const oldestKey: string | undefined = map.oldestKey();
        if (oldestKey !== undefined) {
          map.delete(oldestKey);
        }
      }
    }

    map.set(key, value);
  }

  private cacheDecryptedSecret(
    secret: MonitorSecret,
    nowMs: number,
    expiresAtMs: number,
  ): string | null {
    const projectId: string | undefined = secret.projectId?.toString();
    const secretId: string | undefined = secret.id?.toString();

    if (!projectId || !secretId) {
      return null;
    }

    const secretKey: string = `${projectId}:${secretId}`;
    this.setBoundedCache(
      this.decryptedSecretCache,
      secretKey,
      { secret, expiresAtMs },
      MAX_DECRYPTED_SECRET_CACHE_ENTRIES,
      nowMs,
    );

    return secretKey;
  }

  private getCachedDecryptedSecret(
    secretKey: string,
    nowMs: number,
  ): MonitorSecret | null {
    const entry: CachedDecryptedSecret | undefined =
      this.decryptedSecretCache.get(secretKey);

    if (!entry) {
      return null;
    }

    if (nowMs >= entry.expiresAtMs) {
      this.decryptedSecretCache.delete(secretKey);
      return null;
    }

    return entry.secret;
  }

  private getCachedSecretKeys(
    cache: Map<string, CachedSecretKeys>,
    key: string,
    nowMs: number,
  ): Array<string> | null {
    const entry: CachedSecretKeys | undefined = cache.get(key);

    if (!entry) {
      return null;
    }

    if (nowMs >= entry.expiresAtMs) {
      cache.delete(key);
      return null;
    }

    for (const secretKey of entry.secretKeys) {
      if (!this.getCachedDecryptedSecret(secretKey, nowMs)) {
        cache.delete(key);
        return null;
      }
    }

    return entry.secretKeys;
  }

  @CaptureSpan()
  protected override async onCreateSuccess(
    onCreate: OnCreate<MonitorSecret>,
    createdItem: MonitorSecret,
  ): Promise<MonitorSecret> {
    const projectId: string | undefined =
      createdItem.projectId?.toString() ||
      onCreate.createBy.props.tenantId?.toString() ||
      onCreate.createBy.data.projectId?.toString();

    this.invalidateSecretCacheForProject(projectId);

    return createdItem;
  }

  @CaptureSpan()
  protected override async onUpdateSuccess(
    onUpdate: OnUpdate<MonitorSecret>,
    updatedItemIds: Array<ObjectID>,
  ): Promise<OnUpdate<MonitorSecret>> {
    const tenantId: string | undefined =
      onUpdate.updateBy.props.tenantId?.toString();

    if (tenantId) {
      this.invalidateSecretCacheForProject(tenantId);
    } else if (updatedItemIds.length > 0) {
      this.invalidateSecretCacheBySecretIds(updatedItemIds);
    } else {
      this.clearSecretCache();
    }

    return onUpdate;
  }

  @CaptureSpan()
  protected override async onDeleteSuccess(
    onDelete: OnDelete<MonitorSecret>,
    itemIdsBeforeDelete: Array<ObjectID>,
  ): Promise<OnDelete<MonitorSecret>> {
    const tenantId: string | undefined =
      onDelete.deleteBy.props.tenantId?.toString();

    if (tenantId) {
      this.invalidateSecretCacheForProject(tenantId);
    } else if (itemIdsBeforeDelete.length > 0) {
      this.invalidateSecretCacheBySecretIds(itemIdsBeforeDelete);
    } else {
      this.clearSecretCache();
    }

    return onDelete;
  }

  /*
   * The monitors and labels a secret is shared with are checked by this
   * service's own hooks below, with ProjectScopedReferenceValidator and its
   * own words.
   */
  protected override getListsCheckedByService(): Array<string> {
    return ["monitors", "labels"];
  }

  /*
   * A new secret always gets a mode: the one asked for, or Specific Monitors,
   * which is what the column defaults to and what a client that predates the
   * column means. Nothing is stored yet, so a list the mode will never read is
   * dropped rather than written.
   */
  @CaptureSpan()
  protected override async onBeforeCreate(
    createBy: CreateBy<MonitorSecret>,
  ): Promise<OnCreate<MonitorSecret>> {
    await super.onBeforeCreate(createBy);

    /*
     * A new secret always gets a type: the one asked for, or Text, which is
     * what the column defaults to and what a client that predates the
     * column means. A one-time code secret's value must be a setup key or
     * an otpauth://totp link the probe can make codes from, and is stored
     * in one canonical form (issue #9703).
     */
    const requestedType: unknown = createBy.data.secretType;

    const secretType: MonitorSecretType =
      requestedType === undefined || requestedType === null
        ? MonitorSecretTypeUtil.DEFAULT_TYPE
        : this.readSecretType(requestedType);

    createBy.data.secretType = secretType;

    if (secretType === MonitorSecretType.TOTP) {
      createBy.data.secretValue = this.readTotpSecretValue(
        createBy.data.secretValue,
      );
    }

    const requested: unknown = createBy.data.monitorAccess;

    const access: MonitorSecretAccess =
      requested === undefined || requested === null
        ? MonitorSecretAccessUtil.DEFAULT_ACCESS
        : this.readMonitorAccess(requested);

    createBy.data.monitorAccess = access;

    for (const list of MonitorSecretAccessUtil.getListsUnusedBy(access)) {
      (createBy.data as unknown as Dictionary<unknown>)[list] = undefined;
    }

    await ProjectScopedReferenceValidator.validateReferencesBelongToProject({
      projectId: createBy.props.tenantId || createBy.data.projectId,
      subject: "monitor secret",
      references: ProjectScopedReferenceValidator.getRelationReferences({
        payload: createBy.data,
        relations: this.getProjectScopedRelations(),
      }),
    });

    return { createBy, carryForward: null };
  }

  /*
   * Writing the mode empties the lists it does not read, so a secret never
   * keeps an old list around that a later switch back would quietly bring
   * into force again. A write without the mode leaves the lists alone: the
   * "Update Secret Value" button, a rename, or an API client that sets a list
   * first and flips the mode in a second request.
   */
  @CaptureSpan()
  protected override async onBeforeUpdate(
    updateBy: UpdateBy<MonitorSecret>,
  ): Promise<OnUpdate<MonitorSecret>> {
    await super.onBeforeUpdate(updateBy);

    const data: Dictionary<unknown> = updateBy.data as Dictionary<unknown>;

    /*
     * The value is nobody's to read, so the audit log leaves it out of
     * every entry: a value replaced is recorded as changed - by whom, and
     * when - and never with either value (WriteOnlyCredentialChanges).
     */
    WriteOnlyCredentialChanges.recordInAuditLog(updateBy, [
      MONITOR_SECRET_VALUE_COLUMN,
    ]);

    if (data["secretType"] !== undefined) {
      await this.readTypeChange(updateBy, data);
    } else if (data["secretValue"] !== undefined) {
      /*
       * A new value for a one-time code secret is read as a setup key or
       * an otpauth://totp link, as one is on create - Update Secret Value
       * sends the value alone when the type stays, so the type is the
       * stored one.
       */
      const rows: Array<MonitorSecret> = await this.findRowsAndHoldUpdateToThem(
        updateBy,
        {
          _id: true,
          secretType: true,
        },
      );

      const totpRows: Array<MonitorSecret> = rows.filter(
        (row: MonitorSecret): boolean => {
          return MonitorSecretTypeUtil.isTotp(row.secretType);
        },
      );

      if (totpRows.length > 0) {
        if (totpRows.length !== rows.length) {
          throw new BadDataException(
            "This update gives one value to one-time code (TOTP) secrets and other secrets together. Update the one-time code secrets on their own.",
          );
        }

        data["secretValue"] = this.readTotpSecretValue(data["secretValue"]);
      }
    }

    if (data["monitorAccess"] !== undefined) {
      const access: MonitorSecretAccess = this.readMonitorAccess(
        data["monitorAccess"],
      );

      data["monitorAccess"] = access;

      for (const list of MonitorSecretAccessUtil.getListsUnusedBy(access)) {
        data[list] = [];
      }
    }

    // An empty list only removes rows and needs no check.
    const relations: Array<ProjectScopedRelation> =
      this.getProjectScopedRelations().filter(
        (relation: ProjectScopedRelation): boolean => {
          return resolveReferenceIds(data[relation.column]).length > 0;
        },
      );

    if (relations.length === 0) {
      return { updateBy, carryForward: null };
    }

    /*
     * The project of every secret the update writes: the request's
     * project for a teammate, whose update is kept to it, and each
     * secret's own project for OneUptime and a master admin
     * (findProjectsToCheckUpdateIn).
     */
    const projectIds: Array<ObjectID> =
      await this.findProjectsToCheckUpdateIn(updateBy);

    // See ProjectScopedReferenceValidator.getRelationReferences.
    const heldIds: HeldRelationIds =
      await ProjectScopedReferenceValidator.getHeldRelationIds({
        service: this,
        updateBy: updateBy,
        columns: relations.map((relation: ProjectScopedRelation): string => {
          return relation.column;
        }),
      });

    for (const projectId of projectIds) {
      await ProjectScopedReferenceValidator.validateReferencesBelongToProject({
        projectId: projectId,
        subject: "monitor secret",
        references: ProjectScopedReferenceValidator.getRelationReferences({
          payload: updateBy.data,
          relations: relations,
          projectId: projectId,
          heldIds: heldIds,
        }),
      });
    }

    return { updateBy, carryForward: null };
  }

  /*
   * Every secret each of these monitors may use, keyed by monitor id. Monitors
   * that may use none have no entry.
   *
   * Built for the probe's fetch cycle, which resolves a whole batch of
   * monitors at once, so the number of queries does not grow with the batch:
   * one for the monitors, then one per access mode (the label query only when
   * a monitor in the batch carries a label).
   *
   * The monitors' project and labels are read here rather than taken from the
   * caller: they are what decides access, and a caller holding a half-selected
   * monitor must not be able to widen it.
   */
  @CaptureSpan()
  public async getSecretsForMonitors(data: {
    monitorIds: Array<ObjectID>;
    /*
     * Resolve only for monitors in this project. A monitor test names its
     * monitor by id, and nothing checks that id against the test's own
     * project when the test is written - without this, a test written in one
     * project could run with another project's secrets.
     */
    projectId?: ObjectID | undefined;
  }): Promise<Map<string, Array<MonitorSecret>>> {
    const secretsByMonitorId: Map<string, Array<MonitorSecret>> = new Map();

    if (data.monitorIds.length === 0) {
      return secretsByMonitorId;
    }

    const monitorQuery: Query<Monitor> = {
      _id: QueryHelper.any(data.monitorIds),
    };

    if (data.projectId) {
      monitorQuery.projectId = data.projectId;
    }

    const monitors: Array<Monitor> = await MonitorService.findBy({
      query: monitorQuery,
      select: {
        _id: true,
        projectId: true,
        labels: {
          _id: true,
        },
      },
      limit: LIMIT_MAX,
      skip: 0,
      props: {
        isRoot: true,
      },
    });

    const grantees: Array<MonitorSecretGrantee> = [];
    const projectIds: Map<string, ObjectID> = new Map();
    const labelIds: Map<string, ObjectID> = new Map();

    for (const monitor of monitors) {
      if (!monitor.id || !monitor.projectId) {
        continue;
      }

      const monitorLabelIds: Array<string> = [];

      for (const label of monitor.labels || []) {
        if (label.id) {
          monitorLabelIds.push(label.id.toString());
          labelIds.set(label.id.toString(), label.id);
        }
      }

      projectIds.set(monitor.projectId.toString(), monitor.projectId);

      grantees.push({
        monitorId: monitor.id.toString(),
        projectId: monitor.projectId.toString(),
        labelIds: monitorLabelIds,
      });
    }

    if (grantees.length === 0) {
      return secretsByMonitorId;
    }

    const nowMs: number = Date.now();
    const expiresAtMs: number = nowMs + MONITOR_SECRET_CACHE_TTL_MS;

    // Identify cache misses for each access mode so warm batches skip DB queries.
    const missingAllProjectIds: Map<string, ObjectID> = new Map();
    const missingSpecificProjectIds: Map<string, ObjectID> = new Map();
    const missingSpecificMonitorIds: Map<string, ObjectID> = new Map();
    const missingSpecificKeys: Array<string> = [];
    const missingLabelProjectIds: Map<string, ObjectID> = new Map();
    const missingLabelIds: Map<string, ObjectID> = new Map();
    const missingLabelKeys: Array<string> = [];
    const seenMissingLabelKeys: Set<string> = new Set();

    for (const [projectIdStr, projectIdObj] of projectIds.entries()) {
      if (
        !this.getCachedSecretKeys(this.allMonitorsCache, projectIdStr, nowMs)
      ) {
        missingAllProjectIds.set(projectIdStr, projectIdObj);
      }
    }

    for (const grantee of grantees) {
      const projectIdStr: string = grantee.projectId!;
      const monitorIdStr: string = grantee.monitorId!;
      const specificKey: string = `${projectIdStr}:${monitorIdStr}`;

      if (
        !this.getCachedSecretKeys(this.specificMonitorCache, specificKey, nowMs)
      ) {
        missingSpecificKeys.push(specificKey);
        missingSpecificProjectIds.set(
          projectIdStr,
          projectIds.get(projectIdStr)!,
        );
        missingSpecificMonitorIds.set(monitorIdStr, new ObjectID(monitorIdStr));
      }

      for (const labelIdStr of grantee.labelIds) {
        const labelKey: string = `${projectIdStr}:${labelIdStr}`;
        if (
          !seenMissingLabelKeys.has(labelKey) &&
          !this.getCachedSecretKeys(this.labelCache, labelKey, nowMs)
        ) {
          seenMissingLabelKeys.add(labelKey);
          missingLabelKeys.push(labelKey);
          missingLabelProjectIds.set(
            projectIdStr,
            projectIds.get(projectIdStr)!,
          );
          missingLabelIds.set(labelIdStr, labelIds.get(labelIdStr)!);
        }
      }
    }

    /*
     * One query per access mode (only for uncached keys), paginated so a
     * multi-tenant global-probe batch never silently truncates at
     * LIMIT_PER_PROJECT (#11745).
     */
    const allQueryPromise: Promise<Array<MonitorSecret>> =
      missingAllProjectIds.size > 0
        ? this.findSecretsForAccess({
            projectIds: Array.from(missingAllProjectIds.values()),
            access: MonitorSecretAccess.AllMonitors,
          })
        : Promise.resolve([]);

    const specificQueryPromise: Promise<Array<MonitorSecret>> =
      missingSpecificMonitorIds.size > 0
        ? this.findSecretsForAccess({
            projectIds: Array.from(missingSpecificProjectIds.values()),
            access: MonitorSecretAccess.SpecificMonitors,
            list: "monitors",
            listIds: Array.from(missingSpecificMonitorIds.values()),
          })
        : Promise.resolve([]);

    const labelQueryPromise: Promise<Array<MonitorSecret>> =
      missingLabelIds.size > 0
        ? this.findSecretsForAccess({
            projectIds: Array.from(missingLabelProjectIds.values()),
            access: MonitorSecretAccess.MonitorsWithLabels,
            list: "labels",
            listIds: Array.from(missingLabelIds.values()),
          })
        : Promise.resolve([]);

    const [fetchedAllSecrets, fetchedSpecificSecrets, fetchedLabelSecrets]: [
      Array<MonitorSecret>,
      Array<MonitorSecret>,
      Array<MonitorSecret>,
    ] = await Promise.all([
      allQueryPromise,
      specificQueryPromise,
      labelQueryPromise,
    ]);

    // Index fetched rows in O(S) and populate caches.
    if (missingAllProjectIds.size > 0) {
      const allByProject: Map<string, Array<string>> = new Map();

      for (const projectIdStr of missingAllProjectIds.keys()) {
        allByProject.set(projectIdStr, []);
      }

      for (const secret of fetchedAllSecrets) {
        if (secret.monitorAccess !== MonitorSecretAccess.AllMonitors) {
          continue;
        }
        const projectIdStr: string | undefined = secret.projectId?.toString();
        if (!projectIdStr || !allByProject.has(projectIdStr)) {
          continue;
        }
        const secretKey: string | null = this.cacheDecryptedSecret(
          secret,
          nowMs,
          expiresAtMs,
        );
        if (secretKey) {
          allByProject.get(projectIdStr)!.push(secretKey);
        }
      }

      for (const [projectIdStr, secretKeys] of allByProject.entries()) {
        this.setBoundedCache(
          this.allMonitorsCache,
          projectIdStr,
          { secretKeys, expiresAtMs },
          MAX_ACCESS_INDEX_CACHE_ENTRIES,
          nowMs,
        );
      }
    }

    if (missingSpecificKeys.length > 0) {
      const specificByKey: Map<string, Array<string>> = new Map();

      for (const specificKey of missingSpecificKeys) {
        specificByKey.set(specificKey, []);
      }

      for (const secret of fetchedSpecificSecrets) {
        if (secret.monitorAccess !== MonitorSecretAccess.SpecificMonitors) {
          continue;
        }
        const projectIdStr: string | undefined = secret.projectId?.toString();
        if (!projectIdStr) {
          continue;
        }
        const secretKey: string | null = this.cacheDecryptedSecret(
          secret,
          nowMs,
          expiresAtMs,
        );
        if (!secretKey) {
          continue;
        }
        for (const monitorIdStr of this.getIds(secret.monitors)) {
          const bucket: Array<string> | undefined = specificByKey.get(
            `${projectIdStr}:${monitorIdStr}`,
          );
          if (bucket) {
            bucket.push(secretKey);
          }
        }
      }

      for (const [specificKey, secretKeys] of specificByKey.entries()) {
        this.setBoundedCache(
          this.specificMonitorCache,
          specificKey,
          { secretKeys, expiresAtMs },
          MAX_ACCESS_INDEX_CACHE_ENTRIES,
          nowMs,
        );
      }
    }

    if (missingLabelKeys.length > 0) {
      const labelByKey: Map<string, Array<string>> = new Map();

      for (const labelKey of missingLabelKeys) {
        labelByKey.set(labelKey, []);
      }

      for (const secret of fetchedLabelSecrets) {
        if (secret.monitorAccess !== MonitorSecretAccess.MonitorsWithLabels) {
          continue;
        }
        const projectIdStr: string | undefined = secret.projectId?.toString();
        if (!projectIdStr) {
          continue;
        }
        const secretKey: string | null = this.cacheDecryptedSecret(
          secret,
          nowMs,
          expiresAtMs,
        );
        if (!secretKey) {
          continue;
        }
        for (const labelIdStr of this.getIds(secret.labels)) {
          const bucket: Array<string> | undefined = labelByKey.get(
            `${projectIdStr}:${labelIdStr}`,
          );
          if (bucket) {
            bucket.push(secretKey);
          }
        }
      }

      for (const [labelKey, secretKeys] of labelByKey.entries()) {
        this.setBoundedCache(
          this.labelCache,
          labelKey,
          { secretKeys, expiresAtMs },
          MAX_ACCESS_INDEX_CACHE_ENTRIES,
          nowMs,
        );
      }
    }

    // Resolve each grantee in O(1) map lookups instead of O(grantees * secrets).
    for (const grantee of grantees) {
      const projectIdStr: string = grantee.projectId!;
      const monitorIdStr: string = grantee.monitorId!;
      const seenSecretKeys: Set<string> = new Set();
      const usable: Array<MonitorSecret> = [];

      const collectFromKeys: (keys: Array<string> | null) => void = (
        keys: Array<string> | null,
      ): void => {
        if (!keys) {
          return;
        }
        for (const secretKey of keys) {
          if (seenSecretKeys.has(secretKey)) {
            continue;
          }
          const secret: MonitorSecret | null = this.getCachedDecryptedSecret(
            secretKey,
            nowMs,
          );
          if (secret && secret.projectId?.toString() === projectIdStr) {
            seenSecretKeys.add(secretKey);
            usable.push(secret);
          }
        }
      };

      collectFromKeys(
        this.getCachedSecretKeys(this.allMonitorsCache, projectIdStr, nowMs),
      );
      collectFromKeys(
        this.getCachedSecretKeys(
          this.specificMonitorCache,
          `${projectIdStr}:${monitorIdStr}`,
          nowMs,
        ),
      );

      for (const labelIdStr of grantee.labelIds) {
        collectFromKeys(
          this.getCachedSecretKeys(
            this.labelCache,
            `${projectIdStr}:${labelIdStr}`,
            nowMs,
          ),
        );
      }

      if (usable.length > 0) {
        secretsByMonitorId.set(monitorIdStr, this.sortByName(usable));
      }
    }

    return secretsByMonitorId;
  }

  /*
   * The secrets a monitor that is not saved yet may use: a test run from the
   * Create Monitor form. It belongs to the project, so the secrets every
   * monitor in the project may use apply; it is nobody's listed monitor and
   * carries no labels yet, so nothing else does.
   */
  @CaptureSpan()
  public async getSecretsForUnsavedMonitor(data: {
    projectId: ObjectID;
  }): Promise<Array<MonitorSecret>> {
    const projectIdStr: string = data.projectId.toString();
    const nowMs: number = Date.now();
    const cachedKeys: Array<string> | null = this.getCachedSecretKeys(
      this.allMonitorsCache,
      projectIdStr,
      nowMs,
    );

    if (cachedKeys !== null) {
      const cachedSecrets: Array<MonitorSecret> = [];
      for (const secretKey of cachedKeys) {
        const secret: MonitorSecret | null = this.getCachedDecryptedSecret(
          secretKey,
          nowMs,
        );
        if (secret && secret.projectId?.toString() === projectIdStr) {
          cachedSecrets.push(secret);
        }
      }

      return this.sortByName(cachedSecrets);
    }

    const secrets: Array<MonitorSecret> = await this.findSecretsForAccess({
      projectIds: [data.projectId],
      access: MonitorSecretAccess.AllMonitors,
    });

    const expiresAtMs: number = nowMs + MONITOR_SECRET_CACHE_TTL_MS;
    const matchedSecrets: Array<MonitorSecret> = [];
    const secretKeys: Array<string> = [];

    for (const secret of secrets) {
      const allowed: boolean = MonitorSecretAccessUtil.canMonitorUseSecret({
        secret: {
          projectId: secret.projectId?.toString(),
          monitorAccess: secret.monitorAccess,
          monitorIds: [],
          labelIds: [],
        },
        monitor: {
          monitorId: undefined,
          projectId: projectIdStr,
          labelIds: [],
        },
      });

      if (!allowed) {
        continue;
      }

      matchedSecrets.push(secret);
      const secretKey: string | null = this.cacheDecryptedSecret(
        secret,
        nowMs,
        expiresAtMs,
      );
      if (secretKey) {
        secretKeys.push(secretKey);
      }
    }

    this.setBoundedCache(
      this.allMonitorsCache,
      projectIdStr,
      { secretKeys, expiresAtMs },
      MAX_ACCESS_INDEX_CACHE_ENTRIES,
      nowMs,
    );

    return this.sortByName(matchedSecrets);
  }

  private async findSecretsForAccess(data: {
    projectIds: Array<ObjectID>;
    access: MonitorSecretAccess;
    list?: MonitorSecretAccessList | undefined;
    listIds?: Array<ObjectID> | undefined;
  }): Promise<Array<MonitorSecret>> {
    const query: Query<MonitorSecret> = {
      projectId: QueryHelper.any(data.projectIds),
      monitorAccess: data.access,
    };

    const select: Select<MonitorSecret> = {
      _id: true,
      name: true,
      secretValue: true,
      secretType: true,
      projectId: true,
      monitorAccess: true,
    };

    if (data.list) {
      (query as Dictionary<unknown>)[data.list] = QueryHelper.inRelationArray(
        data.listIds || [],
      );
      (select as Dictionary<unknown>)[data.list] = {
        _id: true,
      };
    }

    const results: Array<MonitorSecret> = [];
    const seenIds: Set<string> = new Set();
    let skip: number = 0;

    /*
     * Paginate when a multi-tenant batch returns a full LIMIT_PER_PROJECT page
     * so global-probe batches spanning many projects never silently truncate.
     */
    while (true) {
      const page: Array<MonitorSecret> = await this.findBy({
        query: query,
        select: select,
        limit: LIMIT_PER_PROJECT,
        skip: skip,
        props: {
          isRoot: true,
        },
      });

      let addedThisPage: number = 0;

      for (const secret of page) {
        const idStr: string | undefined = secret.id?.toString();

        if (idStr) {
          if (seenIds.has(idStr)) {
            continue;
          }
          seenIds.add(idStr);
        }

        results.push(secret);
        addedThisPage++;
      }

      if (page.length < LIMIT_PER_PROJECT || addedThisPage === 0) {
        break;
      }

      skip += page.length;
    }

    return results;
  }

  /*
   * A secret's type changes only together with a new value, read for the
   * new type (issue #9760). The value a secret holds means something else
   * in the other type, so the one it held is never read as the new type: a
   * Text secret's password is never made into codes, and a setup key is
   * never filled into a monitor as text, where a check's log could show it.
   * Both are written in the one statement, so no check ever reads the new
   * type with the old value: a monitor that uses the secret takes the new
   * type at its next check, when the server fills its secrets in again.
   *
   * The value is read as it is on create: for One-time code, a setup key or
   * an otpauth://totp link, stored canonically; for Text, any value but an
   * empty one - and never the setup key the secret holds now, which as text
   * would be sent where the code went.
   */
  private async readTypeChange(
    updateBy: UpdateBy<MonitorSecret>,
    data: Dictionary<unknown>,
  ): Promise<void> {
    const secretType: MonitorSecretType = this.readSecretType(
      data["secretType"],
    );

    data["secretType"] = secretType;

    const value: unknown = data["secretValue"];

    if (value === undefined) {
      throw new BadDataException(TYPE_CHANGE_NEEDS_VALUE_MESSAGE);
    }

    if (secretType === MonitorSecretType.TOTP) {
      data["secretValue"] = this.readTotpSecretValue(value);
      return;
    }

    if (typeof value !== "string" || !value.trim()) {
      throw new BadDataException(TYPE_CHANGE_NEEDS_VALUE_MESSAGE);
    }

    const asSetupKey: TotpSecretReading = readTotpSecret(value);

    if (!asSetupKey.parameters) {
      return;
    }

    const rows: Array<MonitorSecret> = await this.findRowsAndHoldUpdateToThem(
      updateBy,
      {
        _id: true,
        secretType: true,
        secretValue: true,
      },
    );

    for (const row of rows) {
      if (!MonitorSecretTypeUtil.isTotp(row.secretType)) {
        continue;
      }

      const held: TotpSecretReading = readTotpSecret(row.secretValue);

      if (held.parameters?.secret === asSetupKey.parameters.secret) {
        throw new BadDataException(SETUP_KEY_AS_TEXT_MESSAGE);
      }
    }
  }

  private readSecretType(value: unknown): MonitorSecretType {
    if (MonitorSecretTypeUtil.isValid(value)) {
      return value;
    }

    throw new BadDataException(
      `Secret type must be one of: ${MonitorSecretTypeUtil.ALL_TYPES.join(", ")}.`,
    );
  }

  /*
   * A one-time code secret's value as it is stored: the setup key or link
   * read, and written back in the one form the probe reads
   * (writeStoredTotpSecret) - or the reason it cannot be, in a sentence.
   */
  private readTotpSecretValue(value: unknown): string {
    const reading: TotpSecretReading = readTotpSecret(value);

    if (reading.problem) {
      throw new BadDataException(writeTotpSecretProblem(reading.problem));
    }

    return writeStoredTotpSecret(reading.parameters);
  }

  private readMonitorAccess(value: unknown): MonitorSecretAccess {
    if (MonitorSecretAccessUtil.isValid(value)) {
      return value;
    }

    throw new BadDataException(
      `Monitor access must be one of: ${MonitorSecretAccessUtil.ALL_ACCESS_MODES.join(", ")}.`,
    );
  }

  private getIds(items: Array<Monitor | Label> | undefined): Array<string> {
    const ids: Array<string> = [];

    for (const item of items || []) {
      if (item.id) {
        ids.push(item.id.toString());
      }
    }

    return ids;
  }

  private sortByName(secrets: Array<MonitorSecret>): Array<MonitorSecret> {
    return [...secrets].sort((a: MonitorSecret, b: MonitorSecret): number => {
      return (a.name || "").localeCompare(b.name || "");
    });
  }

  /*
   * The two lists whose ids must belong to the secret's project. Built per
   * call rather than at module load: these services sit in an import graph
   * that loops back to this one, and a module-level table would capture
   * whichever of them had not finished loading yet as undefined.
   */
  private getProjectScopedRelations(): Array<ProjectScopedRelation> {
    return [
      {
        column: "monitors",
        modelName: "Monitor",
        service: MonitorService,
      },
      {
        column: "labels",
        modelName: "Label",
        service: LabelService,
      },
    ];
  }
}

export default new Service();
