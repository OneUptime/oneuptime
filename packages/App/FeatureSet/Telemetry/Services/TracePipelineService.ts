import TracePipeline from "Common/Models/DatabaseModels/TracePipeline";
import TracePipelineProcessor from "Common/Models/DatabaseModels/TracePipelineProcessor";
import DatabaseService from "Common/Server/Services/DatabaseService";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import LIMIT_MAX from "Common/Types/Database/LimitMax";
import ObjectID from "Common/Types/ObjectID";
import { JSONObject } from "Common/Types/JSON";
import TracePipelineProcessorType, {
  AttributeRemapperConfig,
  SpanNameRemapperConfig,
  StatusRemapperConfig,
  SpanKindRemapperConfig,
  CategoryProcessorConfig,
} from "Common/Types/Trace/TracePipelineProcessorType";
import {
  compileFilter,
  CompiledFilter,
  evaluateCompiledFilter,
} from "../Utils/LogFilterEvaluator";
import logger from "Common/Server/Utils/Logger";
import {
  copyOwnValues,
  readOwnValue,
  writeOwnValue,
} from "Common/Utils/LookupTable";
import PatternWorkScope from "Common/Server/Utils/PatternWorkScope";
import ConfiguredProjects from "../Utils/ConfiguredProjects";
import PipelineCache from "../Utils/PipelineCache";
import { TelemetryConfigKind } from "Common/Server/Utils/Telemetry/TelemetryConfigVersions";
import QueryHelper from "Common/Server/Types/Database/QueryHelper";
import getPipelineProcessorConfig from "../Utils/PipelineProcessorConfig";

export interface LoadedTracePipeline {
  pipeline: TracePipeline;
  /*
   * Pre-compiled at cache load time so per-span evaluation
   * doesn't re-tokenize / re-parse the filterQuery on every
   * record. See LogFilterEvaluator.compileFilter.
   */
  compiledFilter: CompiledFilter;
  processors: Array<TracePipelineProcessor>;
}

interface CompiledCategoryConfig extends CategoryProcessorConfig {
  _compiledCategoryFilters?: Array<CompiledFilter>;
}

const CACHE_TTL_MS: number = 60 * 1000; // 60 seconds
const MAX_CACHED_PROJECTS: number = 10_000;

/*
 * A project's, kept until a write of them says they changed, on any
 * server (TelemetryConfigVersions, #12534) - a minute while that cannot
 * be known: loads that overlap share one read.
 * A read again that fails answers what the last one found (#12532).
 */
const pipelineCache: PipelineCache<Array<LoadedTracePipeline>> =
  new PipelineCache<Array<LoadedTracePipeline>>(
    MAX_CACHED_PROJECTS,
    CACHE_TTL_MS,
    "trace pipelines",
    TelemetryConfigKind.TracePipelines,
  );

// Only a project with an enabled pipeline is read at all (#12281).
const configuredProjects: ConfiguredProjects = new ConfiguredProjects({
  modelType: TracePipeline,
  what: "trace pipelines",
  kind: TelemetryConfigKind.TracePipelines,
});

export class TracePipelineService {
  public static async loadPipelines(
    projectId: ObjectID,
  ): Promise<Array<LoadedTracePipeline>> {
    if (!(await configuredProjects.mayHave(projectId))) {
      // Its last read is not answered once it has some again (#12532).
      pipelineCache.forget(projectId.toString());
      return [];
    }

    return pipelineCache.getOrLoad(projectId.toString(), () => {
      return TracePipelineService.loadPipelinesFromDatabase(projectId);
    });
  }

  private static async loadPipelinesFromDatabase(
    projectId: ObjectID,
  ): Promise<Array<LoadedTracePipeline>> {
    const pipelineService: DatabaseService<TracePipeline> =
      new DatabaseService<TracePipeline>(TracePipeline);

    const pipelines: Array<TracePipeline> = await pipelineService.findBy({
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
        sortOrder: true,
      },
      props: {
        isRoot: true,
      },
    });

    const processorsByPipeline: Map<
      string,
      Array<TracePipelineProcessor>
    > = await TracePipelineService.loadProcessors(pipelines);

    return pipelines.map((pipeline: TracePipeline): LoadedTracePipeline => {
      return {
        pipeline,
        compiledFilter: compileFilter((pipeline.filterQuery as string) || ""),
        processors: processorsByPipeline.get(String(pipeline._id)) || [],
      };
    });
  }

  /*
   * The enabled processors of each pipeline, in their order, by the
   * pipeline's id: one query for all of a project's pipelines, not one
   * a pipeline (#12281). Should a project ever have as many as one
   * query returns, each pipeline's are read on its own, as before.
   */
  private static async loadProcessors(
    pipelines: Array<TracePipeline>,
  ): Promise<Map<string, Array<TracePipelineProcessor>>> {
    const processorsByPipeline: Map<
      string,
      Array<TracePipelineProcessor>
    > = new Map();

    if (pipelines.length === 0) {
      return processorsByPipeline;
    }

    const processorService: DatabaseService<TracePipelineProcessor> =
      new DatabaseService<TracePipelineProcessor>(TracePipelineProcessor);

    const processors: Array<TracePipelineProcessor> =
      await processorService.findBy({
        query: {
          tracePipelineId: QueryHelper.any(
            pipelines.map((pipeline: TracePipeline): string => {
              return String(pipeline._id);
            }),
          ),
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
          processorType: true,
          configuration: true,
          sortOrder: true,
          tracePipelineId: true,
        },
        props: {
          isRoot: true,
        },
      });

    if (processors.length < LIMIT_MAX) {
      for (const processor of processors) {
        const pipelineId: string = String(processor.tracePipelineId);
        const ofPipeline: Array<TracePipelineProcessor> =
          processorsByPipeline.get(pipelineId) || [];

        ofPipeline.push(processor);
        processorsByPipeline.set(pipelineId, ofPipeline);
      }

      return processorsByPipeline;
    }

    for (const pipeline of pipelines) {
      processorsByPipeline.set(
        String(pipeline._id),
        await processorService.findBy({
          query: {
            tracePipelineId: pipeline._id,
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
            processorType: true,
            configuration: true,
            sortOrder: true,
          },
          props: {
            isRoot: true,
          },
        }),
      );
    }

    return processorsByPipeline;
  }

  public static processSpan(
    spanRow: JSONObject,
    pipelines: Array<LoadedTracePipeline>,
  ): JSONObject {
    /*
     * The record's texts add their share to the batch's work allowance when
     * the first of these patterns is asked about it
     * (Common/Server/Utils/PatternWorkScope.ts).
     */
    PatternWorkScope.handOverRecord(spanRow);

    let result: JSONObject = { ...spanRow };

    for (const { pipeline, compiledFilter, processors } of pipelines) {
      if (!evaluateCompiledFilter(result, compiledFilter)) {
        continue;
      }

      for (const processor of processors) {
        try {
          result = TracePipelineService.applyProcessor(result, processor);
        } catch (err) {
          logger.error(
            `Error applying processor "${processor.name}" in trace pipeline "${pipeline.name}": ${err}`,
          );
        }
      }
    }

    return result;
  }

  private static applyProcessor(
    spanRow: JSONObject,
    processor: TracePipelineProcessor,
  ): JSONObject {
    const config: JSONObject = getPipelineProcessorConfig(processor);

    switch (processor.processorType) {
      case TracePipelineProcessorType.AttributeRemapper:
        return TracePipelineService.applyAttributeRemapper(
          spanRow,
          config as unknown as AttributeRemapperConfig,
        );
      case TracePipelineProcessorType.SpanNameRemapper:
        return TracePipelineService.applySpanNameRemapper(
          spanRow,
          config as unknown as SpanNameRemapperConfig,
        );
      case TracePipelineProcessorType.StatusRemapper:
        return TracePipelineService.applyStatusRemapper(
          spanRow,
          config as unknown as StatusRemapperConfig,
        );
      case TracePipelineProcessorType.SpanKindRemapper:
        return TracePipelineService.applySpanKindRemapper(
          spanRow,
          config as unknown as SpanKindRemapperConfig,
        );
      case TracePipelineProcessorType.CategoryProcessor:
        return TracePipelineService.applyCategoryProcessor(
          spanRow,
          config as unknown as CompiledCategoryConfig,
        );
      default:
        return spanRow;
    }
  }

  private static applyAttributeRemapper(
    spanRow: JSONObject,
    config: AttributeRemapperConfig,
  ): JSONObject {
    const attrs: Record<string, unknown> = copyOwnValues(
      (spanRow["attributes"] as Record<string, unknown>) || {},
    );

    /*
     * The span's own keys only: a key named constructor is one the span may
     * or may not carry, never what every object inherits.
     */
    const sourceVal: unknown = readOwnValue(attrs, config.sourceKey);
    if (sourceVal === undefined) {
      return spanRow;
    }

    const overrideOnConflict: boolean = config.overrideOnConflict !== false;
    if (
      !overrideOnConflict &&
      readOwnValue(attrs, config.targetKey) !== undefined
    ) {
      return spanRow;
    }

    writeOwnValue(attrs, config.targetKey, sourceVal);

    if (!config.preserveSource) {
      delete attrs[config.sourceKey];
    }

    const attributeKeys: Array<string> = Object.keys(attrs);

    return { ...spanRow, attributes: attrs as JSONObject, attributeKeys };
  }

  private static applySpanNameRemapper(
    spanRow: JSONObject,
    config: SpanNameRemapperConfig,
  ): JSONObject {
    const attrs: Record<string, unknown> =
      (spanRow["attributes"] as Record<string, unknown>) || {};
    // sourceKey can either be "name" (the span name itself) or an attribute key.
    let sourceVal: unknown;
    if (config.sourceKey === "name") {
      sourceVal = spanRow["name"];
    } else {
      sourceVal = readOwnValue(attrs, config.sourceKey);
    }
    if (sourceVal === undefined || sourceVal === null) {
      return spanRow;
    }

    const sourceStr: string = String(sourceVal);

    for (const mapping of config.mappings || []) {
      if (mapping.matchValue === sourceStr) {
        return { ...spanRow, name: mapping.newName };
      }
    }

    return spanRow;
  }

  private static applyStatusRemapper(
    spanRow: JSONObject,
    config: StatusRemapperConfig,
  ): JSONObject {
    const attrs: Record<string, unknown> =
      (spanRow["attributes"] as Record<string, unknown>) || {};
    const sourceVal: unknown = readOwnValue(attrs, config.sourceKey);
    if (sourceVal === undefined || sourceVal === null) {
      return spanRow;
    }

    const sourceStr: string = String(sourceVal);

    for (const mapping of config.mappings || []) {
      if (mapping.matchValue === sourceStr) {
        return {
          ...spanRow,
          statusCode: mapping.statusCode,
          statusMessage:
            mapping.statusMessage ?? (spanRow["statusMessage"] as string) ?? "",
        };
      }
    }

    return spanRow;
  }

  private static applySpanKindRemapper(
    spanRow: JSONObject,
    config: SpanKindRemapperConfig,
  ): JSONObject {
    const attrs: Record<string, unknown> =
      (spanRow["attributes"] as Record<string, unknown>) || {};
    let sourceVal: unknown;
    if (config.sourceKey === "kind") {
      sourceVal = spanRow["kind"];
    } else {
      sourceVal = readOwnValue(attrs, config.sourceKey);
    }
    if (sourceVal === undefined || sourceVal === null) {
      return spanRow;
    }

    const sourceStr: string = String(sourceVal);

    for (const mapping of config.mappings || []) {
      if (mapping.matchValue === sourceStr) {
        return { ...spanRow, kind: mapping.kind };
      }
    }

    return spanRow;
  }

  private static applyCategoryProcessor(
    spanRow: JSONObject,
    config: CompiledCategoryConfig,
  ): JSONObject {
    const categories: CategoryProcessorConfig["categories"] =
      config.categories || [];
    if (categories.length === 0) {
      return spanRow;
    }

    /*
     * Lazy-compile category filters on first hit. The pipeline
     * cache holds this object for the 60s TTL window so we pay
     * the compile cost at most once per category per window.
     */
    if (
      !config._compiledCategoryFilters ||
      config._compiledCategoryFilters.length !== categories.length
    ) {
      config._compiledCategoryFilters = categories.map(
        (category: CategoryProcessorConfig["categories"][number]) => {
          return compileFilter(category.filterQuery || "");
        },
      );
    }

    for (let i: number = 0; i < categories.length; i++) {
      const category: CategoryProcessorConfig["categories"][number] =
        categories[i]!;
      const compiled: CompiledFilter | undefined =
        config._compiledCategoryFilters[i];
      if (!compiled) {
        continue;
      }
      if (evaluateCompiledFilter(spanRow, compiled)) {
        const attrs: Record<string, unknown> = copyOwnValues(
          (spanRow["attributes"] as Record<string, unknown>) || {},
        );
        writeOwnValue(attrs, config.targetKey, category.name);
        const attributeKeys: Array<string> = Object.keys(attrs);
        return { ...spanRow, attributes: attrs as JSONObject, attributeKeys };
      }
    }

    return spanRow;
  }
}

export default TracePipelineService;
