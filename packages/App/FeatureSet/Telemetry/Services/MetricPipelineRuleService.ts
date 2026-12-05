import MetricPipelineRule from "Common/Models/DatabaseModels/MetricPipelineRule";
import DatabaseService from "Common/Server/Services/DatabaseService";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import LIMIT_MAX from "Common/Types/Database/LimitMax";
import ObjectID from "Common/Types/ObjectID";
import ConfiguredProjects from "../Utils/ConfiguredProjects";
import PipelineCache from "../Utils/PipelineCache";
import { TelemetryConfigKind } from "Common/Server/Utils/Telemetry/TelemetryConfigVersions";
import MetricPipelineEngine, {
  MutableMetricRow,
} from "Common/Server/Utils/Telemetry/MetricPipelineEngine";
import { clearLinearRegExpCache } from "Common/Utils/LinearRegExp/PatternCache";

export interface MetricRulesForProject {
  projectRules: Array<MetricPipelineRule>;
  rulesByServiceId: Map<string, Array<MetricPipelineRule>>;
}

const CACHE_TTL_MS: number = 60 * 1000; // 60 seconds
const MAX_CACHED_PROJECTS: number = 10_000;

/*
 * A project's, kept until a write of them says they changed, on any
 * server (TelemetryConfigVersions, #12534) - a minute while that cannot
 * be known: loads that overlap share one read
 * (PipelineCache). Only a project with an enabled row is read at all
 * (ConfiguredProjects, #12281): any other has none. A read again that
 * fails answers what the last one found (#12532).
 */
const ruleCache: PipelineCache<MetricRulesForProject> =
  new PipelineCache<MetricRulesForProject>(
    MAX_CACHED_PROJECTS,
    CACHE_TTL_MS,
    "metric pipeline rules",
    TelemetryConfigKind.MetricPipelineRules,
  );

const configuredProjects: ConfiguredProjects = new ConfiguredProjects({
  modelType: MetricPipelineRule,
  what: "metric pipeline rules",
  kind: TelemetryConfigKind.MetricPipelineRules,
});

export default class MetricPipelineRuleService {
  public static async loadRules(
    projectId: ObjectID,
  ): Promise<MetricRulesForProject> {
    if (!(await configuredProjects.mayHave(projectId))) {
      // Its last read is not answered once it has some again (#12532).
      ruleCache.forget(projectId.toString());
      return { projectRules: [], rulesByServiceId: new Map() };
    }

    return ruleCache.getOrLoad(projectId.toString(), () => {
      return MetricPipelineRuleService.loadRulesFromDatabase(projectId);
    });
  }

  private static async loadRulesFromDatabase(
    projectId: ObjectID,
  ): Promise<MetricRulesForProject> {
    const service: DatabaseService<MetricPipelineRule> =
      new DatabaseService<MetricPipelineRule>(MetricPipelineRule);

    const rows: Array<MetricPipelineRule> = await service.findBy({
      query: {
        projectId: projectId,
        isEnabled: true,
      },
      skip: 0,
      limit: LIMIT_MAX,
      sort: {
        sortOrder: SortOrder.Ascending,
      },
      select: {
        _id: true,
        serviceId: true,
        ruleType: true,
        filterCondition: true,
        filters: true,
        renameFromKey: true,
        renameToKey: true,
        addAttributeKey: true,
        addAttributeValue: true,
        redactReplacement: true,
        samplePercentage: true,
        sortOrder: true,
      },
      props: { isRoot: true },
    });

    const projectRules: Array<MetricPipelineRule> = [];
    const rulesByServiceId: Map<string, Array<MetricPipelineRule>> = new Map();

    for (const rule of rows) {
      if (rule.serviceId) {
        const key: string = rule.serviceId.toString();
        const bucket: Array<MetricPipelineRule> =
          rulesByServiceId.get(key) ?? [];
        bucket.push(rule);
        rulesByServiceId.set(key, bucket);
      } else {
        projectRules.push(rule);
      }
    }

    const result: MetricRulesForProject = { projectRules, rulesByServiceId };
    return result;
  }

  /*
   * Returns a mutated row, or null if the row should be dropped.
   *
   * Evaluation order: service-scoped rules first (may drop via Drop/Filter/Sample),
   * then project-wide rules on whatever survives - as the one engine for
   * metrics runs them (Common/Server/Utils/Telemetry/MetricPipelineEngine,
   * which Data Security's proof of a metric rule runs too, #10753).
   */
  public static applyRules(
    row: MutableMetricRow,
    serviceId: ObjectID | undefined,
    rules: MetricRulesForProject,
  ): MutableMetricRow | null {
    const serviceKey: string | undefined = serviceId?.toString();
    const serviceRules: Array<MetricPipelineRule> = serviceKey
      ? rules.rulesByServiceId.get(serviceKey) ?? []
      : [];

    return MetricPipelineEngine.applyRules(
      row,
      serviceRules,
      rules.projectRules,
    );
  }

  // Testing helper — clears the in-memory caches.
  public static clearCache(): void {
    ruleCache.clear();
    // Which projects have rules too, so the next load reads them again.
    configuredProjects.clear();
    MetricPipelineEngine.clearWarnedPatterns();
    // The compiled patterns too, so a pattern is compiled again.
    clearLinearRegExpCache();
  }
}
