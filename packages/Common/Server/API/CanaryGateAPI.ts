import Service from "../../Models/DatabaseModels/Service";
import StatusCode from "../../Types/API/StatusCode";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import OneUptimeDate from "../../Types/Date";
import BadDataException from "../../Types/Exception/BadDataException";
import NotAuthorizedException from "../../Types/Exception/NotAuthorizedException";
import NotFoundException from "../../Types/Exception/NotFoundException";
import { JSONObject } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import {
  ALLOWED_GATE_FAILURE_HTTP_STATUS_CODES,
  CanaryGateInsufficientDataPolicy,
  CanaryGateMarginalPolicy,
  CanaryGateResponse,
  DEFAULT_CANARY_GATE_WINDOW_MINUTES,
  MAX_CANARY_GATE_WINDOW_MINUTES,
  MIN_CANARY_GATE_WINDOW_MINUTES,
  ProgressiveDeliveryProvider,
  isCanaryGateInsufficientDataPolicy,
  isCanaryGateMarginalPolicy,
  isProgressiveDeliveryProvider,
  parseArgoRolloutsWebhookPayload,
  parseFlaggerWebhookPayload,
} from "../../Types/Release/ProgressiveDelivery";
import { CanaryAnalyzerConfig } from "../../Utils/Release/CanaryAnalyzer";
import UserMiddleware from "../Middleware/UserAuthorization";
import ServiceService from "../Services/ServiceService";
import Express, {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
  NextFunction,
} from "../Utils/Express";
import {
  CanaryEvaluationRequest,
  MAX_CANARY_WINDOW_MS,
} from "../Utils/Release/CanaryEvaluationService";
import ArgoRolloutsAdapter from "../Utils/Release/ProgressiveDelivery/ArgoRolloutsAdapter";
import Response from "../Utils/Response";
import CommonAPI from "./CommonAPI";

/*
 * CANARY GATE HTTP API (#13216).
 *
 * Exposes read-only, tenant-scoped, RBAC-enforced canary gate endpoints that
 * Argo Rollouts, Flagger, and CI/CD pipelines poll for statistical promote,
 * hold, or abort verdicts powered by CanaryEvaluationService:
 *
 *   POST /canary-gate/evaluate
 *     Generic / Argo Rollouts Web MetricProvider JSON contract.
 *     Returns HTTP 200 with `{ decision, pass, score, verdict, summary,
 *     metrics, argoRollouts, flagger }` (or a configured failure HTTP status
 *     when `failWithStatusCode: true` and `pass === false`).
 *
 *   POST /canary-gate/flagger
 *     Flagger webhook gate contract (`pre-rollout`, `rollout`,
 *     `confirm-rollout`, `confirm-promotion`).
 *     Returns HTTP 200 when `decision === "promote"` (`pass === true`), and
 *     HTTP 500 (or caller-configured 409 / failure status) when
 *     `decision === "abort"` or `"hold"` (fail-closed per Flagger spec).
 *
 * Authentication & tenant boundaries:
 *   - Authenticated via UserMiddleware.getUserMiddleware (admits both signed-in
 *     project members and project API keys).
 *   - Enforces CommonAPI.assertAuthenticatedProjectPrincipal (401 on anonymous
 *     or expired sessions, 422 on non-members).
 *   - Enforces Service table read permissions via CommonAPI.assertCanReadTable.
 *   - Verifies that any body-supplied projectId matches the authenticated
 *     project and that the requested Service belongs to that project (read with
 *     the caller's scoped props, never as root).
 */

export const CANARY_GATE_EVALUATE_PATH: string = "/canary-gate/evaluate";
export const CANARY_GATE_FLAGGER_PATH: string = "/canary-gate/flagger";

export const CANARY_GATE_PERMISSION_MESSAGE: string =
  "Evaluating a canary release gate requires permission to read Services in this project.";
export const CANARY_GATE_SERVICE_NOT_FOUND_MESSAGE: string =
  "Service not found. Check the serviceId and verify that your user or API key has access to this service in the project.";

const router: ExpressRouter = Express.getRouter();

function readObjectBody(req: ExpressRequest): JSONObject {
  return req.body && typeof req.body === "object" && !Array.isArray(req.body)
    ? (req.body as JSONObject)
    : {};
}

function readOptionalBoolean(
  value: unknown,
  fieldName: string,
): boolean | undefined {
  if (value === undefined || value === null || value === "") {
    return undefined;
  }

  if (typeof value === "boolean") {
    return value;
  }

  if (typeof value === "string") {
    const lowered: string = value.trim().toLowerCase();
    if (lowered === "true" || lowered === "1") {
      return true;
    }
    if (lowered === "false" || lowered === "0") {
      return false;
    }
  }

  throw new BadDataException(`${fieldName} must be a boolean.`);
}

function readOptionalNumber(
  value: unknown,
  fieldName: string,
): number | undefined {
  if (value === undefined || value === null || value === "") {
    return undefined;
  }

  const parsed: number =
    typeof value === "number"
      ? value
      : typeof value === "string"
        ? Number(value.trim())
        : Number.NaN;

  if (!Number.isFinite(parsed)) {
    throw new BadDataException(`${fieldName} must be a finite number.`);
  }

  return parsed;
}

function readOptionalInteger(
  value: unknown,
  fieldName: string,
): number | undefined {
  const num: number | undefined = readOptionalNumber(value, fieldName);

  if (num === undefined) {
    return undefined;
  }

  if (!Number.isInteger(num)) {
    throw new BadDataException(`${fieldName} must be an integer.`);
  }

  return num;
}

function readOptionalDate(value: unknown, fieldName: string): Date | undefined {
  if (value === undefined || value === null || value === "") {
    return undefined;
  }

  if (value instanceof Date) {
    if (Number.isNaN(value.getTime())) {
      throw new BadDataException(`${fieldName} must be a valid ISO-8601 date.`);
    }
    return value;
  }

  if (typeof value === "string") {
    const parsedMs: number = Date.parse(value.trim());
    if (!Number.isFinite(parsedMs)) {
      throw new BadDataException(`${fieldName} must be a valid ISO-8601 date.`);
    }
    return new Date(parsedMs);
  }

  throw new BadDataException(`${fieldName} must be a valid ISO-8601 date.`);
}

function parseAnalyzerConfig(
  rawInput: JSONObject,
): CanaryAnalyzerConfig | undefined {
  const rawNested: unknown = rawInput["analyzerConfig"];
  const nested: JSONObject =
    rawNested && typeof rawNested === "object" && !Array.isArray(rawNested)
      ? (rawNested as JSONObject)
      : {};

  if (
    rawNested !== undefined &&
    rawNested !== null &&
    (typeof rawNested !== "object" || Array.isArray(rawNested))
  ) {
    throw new BadDataException(
      "The analyzerConfig field must be an object. Send its settings as a JSON object, or leave it out to use the defaults.",
    );
  }

  const config: CanaryAnalyzerConfig = {};

  const passThreshold: number | undefined = readOptionalNumber(
    nested["passThreshold"] ?? rawInput["passThreshold"],
    "passThreshold",
  );
  if (passThreshold !== undefined) {
    if (passThreshold < 0 || passThreshold > 100) {
      throw new BadDataException(
        "The passThreshold field must be between 0 and 100. Send a score in that range, or leave it out to use the default.",
      );
    }
    config.passThreshold = passThreshold;
  }

  const marginalThreshold: number | undefined = readOptionalNumber(
    nested["marginalThreshold"] ?? rawInput["marginalThreshold"],
    "marginalThreshold",
  );
  if (marginalThreshold !== undefined) {
    if (marginalThreshold < 0 || marginalThreshold > 100) {
      throw new BadDataException(
        "The marginalThreshold field must be between 0 and 100. Send a score in that range, or leave it out to use the default.",
      );
    }
    config.marginalThreshold = marginalThreshold;
  }

  const defaultAlpha: number | undefined = readOptionalNumber(
    nested["defaultAlpha"] ?? rawInput["defaultAlpha"],
    "defaultAlpha",
  );
  if (defaultAlpha !== undefined) {
    if (defaultAlpha <= 0 || defaultAlpha >= 1) {
      throw new BadDataException(
        "The defaultAlpha field must be more than 0 and less than 1. Send a significance level such as 0.05, or leave it out to use the default.",
      );
    }
    config.defaultAlpha = defaultAlpha;
  }

  const defaultMinSampleSize: number | undefined = readOptionalInteger(
    nested["defaultMinSampleSize"],
    "defaultMinSampleSize",
  );
  if (defaultMinSampleSize !== undefined) {
    if (defaultMinSampleSize < 1) {
      throw new BadDataException(
        "The defaultMinSampleSize field must be at least 1. Send a whole number of 1 or more, or leave it out to use the default.",
      );
    }
    config.defaultMinSampleSize = defaultMinSampleSize;
  }

  const defaultMinRateSampleSize: number | undefined = readOptionalInteger(
    nested["defaultMinRateSampleSize"],
    "defaultMinRateSampleSize",
  );
  if (defaultMinRateSampleSize !== undefined) {
    if (defaultMinRateSampleSize < 1) {
      throw new BadDataException(
        "The defaultMinRateSampleSize field must be at least 1. Send a whole number of 1 or more, or leave it out to use the default.",
      );
    }
    config.defaultMinRateSampleSize = defaultMinRateSampleSize;
  }

  const minEvaluatedWeightFraction: number | undefined = readOptionalNumber(
    nested["minEvaluatedWeightFraction"],
    "minEvaluatedWeightFraction",
  );
  if (minEvaluatedWeightFraction !== undefined) {
    if (minEvaluatedWeightFraction < 0 || minEvaluatedWeightFraction > 1) {
      throw new BadDataException(
        "The minEvaluatedWeightFraction field must be between 0 and 1. Send a fraction in that range, or leave it out to use the default.",
      );
    }
    config.minEvaluatedWeightFraction = minEvaluatedWeightFraction;
  }

  const requireCriticalMetricsData: boolean | undefined = readOptionalBoolean(
    nested["requireCriticalMetricsData"] ??
      rawInput["requireCriticalMetricsData"],
    "requireCriticalMetricsData",
  );
  if (requireCriticalMetricsData !== undefined) {
    config.requireCriticalMetricsData = requireCriticalMetricsData;
  }

  return Object.keys(config).length > 0 ? config : undefined;
}

export interface ParsedCanaryGateRequest {
  requestedProjectId?: string | undefined;
  serviceId: ObjectID;
  baselineVersion: string;
  canaryVersion: string;
  startTime: Date;
  endTime: Date;
  versionAttributeKey?: string | undefined;
  bucketSizeInSeconds?: number | undefined;
  includeDefaultSaturationMetrics?: boolean | undefined;
  analyzerConfig?: CanaryAnalyzerConfig | undefined;
  insufficientDataPolicy: CanaryGateInsufficientDataPolicy;
  marginalPolicy: CanaryGateMarginalPolicy;
  failWithStatusCode: boolean;
  failHttpStatusCode?: number | undefined;
  holdHttpStatusCode?: number | undefined;
  provider?: ProgressiveDeliveryProvider | undefined;
  rolloutName?: string | undefined;
  namespace?: string | undefined;
  phase?: string | undefined;
}

export function parseCanaryGateRequestBody(
  rawInput: JSONObject,
  now: Date = OneUptimeDate.getCurrentDate(),
): ParsedCanaryGateRequest {
  const requestedProjectIdRaw: unknown = rawInput["projectId"];
  let requestedProjectId: string | undefined = undefined;
  if (
    requestedProjectIdRaw !== undefined &&
    requestedProjectIdRaw !== null &&
    requestedProjectIdRaw !== ""
  ) {
    if (typeof requestedProjectIdRaw !== "string") {
      throw new BadDataException(
        "The projectId field must be text. Send the project's ID as a string, or leave it out to use the API key's project.",
      );
    }
    requestedProjectId = requestedProjectIdRaw.trim();
  }

  const serviceIdRaw: unknown = rawInput["serviceId"];
  const serviceIdStr: string =
    typeof serviceIdRaw === "string" ? serviceIdRaw.trim() : "";

  if (!serviceIdStr || !ObjectID.isValidUUID(serviceIdStr)) {
    throw new BadDataException(
      "The serviceId field is missing or is not the ID of a service. Send the ID of the service whose canary is evaluated.",
    );
  }

  const baselineVersion: string =
    typeof rawInput["baselineVersion"] === "string"
      ? rawInput["baselineVersion"].trim()
      : "";
  const canaryVersion: string =
    typeof rawInput["canaryVersion"] === "string"
      ? rawInput["canaryVersion"].trim()
      : "";

  if (!baselineVersion) {
    throw new BadDataException(
      "The baselineVersion field is missing. Send the version the canary is compared with.",
    );
  }

  if (!canaryVersion) {
    throw new BadDataException(
      "The canaryVersion field is missing. Send the version being rolled out.",
    );
  }

  if (baselineVersion === canaryVersion) {
    throw new BadDataException(
      "The baselineVersion and canaryVersion fields hold the same version. Send two different versions to compare.",
    );
  }

  const parsedStartTime: Date | undefined = readOptionalDate(
    rawInput["startTime"],
    "startTime",
  );
  const parsedEndTime: Date | undefined = readOptionalDate(
    rawInput["endTime"],
    "endTime",
  );
  const requestedWindowMinutes: number | undefined = readOptionalNumber(
    rawInput["windowMinutes"],
    "windowMinutes",
  );

  if (
    requestedWindowMinutes !== undefined &&
    (requestedWindowMinutes < MIN_CANARY_GATE_WINDOW_MINUTES ||
      requestedWindowMinutes > MAX_CANARY_GATE_WINDOW_MINUTES)
  ) {
    throw new BadDataException(
      `The windowMinutes field must be between ${MIN_CANARY_GATE_WINDOW_MINUTES} and ${MAX_CANARY_GATE_WINDOW_MINUTES}. Send a window in that range, or leave it out to use ${DEFAULT_CANARY_GATE_WINDOW_MINUTES} minutes.`,
    );
  }

  const windowMinutes: number =
    requestedWindowMinutes ?? DEFAULT_CANARY_GATE_WINDOW_MINUTES;

  const endTime: Date = parsedEndTime ?? now;
  const startTime: Date =
    parsedStartTime ?? new Date(endTime.getTime() - windowMinutes * 60 * 1000);

  const windowMs: number = endTime.getTime() - startTime.getTime();
  if (windowMs <= 0) {
    throw new BadDataException(
      "The endTime field must be after startTime. Send a window that starts before it ends.",
    );
  }

  if (windowMs > MAX_CANARY_WINDOW_MS) {
    throw new BadDataException(
      "Canary evaluation window cannot exceed 24 hours.",
    );
  }

  const versionAttributeKeyRaw: unknown = rawInput["versionAttributeKey"];
  let versionAttributeKey: string | undefined = undefined;
  if (
    versionAttributeKeyRaw !== undefined &&
    versionAttributeKeyRaw !== null &&
    versionAttributeKeyRaw !== ""
  ) {
    if (typeof versionAttributeKeyRaw !== "string") {
      throw new BadDataException(
        "The versionAttributeKey field must be text. Send the name of the attribute that holds the version, or leave it out to use the default.",
      );
    }
    versionAttributeKey = versionAttributeKeyRaw.trim();
  }

  const bucketSizeInSeconds: number | undefined = readOptionalInteger(
    rawInput["bucketSizeInSeconds"],
    "bucketSizeInSeconds",
  );

  const includeDefaultSaturationMetrics: boolean | undefined =
    readOptionalBoolean(
      rawInput["includeDefaultSaturationMetrics"],
      "includeDefaultSaturationMetrics",
    );

  const rawInsufficientPolicy: unknown = rawInput["insufficientDataPolicy"];
  let insufficientDataPolicy: CanaryGateInsufficientDataPolicy =
    CanaryGateInsufficientDataPolicy.Hold;
  if (
    rawInsufficientPolicy !== undefined &&
    rawInsufficientPolicy !== null &&
    rawInsufficientPolicy !== ""
  ) {
    if (!isCanaryGateInsufficientDataPolicy(rawInsufficientPolicy)) {
      throw new BadDataException(
        `Invalid insufficientDataPolicy "${String(rawInsufficientPolicy)}". Expected "hold", "abort", or "promote".`,
      );
    }
    insufficientDataPolicy = rawInsufficientPolicy;
  }

  const rawMarginalPolicy: unknown = rawInput["marginalPolicy"];
  let marginalPolicy: CanaryGateMarginalPolicy = CanaryGateMarginalPolicy.Hold;
  if (
    rawMarginalPolicy !== undefined &&
    rawMarginalPolicy !== null &&
    rawMarginalPolicy !== ""
  ) {
    if (!isCanaryGateMarginalPolicy(rawMarginalPolicy)) {
      throw new BadDataException(
        `Invalid marginalPolicy "${String(rawMarginalPolicy)}". Expected "hold", "abort", or "promote".`,
      );
    }
    marginalPolicy = rawMarginalPolicy;
  }

  const failWithStatusCode: boolean =
    readOptionalBoolean(rawInput["failWithStatusCode"], "failWithStatusCode") ??
    false;

  const failHttpStatusCode: number | undefined = readOptionalInteger(
    rawInput["failHttpStatusCode"],
    "failHttpStatusCode",
  );
  if (
    failHttpStatusCode !== undefined &&
    !ALLOWED_GATE_FAILURE_HTTP_STATUS_CODES.has(failHttpStatusCode)
  ) {
    throw new BadDataException(
      `The failHttpStatusCode field must be one of ${Array.from(ALLOWED_GATE_FAILURE_HTTP_STATUS_CODES).join(", ")}. Send one of those status codes, or leave it out to use the default.`,
    );
  }

  const holdHttpStatusCode: number | undefined = readOptionalInteger(
    rawInput["holdHttpStatusCode"],
    "holdHttpStatusCode",
  );
  if (
    holdHttpStatusCode !== undefined &&
    !ALLOWED_GATE_FAILURE_HTTP_STATUS_CODES.has(holdHttpStatusCode)
  ) {
    throw new BadDataException(
      `The holdHttpStatusCode field must be one of ${Array.from(ALLOWED_GATE_FAILURE_HTTP_STATUS_CODES).join(", ")}. Send one of those status codes, or leave it out to use the default.`,
    );
  }

  const rawProvider: unknown = rawInput["provider"];
  let provider: ProgressiveDeliveryProvider | undefined = undefined;
  if (rawProvider !== undefined && rawProvider !== null && rawProvider !== "") {
    if (!isProgressiveDeliveryProvider(rawProvider)) {
      throw new BadDataException(
        `Unsupported progressive delivery provider "${String(rawProvider)}".`,
      );
    }
    provider = rawProvider;
  }

  const rolloutName: string | undefined =
    typeof rawInput["rolloutName"] === "string" &&
    rawInput["rolloutName"].trim()
      ? rawInput["rolloutName"].trim()
      : undefined;
  const namespace: string | undefined =
    typeof rawInput["namespace"] === "string" && rawInput["namespace"].trim()
      ? rawInput["namespace"].trim()
      : undefined;
  const phase: string | undefined =
    typeof rawInput["phase"] === "string" && rawInput["phase"].trim()
      ? rawInput["phase"].trim()
      : undefined;

  const analyzerConfig: CanaryAnalyzerConfig | undefined =
    parseAnalyzerConfig(rawInput);

  return {
    ...(requestedProjectId ? { requestedProjectId } : {}),
    serviceId: new ObjectID(serviceIdStr),
    baselineVersion,
    canaryVersion,
    startTime,
    endTime,
    ...(versionAttributeKey ? { versionAttributeKey } : {}),
    ...(bucketSizeInSeconds !== undefined ? { bucketSizeInSeconds } : {}),
    ...(includeDefaultSaturationMetrics !== undefined
      ? { includeDefaultSaturationMetrics }
      : {}),
    ...(analyzerConfig ? { analyzerConfig } : {}),
    insufficientDataPolicy,
    marginalPolicy,
    failWithStatusCode,
    ...(failHttpStatusCode !== undefined ? { failHttpStatusCode } : {}),
    ...(holdHttpStatusCode !== undefined ? { holdHttpStatusCode } : {}),
    ...(provider ? { provider } : {}),
    ...(rolloutName ? { rolloutName } : {}),
    ...(namespace ? { namespace } : {}),
    ...(phase ? { phase } : {}),
  };
}

async function authenticateCanaryGateCaller(req: ExpressRequest): Promise<{
  props: DatabaseCommonInteractionProps;
  projectId: ObjectID;
}> {
  const props: DatabaseCommonInteractionProps =
    await CommonAPI.getDatabaseCommonInteractionProps(req);

  const projectId: ObjectID =
    CommonAPI.assertAuthenticatedProjectPrincipal(props);

  CommonAPI.assertCanReadTable({
    modelType: Service,
    props,
    errorMessage: CANARY_GATE_PERMISSION_MESSAGE,
  });

  return {
    props: {
      ...props,
      tenantId: projectId,
      isMultiTenantRequest: false,
    },
    projectId,
  };
}

async function verifyServiceAccess(data: {
  serviceId: ObjectID;
  projectId: ObjectID;
  props: DatabaseCommonInteractionProps;
}): Promise<void> {
  const service: Service | null = await ServiceService.findOneById({
    id: data.serviceId,
    select: {
      _id: true,
      projectId: true,
    },
    props: data.props,
  });

  if (!service || !service.id) {
    throw new NotFoundException(CANARY_GATE_SERVICE_NOT_FOUND_MESSAGE);
  }

  CommonAPI.assertResourceBelongsToProject({
    resourceProjectId: service.projectId,
    projectId: data.projectId,
  });
}

async function runCanaryGateEvaluation(data: {
  req: ExpressRequest;
  rawInput: JSONObject;
}): Promise<{
  parsed: ParsedCanaryGateRequest;
  gate: CanaryGateResponse;
}> {
  const { props, projectId } = await authenticateCanaryGateCaller(data.req);
  const now: Date = OneUptimeDate.getCurrentDate();
  const parsed: ParsedCanaryGateRequest = parseCanaryGateRequestBody(
    data.rawInput,
    now,
  );

  if (
    parsed.requestedProjectId &&
    parsed.requestedProjectId.toLowerCase() !==
      projectId.toString().toLowerCase()
  ) {
    throw new NotAuthorizedException(
      "You are not authorized to evaluate canary telemetry for another project.",
    );
  }

  await verifyServiceAccess({
    serviceId: parsed.serviceId,
    projectId,
    props,
  });

  const evaluationRequest: CanaryEvaluationRequest =
    ArgoRolloutsAdapter.buildEvaluationRequest({
      projectId,
      serviceId: parsed.serviceId,
      baselineVersion: parsed.baselineVersion,
      canaryVersion: parsed.canaryVersion,
      startTime: parsed.startTime,
      endTime: parsed.endTime,
      versionAttributeKey: parsed.versionAttributeKey,
      bucketSizeInSeconds: parsed.bucketSizeInSeconds,
      includeDefaultSaturationMetrics: parsed.includeDefaultSaturationMetrics,
      analyzerConfig: parsed.analyzerConfig,
    });

  const { gate } = await ArgoRolloutsAdapter.evaluateCanaryGate({
    evaluationRequest,
    insufficientDataPolicy: parsed.insufficientDataPolicy,
    marginalPolicy: parsed.marginalPolicy,
    failHttpStatusCode: parsed.failHttpStatusCode,
    holdHttpStatusCode: parsed.holdHttpStatusCode,
    rolloutName: parsed.rolloutName,
    namespace: parsed.namespace,
    phase: parsed.phase,
    evaluatedAt: now,
  });

  return { parsed, gate };
}

router.post(
  CANARY_GATE_EVALUATE_PATH,
  UserMiddleware.getUserMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const { gateInput } = parseArgoRolloutsWebhookPayload(
        readObjectBody(req),
        (req.query || {}) as Record<string, unknown>,
      );

      const { parsed, gate } = await runCanaryGateEvaluation({
        req,
        rawInput: gateInput,
      });

      const statusCode: StatusCode =
        parsed.failWithStatusCode && !gate.pass
          ? new StatusCode(gate.flagger.httpStatusCode)
          : new StatusCode(200);

      Response.sendJsonObjectResponse(req, res, gate as unknown as JSONObject, {
        statusCode,
      });
      return;
    } catch (err) {
      next(err);
      return;
    }
  },
);

router.post(
  CANARY_GATE_FLAGGER_PATH,
  UserMiddleware.getUserMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const { flagger, gateInput } = parseFlaggerWebhookPayload(
        readObjectBody(req),
        (req.query || {}) as Record<string, unknown>,
      );

      const { gate } = await runCanaryGateEvaluation({
        req,
        rawInput: gateInput,
      });

      const responseBody: JSONObject = {
        ...(gate as unknown as JSONObject),
        status: gate.flagger.status,
        httpStatusCode: gate.flagger.httpStatusCode,
        message: gate.flagger.message,
        ...(flagger.name ? { name: flagger.name } : {}),
        ...(flagger.namespace ? { namespace: flagger.namespace } : {}),
        ...(flagger.phase ? { phase: flagger.phase } : {}),
      };

      Response.sendJsonObjectResponse(req, res, responseBody, {
        statusCode: new StatusCode(gate.flagger.httpStatusCode),
      });
      return;
    } catch (err) {
      next(err);
      return;
    }
  },
);

export default router;
