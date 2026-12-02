import GlobalConfig from "../../../Models/DatabaseModels/GlobalConfig";
import Project from "../../../Models/DatabaseModels/Project";
import BadDataException from "../../../Types/Exception/BadDataException";
import ObjectID from "../../../Types/ObjectID";
import {
  EffectiveTelemetryRetentionMaximum,
  GLOBAL_CONFIG_DEFAULT_TELEMETRY_RETENTION_COLUMN,
  GLOBAL_CONFIG_MAX_TELEMETRY_RETENTION_COLUMN,
  NO_TELEMETRY_RETENTION_SERVER_LIMITS,
  PROJECT_MAX_TELEMETRY_RETENTION_COLUMN,
  ProjectTelemetryRetentionLimitsAnswer,
  TelemetryRetentionServerLimits,
  getTelemetryRetentionConfigAgainstMaxProblem,
  getTelemetryRetentionDaysAgainstMaxProblem,
  getTelemetryRetentionLimitProblem,
  normalizeTelemetryRetentionLimitValue,
  readTelemetryRetentionLimitDays,
  readTelemetryRetentionServerLimits,
  resolveEffectiveTelemetryRetentionMaximum,
  resolveNewProjectTelemetryRetentionDefault,
} from "../../../Types/Telemetry/TelemetryRetentionLimits";
import GlobalConfigService from "../../Services/GlobalConfigService";
import ProjectService from "../../Services/ProjectService";
import logger from "../Logger";

/*
 * Server-wide maximum and default telemetry retention, with optional
 * per-project exceptions (issue #11838).
 *
 * Read path (ingest & retention readers): cached in-process for one minute so
 * hot ingest batches never hit Postgres, and fails open on transient DB errors.
 * Write path (services & ProjectAPI): reads fresh (failing closed on DB errors)
 * so lowering a cap takes effect on the very next save.
 */

export const TELEMETRY_RETENTION_LIMITS_CACHE_TTL_MS: number = 60 * 1000;
export const TELEMETRY_RETENTION_LIMITS_ERROR_TTL_MS: number = 5 * 1000;

interface CachedServerLimits {
  value: TelemetryRetentionServerLimits;
  expiresAt: number;
}

let serverLimitsCache: CachedServerLimits | null = null;
let serverLimitsLookup: Promise<TelemetryRetentionServerLimits> | null = null;

const isTouched: (data: Record<string, unknown>, key: string) => boolean = (
  data: Record<string, unknown>,
  key: string,
): boolean => {
  return (
    Object.prototype.hasOwnProperty.call(data, key) && data[key] !== undefined
  );
};

export const isTelemetryRetentionServerLimitTouched: (
  data: Record<string, unknown>,
) => boolean = (data: Record<string, unknown>): boolean => {
  return (
    isTouched(data, GLOBAL_CONFIG_MAX_TELEMETRY_RETENTION_COLUMN) ||
    isTouched(data, GLOBAL_CONFIG_DEFAULT_TELEMETRY_RETENTION_COLUMN)
  );
};

export const isProjectTelemetryRetentionColumnTouched: (
  data: Record<string, unknown>,
) => boolean = (data: Record<string, unknown>): boolean => {
  return (
    isTouched(data, PROJECT_MAX_TELEMETRY_RETENTION_COLUMN) ||
    isTouched(data, "defaultTelemetryRetentionInDays") ||
    isTouched(data, "telemetryRetentionConfig")
  );
};

export const isResourceTelemetryRetentionColumnTouched: (
  data: Record<string, unknown>,
) => boolean = (data: Record<string, unknown>): boolean => {
  return (
    isTouched(data, "retainTelemetryDataForDays") ||
    isTouched(data, "telemetryRetentionConfig")
  );
};

const readPositiveDaysValue: (value: unknown) => number | null = (
  value: unknown,
): number | null => {
  if (typeof value === "number") {
    return Number.isFinite(value) && value > 0 ? value : null;
  }

  if (typeof value === "string" && value.trim() !== "") {
    const parsed: number = Number(value.trim());

    return Number.isFinite(parsed) && parsed > 0 ? parsed : null;
  }

  return null;
};

export default class TelemetryRetentionLimits {
  public static clearServerCache(): void {
    serverLimitsCache = null;
    serverLimitsLookup = null;
  }

  public static async getServerLimits(
    options: {
      fresh?: boolean | undefined;
      failClosed?: boolean | undefined;
    } = {},
  ): Promise<TelemetryRetentionServerLimits> {
    if (
      !options.fresh &&
      serverLimitsCache &&
      Date.now() < serverLimitsCache.expiresAt
    ) {
      return serverLimitsCache.value;
    }

    if (!options.fresh && serverLimitsLookup) {
      return await serverLimitsLookup;
    }

    let load: Promise<TelemetryRetentionServerLimits> | null = null;
    load = (async () => {
      try {
        const config: GlobalConfig | null =
          await GlobalConfigService.findOneById({
            id: ObjectID.getZeroObjectID(),
            select: {
              maxTelemetryRetentionInDays: true,
              defaultTelemetryRetentionInDays: true,
            },
            props: {
              isRoot: true,
            },
          });

        const limits: TelemetryRetentionServerLimits = config
          ? readTelemetryRetentionServerLimits({
              maxTelemetryRetentionInDays: config.maxTelemetryRetentionInDays,
              defaultTelemetryRetentionInDays:
                config.defaultTelemetryRetentionInDays,
            })
          : NO_TELEMETRY_RETENTION_SERVER_LIMITS;

        serverLimitsCache = {
          value: limits,
          expiresAt: Date.now() + TELEMETRY_RETENTION_LIMITS_CACHE_TTL_MS,
        };

        return limits;
      } catch (err) {
        if (options.failClosed) {
          throw err;
        }

        serverLimitsCache = {
          value: NO_TELEMETRY_RETENTION_SERVER_LIMITS,
          expiresAt: Date.now() + TELEMETRY_RETENTION_LIMITS_ERROR_TTL_MS,
        };

        logger.warn(
          `Failed to load server telemetry retention limits; falling back to no server cap: ${
            err instanceof Error ? err.message : String(err)
          }`,
        );

        return NO_TELEMETRY_RETENTION_SERVER_LIMITS;
      } finally {
        if (serverLimitsLookup === load) {
          serverLimitsLookup = null;
        }
      }
    })();

    if (!options.fresh) {
      serverLimitsLookup = load;
    }

    return await load;
  }

  public static async getEffectiveProjectMax(
    projectId: ObjectID,
    options: {
      fresh?: boolean | undefined;
      failClosed?: boolean | undefined;
      hasProjectOverride?: boolean | undefined;
      projectMaxOverrideInDays?: unknown;
    } = {},
  ): Promise<ProjectTelemetryRetentionLimitsAnswer> {
    const shouldFailClosed: boolean = Boolean(
      options.failClosed ?? options.fresh,
    );
    const serverLimits: TelemetryRetentionServerLimits =
      await this.getServerLimits({
        fresh: options.fresh,
        failClosed: shouldFailClosed,
      });

    let rawProjectOverride: unknown = options.hasProjectOverride
      ? options.projectMaxOverrideInDays
      : undefined;

    if (!options.hasProjectOverride) {
      try {
        const project: Project | null = await ProjectService.findOneById({
          id: projectId,
          select: {
            maxTelemetryRetentionInDays: true,
          },
          props: {
            isRoot: true,
          },
        });
        rawProjectOverride = project?.maxTelemetryRetentionInDays ?? null;
      } catch (err) {
        if (shouldFailClosed) {
          throw err;
        }

        logger.warn(
          `Failed to load project telemetry retention exception for project ${projectId.toString()}; using server limit: ${
            err instanceof Error ? err.message : String(err)
          }`,
        );
        rawProjectOverride = null;
      }
    }

    const projectMaxOverrideInDays: number | null =
      readTelemetryRetentionLimitDays(rawProjectOverride, { allowZero: true });
    const effective: EffectiveTelemetryRetentionMaximum =
      resolveEffectiveTelemetryRetentionMaximum({
        serverMaxInDays: serverLimits.maxInDays,
        projectMaxOverrideInDays: projectMaxOverrideInDays,
      });

    return {
      effectiveMaxInDays: effective.maxInDays,
      source: effective.source,
      serverMaxInDays: serverLimits.maxInDays,
      projectMaxOverrideInDays: projectMaxOverrideInDays,
    };
  }

  public static async getNewProjectDefaultRetentionInDays(): Promise<number> {
    const serverLimits: TelemetryRetentionServerLimits =
      await this.getServerLimits({ fresh: true });

    return resolveNewProjectTelemetryRetentionDefault({
      serverDefaultInDays: serverLimits.defaultInDays,
      serverMaxInDays: serverLimits.maxInDays,
    });
  }

  public static applyProjectMaxOverrideRule(
    data: Record<string, unknown>,
  ): void {
    if (!isTouched(data, PROJECT_MAX_TELEMETRY_RETENTION_COLUMN)) {
      return;
    }

    const problem: string | null = getTelemetryRetentionLimitProblem({
      value: data[PROJECT_MAX_TELEMETRY_RETENTION_COLUMN],
      allowZero: true,
      label: "Maximum Telemetry Retention (Days)",
    });

    if (problem) {
      throw new BadDataException(problem);
    }

    data[PROJECT_MAX_TELEMETRY_RETENTION_COLUMN] =
      normalizeTelemetryRetentionLimitValue(
        data[PROJECT_MAX_TELEMETRY_RETENTION_COLUMN],
      );
  }

  public static async assertProjectTelemetryRetentionWithinLimit(data: {
    projectId?: ObjectID | undefined;
    patch: Record<string, unknown>;
  }): Promise<void> {
    const writesDefault: boolean = isTouched(
      data.patch,
      "defaultTelemetryRetentionInDays",
    );
    const writesConfig: boolean = isTouched(
      data.patch,
      "telemetryRetentionConfig",
    );

    if (!writesDefault && !writesConfig) {
      return;
    }

    let normalizedDefaultDays: number | null = null;

    if (writesDefault) {
      const rawDefault: unknown = data.patch["defaultTelemetryRetentionInDays"];

      if (rawDefault !== null && rawDefault !== "") {
        const problem: string | null = getTelemetryRetentionLimitProblem({
          value: rawDefault,
          allowZero: false,
          label: "Default Telemetry Retention (Days)",
        });

        if (problem) {
          throw new BadDataException(problem);
        }

        normalizedDefaultDays =
          normalizeTelemetryRetentionLimitValue(rawDefault);
        data.patch["defaultTelemetryRetentionInDays"] = normalizedDefaultDays;
      }
    }

    const configValue: unknown = writesConfig
      ? data.patch["telemetryRetentionConfig"]
      : null;
    const hasConfigObject: boolean =
      Boolean(configValue) &&
      typeof configValue === "object" &&
      !Array.isArray(configValue);

    if (normalizedDefaultDays === null && !hasConfigObject) {
      return;
    }

    const hasProjectOverride: boolean = isTouched(
      data.patch,
      PROJECT_MAX_TELEMETRY_RETENTION_COLUMN,
    );

    let effective: EffectiveTelemetryRetentionMaximum;

    if (data.projectId) {
      const limits: ProjectTelemetryRetentionLimitsAnswer =
        await this.getEffectiveProjectMax(data.projectId, {
          fresh: true,
          hasProjectOverride: hasProjectOverride,
          projectMaxOverrideInDays:
            data.patch[PROJECT_MAX_TELEMETRY_RETENTION_COLUMN],
        });
      effective = {
        maxInDays: limits.effectiveMaxInDays,
        source: limits.source,
      };
    } else {
      const serverLimits: TelemetryRetentionServerLimits =
        await this.getServerLimits({ fresh: true, failClosed: true });
      effective = resolveEffectiveTelemetryRetentionMaximum({
        serverMaxInDays: serverLimits.maxInDays,
        projectMaxOverrideInDays: hasProjectOverride
          ? readTelemetryRetentionLimitDays(
              data.patch[PROJECT_MAX_TELEMETRY_RETENTION_COLUMN],
              { allowZero: true },
            )
          : null,
      });
    }

    if (effective.maxInDays === null) {
      return;
    }

    if (normalizedDefaultDays !== null) {
      const defaultProblem: string | null =
        getTelemetryRetentionDaysAgainstMaxProblem({
          days: normalizedDefaultDays,
          effectiveMaxInDays: effective.maxInDays,
          maxSource: effective.source,
          label: "Default Telemetry Retention (Days)",
        });

      if (defaultProblem) {
        throw new BadDataException(defaultProblem);
      }
    }

    if (hasConfigObject) {
      const configProblem: string | null =
        getTelemetryRetentionConfigAgainstMaxProblem({
          config: configValue,
          effectiveMaxInDays: effective.maxInDays,
          maxSource: effective.source,
        });

      if (configProblem) {
        throw new BadDataException(configProblem);
      }
    }
  }

  public static async assertResourceTelemetryRetentionWithinLimit(data: {
    projectId: ObjectID;
    patch: Record<string, unknown>;
  }): Promise<void> {
    if (!isResourceTelemetryRetentionColumnTouched(data.patch)) {
      return;
    }

    const retainDays: number | null = isTouched(
      data.patch,
      "retainTelemetryDataForDays",
    )
      ? readPositiveDaysValue(data.patch["retainTelemetryDataForDays"])
      : null;

    const configValue: unknown = isTouched(
      data.patch,
      "telemetryRetentionConfig",
    )
      ? data.patch["telemetryRetentionConfig"]
      : null;
    const hasConfigObject: boolean =
      Boolean(configValue) &&
      typeof configValue === "object" &&
      !Array.isArray(configValue);

    if (retainDays === null && !hasConfigObject) {
      return;
    }

    const limits: ProjectTelemetryRetentionLimitsAnswer =
      await this.getEffectiveProjectMax(data.projectId, { fresh: true });

    if (limits.effectiveMaxInDays === null) {
      return;
    }

    if (retainDays !== null) {
      const problem: string | null = getTelemetryRetentionDaysAgainstMaxProblem(
        {
          days: retainDays,
          effectiveMaxInDays: limits.effectiveMaxInDays,
          maxSource: limits.source,
          label: "Telemetry Retention (Days)",
        },
      );

      if (problem) {
        throw new BadDataException(problem);
      }
    }

    if (hasConfigObject) {
      const problem: string | null =
        getTelemetryRetentionConfigAgainstMaxProblem({
          config: configValue,
          effectiveMaxInDays: limits.effectiveMaxInDays,
          maxSource: limits.source,
        });

      if (problem) {
        throw new BadDataException(problem);
      }
    }
  }
}
