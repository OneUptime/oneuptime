import Model from "../../Models/DatabaseModels/LlmCostBudget";
import BadDataException from "../../Types/Exception/BadDataException";
import LlmBudgetSpendSource, {
  isLlmBudgetSpendSource,
} from "../../Types/LlmObservability/LlmBudgetSpendSource";
import CreateBy from "../Types/Database/CreateBy";
import { OnCreate, OnUpdate } from "../Types/Database/Hooks";
import UpdateBy from "../Types/Database/UpdateBy";
import RelationIdUtil from "../Utils/Database/RelationIdUtil";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import ProjectReferencesService from "./ProjectReferencesService";

const BUDGET_ERROR_MESSAGE: string =
  "Daily budget must be a number greater than 0.";

// Both spellings of the optional service reference (FK column first).
const SERVICE_KEYS: Array<string> = ["serviceId", "service"];

/*
 * Budgets do not fire alerts themselves: the evaluation worker publishes each
 * budget's spend and percent-used as oneuptime.llm.budget.* metrics, and
 * Metrics monitors own the alerting (thresholds, anomaly baselines, on-call
 * routing). This service only guards the budget definition itself.
 */
export class Service extends ProjectReferencesService<Model> {
  public constructor() {
    super(Model);
  }

  @CaptureSpan()
  protected override async onBeforeCreate(
    createBy: CreateBy<Model>,
  ): Promise<OnCreate<Model>> {
    await super.onBeforeCreate(createBy);

    /*
     * Numeric columns can arrive as strings: the dashboard's number fields
     * hand Formik `e.target.value`, ModelForm copies it verbatim and
     * BaseModel.fromJSON does not coerce Number/Decimal columns. Coerce,
     * validate, then write the number back onto the payload so Postgres never
     * sees a string either. Same convention as
     * ServiceLevelObjectiveBurnRateRuleService.
     */
    createBy.data.dailyBudgetInUSD = this.validateDailyBudget(
      createBy.data.dailyBudgetInUSD,
    );

    this.validateSpendSource(createBy.data.spendSource);

    /*
     * Provider accounts' bills name no telemetry service (#6557). Clear the
     * service reference under both names (serviceId and service) rather than
     * refusing, because a form or API caller switching a budget to Provider
     * accounts may still carry the previously selected service field; clearing
     * guarantees a Providers budget never stores a stale service reference.
     */
    if (createBy.data.spendSource === LlmBudgetSpendSource.Providers) {
      RelationIdUtil.stamp(
        createBy.data as unknown as Record<string, unknown>,
        SERVICE_KEYS,
        null,
      );
    }

    return {
      createBy,
      carryForward: null,
    };
  }

  @CaptureSpan()
  protected override async onBeforeUpdate(
    updateBy: UpdateBy<Model>,
  ): Promise<OnUpdate<Model>> {
    await super.onBeforeUpdate(updateBy);

    // Same string-arrival path as onBeforeCreate: coerce, validate, write back.
    const newBudget: unknown = updateBy.data.dailyBudgetInUSD as unknown;

    if (newBudget !== undefined && newBudget !== null) {
      updateBy.data.dailyBudgetInUSD = this.validateDailyBudget(newBudget);
    }

    this.validateSpendSource(updateBy.data.spendSource as unknown);

    /*
     * Switching a budget to Provider accounts hides the Service field in the
     * Edit form, so the form either omits it or sends the old value (#6557).
     * Clearing both serviceId and service drops the stored service scope when
     * spendSource becomes Providers; updates that do not touch spendSource are
     * left alone.
     */
    if (updateBy.data.spendSource === LlmBudgetSpendSource.Providers) {
      RelationIdUtil.stamp(
        updateBy.data as unknown as Record<string, unknown>,
        SERVICE_KEYS,
        null,
      );
    }

    return {
      updateBy,
      carryForward: null,
    };
  }

  /*
   * Coerce an API-supplied numeric column to a number. HTML number inputs hand
   * Formik strings and neither ModelForm nor BaseModel.fromJSON coerces
   * Number/Decimal columns, so "100" reaches these hooks as a string — and
   * string comparison is lexicographic. Anything that is not a finite numeric
   * string or number becomes NaN, which the caller below rejects.
   */
  private normalizeNumericInput(value: unknown): number {
    if (typeof value === "string") {
      const trimmed: string = value.trim();
      return trimmed === "" ? Number.NaN : Number(trimmed);
    }

    if (typeof value === "number") {
      return value;
    }

    return Number.NaN;
  }

  // Unset keeps the default (the project's AI calls); anything else must be one.
  private validateSpendSource(value: unknown): void {
    if (value === undefined || value === null) {
      return;
    }

    if (!isLlmBudgetSpendSource(value)) {
      throw new BadDataException(
        "Count spend from must be 'calls' (your AI calls) or 'providers' (your connected AI provider accounts).",
      );
    }
  }

  private validateDailyBudget(value: unknown): number {
    const dailyBudgetInUSD: number = this.normalizeNumericInput(value);

    if (!Number.isFinite(dailyBudgetInUSD) || dailyBudgetInUSD <= 0) {
      throw new BadDataException(BUDGET_ERROR_MESSAGE);
    }

    return dailyBudgetInUSD;
  }
}

export default new Service();
