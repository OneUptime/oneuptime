import IconProp from "../../Icon/IconProp";
import { translationKey } from "../../Translator";
import ComponentMetadata, {
  ComponentInputType,
  ComponentType,
} from "../Component";
import ComponentID from "../ComponentID";

export const DEFAULT_PRODUCTION_VERIFY_WINDOW_MINUTES: number = 10;
export const MIN_PRODUCTION_VERIFY_WINDOW_MINUTES: number = 1;
export const MAX_PRODUCTION_VERIFY_WINDOW_MINUTES: number = 1_440; // 24 hours
export const DEFAULT_PRODUCTION_VERIFY_MAX_ERROR_RATE_PERCENT: number = 5;
export const DEFAULT_PRODUCTION_VERIFY_MAX_SLO_BURN_RATE: number = 1;

const components: Array<ComponentMetadata> = [
  {
    id: ComponentID.VerifyProductionHealth,
    title: translationKey("Verify Production Health"),
    category: translationKey("Utils"),
    description: translationKey(
      "Verify a service's live production health using canary cohort scoring or span error rate, p99 latency, exception rate, SLO burn rate, and monitor checks.",
    ),
    iconProp: IconProp.Heartbeat,
    componentType: ComponentType.Component,
    arguments: [
      {
        type: ComponentInputType.Text,
        name: translationKey("Service ID"),
        description: translationKey(
          "Service in this project whose production health should be verified.",
        ),
        required: true,
        id: "service-id",
        placeholder: "{{local.components.manual-1.returnValues.serviceId}}",
        linkedTable: "Service",
      },
      {
        type: ComponentInputType.Number,
        name: translationKey("Window (Minutes)"),
        description: translationKey(
          "Lookback window in minutes to evaluate telemetry, from 1 to 1440. Defaults to 10.",
        ),
        required: false,
        id: "window-minutes",
        placeholder: "10",
      },
      {
        type: ComponentInputType.Text,
        name: translationKey("Baseline Version"),
        description: translationKey(
          "Stable service version to compare against Canary Version using statistical canary scoring.",
        ),
        required: false,
        id: "baseline-version",
        placeholder: "1.4.0",
      },
      {
        type: ComponentInputType.Text,
        name: translationKey("Canary Version"),
        description: translationKey(
          "New release version to score against Baseline Version over the same time window.",
        ),
        required: false,
        id: "canary-version",
        placeholder: "1.5.0",
      },
      {
        type: ComponentInputType.Decimal,
        name: translationKey("Max Error Rate (%)"),
        description: translationKey(
          "Maximum allowed span error rate percentage for single-service checks, from 0 to 100. Defaults to 5.",
        ),
        required: false,
        id: "max-error-rate-percent",
        placeholder: "5",
        isAdvanced: true,
      },
      {
        type: ComponentInputType.Decimal,
        name: translationKey("Max P99 Latency (ms)"),
        description: translationKey(
          "Maximum allowed p99 span latency in milliseconds for single-service checks. Leave empty to skip latency checks.",
        ),
        required: false,
        id: "max-p99-latency-ms",
        placeholder: "1000",
        isAdvanced: true,
      },
      {
        type: ComponentInputType.Decimal,
        name: translationKey("Max Exception Rate (%)"),
        description: translationKey(
          "Maximum allowed exception rate as a percentage of spans, from 0 to 100. Leave empty to skip exception rate checks.",
        ),
        required: false,
        id: "max-exception-rate-percent",
        placeholder: "2",
        isAdvanced: true,
      },
      {
        type: ComponentInputType.Boolean,
        name: translationKey("Check SLOs"),
        description: translationKey(
          "Route to Regressed when any active SLO linked to this service breaches its burn-rate limit or freezes deployments.",
        ),
        required: false,
        id: "check-slos",
        isAdvanced: true,
      },
      {
        type: ComponentInputType.Decimal,
        name: translationKey("Max SLO Burn Rate"),
        description: translationKey(
          "Maximum allowed SLO error-budget burn rate when Check SLOs is enabled. Defaults to 1.",
        ),
        required: false,
        id: "max-slo-burn-rate",
        placeholder: "1",
        isAdvanced: true,
        shownWhen: {
          argumentId: "check-slos",
          values: ["true"],
        },
      },
      {
        type: ComponentInputType.Boolean,
        name: translationKey("Check Monitors"),
        description: translationKey(
          "Route to Regressed when any active monitor linked to this service is not operational.",
        ),
        required: false,
        id: "check-monitors",
        isAdvanced: true,
      },
      {
        type: ComponentInputType.Boolean,
        name: translationKey("Allow Insufficient Data"),
        description: translationKey(
          "Continue on Healthy when telemetry is missing or below minimum sample size. Off by default so verification fails closed.",
        ),
        required: false,
        id: "allow-insufficient-data",
        isAdvanced: true,
      },
    ],
    returnValues: [
      {
        type: ComponentInputType.Number,
        name: translationKey("Health Score"),
        description: translationKey(
          "Overall production health score from 0 to 100.",
        ),
        required: false,
        id: "health-score",
      },
      {
        type: ComponentInputType.Text,
        name: translationKey("Verdict"),
        description: translationKey(
          "Verification verdict: Healthy, Regressed, InsufficientData, or Error.",
        ),
        required: false,
        id: "verdict",
      },
      {
        type: ComponentInputType.LongText,
        name: translationKey("Summary"),
        description: translationKey(
          "Human-readable explanation of the health verification outcome and any breaches.",
        ),
        required: false,
        id: "summary",
      },
      {
        type: ComponentInputType.JSON,
        name: translationKey("Metrics"),
        description: translationKey(
          "Structured telemetry, canary scorecard, SLO, and monitor verification metrics.",
        ),
        required: false,
        id: "metrics",
      },
      {
        type: ComponentInputType.Text,
        name: translationKey("Evaluation Mode"),
        description: translationKey(
          "Whether evaluation ran canary cohort comparison or single-service health checks.",
        ),
        required: false,
        id: "mode",
      },
      {
        type: ComponentInputType.JSONArray,
        name: translationKey("Breaches"),
        description: translationKey(
          "List of detected regressions or failed health checks.",
        ),
        required: false,
        id: "breaches",
      },
    ],
    inPorts: [
      {
        title: translationKey("In"),
        description: translationKey(
          "Connect the step that should run before verifying production health.",
        ),
        id: "in",
      },
    ],
    outPorts: [
      {
        title: translationKey("Healthy"),
        description: translationKey(
          "Runs when production health checks pass within configured thresholds.",
        ),
        id: "healthy",
      },
      {
        title: translationKey("Regressed"),
        description: translationKey(
          "Runs when a canary failure, error rate, latency, exception, SLO, monitor, insufficient-data, or validation check fails, or when what it checks cannot be read.",
        ),
        id: "regressed",
      },
    ],
  },
];

export default components;
