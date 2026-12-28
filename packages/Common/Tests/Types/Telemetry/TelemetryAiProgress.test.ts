import { describe, expect, test } from "@jest/globals";
import {
  createInitialTelemetryAiSteps,
  EXCEPTION_DIGEST_STEP_ORDER,
  EXCEPTION_DUPLICATE_STEP_ORDER,
  EXCEPTION_EXPLAIN_STEP_ORDER,
  markRunningStepsFailed,
  readTelemetryAiProgressStep,
  readTelemetryAiProgressSteps,
  readTelemetryAiStreamEvent,
  TelemetryAiProgressStep,
  TelemetryAiStepId,
  TelemetryAiStepStatus,
  upsertTelemetryAiProgressStep,
} from "../../../Types/Telemetry/TelemetryAiProgress";

describe("TelemetryAiProgress", () => {
  test("reads valid progress steps and bounds/cleans details", () => {
    const step: TelemetryAiProgressStep | null = readTelemetryAiProgressStep({
      id: TelemetryAiStepId.ReadTrace,
      status: TelemetryAiStepStatus.Done,
      detail: {
        count: 14,
        errorSpanCount: 2,
        serviceName: "  checkout-api  ",
        release: "2.3.2",
        hasTrace: true,
        fromCache: false,
      },
    });

    expect(step).toEqual({
      id: TelemetryAiStepId.ReadTrace,
      status: TelemetryAiStepStatus.Done,
      detail: {
        count: 14,
        errorSpanCount: 2,
        serviceName: "checkout-api",
        release: "2.3.2",
        hasTrace: true,
        fromCache: false,
      },
    });
  });

  test("rejects unknown step ids, invalid statuses, and malformed inputs", () => {
    expect(readTelemetryAiProgressStep(null)).toBeNull();
    expect(readTelemetryAiProgressStep("step")).toBeNull();
    expect(readTelemetryAiProgressStep([])).toBeNull();
    expect(
      readTelemetryAiProgressStep({
        id: "not_a_real_step",
        status: TelemetryAiStepStatus.Done,
      }),
    ).toBeNull();
    expect(
      readTelemetryAiProgressStep({
        id: TelemetryAiStepId.ReadTrace,
        status: "bogus",
      }),
    ).toBeNull();
  });

  test("drops invalid or negative detail fields while preserving valid step", () => {
    const step: TelemetryAiProgressStep | null = readTelemetryAiProgressStep({
      id: TelemetryAiStepId.ReadLogs,
      status: TelemetryAiStepStatus.Done,
      detail: {
        count: -5,
        errorSpanCount: 1.5,
        serviceName: "   ",
        hasTrace: "yes",
      },
    });

    expect(step).toEqual({
      id: TelemetryAiStepId.ReadLogs,
      status: TelemetryAiStepStatus.Done,
    });
  });

  test("truncates overlong detail strings safely", () => {
    const longService: string = "a".repeat(250);
    const step: TelemetryAiProgressStep | null = readTelemetryAiProgressStep({
      id: TelemetryAiStepId.ReadLatestOccurrence,
      status: TelemetryAiStepStatus.Done,
      detail: {
        serviceName: longService,
      },
    });

    expect(step?.detail?.serviceName?.length).toBeLessThanOrEqual(200);
    expect(step?.detail?.serviceName?.endsWith("…")).toBe(true);
  });

  test("reads arrays of steps and skips invalid entries", () => {
    const steps: Array<TelemetryAiProgressStep> = readTelemetryAiProgressSteps([
      {
        id: TelemetryAiStepId.ReadException,
        status: TelemetryAiStepStatus.Done,
      },
      { id: "invalid", status: "done" },
      null,
      {
        id: TelemetryAiStepId.ReadDeploys,
        status: TelemetryAiStepStatus.Done,
        detail: { count: 3 },
      },
    ]);

    expect(steps).toEqual([
      {
        id: TelemetryAiStepId.ReadException,
        status: TelemetryAiStepStatus.Done,
      },
      {
        id: TelemetryAiStepId.ReadDeploys,
        status: TelemetryAiStepStatus.Done,
        detail: { count: 3 },
      },
    ]);
    expect(readTelemetryAiProgressSteps("not-an-array")).toEqual([]);
  });

  test("parses step, result, and error stream events", () => {
    expect(
      readTelemetryAiStreamEvent({
        type: "step",
        step: {
          id: TelemetryAiStepId.ReadDeploys,
          status: TelemetryAiStepStatus.Running,
        },
      }),
    ).toEqual({
      type: "step",
      step: {
        id: TelemetryAiStepId.ReadDeploys,
        status: TelemetryAiStepStatus.Running,
      },
    });

    expect(
      readTelemetryAiStreamEvent({
        type: "result",
        data: { explanation: { summary: "ok" } },
      }),
    ).toEqual({
      type: "result",
      data: { explanation: { summary: "ok" } },
    });

    expect(
      readTelemetryAiStreamEvent({
        type: "error",
        message: "AI is turned off for this project.",
        statusCode: 400,
        reference: "req-1234",
      }),
    ).toEqual({
      type: "error",
      message: "AI is turned off for this project.",
      statusCode: 400,
      reference: "req-1234",
    });

    expect(readTelemetryAiStreamEvent({ type: "result", data: [] })).toBeNull();
    expect(readTelemetryAiStreamEvent({ type: "unknown" })).toBeNull();
    expect(readTelemetryAiStreamEvent(null)).toBeNull();
  });

  test("creates initial pending steps for all three AI flows", () => {
    const explainSteps: Array<TelemetryAiProgressStep> =
      createInitialTelemetryAiSteps(EXCEPTION_EXPLAIN_STEP_ORDER);
    const digestSteps: Array<TelemetryAiProgressStep> =
      createInitialTelemetryAiSteps(EXCEPTION_DIGEST_STEP_ORDER);
    const dupSteps: Array<TelemetryAiProgressStep> =
      createInitialTelemetryAiSteps(EXCEPTION_DUPLICATE_STEP_ORDER);

    expect(explainSteps).toHaveLength(6);
    expect(
      explainSteps.every((s: TelemetryAiProgressStep): boolean => {
        return s.status === TelemetryAiStepStatus.Pending;
      }),
    ).toBe(true);
    expect(
      digestSteps.map((s: TelemetryAiProgressStep): TelemetryAiStepId => {
        return s.id;
      }),
    ).toEqual([
      TelemetryAiStepId.ReadRecentExceptions,
      TelemetryAiStepId.WriteDigest,
    ]);
    expect(
      dupSteps.map((s: TelemetryAiProgressStep): TelemetryAiStepId => {
        return s.id;
      }),
    ).toEqual([
      TelemetryAiStepId.ReadSimilarExceptions,
      TelemetryAiStepId.CompareExceptions,
    ]);
  });

  test("upserts steps in place while preserving order and merging details", () => {
    let steps: Array<TelemetryAiProgressStep> = createInitialTelemetryAiSteps([
      TelemetryAiStepId.ReadException,
      TelemetryAiStepId.ReadTrace,
    ]);

    steps = upsertTelemetryAiProgressStep(steps, {
      id: TelemetryAiStepId.ReadTrace,
      status: TelemetryAiStepStatus.Running,
      detail: { hasTrace: true },
    });
    steps = upsertTelemetryAiProgressStep(steps, {
      id: TelemetryAiStepId.ReadTrace,
      status: TelemetryAiStepStatus.Done,
      detail: { count: 9, errorSpanCount: 1 },
    });
    steps = upsertTelemetryAiProgressStep(steps, {
      id: TelemetryAiStepId.WriteExplanation,
      status: TelemetryAiStepStatus.Running,
    });

    expect(steps).toEqual([
      {
        id: TelemetryAiStepId.ReadException,
        status: TelemetryAiStepStatus.Pending,
      },
      {
        id: TelemetryAiStepId.ReadTrace,
        status: TelemetryAiStepStatus.Done,
        detail: { hasTrace: true, count: 9, errorSpanCount: 1 },
      },
      {
        id: TelemetryAiStepId.WriteExplanation,
        status: TelemetryAiStepStatus.Running,
      },
    ]);
  });

  test("marks only running steps as failed when an error interrupts a run", () => {
    const steps: Array<TelemetryAiProgressStep> = [
      {
        id: TelemetryAiStepId.ReadException,
        status: TelemetryAiStepStatus.Done,
      },
      {
        id: TelemetryAiStepId.ReadTrace,
        status: TelemetryAiStepStatus.Skipped,
      },
      {
        id: TelemetryAiStepId.WriteExplanation,
        status: TelemetryAiStepStatus.Running,
      },
      {
        id: TelemetryAiStepId.ReadLogs,
        status: TelemetryAiStepStatus.Pending,
      },
    ];

    expect(markRunningStepsFailed(steps)).toEqual([
      {
        id: TelemetryAiStepId.ReadException,
        status: TelemetryAiStepStatus.Done,
      },
      {
        id: TelemetryAiStepId.ReadTrace,
        status: TelemetryAiStepStatus.Skipped,
      },
      {
        id: TelemetryAiStepId.WriteExplanation,
        status: TelemetryAiStepStatus.Failed,
      },
      {
        id: TelemetryAiStepId.ReadLogs,
        status: TelemetryAiStepStatus.Pending,
      },
    ]);
  });
});
