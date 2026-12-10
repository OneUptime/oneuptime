import DatabaseCommonInteractionProps from "../../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import OneUptimeDate from "../../../../../Types/Date";
import BadDataException from "../../../../../Types/Exception/BadDataException";
import { JSONArray, JSONObject } from "../../../../../Types/JSON";
import ObjectID from "../../../../../Types/ObjectID";
import ComponentMetadata, {
  Port,
} from "../../../../../Types/Workflow/Component";
import ComponentID from "../../../../../Types/Workflow/ComponentID";
import ProductionVerifyComponents, {
  DEFAULT_PRODUCTION_VERIFY_MAX_ERROR_RATE_PERCENT,
  DEFAULT_PRODUCTION_VERIFY_MAX_SLO_BURN_RATE,
  DEFAULT_PRODUCTION_VERIFY_WINDOW_MINUTES,
  MAX_PRODUCTION_VERIFY_WINDOW_MINUTES,
  MIN_PRODUCTION_VERIFY_WINDOW_MINUTES,
} from "../../../../../Types/Workflow/Components/ProductionVerify";
import { CanaryTelemetryReader } from "../../../../Utils/Release/CanaryEvaluationService";
import ProductionHealthVerifier, {
  ProductionHealthBreachKind,
  ProductionHealthMode,
  ProductionHealthReader,
  ProductionHealthSettingsRequest,
  ProductionHealthVerdict,
  ProductionHealthVerifyResult,
  getProductionHealthMode,
} from "../../../../Utils/Release/ProductionHealthVerifier";
import CaptureSpan from "../../../../Utils/Telemetry/CaptureSpan";
import ComponentCode, { RunOptions, RunReturnType } from "../../ComponentCode";

export interface VerifyProductionHealthDependencies {
  reader?: ProductionHealthReader | undefined;
  canaryReader?: CanaryTelemetryReader | undefined;
  nowProvider?: (() => Date) | undefined;
}

export default class VerifyProductionHealth extends ComponentCode {
  private readonly reader: ProductionHealthReader | undefined;
  private readonly canaryReader: CanaryTelemetryReader | undefined;
  private readonly nowProvider: () => Date;

  public constructor(deps?: VerifyProductionHealthDependencies) {
    super();

    const component: ComponentMetadata | undefined =
      ProductionVerifyComponents.find((item: ComponentMetadata): boolean => {
        return item.id === ComponentID.VerifyProductionHealth;
      });

    if (!component) {
      throw new BadDataException(
        "Verify Production Health component not found.",
      );
    }

    this.setMetadata(component);
    this.reader = deps?.reader;
    this.canaryReader = deps?.canaryReader;
    this.nowProvider =
      deps?.nowProvider ||
      ((): Date => {
        return OneUptimeDate.getCurrentDate();
      });
  }

  private getPort(id: "healthy" | "regressed", options: RunOptions): Port {
    const port: Port | undefined = this.getMetadata().outPorts.find(
      (item: Port): boolean => {
        return item.id === id;
      },
    );

    if (!port) {
      throw options.onError(
        new BadDataException(
          `This step's definition has no "${id}" output port, so the workflow could not go on past it. This is a fault in OneUptime, not in your workflow.`,
        ),
      );
    }

    return port;
  }

  private readOptionalString(
    args: JSONObject,
    id: string,
    label: string,
  ): string {
    const value: unknown = args[id];

    if (value === undefined || value === null || value === "") {
      return "";
    }

    if (typeof value !== "string") {
      throw new BadDataException(`${label} must be text.`);
    }

    return value.trim();
  }

  private readOptionalNumber(data: {
    value: unknown;
    name: string;
    defaultValue?: number | undefined;
    min?: number | undefined;
    max?: number | undefined;
    exclusiveMin?: number | undefined;
    integer: boolean;
  }): number | undefined {
    if (data.value === undefined || data.value === null || data.value === "") {
      return data.defaultValue;
    }

    if (typeof data.value !== "number" && typeof data.value !== "string") {
      throw new BadDataException(`${data.name} must be a number.`);
    }

    if (typeof data.value === "string" && !data.value.trim()) {
      return data.defaultValue;
    }

    const numeric: number =
      typeof data.value === "number" ? data.value : Number(data.value.trim());

    if (!Number.isFinite(numeric)) {
      throw new BadDataException(`${data.name} must be a valid number.`);
    }

    if (data.integer && !Number.isInteger(numeric)) {
      throw new BadDataException(`${data.name} must be a whole number.`);
    }

    if (data.min !== undefined && numeric < data.min) {
      throw new BadDataException(`${data.name} must be at least ${data.min}.`);
    }

    if (data.exclusiveMin !== undefined && numeric <= data.exclusiveMin) {
      throw new BadDataException(
        `${data.name} must be greater than ${data.exclusiveMin}.`,
      );
    }

    if (data.max !== undefined && numeric > data.max) {
      throw new BadDataException(`${data.name} must be at most ${data.max}.`);
    }

    return numeric;
  }

  private readOptionalBoolean(
    args: JSONObject,
    id: string,
    label: string,
    defaultValue: boolean,
  ): boolean {
    const value: unknown = args[id];

    if (value === undefined || value === null || value === "") {
      return defaultValue;
    }

    if (value === true || value === "true") {
      return true;
    }

    if (value === false || value === "false") {
      return false;
    }

    throw new BadDataException(`${label} must be true or false.`);
  }

  @CaptureSpan()
  public override async run(
    args: JSONObject,
    options: RunOptions,
  ): Promise<RunReturnType> {
    const healthyPort: Port = this.getPort("healthy", options);
    const regressedPort: Port = this.getPort("regressed", options);
    /*
     * The mode the step was set up in, from its versions: said whatever
     * stops it, a canary run's as canary (#13481).
     */
    const mode: ProductionHealthMode = getProductionHealthMode({
      baselineVersion: args["baseline-version"],
      canaryVersion: args["canary-version"],
    });
    /*
     * Whether every setting was accepted and the step went on to read: what
     * fails after that is a read (the project's plan, the service, its SLOs
     * and monitors, its telemetry), never a bad input.
     */
    let isReading: boolean = false;

    try {
      const serviceIdRaw: string = this.readOptionalString(
        args,
        "service-id",
        "Service ID",
      );

      if (!serviceIdRaw) {
        throw new BadDataException("Service ID is required.");
      }

      if (!ObjectID.isValidUUID(serviceIdRaw)) {
        throw new BadDataException(
          `Service ID must be a valid service ID: "${serviceIdRaw}".`,
        );
      }

      const windowMinutes: number = this.readOptionalNumber({
        value: args["window-minutes"],
        name: "Window (Minutes)",
        defaultValue: DEFAULT_PRODUCTION_VERIFY_WINDOW_MINUTES,
        min: MIN_PRODUCTION_VERIFY_WINDOW_MINUTES,
        max: MAX_PRODUCTION_VERIFY_WINDOW_MINUTES,
        integer: true,
      })!;

      const baselineVersion: string = this.readOptionalString(
        args,
        "baseline-version",
        "Baseline Version",
      );
      const canaryVersion: string = this.readOptionalString(
        args,
        "canary-version",
        "Canary Version",
      );

      const maxErrorRatePercent: number = this.readOptionalNumber({
        value: args["max-error-rate-percent"],
        name: "Max Error Rate (%)",
        defaultValue: DEFAULT_PRODUCTION_VERIFY_MAX_ERROR_RATE_PERCENT,
        min: 0,
        max: 100,
        integer: false,
      })!;

      const maxP99LatencyMs: number | undefined = this.readOptionalNumber({
        value: args["max-p99-latency-ms"],
        name: "Max P99 Latency (ms)",
        exclusiveMin: 0,
        integer: false,
      });

      const maxExceptionRatePercent: number | undefined =
        this.readOptionalNumber({
          value: args["max-exception-rate-percent"],
          name: "Max Exception Rate (%)",
          min: 0,
          max: 100,
          integer: false,
        });

      const checkSlos: boolean = this.readOptionalBoolean(
        args,
        "check-slos",
        "Check SLOs",
        false,
      );
      const maxSloBurnRate: number = this.readOptionalNumber({
        value: args["max-slo-burn-rate"],
        name: "Max SLO Burn Rate",
        defaultValue: DEFAULT_PRODUCTION_VERIFY_MAX_SLO_BURN_RATE,
        exclusiveMin: 0,
        integer: false,
      })!;
      const checkMonitors: boolean = this.readOptionalBoolean(
        args,
        "check-monitors",
        "Check Monitors",
        false,
      );

      let allowInsufficientData: boolean = this.readOptionalBoolean(
        args,
        "allow-insufficient-data",
        "Allow Insufficient Data",
        false,
      );

      // Also support explicit fail-on-insufficient-data=false for programmatic callers.
      if (
        !allowInsufficientData &&
        args["fail-on-insufficient-data"] !== undefined &&
        args["fail-on-insufficient-data"] !== null &&
        args["fail-on-insufficient-data"] !== ""
      ) {
        const failOnInsufficient: boolean = this.readOptionalBoolean(
          args,
          "fail-on-insufficient-data",
          "Fail on Insufficient Data",
          true,
        );
        allowInsufficientData = !failOnInsufficient;
      }

      const settings: ProductionHealthSettingsRequest = {
        windowMinutes,
        ...(baselineVersion ? { baselineVersion } : {}),
        ...(canaryVersion ? { canaryVersion } : {}),
        maxErrorRatePercent,
        ...(maxP99LatencyMs !== undefined ? { maxP99LatencyMs } : {}),
        ...(maxExceptionRatePercent !== undefined
          ? { maxExceptionRatePercent }
          : {}),
        checkSlos,
        maxSloBurnRate,
        checkMonitors,
        allowInsufficientData,
      };

      // The settings as the verification takes them, refused before anything is read.
      ProductionHealthVerifier.checkSettings(settings);
      isReading = true;

      const stepProps: DatabaseCommonInteractionProps =
        await this.getStepProps(options);

      const result: ProductionHealthVerifyResult =
        await ProductionHealthVerifier.verify(
          {
            projectId: options.projectId,
            serviceId: new ObjectID(serviceIdRaw),
            props: stepProps,
            ...settings,
            now: this.nowProvider(),
          },
          {
            reader: this.reader,
            canaryReader: this.canaryReader,
          },
        );

      options.log(result.summary);

      return {
        returnValues: {
          "health-score": result.healthScore,
          verdict: result.verdict,
          summary: result.summary,
          metrics: result.metrics,
          mode: result.mode,
          breaches: result.breaches as unknown as JSONArray,
        },
        executePort: result.isHealthy ? healthyPort : regressedPort,
        executePortReason: result.summary,
      };
    } catch (error) {
      const safeMessage: string = (
        error instanceof Error ? error.message : String(error)
      ).slice(0, 2_000);
      // A setting refused before anything was read, or a read that failed after.
      const kind: ProductionHealthBreachKind = isReading
        ? "read_error"
        : "validation_error";

      options.log(`Production health verification failed: ${safeMessage}`);

      return {
        returnValues: {
          "health-score": 0,
          verdict: ProductionHealthVerdict.Error,
          summary: safeMessage,
          metrics: {
            projectId: options.projectId.toString(),
          },
          mode,
          breaches: [
            {
              kind,
              message: safeMessage,
            },
          ] as unknown as JSONArray,
        },
        executePort: regressedPort,
        executePortReason: safeMessage,
      };
    }
  }
}
