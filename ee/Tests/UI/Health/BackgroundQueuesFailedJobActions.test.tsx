import "@testing-library/jest-dom";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import React from "react";
import { MemoryRouter } from "react-router-dom";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import { JSONObject } from "Common/Types/JSON";
import Toast from "Common/UI/Utils/Toast";
import BackgroundQueues from "../../../AdminDashboard/Health/BackgroundQueues";

/*
 * A QUEUE'S FAILED JOBS, RETRIED OR DISCARDED FROM BACKGROUND QUEUES
 * (#12933), on the Enterprise Edition: the failed jobs a queue keeps, with
 * Retry All - the dialog's one primary action - and Discard All beside
 * Refresh, which asks first, naming how many the queue keeps. Each says
 * what it did in a toast, then the dialog reads the queue's failed jobs
 * again; a refusal says why in the dialog.
 */

jest.mock("Common/UI/Config", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "Common/UI/Config",
  ) as Record<string, unknown>;

  const mocked: Record<string, unknown> = { ...actual };

  Object.defineProperty(mocked, "BILLING_ENABLED", {
    get: (): boolean => {
      return false;
    },
  });

  return mocked;
});

const mockApiGet: jest.Mock = jest.fn();
const mockApiPost: jest.Mock = jest.fn();

jest.mock("Common/UI/Utils/API/API", () => {
  const ErrorResponse: typeof import("Common/Types/API/HTTPErrorResponse").default =
    (
      jest.requireActual("Common/Types/API/HTTPErrorResponse") as {
        default: typeof import("Common/Types/API/HTTPErrorResponse").default;
      }
    ).default;

  return {
    __esModule: true,
    default: {
      get: (...args: Array<unknown>): unknown => {
        return mockApiGet(...args);
      },
      post: (...args: Array<unknown>): unknown => {
        return mockApiPost(...args);
      },
      getFriendlyMessage: (err: unknown): string => {
        return err instanceof ErrorResponse ? err.message : String(err);
      },
    },
  };
});

const WAIT: { timeout: number } = { timeout: 20000 };

// The queue's failed jobs: the latest one shown, 12 kept.
function respondWithFailedJobs(failedJobs: Array<JSONObject>): void {
  mockApiGet.mockResolvedValue(
    new HTTPResponse<JSONObject>(
      200,
      {
        name: "AuditLogWrite",
        stats: { failed: failedJobs.length > 0 ? 12 : 0 },
        failedJobs: failedJobs,
      } as unknown as JSONObject,
      {},
    ),
  );
}

const FAILED_JOB: JSONObject = {
  id: "41",
  name: "AuditLog:Write",
  failedReason: "ClickHouse refused the insert",
  attemptsMade: 20,
};

function answerAction(answer: JSONObject): void {
  mockApiPost.mockResolvedValue(new HTTPResponse<JSONObject>(200, answer, {}));
}

function postedPath(): string {
  const request: { url: URL } = mockApiPost.mock.calls[0]?.[0] as { url: URL };

  return new globalThis.URL(request.url.toString()).pathname;
}

async function openFailedJobs(): Promise<void> {
  render(
    <MemoryRouter>
      <BackgroundQueues
        queues={[
          {
            name: "AuditLogWrite",
            waiting: 0,
            active: 0,
            completed: 0,
            failed: 12,
            delayed: 0,
            total: 12,
            error: false,
          },
        ]}
        isRefreshing={false}
        onRefresh={(): void => {
          return undefined;
        }}
      />
    </MemoryRouter>,
  );
  fireEvent.click(screen.getByText("View failures"));
  await waitFor(() => {
    expect(mockApiGet).toHaveBeenCalledTimes(1);
  }, WAIT);
}

// The global jest's spy, as the file's jest.mock and jest.fn are.
let success: jest.SpyInstance;

beforeEach(() => {
  mockApiGet.mockReset();
  mockApiPost.mockReset();
  success = jest.spyOn(Toast, "success").mockReturnValue("toast");
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("a queue's failed jobs on Background Queues", () => {
  test("Retry All runs every failed job the queue keeps, says how many, and reads them again", async () => {
    respondWithFailedJobs([FAILED_JOB]);
    answerAction({
      queue: "AuditLogWrite",
      job: null,
      action: "retry",
      count: 12,
    });

    await openFailedJobs();
    await screen.findByText("AuditLog:Write", {}, WAIT);

    const retryAll: HTMLElement = screen.getByTestId(
      "modal-footer-submit-button",
    );

    expect(retryAll).toHaveTextContent("Retry All");

    fireEvent.click(retryAll);

    await waitFor(() => {
      expect(success).toHaveBeenCalledTimes(1);
    }, WAIT);

    expect(postedPath()).toMatch(
      /\/admin\/health\/queues\/AuditLogWrite\/failed-jobs\/retry$/,
    );
    expect((mockApiPost.mock.calls[0]?.[0] as { data: unknown }).data).toEqual(
      {},
    );
    expect(String(success.mock.calls[0]?.[0])).toContain(
      "12 failed jobs of the AuditLogWrite queue run again",
    );
    await waitFor(() => {
      expect(mockApiGet).toHaveBeenCalledTimes(2);
    }, WAIT);
  });

  test("Discard All asks first, naming how many the queue keeps, and discards them once confirmed", async () => {
    respondWithFailedJobs([FAILED_JOB]);
    answerAction({
      queue: "AuditLogWrite",
      job: null,
      action: "discard",
      count: 12,
    });

    await openFailedJobs();
    fireEvent.click(
      await screen.findByTestId("failed-jobs-discard-all", {}, WAIT),
    );

    expect(
      await screen.findByTestId("confirm-modal-description", {}, WAIT),
    ).toHaveTextContent(
      "Discard the 12 failed jobs the AuditLogWrite queue keeps? They are removed with their data, and never run.",
    );
    // Asking discards nothing.
    expect(mockApiPost).not.toHaveBeenCalled();

    fireEvent.click(screen.getByTestId("modal-footer-submit-button"));

    await waitFor(() => {
      expect(success).toHaveBeenCalledTimes(1);
    }, WAIT);

    expect(postedPath()).toMatch(
      /\/admin\/health\/queues\/AuditLogWrite\/failed-jobs\/discard$/,
    );
    expect(String(success.mock.calls[0]?.[0])).toContain(
      "12 failed jobs of the AuditLogWrite queue discarded",
    );
    // Back to the queue's failed jobs, read again.
    await waitFor(() => {
      expect(mockApiGet).toHaveBeenCalledTimes(2);
    }, WAIT);
    expect(
      screen.queryByTestId("confirm-modal-description"),
    ).not.toBeInTheDocument();
  });

  test("a queue with no failed job left offers neither", async () => {
    respondWithFailedJobs([]);

    await openFailedJobs();
    await screen.findByText("This queue has no recent failures.", {}, WAIT);

    expect(
      screen.queryByTestId("modal-footer-submit-button"),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByTestId("failed-jobs-discard-all"),
    ).not.toBeInTheDocument();
    expect(screen.getByTestId("failed-jobs-refresh")).toBeInTheDocument();
  });

  test("a refused retry says why in the dialog, and nothing is said to be done", async () => {
    respondWithFailedJobs([FAILED_JOB]);
    mockApiPost.mockResolvedValue(
      new HTTPErrorResponse(
        500,
        { message: "Connection is closed." } as JSONObject,
        {},
      ),
    );

    await openFailedJobs();
    await screen.findByText("AuditLog:Write", {}, WAIT);
    fireEvent.click(screen.getByTestId("modal-footer-submit-button"));

    expect(
      await screen.findByText(/Connection is closed\./, {}, WAIT),
    ).toBeInTheDocument();
    expect(success).not.toHaveBeenCalled();
  });
});
