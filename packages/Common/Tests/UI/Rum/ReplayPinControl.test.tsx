import "@testing-library/jest-dom";
import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import * as React from "react";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  it,
  jest,
} from "@jest/globals";
import ObjectID from "../../../Types/ObjectID";
import { setDateDisplayLanguage } from "../../../Types/DateLanguage";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import getJestMockFunction, { MockFunction } from "../../MockType";
import {
  advance,
  resetTabVisibility,
  setTabVisibility,
  tickOnTheInterval,
} from "../../App/Dashboard/SlowLoadHarness";
import {
  Deferred,
  deferred,
} from "../../App/Dashboard/TimeRangeZoomPageHarness";
import { REPLAY_CONTROL_HEIGHT_CLASS } from "../../../../App/FeatureSet/Dashboard/src/Components/SessionReplay/ReplayUi";

/*
 * Pin / Unpin on the player header.
 *
 * player-shell-14: the previous control swallowed create and delete
 * failures (a 403 or a plan limit showed a spinner and then the same "Pin
 * recording" button), disappeared for the whole visit on any initial load
 * failure, and unpinned on one click. Every one of those is pinned in the
 * other direction here, along with the worker's semantics the copy has to
 * reflect (a pin on a still-recording session waits for finalization; a pin
 * with nothing to protect is deleted by the worker; an unpin's copies go
 * within an hour).
 */

const getListMock: MockFunction = getJestMockFunction();
const createMock: MockFunction = getJestMockFunction();
const deleteItemMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (...args: Array<unknown>) => {
        return getListMock(...args);
      },
      create: (...args: Array<unknown>) => {
        return createMock(...args);
      },
      deleteItem: (...args: Array<unknown>) => {
        return deleteItemMock(...args);
      },
    },
  };
});

/* Imported after the mock is registered so the component sees it. */
import ReplayPinControl, {
  PENDING_POLL_INTERVAL_MS,
  PIN_PENDING_COPY,
  PIN_REMOVED_COPY,
  PIN_UNPINNED_COPY,
} from "../../../../App/FeatureSet/Dashboard/src/Components/SessionReplay/ReplayPinControl";

const APP_ID: ObjectID = new ObjectID("0193c0de-1111-4aaa-8bbb-000000000001");
const PIN_ID: string = "0193c0de-2222-4aaa-8bbb-000000000002";
const SESSION_ID: string = "a1b2c3d4e5f60718293a4b5c6d7e8f90";

interface PinRow {
  id: ObjectID;
  materializedAt?: Date | undefined;
  expiresAt?: Date | undefined;
}

function pinRow(overrides?: Partial<PinRow>): PinRow {
  return { id: new ObjectID(PIN_ID), ...overrides };
}

function listResult(rows: Array<PinRow>): {
  data: Array<PinRow>;
  count: number;
} {
  return { data: rows, count: rows.length };
}

function httpError(statusCode: number, message: string): HTTPErrorResponse {
  return new HTTPErrorResponse(statusCode, { message: message }, {});
}

function renderControl(): ReturnType<typeof render> {
  return render(
    <ReplayPinControl rumApplicationId={APP_ID} sessionId={SESSION_ID} />,
  );
}

function expectReplayActionButton(button: HTMLElement): void {
  expect(button.className).toContain(REPLAY_CONTROL_HEIGHT_CLASS);
  expect(button.className).toContain("rounded-lg");
  expect(button.className).toContain("w-8");
  expect(button.className).toContain("sm:w-auto");
  expect(button.className).not.toContain("btn-outline-secondary");
}

beforeEach(() => {
  getListMock.mockReset();
  createMock.mockReset();
  deleteItemMock.mockReset();
  /*
   * The pending poll spreads each read by up to 10% either way (#12692);
   * pinned at the middle, it reads exactly every 15 seconds.
   */
  tickOnTheInterval();
});

afterEach(() => {
  jest.restoreAllMocks();
  resetTabVisibility();
});

describe("ReplayPinControl initial load", () => {
  it("offers 'Pin recording' when nothing is pinned", async () => {
    getListMock.mockResolvedValue(listResult([]));

    renderControl();

    const button: HTMLElement = await screen.findByTestId("replay-pin-button");

    expect(button).toHaveTextContent("Pin recording");
    expectReplayActionButton(button);
    expect(screen.queryByTestId("replay-pin-status")).not.toBeInTheDocument();
  });

  it("hides the control only for a permission denial", async () => {
    getListMock.mockRejectedValue(httpError(403, "Forbidden"));

    const { container } = renderControl();

    await waitFor(() => {
      expect(getListMock).toHaveBeenCalledTimes(1);
    });

    expect(container).toBeEmptyDOMElement();
  });

  it("keeps the control with the cause and a Retry on any other load failure", async () => {
    getListMock
      .mockRejectedValueOnce(httpError(500, "Database is unavailable"))
      .mockResolvedValueOnce(listResult([]));

    renderControl();

    const error: HTMLElement = await screen.findByTestId("replay-pin-error");

    expect(error).toHaveTextContent("Database is unavailable");
    expect(error.className).toContain("whitespace-normal");
    expect(error.className).not.toContain("truncate");

    const retry: HTMLElement = screen.getByTestId("replay-pin-retry");

    expectReplayActionButton(retry);
    fireEvent.click(retry);

    expect(await screen.findByTestId("replay-pin-button")).toHaveTextContent(
      "Pin recording",
    );
    expect(screen.queryByTestId("replay-pin-error")).not.toBeInTheDocument();
  });

  it("says a pending pin protects nothing until the recording ends", async () => {
    getListMock.mockResolvedValue(listResult([pinRow()]));

    renderControl();

    const status: HTMLElement = await screen.findByTestId("replay-pin-status");

    expect(status).toHaveTextContent(PIN_PENDING_COPY);
    expect(status.className).toContain("max-w-full");
    expect(status.querySelector(".truncate")).not.toBeNull();
    expect(PIN_PENDING_COPY).toContain("when the recording ends");
    expect(PIN_PENDING_COPY).toContain("10 minutes");
  });

  it("shows a materialized pin as protected, with its lapse date", async () => {
    getListMock.mockResolvedValue(
      listResult([
        pinRow({
          materializedAt: new Date("2026-09-01T10:00:00Z"),
          expiresAt: new Date("2028-09-01T10:00:00Z"),
        }),
      ]),
    );

    renderControl();

    const status: HTMLElement = await screen.findByTestId("replay-pin-status");

    expect(status).toHaveTextContent("Pinned");
    expect(status.getAttribute("title")).toContain("pinned retention until");
    expectReplayActionButton(screen.getByTestId("replay-unpin-button"));
  });

  /*
   * The pin's other states and the replay's words are still English, so
   * its lapse date is too on a German page: one German state among English
   * ones would read as a mistake.
   */
  it("keeps the protected pin's lapse date in English on a German page", async () => {
    setDateDisplayLanguage("de");

    try {
      getListMock.mockResolvedValue(
        listResult([
          pinRow({
            materializedAt: new Date("2026-09-01T10:00:00Z"),
            expiresAt: new Date("2028-09-01T10:00:00Z"),
          }),
        ]),
      );

      renderControl();

      const status: HTMLElement =
        await screen.findByTestId("replay-pin-status");
      const title: string = status.getAttribute("title") || "";

      expect(title).toContain("pinned retention until Sep");
      expect(title).not.toContain("Sept.");
    } finally {
      setDateDisplayLanguage(null);
    }
  });
});

describe("ReplayPinControl pin", () => {
  it("creates the pin and reloads into the pending state", async () => {
    getListMock
      .mockResolvedValueOnce(listResult([]))
      .mockResolvedValueOnce(listResult([pinRow()]));
    createMock.mockResolvedValue({});

    renderControl();

    fireEvent.click(await screen.findByTestId("replay-pin-button"));

    expect(await screen.findByTestId("replay-pin-status")).toHaveTextContent(
      PIN_PENDING_COPY,
    );
    expect(createMock).toHaveBeenCalledTimes(1);

    const created: { model: { sessionId?: string } } = createMock.mock
      .calls[0]![0] as { model: { sessionId?: string } };

    expect(created.model.sessionId).toBe(SESSION_ID);
  });

  it("keeps the pin action stable and announces it as busy while creating", async () => {
    let resolveCreate: (() => void) | undefined;

    getListMock.mockResolvedValue(listResult([]));
    createMock.mockImplementation((): Promise<void> => {
      return new Promise<void>((resolve: () => void): void => {
        resolveCreate = resolve;
      });
    });

    renderControl();

    const button: HTMLElement = await screen.findByTestId("replay-pin-button");

    fireEvent.click(button);

    await waitFor((): void => {
      const workingButton: HTMLElement =
        screen.getByTestId("replay-pin-button");

      expect(workingButton).toBeDisabled();
      expect(workingButton).toHaveAttribute("aria-busy", "true");
      expect(workingButton).toHaveTextContent("Pin recording");
      expectReplayActionButton(workingButton);
    });

    await act(async (): Promise<void> => {
      resolveCreate?.();
      await Promise.resolve();
    });

    await waitFor((): void => {
      const idleButton: HTMLElement = screen.getByTestId("replay-pin-button");

      expect(idleButton).not.toBeDisabled();
      expect(idleButton).not.toHaveAttribute("aria-busy");
    });
  });

  it("surfaces a create failure with the server's message and offers a retry", async () => {
    getListMock.mockResolvedValue(listResult([]));
    createMock.mockRejectedValueOnce(
      httpError(402, "Pinned recordings are not included in your plan"),
    );

    renderControl();

    fireEvent.click(await screen.findByTestId("replay-pin-button"));

    expect(await screen.findByTestId("replay-pin-error")).toHaveTextContent(
      "Pinned recordings are not included in your plan",
    );
    expect(screen.getByTestId("replay-pin-button")).toHaveTextContent(
      "Retry pin",
    );

    /* The retry runs the create again and clears the error on success. */
    createMock.mockResolvedValueOnce({});
    getListMock.mockResolvedValue(listResult([pinRow()]));

    fireEvent.click(screen.getByTestId("replay-pin-button"));

    expect(await screen.findByTestId("replay-pin-status")).toHaveTextContent(
      PIN_PENDING_COPY,
    );
    expect(screen.queryByTestId("replay-pin-error")).not.toBeInTheDocument();
    expect(createMock).toHaveBeenCalledTimes(2);
  });
});

describe("ReplayPinControl unpin", () => {
  const protectedRow: PinRow = pinRow({
    materializedAt: new Date("2026-09-01T10:00:00Z"),
  });

  it("asks for confirmation before deleting, and says what happens to the copies", async () => {
    getListMock.mockResolvedValue(listResult([protectedRow]));

    renderControl();

    fireEvent.click(await screen.findByTestId("replay-unpin-button"));

    expect(deleteItemMock).not.toHaveBeenCalled();
    expect(screen.getByTestId("modal-title")).toHaveTextContent(
      "Unpin this recording?",
    );
    expect(screen.getByTestId("confirm-modal-description")).toHaveTextContent(
      "removed within an hour",
    );
  });

  it("cancelling the confirmation deletes nothing", async () => {
    getListMock.mockResolvedValue(listResult([protectedRow]));

    renderControl();

    fireEvent.click(await screen.findByTestId("replay-unpin-button"));
    fireEvent.click(screen.getByText("Cancel"));

    await waitFor(() => {
      expect(screen.queryByTestId("modal-title")).not.toBeInTheDocument();
    });

    expect(deleteItemMock).not.toHaveBeenCalled();
    expect(screen.getByTestId("replay-pin-status")).toHaveTextContent("Pinned");
  });

  it("confirming deletes the pin and tells the viewer the copy goes within an hour", async () => {
    getListMock
      .mockResolvedValueOnce(listResult([protectedRow]))
      .mockResolvedValueOnce(listResult([]));
    deleteItemMock.mockResolvedValue(undefined);

    renderControl();

    fireEvent.click(await screen.findByTestId("replay-unpin-button"));
    fireEvent.click(screen.getByTestId("modal-footer-submit-button"));

    /*
     * The status element exists before and after the unpin (it flips from
     * "Pinned" to the unpinned copy), so wait on the content, not the node.
     */
    await waitFor(() => {
      expect(screen.getByTestId("replay-pin-status")).toHaveTextContent(
        PIN_UNPINNED_COPY,
      );
    });
    expect(PIN_UNPINNED_COPY).toContain("within an hour");
    expect(deleteItemMock).toHaveBeenCalledTimes(1);

    const deleted: { id: ObjectID } = deleteItemMock.mock.calls[0]![0] as {
      id: ObjectID;
    };

    expect(deleted.id.toString()).toBe(PIN_ID);
    /* The viewer can pin again from here. */
    expect(screen.getByTestId("replay-pin-button")).toHaveTextContent(
      "Pin recording",
    );
  });

  it("surfaces a delete failure inside the confirmation and keeps the pin", async () => {
    getListMock.mockResolvedValue(listResult([protectedRow]));
    deleteItemMock.mockRejectedValueOnce(
      httpError(500, "Could not reach the database"),
    );

    renderControl();

    fireEvent.click(await screen.findByTestId("replay-unpin-button"));
    fireEvent.click(screen.getByTestId("modal-footer-submit-button"));

    await waitFor(() => {
      expect(screen.getByTestId("modal")).toHaveTextContent(
        "Could not reach the database",
      );
    });

    /* Still pinned, still confirmable. */
    expect(screen.getByTestId("replay-pin-status")).toHaveTextContent("Pinned");
    expect(screen.getByTestId("modal-title")).toBeInTheDocument();
  });
});

describe("ReplayPinControl pending poll", () => {
  it("polls a pending pin and, when the worker has removed it, says so instead of reverting silently", async () => {
    jest.useFakeTimers();

    try {
      getListMock
        .mockResolvedValueOnce(listResult([pinRow()]))
        .mockResolvedValueOnce(listResult([]));

      renderControl();

      expect(await screen.findByTestId("replay-pin-status")).toHaveTextContent(
        PIN_PENDING_COPY,
      );

      await act(async () => {
        jest.advanceTimersByTime(PENDING_POLL_INTERVAL_MS + 10);
      });

      await waitFor(() => {
        expect(screen.getByTestId("replay-pin-status")).toHaveTextContent(
          PIN_REMOVED_COPY,
        );
      });
      expect(PIN_REMOVED_COPY).toContain("already expired");
      expect(getListMock).toHaveBeenCalledTimes(2);
      /* Pinning again is offered, but never as a silent "Pin recording". */
      expect(screen.getByTestId("replay-pin-button")).toBeInTheDocument();
    } finally {
      jest.useRealTimers();
    }
  });

  it("promotes a pending pin to protected once the materializer stamps it", async () => {
    jest.useFakeTimers();

    try {
      getListMock
        .mockResolvedValueOnce(listResult([pinRow()]))
        .mockResolvedValueOnce(
          listResult([pinRow({ materializedAt: new Date() })]),
        );

      renderControl();

      expect(await screen.findByTestId("replay-pin-status")).toHaveTextContent(
        PIN_PENDING_COPY,
      );

      await act(async () => {
        jest.advanceTimersByTime(PENDING_POLL_INTERVAL_MS + 10);
      });

      await waitFor(() => {
        expect(screen.getByTestId("replay-pin-status")).toHaveTextContent(
          "Pinned",
        );
      });
    } finally {
      jest.useRealTimers();
    }
  });

  it("keeps the pending state through a transient poll failure", async () => {
    jest.useFakeTimers();

    try {
      getListMock
        .mockResolvedValueOnce(listResult([pinRow()]))
        .mockRejectedValueOnce(httpError(502, "Bad gateway"));

      renderControl();

      expect(await screen.findByTestId("replay-pin-status")).toHaveTextContent(
        PIN_PENDING_COPY,
      );

      await act(async () => {
        jest.advanceTimersByTime(PENDING_POLL_INTERVAL_MS + 10);
      });

      await waitFor(() => {
        expect(getListMock).toHaveBeenCalledTimes(2);
      });

      expect(screen.getByTestId("replay-pin-status")).toHaveTextContent(
        PIN_PENDING_COPY,
      );
      expect(screen.queryByTestId("replay-pin-error")).not.toBeInTheDocument();
    } finally {
      jest.useRealTimers();
    }
  });
});

/*
 * #12692: a pending pin is read again only while its tab is shown. The
 * poll ran on a setInterval of its own, 240 reads an hour in a tab left
 * hidden - and a recording stays pending until about ten minutes after its
 * last activity, so a pin made on a live session waits a long while.
 */
describe("ReplayPinControl pending poll while the tab is hidden", () => {
  const MINUTE_MS: number = 60 * 1000;

  beforeEach(() => {
    jest.useFakeTimers();
  });

  afterEach(() => {
    jest.useRealTimers();
  });

  it("hidden for an hour it reads nothing; shown again, once at once, and again 15 seconds later", async () => {
    getListMock.mockResolvedValue(listResult([pinRow()]));

    renderControl();

    expect(await screen.findByTestId("replay-pin-status")).toHaveTextContent(
      PIN_PENDING_COPY,
    );
    expect(getListMock).toHaveBeenCalledTimes(1);

    await setTabVisibility("hidden");
    await advance(60 * MINUTE_MS);
    expect(getListMock).toHaveBeenCalledTimes(1);

    await setTabVisibility("visible");
    expect(getListMock).toHaveBeenCalledTimes(2);

    await advance(PENDING_POLL_INTERVAL_MS - 1_000);
    expect(getListMock).toHaveBeenCalledTimes(2);
    await advance(1_000);
    expect(getListMock).toHaveBeenCalledTimes(3);
    expect(screen.getByTestId("replay-pin-status")).toHaveTextContent(
      PIN_PENDING_COPY,
    );
  });

  it("a read that outlasts the 15 seconds is left to land: no read starts on top of it", async () => {
    getListMock.mockResolvedValueOnce(listResult([pinRow()]));

    renderControl();

    await screen.findByTestId("replay-pin-status");

    const held: Deferred<unknown> = deferred<unknown>();
    getListMock.mockImplementation(() => {
      return held.promise;
    });

    await advance(PENDING_POLL_INTERVAL_MS);
    expect(getListMock).toHaveBeenCalledTimes(2);

    // A minute goes by while it runs: not a read among them.
    await advance(MINUTE_MS);
    expect(getListMock).toHaveBeenCalledTimes(2);

    getListMock.mockResolvedValue(
      listResult([pinRow({ materializedAt: new Date() })]),
    );
    await act(async () => {
      held.resolve(listResult([pinRow()]));
    });

    // The next 15 seconds read once more, not the four it skipped.
    await advance(PENDING_POLL_INTERVAL_MS);
    expect(getListMock).toHaveBeenCalledTimes(3);
    expect(screen.getByTestId("replay-pin-status")).toHaveTextContent("Pinned");

    // Protected now: nothing is pending, so nothing is read again.
    await advance(10 * MINUTE_MS);
    expect(getListMock).toHaveBeenCalledTimes(3);
  });
});

/*
 * The header is one compact bar above the picture now, and this control
 * sits inside its actions group. The three long, honest sentences it has
 * to say - a pending pin protects nothing yet, an unpin takes an hour, a
 * worker-removed pin had nothing left to protect - wrapped that group
 * onto a second and third row when they were rendered inline, which cost
 * the recording two rows of height for a message about retention.
 *
 * The fix is NOT to shorten the copy: every sentence is still in the DOM
 * and still read out. What changed is that the badge draws two words and
 * carries the sentence in an sr-only span and in its tooltip.
 */
describe("ReplayPinControl compact status copy", () => {
  const protectedRow: PinRow = pinRow({
    materializedAt: new Date("2026-09-01T10:00:00Z"),
  });

  function visiblePart(status: HTMLElement): HTMLElement {
    return status.querySelector("[aria-hidden='true']") as HTMLElement;
  }

  function announcedPart(status: HTMLElement): HTMLElement {
    return status.querySelector(".sr-only") as HTMLElement;
  }

  it("draws a pending pin as two words and keeps the whole sentence readable", async () => {
    getListMock.mockResolvedValue(listResult([pinRow()]));

    renderControl();

    const status: HTMLElement = await screen.findByTestId("replay-pin-status");

    expect(visiblePart(status)).toHaveTextContent("Pin pending");
    expect(announcedPart(status)).toHaveTextContent(PIN_PENDING_COPY);
    /* The full copy is still what the status CONTAINS, for tests and AT. */
    expect(status).toHaveTextContent(PIN_PENDING_COPY);
    expect(status.getAttribute("title")).toContain("NOT yet protected");
    /* Nothing in the badge may wrap the header's action row. */
    expect(status.className).not.toContain("whitespace-normal");
    expect(status.querySelector(".truncate")).not.toBeNull();
  });

  it("draws an unpin as one word with the sentence attached", async () => {
    getListMock
      .mockResolvedValueOnce(listResult([protectedRow]))
      .mockResolvedValueOnce(listResult([]));
    deleteItemMock.mockResolvedValue(undefined);

    renderControl();

    fireEvent.click(await screen.findByTestId("replay-unpin-button"));
    fireEvent.click(screen.getByTestId("modal-footer-submit-button"));

    await waitFor(() => {
      expect(screen.getByTestId("replay-pin-status")).toHaveTextContent(
        PIN_UNPINNED_COPY,
      );
    });

    const status: HTMLElement = screen.getByTestId("replay-pin-status");

    expect(visiblePart(status)).toHaveTextContent("Unpinned");
    expect(announcedPart(status)).toHaveTextContent(PIN_UNPINNED_COPY);
    expect(status).toHaveAttribute("title", PIN_UNPINNED_COPY);
    expect(status.className).toContain("truncate");
    expect(status.className).not.toContain("whitespace-normal");
  });

  it("draws a worker-removed pin the same way", async () => {
    jest.useFakeTimers();

    try {
      getListMock
        .mockResolvedValueOnce(listResult([pinRow()]))
        .mockResolvedValueOnce(listResult([]));

      renderControl();

      await screen.findByTestId("replay-pin-status");

      await act(async () => {
        jest.advanceTimersByTime(PENDING_POLL_INTERVAL_MS + 10);
      });

      await waitFor(() => {
        expect(screen.getByTestId("replay-pin-status")).toHaveTextContent(
          PIN_REMOVED_COPY,
        );
      });

      const status: HTMLElement = screen.getByTestId("replay-pin-status");

      expect(visiblePart(status)).toHaveTextContent("Pin removed");
      expect(announcedPart(status)).toHaveTextContent(PIN_REMOVED_COPY);
      expect(status).toHaveAttribute("title", PIN_REMOVED_COPY);
      expect(status.className).not.toContain("whitespace-normal");
    } finally {
      jest.useRealTimers();
    }
  });

  /* Failures are the exception: they wrap, in full, where they happened. */
  it("still lets a failure take the room it needs", async () => {
    getListMock.mockResolvedValue(listResult([]));
    createMock.mockRejectedValueOnce(
      httpError(402, "Pinned recordings are not included in your plan"),
    );

    renderControl();

    fireEvent.click(await screen.findByTestId("replay-pin-button"));

    const error: HTMLElement = await screen.findByTestId("replay-pin-error");

    expect(error).toHaveTextContent(
      "Pinned recordings are not included in your plan",
    );
    expect(error.className).toContain("whitespace-normal");
    expect(error.className).not.toContain("truncate");
  });
});
