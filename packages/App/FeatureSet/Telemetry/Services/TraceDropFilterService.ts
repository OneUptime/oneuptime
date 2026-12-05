import TraceDropFilter from "Common/Models/DatabaseModels/TraceDropFilter";
import PatternWorkScope from "Common/Server/Utils/PatternWorkScope";
import DatabaseService from "Common/Server/Services/DatabaseService";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import LIMIT_MAX from "Common/Types/Database/LimitMax";
import ObjectID from "Common/Types/ObjectID";
import { JSONObject } from "Common/Types/JSON";
import TraceDropFilterAction from "Common/Types/Trace/TraceDropFilterAction";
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

export interface LoadedTraceDropFilter {
  filter: TraceDropFilter;
  /*
   * Pre-compiled at cache load time so the per-span evaluation
   * loop never re-tokenizes / re-parses the filterQuery string.
   * See LogFilterEvaluator.compileFilter.
   */
  compiledFilter: CompiledFilter;
  /*
   * The project the filter was loaded for. Carried here so the drop
   * recorder can attribute drops without depending on the shape of the
   * span row being evaluated.
   */
  projectId: ObjectID;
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
const dropFilterCache: PipelineCache<Array<LoadedTraceDropFilter>> =
  new PipelineCache<Array<LoadedTraceDropFilter>>(
    MAX_CACHED_PROJECTS,
    CACHE_TTL_MS,
    "trace drop filters",
    TelemetryConfigKind.TraceDropFilters,
  );

const configuredProjects: ConfiguredProjects = new ConfiguredProjects({
  modelType: TraceDropFilter,
  what: "trace drop filters",
  kind: TelemetryConfigKind.TraceDropFilters,
});

export class TraceDropFilterService {
  public static async loadDropFilters(
    projectId: ObjectID,
  ): Promise<Array<LoadedTraceDropFilter>> {
    if (!(await configuredProjects.mayHave(projectId))) {
      // Its last read is not answered once it has some again (#12532).
      dropFilterCache.forget(projectId.toString());
      return [];
    }

    return dropFilterCache.getOrLoad(projectId.toString(), () => {
      return TraceDropFilterService.loadDropFiltersFromDatabase(projectId);
    });
  }

  private static async loadDropFiltersFromDatabase(
    projectId: ObjectID,
  ): Promise<Array<LoadedTraceDropFilter>> {
    const service: DatabaseService<TraceDropFilter> =
      new DatabaseService<TraceDropFilter>(TraceDropFilter);

    const filters: Array<TraceDropFilter> = await service.findBy({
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

    const loaded: Array<LoadedTraceDropFilter> = filters.map(
      (filter: TraceDropFilter) => {
        return {
          filter,
          /*
           * `emptyQueryMatches: false` is load-bearing. A drop filter with a
           * blank query used to compile to "match every record", which
           * turned it into "discard 100% of this project's spans" —
           * silently, and with no counter to notice it by. Save-time
           * validation now rejects a blank query, but rows created before
           * that must not keep shredding data, so the engine treats an
           * empty query as matching nothing.
           */
          compiledFilter: compileFilter((filter.filterQuery as string) || "", {
            emptyQueryMatches: false,
          }),
          projectId: projectId,
        };
      },
    );

    return loaded;
  }

  public static shouldDropSpan(
    spanRow: JSONObject,
    filters: Array<LoadedTraceDropFilter>,
  ): boolean {
    /*
     * The record's texts add their share to the batch's work allowance when
     * the first of these patterns is asked about it
     * (Common/Server/Utils/PatternWorkScope.ts).
     */
    PatternWorkScope.handOverRecord(spanRow);

    for (const { filter, compiledFilter, projectId } of filters) {
      if (!evaluateCompiledFilter(spanRow, compiledFilter)) {
        continue;
      }

      if (filter.action === TraceDropFilterAction.Drop) {
        this.recordDrop(filter, projectId, TraceDropFilterAction.Drop);
        return true;
      }

      if (filter.action === TraceDropFilterAction.Sample) {
        /*
         * An unset or out-of-range percentage resolves to "keep
         * everything" rather than the old hardcoded 50. See
         * DropFilterSampling for why 0 is treated as misconfigured.
         */
        if (shouldDropBySampling(filter.samplePercentage)) {
          this.recordDrop(filter, projectId, TraceDropFilterAction.Sample);
          return true;
        }
      }
    }

    return false;
  }

  /*
   * Every drop goes through here so no drop can ever again be invisible.
   * Recording must never be able to fail an ingest batch — a dropped span is
   * still a successful outcome for the request.
   */
  private static recordDrop(
    filter: TraceDropFilter,
    projectId: ObjectID,
    action: TraceDropFilterAction,
  ): void {
    if (!filter.id) {
      return;
    }

    try {
      recordDroppedRecord({
        projectId: projectId,
        filterId: filter.id,
        signal: DropFilterSignal.Traces,
        action: action,
      });
    } catch {
      // Observability must not break ingest.
    }
  }
}

export default TraceDropFilterService;
