import "@testing-library/jest-dom";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { cleanup, render, screen } from "@testing-library/react";
import React from "react";
import { MemoryRouter } from "react-router-dom";
import ExecutionView from "../../../../App/FeatureSet/Dashboard/src/Pages/Runbook/View/ExecutionView";
import RunbookExecution from "../../../Models/DatabaseModels/RunbookExecution";
import Route from "../../../Types/API/Route";
import OneUptimeDate from "../../../Types/Date";
import { JSONArray } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import RunbookExecutionStatus from "../../../Types/Runbook/RunbookExecutionStatus";
import RunbookStepExecutionStatus from "../../../Types/Runbook/RunbookStepExecutionStatus";
import RunbookStepType from "../../../Types/Runbook/RunbookStepType";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import { goTo, PROJECT_ID } from "./SideMenuHarness";

/*
 * A RUN WHOSE QUEUE JOB WAS LOST, ON ITS PAGE (#12934).
 *
 * Runbook:RequeueLostScheduledRuns queues a Scheduled run again when its job
 * in the queue was lost before a worker took it, and keeps how many times
 * and when (requeueCount, lastRequeuedAt). The run's page says so, so
 * whoever reads it sees why it started late; a run never queued again says
 * nothing of it.
 */

const RUNBOOK_ID: string = "77777777-0000-4000-8000-0000000000f1";
const EXECUTION_ID: string = "88888888-0000-4000-8000-0000000000f1";
const REQUEUED_AT: Date = new Date("2026-12-04T03:10:00.000Z");

function makeExecution(requeueCount: number): RunbookExecution {
  const execution: RunbookExecution = new RunbookExecution();
  execution._id = EXECUTION_ID;
  execution.runbookId = new ObjectID(RUNBOOK_ID);
  execution.status = RunbookExecutionStatus.Scheduled;
  execution.requeueCount = requeueCount;
  if (requeueCount > 0) {
    execution.lastRequeuedAt = REQUEUED_AT;
  }
  execution.stepExecutions = [
    {
      step: {
        id: "step-1",
        order: 0,
        title: "Restore last night's backup",
        type: RunbookStepType.Bash,
        config: {},
      },
      status: RunbookStepExecutionStatus.Pending,
    },
  ] as unknown as JSONArray;
  return execution;
}

async function openRun(execution: RunbookExecution): Promise<void> {
  goTo(
    `/dashboard/${PROJECT_ID}/runbooks/${RUNBOOK_ID}/executions/${EXECUTION_ID}`,
  );

  jest.spyOn(ModelAPI, "getItem").mockImplementation((async () => {
    return execution;
  }) as unknown as typeof ModelAPI.getItem);
  jest.spyOn(ModelAPI, "getList").mockResolvedValue({
    data: [],
    count: 0,
    skip: 0,
    limit: 100,
  } as never);

  render(
    <MemoryRouter>
      <ExecutionView
        pageRoute={new Route("/runbooks/executions")}
        currentProject={null}
        hasPaymentMethod={true}
      />
    </MemoryRouter>,
  );

  await screen.findByText("Restore last night's backup");
}

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("a run OneUptime queued again, on its page", () => {
  test("says its job in the queue was lost, and when OneUptime queued it again", async () => {
    await openRun(makeExecution(1));

    const notice: HTMLElement = screen.getByTestId(
      "runbook-execution-requeued",
    );

    expect(notice).toHaveTextContent("Queued again");
    expect(notice).toHaveTextContent(
      `This run's job in OneUptime's queue was lost before a worker took it, for example because the queue's server restarted, so OneUptime queued the run again at ${OneUptimeDate.getDateAsLocalFormattedString(REQUEUED_AT)}.`,
    );
  });

  test("says how many times, and when last", async () => {
    await openRun(makeExecution(3));

    expect(screen.getByTestId("runbook-execution-requeued")).toHaveTextContent(
      `This run's job in OneUptime's queue was lost 3 times before a worker took it, for example because the queue's server restarted, so OneUptime queued the run again each time, the last at ${OneUptimeDate.getDateAsLocalFormattedString(REQUEUED_AT)}.`,
    );
  });

  test("says nothing of it for a run never queued again", async () => {
    await openRun(makeExecution(0));

    expect(
      screen.queryByTestId("runbook-execution-requeued"),
    ).not.toBeInTheDocument();
  });
});
