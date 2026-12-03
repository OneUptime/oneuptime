import LogScrubRule from "Common/Models/DatabaseModels/LogScrubRule";
import DatabaseService from "Common/Server/Services/DatabaseService";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import LIMIT_MAX from "Common/Types/Database/LimitMax";
import ObjectID from "Common/Types/ObjectID";
import { JSONObject } from "Common/Types/JSON";
import ConfiguredProjects from "../Utils/ConfiguredProjects";
import PipelineCache from "../Utils/PipelineCache";
import { TelemetryConfigKind } from "Common/Server/Utils/Telemetry/TelemetryConfigVersions";
import { ScrubRulesUnreadableError } from "../Utils/ScrubRulesUnreadable";
import { ScrubHashedAddressRecorder } from "Common/Server/Utils/Telemetry/ScrubAction";
import {
  compileScrubRule,
  CompiledScrubRule,
  getScrubRuleRegex,
} from "Common/Server/Utils/Telemetry/ScrubEngine/CompiledScrubRule";
import { ScrubRegExp } from "Common/Types/Telemetry/ScrubRule";
import LogScrubEngine, {
  LogScrubOptions,
} from "Common/Server/Utils/Telemetry/ScrubEngine/LogScrubEngine";

/*
 * A PROJECT'S LOG SCRUB RULES, AS INGEST RUNS THEM.
 *
 * Loads each project's enabled rules in their order, compiles them once and
 * keeps them until a write of them says they changed (#12534), then
 * hands each log row to the one log engine
 * (Common/Server/Utils/Telemetry/ScrubEngine/LogScrubEngine) - the code
 * Data Security's proof of a rule runs too (#10366), so a rule proven on a
 * finding's records is the rule ingest runs. The engine holds what a rule
 * does: built-in and custom patterns, the IP Address pattern (#10393),
 * Sensitive Attribute Keys - whose denylist is written once, in Common
 * (SCRUB_RULE_SENSITIVE_KEY_REGEX) - Named Attributes and the attributes a
 * pattern reads (#10366), and the count of the values each rule changes.
 */

type CompiledRule = CompiledScrubRule<LogScrubRule>;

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
const scrubRuleCache: PipelineCache<Array<CompiledRule>> = new PipelineCache<
  Array<CompiledRule>
>(
  MAX_CACHED_PROJECTS,
  CACHE_TTL_MS,
  "log scrub rules",
  TelemetryConfigKind.LogScrubRules,
);

const configuredProjects: ConfiguredProjects = new ConfiguredProjects({
  modelType: LogScrubRule,
  what: "log scrub rules",
  kind: TelemetryConfigKind.LogScrubRules,
});

export class LogScrubRuleService {
  /*
   * A project's rules. Throws ScrubRulesUnreadableError when it is known to
   * have some and this server never read them and cannot now: its batch is
   * not stored without them (#12550).
   */
  public static async loadScrubRules(
    projectId: ObjectID,
  ): Promise<Array<CompiledRule>> {
    const hasSome: boolean | null = await configuredProjects.has(projectId);

    if (hasSome === false) {
      // Its last read is not answered once it has some again (#12532).
      scrubRuleCache.forget(projectId.toString());
      return [];
    }

    try {
      return await scrubRuleCache.getOrLoad(projectId.toString(), () => {
        return LogScrubRuleService.loadScrubRulesFromDatabase(projectId);
      });
    } catch (err) {
      // Only a project never read here rejects: one read before gets its last read.
      if (hasSome) {
        throw new ScrubRulesUnreadableError({
          what: "log scrub rules",
          projectId: projectId,
          cause: err,
        });
      }

      throw err;
    }
  }

  private static async loadScrubRulesFromDatabase(
    projectId: ObjectID,
  ): Promise<Array<CompiledRule>> {
    const service: DatabaseService<LogScrubRule> =
      new DatabaseService<LogScrubRule>(LogScrubRule);

    const rules: Array<LogScrubRule> = await service.findBy({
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
        // A Hash rule hashes with its project's own key (ScrubHashToken).
        projectId: true,
        name: true,
        patternType: true,
        customRegex: true,
        scrubAction: true,
        fieldsToScrub: true,
        sortOrder: true,
        // A rule for one service scrubs that service's logs only (#10433).
        serviceId: true,
        // The attributes a rule names (#10366).
        attributeKeys: true,
      },
      props: {
        isRoot: true,
      },
    });

    // Pre-compile regex patterns for performance
    const compiledPatterns: Array<CompiledRule> = [];

    for (const rule of rules) {
      const compiled: CompiledRule | null = compileScrubRule(rule);

      if (compiled) {
        compiledPatterns.push(compiled);
      }
    }

    return compiledPatterns;
  }

  /*
   * What a rule of this pattern type finds in a value, as ingest compiles
   * it (ScrubEngine/CompiledScrubRule.getScrubRuleRegex) - for a caller
   * that compiles one rule by its pattern alone. A rule is loaded and
   * compiled whole by loadScrubRules, its keys with it.
   */
  public static getRegexForPattern(
    patternType: string,
    customRegex?: string,
  ): ScrubRegExp | null {
    return getScrubRuleRegex({ patternType, customRegex });
  }

  /*
   * A log row as the project's rules leave it, in place (LogScrubEngine).
   * `recorder`: told each address an IP Address Hash rule hides, for
   * Security Events' address vault (#10395). Each value a rule changes is
   * counted, by rule, service and version (#10366).
   */
  public static scrubLog(
    logRow: JSONObject,
    projectRules: Array<CompiledRule>,
    recorder?: ScrubHashedAddressRecorder | null | undefined,
    options?: LogScrubOptions | undefined,
  ): JSONObject {
    return LogScrubEngine.scrubLog(logRow, projectRules, recorder, options);
  }
}

export default LogScrubRuleService;
