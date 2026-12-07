import { afterEach, describe, expect, jest, test } from "@jest/globals";
import ChangeEvent from "../../../../../Models/AnalyticsModels/ChangeEvent";
import ExceptionInstance from "../../../../../Models/AnalyticsModels/ExceptionInstance";
import Log from "../../../../../Models/AnalyticsModels/Log";
import Span from "../../../../../Models/AnalyticsModels/Span";
import Service from "../../../../../Models/DatabaseModels/Service";
import TelemetryException from "../../../../../Models/DatabaseModels/TelemetryException";
import Semaphore from "../../../../../Server/Infrastructure/Semaphore";
import AIService from "../../../../../Server/Services/AIService";
import ChangeEventService from "../../../../../Server/Services/ChangeEventService";
import ExceptionInstanceService from "../../../../../Server/Services/ExceptionInstanceService";
import LogService from "../../../../../Server/Services/LogService";
import ServiceService from "../../../../../Server/Services/ServiceService";
import SpanService from "../../../../../Server/Services/SpanService";
import TelemetryExceptionService from "../../../../../Server/Services/TelemetryExceptionService";
import AiContextReader from "../../../../../Server/Utils/AI/AiContext/AiContextReader";
import ExceptionExplainer, {
  ExceptionExplanationResult,
} from "../../../../../Server/Utils/AI/TelemetryAi/ExceptionExplanation";
import LogSeverity from "../../../../../Types/Log/LogSeverity";
import ObjectID from "../../../../../Types/ObjectID";
import ServiceType from "../../../../../Types/Telemetry/ServiceType";
import {
  TelemetryAiProgressStep,
  TelemetryAiStepId,
  TelemetryAiStepStatus,
} from "../../../../../Types/Telemetry/TelemetryAiProgress";

const PROJECT_ID: ObjectID = ObjectID.generate();
const EXCEPTION_ID: ObjectID = ObjectID.generate();
const SERVICE_ID: ObjectID = ObjectID.generate();

function makeException(): TelemetryException {
  const exception: TelemetryException = new TelemetryException();
  exception._id = EXCEPTION_ID.toString();
  exception.projectId = PROJECT_ID;
  exception.primaryEntityId = SERVICE_ID;
  exception.primaryEntityType = ServiceType.OpenTelemetry;
  exception.fingerprint = "fp-checkout-empty";
  exception.exceptionType = "TypeError";
  exception.message = "Cannot read properties of undefined (reading 'items')";
  exception.stackTrace =
    "TypeError: Cannot read properties of undefined\n    at checkout (src/cart.ts:42:10)";
  exception.lastSeenInRelease = "2.3.2";
  exception.firstSeenAt = new Date("2026-10-30T10:00:00.000Z");

  return exception;
}

describe("ExceptionExplainer real-time progress events", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("emits every real evidence and generation step with real counts when a trace exists", async () => {
    jest
      .spyOn(TelemetryExceptionService, "findOneById")
      .mockResolvedValue(makeException());
    jest
      .spyOn(TelemetryExceptionService, "getGroupFingerprintsOf")
      .mockResolvedValue(["fp-checkout-empty"]);
    jest
      .spyOn(TelemetryExceptionService, "updateOneById")
      .mockResolvedValue(undefined as never);
    jest.spyOn(AIService, "assertProjectAIEnabled").mockResolvedValue();
    jest.spyOn(Semaphore, "lock").mockResolvedValue(null as never);

    const instance: ExceptionInstance = new ExceptionInstance();
    instance.traceId = "trace-abc";
    instance.spanId = "span-2";
    instance.release = "2.3.2";
    jest
      .spyOn(ExceptionInstanceService, "findBy")
      .mockResolvedValue([instance]);

    const service: Service = new Service();
    service.name = "checkout-api";
    jest.spyOn(ServiceService, "findOneById").mockResolvedValue(service);

    const deploy: ChangeEvent = new ChangeEvent();
    deploy.time = new Date("2026-10-30T09:30:00.000Z");
    deploy.eventType = "deploy";
    deploy.title = "Deploy checkout-api 2.3.2";
    jest.spyOn(ChangeEventService, "findBy").mockResolvedValue([deploy]);

    const okSpan: Span = new Span();
    okSpan.spanId = "span-1";
    okSpan.name = "POST /checkout";
    okSpan.statusCode = 1;
    const errSpan: Span = new Span();
    errSpan.spanId = "span-2";
    errSpan.name = "loadCart";
    errSpan.statusCode = 2;
    jest.spyOn(SpanService, "findBy").mockResolvedValue([okSpan, errSpan]);
    jest.spyOn(SpanService, "findOneBy").mockResolvedValue(errSpan);

    const logRow: Log = new Log();
    logRow.severityText = LogSeverity.Error;
    logRow.body = "Cart missing items";
    jest.spyOn(LogService, "findBy").mockResolvedValue([logRow]);

    jest.spyOn(AiContextReader, "read").mockResolvedValue(null as never);
    jest.spyOn(AIService, "executeWithLogging").mockResolvedValue({
      content: JSON.stringify({
        summary: "Checkout fails when the cart has no items.",
        rootCause: "cart.items is undefined.",
        suggestedFix: "Guard against empty carts.",
        confidence: "high",
        category: "code",
        suspectFrames: [
          { file: "src/cart.ts", line: 42, function: "checkout" },
        ],
        nextSteps: ["Add a unit test for an empty cart."],
      }),
    } as never);

    const emitted: Array<TelemetryAiProgressStep> = [];

    const result: ExceptionExplanationResult = await ExceptionExplainer.explain(
      {
        telemetryExceptionId: EXCEPTION_ID,
        props: { tenantId: PROJECT_ID },
        onProgress: (step: TelemetryAiProgressStep) => {
          emitted.push(step);
        },
      },
    );

    expect(result.explanation.summary).toBe(
      "Checkout fails when the cart has no items.",
    );

    expect(emitted).toEqual(
      expect.arrayContaining([
        {
          id: TelemetryAiStepId.ReadException,
          status: TelemetryAiStepStatus.Running,
        },
        {
          id: TelemetryAiStepId.ReadException,
          status: TelemetryAiStepStatus.Done,
        },
        {
          id: TelemetryAiStepId.ReadLatestOccurrence,
          status: TelemetryAiStepStatus.Done,
          detail: {
            serviceName: "checkout-api",
            release: "2.3.2",
            hasTrace: true,
          },
        },
        {
          id: TelemetryAiStepId.ReadDeploys,
          status: TelemetryAiStepStatus.Done,
          detail: { count: 1 },
        },
        {
          id: TelemetryAiStepId.ReadTrace,
          status: TelemetryAiStepStatus.Done,
          detail: { count: 2, errorSpanCount: 1 },
        },
        {
          id: TelemetryAiStepId.ReadLogs,
          status: TelemetryAiStepStatus.Done,
          detail: { count: 1 },
        },
        {
          id: TelemetryAiStepId.WriteExplanation,
          status: TelemetryAiStepStatus.Running,
        },
        {
          id: TelemetryAiStepId.WriteExplanation,
          status: TelemetryAiStepStatus.Done,
        },
      ]),
    );
  });

  test("marks trace and logs steps as skipped when the latest occurrence has no trace", async () => {
    jest
      .spyOn(TelemetryExceptionService, "findOneById")
      .mockResolvedValue(makeException());
    jest
      .spyOn(TelemetryExceptionService, "getGroupFingerprintsOf")
      .mockResolvedValue(["fp-checkout-empty"]);
    jest
      .spyOn(TelemetryExceptionService, "updateOneById")
      .mockResolvedValue(undefined as never);
    jest.spyOn(AIService, "assertProjectAIEnabled").mockResolvedValue();
    jest.spyOn(Semaphore, "lock").mockResolvedValue(null as never);
    jest.spyOn(ExceptionInstanceService, "findBy").mockResolvedValue([]);
    jest.spyOn(ServiceService, "findOneById").mockResolvedValue(null);
    jest.spyOn(ChangeEventService, "findBy").mockResolvedValue([]);
    jest.spyOn(AiContextReader, "read").mockResolvedValue(null as never);
    jest.spyOn(AIService, "executeWithLogging").mockResolvedValue({
      content: JSON.stringify({
        summary: "Checkout fails when the cart is empty.",
        rootCause: "Missing null check.",
        suggestedFix: "Add null check.",
        confidence: "medium",
        category: "code",
        suspectFrames: [],
        nextSteps: [],
      }),
    } as never);

    const emitted: Array<TelemetryAiProgressStep> = [];

    await ExceptionExplainer.explain({
      telemetryExceptionId: EXCEPTION_ID,
      props: { tenantId: PROJECT_ID },
      onProgress: (step: TelemetryAiProgressStep) => {
        emitted.push(step);
      },
    });

    expect(emitted).toEqual(
      expect.arrayContaining([
        {
          id: TelemetryAiStepId.ReadTrace,
          status: TelemetryAiStepStatus.Skipped,
          detail: { hasTrace: false },
        },
        {
          id: TelemetryAiStepId.ReadLogs,
          status: TelemetryAiStepStatus.Skipped,
          detail: { hasTrace: false },
        },
      ]),
    );
  });
});
