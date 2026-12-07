/*
 * MonitorResource.monitorResource evaluates every result inside
 * MonitorStatusChangeFollowUp.runInEvaluation (#12321): a status change the
 * evaluation makes, while it holds the monitor's evaluation lock, waits in
 * the monitor's line for its follow-up job, rather than running the
 * network-site bridge and the Slack/Teams post there
 * (MonitorStatusFollowUpAfterEvaluation.test.ts shows what create() does
 * in it).
 *
 * The evaluation itself is stubbed: what is under test is the scope it
 * runs in.
 */

jest.mock("isolated-vm", () => {
  return {};
});

import MonitorResourceUtil from "../../../../Server/Utils/Monitor/MonitorResource";
import MonitorStatusChangeFollowUp from "../../../../Server/Utils/Monitor/MonitorStatusChangeFollowUp";
import ObjectID from "../../../../Types/ObjectID";
import ProbeApiIngestResponse from "../../../../Types/Probe/ProbeApiIngestResponse";
import { afterEach, describe, expect, it } from "@jest/globals";

type Evaluate = (
  dataToProcess: unknown,
  options?: unknown,
) => Promise<ProbeApiIngestResponse>;

function stubEvaluation(
  implementation: Evaluate,
): jest.SpyInstance<Promise<ProbeApiIngestResponse>, [unknown, unknown?]> {
  return jest
    .spyOn(
      MonitorResourceUtil as unknown as { evaluateResource: Evaluate },
      "evaluateResource",
    )
    .mockImplementation(implementation);
}

const RESULT: { monitorId: ObjectID } = {
  monitorId: new ObjectID("44444444-4444-4444-8444-444444444444"),
};

afterEach(() => {
  jest.restoreAllMocks();
});

describe("MonitorResource.monitorResource - the scope a result is evaluated in", () => {
  it("evaluates the result in a monitor evaluation, so its status changes are followed up after it", async () => {
    let isInEvaluation: boolean = false;
    const response: ProbeApiIngestResponse = {} as ProbeApiIngestResponse;

    const evaluate: jest.SpyInstance = stubEvaluation(async () => {
      isInEvaluation = MonitorStatusChangeFollowUp.isInEvaluation();
      return response;
    });

    const options: { reportingProbeId: ObjectID } = {
      reportingProbeId: new ObjectID("99999999-9999-4999-8999-999999999999"),
    };

    const returned: ProbeApiIngestResponse =
      await MonitorResourceUtil.monitorResource(RESULT as never, options);

    expect(isInEvaluation).toBe(true);
    expect(returned).toBe(response);
    expect(evaluate).toHaveBeenCalledWith(RESULT, options);

    // Nothing after it is.
    expect(MonitorStatusChangeFollowUp.isInEvaluation()).toBe(false);
  });

  it("passes on what the evaluation throws", async () => {
    stubEvaluation(async () => {
      throw new Error("monitor not found");
    });

    await expect(
      MonitorResourceUtil.monitorResource(RESULT as never),
    ).rejects.toThrow("monitor not found");
    expect(MonitorStatusChangeFollowUp.isInEvaluation()).toBe(false);
  });

  it("keeps each result's evaluation to itself when several run at once", async () => {
    const seen: Array<boolean> = [];

    stubEvaluation(async () => {
      await Promise.resolve();
      seen.push(MonitorStatusChangeFollowUp.isInEvaluation());
      return {} as ProbeApiIngestResponse;
    });

    await Promise.all([
      MonitorResourceUtil.monitorResource(RESULT as never),
      MonitorResourceUtil.monitorResource(RESULT as never),
    ]);

    expect(seen).toEqual([true, true]);
    expect(MonitorStatusChangeFollowUp.isInEvaluation()).toBe(false);
  });
});
