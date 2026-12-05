import LogDropFilter from "Common/Models/DatabaseModels/LogDropFilter";
import PatternWorkScope from "Common/Server/Utils/PatternWorkScope";
import DatabaseService from "Common/Server/Services/DatabaseService";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import LIMIT_MAX from "Common/Types/Database/LimitMax";
import ObjectID from "Common/Types/ObjectID";
import { JSONObject } from "Common/Types/JSON";
import LogDropFilterAction from "Common/Types/Log/LogDropFilterAction";
import {
  compileFilter,
  CompiledFilter,
  evaluateCompiledFilter,
} from "../Utils/LogFilterEvaluator";
import { shouldDropBySampling } from "Common/Types/Telemetry/DropFilterSampling";
import {
  DropFilterSignal,
  recordDroppedRecord,
} from "../Utils/DropFilterDropRecorder";
import ConfiguredProjects from "../Utils/ConfiguredProjects";
import PipelineCache from "../Utils/PipelineCache";
import { TelemetryConfigKind } from "Common/Server/Utils/Telemetry/TelemetryConfigVersions";
import { isOpenStackDefaultDropFilter } from "Common/Server/Utils/OpenStack/OpenStackLogDefaults";
import SecurityEventsReadTelemetry from "Common/Server/Utils/SecurityEvent/SecurityEventsReadTelemetry";
import { matchesSecurityLogPrefilter } from "Common/Utils/SecurityEvent/LogParsers/SecurityLogParser";

export interface LoadedLogDropFilter {
  filter: LogDropFilter;
  /*
   * Pre-compiled at cache load time so the per-log evaluation
   * loop never re-tokenizes / re-parses the filterQuery string.
   * See LogFilterEvaluator.compileFilter.
   */
  compiledFilter: CompiledFilter;
  /*
   * The project the filter was loaded for. Carried here so the drop
   * recorder can attribute drops without depending on the shape of the
   * log row being evaluated.
   */
  projectId: ObjectID;
  /*
   * One of OneUptime's own filters as it made it (the OpenStack defaults),
   * in a project whose Security Events reads its logs: a line the log
   * scan would read is kept, whatever the filter says (#10436). Nobody
   * chose to take those lines - OneUptime made the filter to save money -
   * and a filter a person saved, or changed, drops what it matches.
   */
  keepsSecurityEventsLines?: boolean | undefined;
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
const dropFilterCache: PipelineCache<Array<LoadedLogDropFilter>> =
  new PipelineCache<Array<LoadedLogDropFilter>>(
    MAX_CACHED_PROJECTS,
    CACHE_TTL_MS,
    "log drop filters",
    TelemetryConfigKind.LogDropFilters,
    (filters: Array<LoadedLogDropFilter>): boolean => {
      return LogDropFilterService.readsOnlyFilters(filters);
    },
  );

const configuredProjects: ConfiguredProjects = new ConfiguredProjects({
  modelType: LogDropFilter,
  what: "log drop filters",
  kind: TelemetryConfigKind.LogDropFilters,
});

export class LogDropFilterService {
  /*
   * Whether what was read of a project's filters depends on its filters
   * alone. With one of OneUptime's own filters it also depends on whether
   * Security Events reads the project's logs, which no write of a filter
   * says changed: that is kept a minute, as before, so a source turned on
   * is still followed within a minute or two (#12534).
   */
  public static readsOnlyFilters(filters: Array<LoadedLogDropFilter>): boolean {
    return !filters.some((loaded: LoadedLogDropFilter): boolean => {
      return isOpenStackDefaultDropFilter({
        name: loaded.filter.name,
        filterQuery: loaded.filter.filterQuery as string | undefined,
      });
    });
  }

  public static async loadDropFilters(
    projectId: ObjectID,
  ): Promise<Array<LoadedLogDropFilter>> {
    if (!(await configuredProjects.mayHave(projectId))) {
      // Its last read is not answered once it has some again (#12532).
      dropFilterCache.forget(projectId.toString());
      return [];
    }

    return dropFilterCache.getOrLoad(projectId.toString(), () => {
      return LogDropFilterService.loadDropFiltersFromDatabase(projectId);
    });
  }

  private static async loadDropFiltersFromDatabase(
    projectId: ObjectID,
  ): Promise<Array<LoadedLogDropFilter>> {
    const service: DatabaseService<LogDropFilter> =
      new DatabaseService<LogDropFilter>(LogDropFilter);

    const filters: Array<LogDropFilter> = await service.findBy({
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
        name: true,
        filterQuery: true,
        action: true,
        samplePercentage: true,
        sortOrder: true,
      },
      props: {
        isRoot: true,
      },
    });

    /*
     * Asked only of a project that has one of OneUptime's own filters, and
     * then kept a minute (readsOnlyFilters): a source turned on is followed
     * within a minute or two.
     */
    const hasOneUptimeDefault: boolean = filters.some(
      (filter: LogDropFilter): boolean => {
        return isOpenStackDefaultDropFilter({
          name: filter.name,
          filterQuery: filter.filterQuery as string | undefined,
        });
      },
    );
    const securityEventsReadsLogs: boolean = hasOneUptimeDefault
      ? await SecurityEventsReadTelemetry.readsProjectTelemetry({
          projectId,
          signal: "log",
        })
      : false;

    const loaded: Array<LoadedLogDropFilter> = filters.map(
      (filter: LogDropFilter) => {
        return {
          filter,
          /*
           * `emptyQueryMatches: false` is load-bearing. A drop filter with a
           * blank query used to compile to "match every record", which
           * turned it into "discard 100% of this project's logs" —
           * silently, and with no counter to notice it by. Save-time
           * validation now rejects a blank query, but rows created before
           * that must not keep shredding data, so the engine treats an
           * empty query as matching nothing.
           */
          compiledFilter: compileFilter((filter.filterQuery as string) || "", {
            emptyQueryMatches: false,
          }),
          projectId: projectId,
          keepsSecurityEventsLines:
            securityEventsReadsLogs &&
            isOpenStackDefaultDropFilter({
              name: filter.name,
              filterQuery: filter.filterQuery as string | undefined,
            }),
        };
      },
    );

    return loaded;
  }

  public static shouldDropLog(
    logRow: JSONObject,
    filters: Array<LoadedLogDropFilter>,
  ): boolean {
    /*
     * The record's texts add their share to the batch's work allowance when
     * the first of these patterns is asked about it
     * (Common/Server/Utils/PatternWorkScope.ts).
     */
    PatternWorkScope.handOverRecord(logRow);

    for (const {
      filter,
      compiledFilter,
      projectId,
      keepsSecurityEventsLines,
    } of filters) {
      if (!evaluateCompiledFilter(logRow, compiledFilter)) {
        continue;
      }

      // A line Security Events reads is kept from OneUptime's own filters.
      if (
        keepsSecurityEventsLines &&
        matchesSecurityLogPrefilter(String(logRow["body"] ?? ""))
      ) {
        continue;
      }

      // Filter matches this log
      if (filter.action === LogDropFilterAction.Drop) {
        this.recordDrop(filter, projectId, LogDropFilterAction.Drop);
        return true;
      }

      if (filter.action === LogDropFilterAction.Sample) {
        /*
         * An unset or out-of-range percentage resolves to "keep
         * everything" rather than the old hardcoded 50. See
         * DropFilterSampling for why 0 is treated as misconfigured.
         */
        if (shouldDropBySampling(filter.samplePercentage)) {
          this.recordDrop(filter, projectId, LogDropFilterAction.Sample);
          return true; // drop this log
        }
      }
    }

    return false;
  }

  /*
   * Every drop goes through here so no drop can ever again be invisible.
   * Recording must never be able to fail an ingest batch — a dropped log is
   * still a successful outcome for the request.
   */
  private static recordDrop(
    filter: LogDropFilter,
    projectId: ObjectID,
    action: LogDropFilterAction,
  ): void {
    if (!filter.id) {
      return;
    }

    try {
      recordDroppedRecord({
        projectId: projectId,
        filterId: filter.id,
        signal: DropFilterSignal.Logs,
        action: action,
      });
    } catch {
      // Observability must not break ingest.
    }
  }
}

export default LogDropFilterService;
