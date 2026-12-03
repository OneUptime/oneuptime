import LlmModelPriceModel from "Common/Models/DatabaseModels/LlmModelPrice";
import DatabaseService from "Common/Server/Services/DatabaseService";
import ConfiguredProjects from "../Utils/ConfiguredProjects";
import PipelineCache from "../Utils/PipelineCache";
import { TelemetryConfigKind } from "Common/Server/Utils/Telemetry/TelemetryConfigVersions";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import LIMIT_MAX from "Common/Types/Database/LimitMax";
import ObjectID from "Common/Types/ObjectID";
import { LlmModelPrice } from "Common/Types/Telemetry/LlmCostCatalog";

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
const modelPriceCache: PipelineCache<Array<LlmModelPrice>> = new PipelineCache<
  Array<LlmModelPrice>
>(
  MAX_CACHED_PROJECTS,
  CACHE_TTL_MS,
  "LLM model prices",
  TelemetryConfigKind.LlmModelPrices,
);

const configuredProjects: ConfiguredProjects = new ConfiguredProjects({
  modelType: LlmModelPriceModel,
  what: "LLM model prices",
  kind: TelemetryConfigKind.LlmModelPrices,
});

/*
 * Per-project custom LLM prices for span-ingest cost computation. Loaded
 * once per ingest batch with the in-process cache the trace scrub rules
 * use (above), and handed to LlmSpanUtil.extract as catalog-shaped entries
 * (Common/Types/Telemetry/LlmCostCatalog.ts) so the price lookup can weigh
 * them against the built-in catalog.
 */
export class LlmModelPriceService {
  public static async loadModelPrices(
    projectId: ObjectID,
  ): Promise<Array<LlmModelPrice>> {
    if (!(await configuredProjects.mayHave(projectId))) {
      // Its last read is not answered once it has some again (#12532).
      modelPriceCache.forget(projectId.toString());
      return [];
    }

    return modelPriceCache.getOrLoad(projectId.toString(), () => {
      return LlmModelPriceService.loadModelPricesFromDatabase(projectId);
    });
  }

  private static async loadModelPricesFromDatabase(
    projectId: ObjectID,
  ): Promise<Array<LlmModelPrice>> {
    const service: DatabaseService<LlmModelPriceModel> =
      new DatabaseService<LlmModelPriceModel>(LlmModelPriceModel);

    const rows: Array<LlmModelPriceModel> = await service.findBy({
      query: {
        projectId: projectId,
        isEnabled: true,
      },
      skip: 0,
      limit: LIMIT_MAX,
      sort: {
        modelPrefix: SortOrder.Ascending,
      },
      select: {
        modelPrefix: true,
        inputPricePerMillionTokensInUSD: true,
        outputPricePerMillionTokensInUSD: true,
      },
      props: {
        isRoot: true,
      },
    });

    const entries: Array<LlmModelPrice> = [];

    for (const row of rows) {
      /*
       * The service normalizes and validates on write, but rows predating a
       * rule change (or edited out-of-band) must not poison span pricing —
       * skip anything unpriceable instead of trusting it.
       */
      const modelPrefix: string = (row.modelPrefix || "").trim().toLowerCase();
      const inputPrice: number | undefined =
        row.inputPricePerMillionTokensInUSD;
      const outputPrice: number | undefined =
        row.outputPricePerMillionTokensInUSD;

      if (
        !modelPrefix ||
        typeof inputPrice !== "number" ||
        !isFinite(inputPrice) ||
        inputPrice < 0 ||
        typeof outputPrice !== "number" ||
        !isFinite(outputPrice) ||
        outputPrice < 0
      ) {
        continue;
      }

      entries.push({
        modelPrefix: modelPrefix,
        inputPricePerMillionTokensInUSD: inputPrice,
        outputPricePerMillionTokensInUSD: outputPrice,
      });
    }

    return entries;
  }
}

export default LlmModelPriceService;
