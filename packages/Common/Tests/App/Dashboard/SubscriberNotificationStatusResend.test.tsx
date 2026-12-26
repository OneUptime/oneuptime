import "@testing-library/jest-dom";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react";
import React, { ReactElement } from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * Sending a subscriber notification again from its status badge.
 *
 * The badge is shared: the incident overview's 'created' notification, the
 * incident and scheduled maintenance state timelines, the postmortem, the
 * scheduled maintenance overview and announcements all use it. Only a caller
 * that passes a confirmation - the incident-created notification - offers
 * Resend after a success and asks before sending; every other caller keeps
 * Retry after a failure only, straight from the details dialog, as before.
 * A skipped notification never offers either.
 */

jest.mock("../../../UI/Utils/Translation", () => {
  return {
    __esModule: true,
    default: () => {
      return {
        translateString: (value: string | undefined): string | undefined => {
          return value;
        },
        translateValue: (value: unknown): unknown => {
          return value;
        },
      };
    },
  };
});

jest.mock("../../../UI/Components/Modal/ConfirmModal", () => {
  return {
    __esModule: true,
    default: (props: {
      title: string;
      description: string | ReactElement;
      submitButtonText?: string;
      closeButtonText?: string;
      onSubmit: () => void;
      onClose?: () => void;
    }): ReactElement => {
      return (
        <div role="dialog" aria-label={props.title}>
          <h2>{props.title}</h2>
          <div>{props.description}</div>
          {props.onClose && (
            <button type="button" onClick={props.onClose}>
              {props.closeButtonText || "Cancel"}
            </button>
          )}
          <button type="button" onClick={props.onSubmit}>
            {props.submitButtonText || "OK"}
          </button>
        </div>
      );
    },
  };
});

import SubscriberNotificationStatus, {
  SubscriberNotificationResendConfirmation,
} from "../../../../App/FeatureSet/Dashboard/src/Components/StatusPageSubscribers/SubscriberNotificationStatus";
import SubscriberNotificationResendCopy from "../../../../App/FeatureSet/Dashboard/src/Components/StatusPageSubscribers/SubscriberNotificationResendCopy";
import SubscriberNotificationResend from "../../../Types/StatusPage/SubscriberNotificationResend";
import StatusPageSubscriberNotificationStatus from "../../../Types/StatusPage/StatusPageSubscriberNotificationStatus";

afterEach(() => {
  cleanup();
});

const CONFIRMATION: SubscriberNotificationResendConfirmation = {
  resendDescription:
    SubscriberNotificationResendCopy.incidentCreatedResendDescription,
  retryDescription:
    SubscriberNotificationResendCopy.incidentCreatedRetryDescription,
  retryStartsOverDescription:
    SubscriberNotificationResendCopy.incidentCreatedRetryStartsOverDescription,
  retryToAllStatusPagesLabel:
    SubscriberNotificationResendCopy.incidentCreatedRetryToAllStatusPagesLabel,
  retryToAllStatusPagesDescription:
    SubscriberNotificationResendCopy.incidentCreatedResendToAllStatusPagesDescription,
  audience: (
    <div data-testid="audience">Will notify: Site 03 (up to 41 email)</div>
  ),
};

// What the server writes while it knows who was not sent a notification.
const RETRY_GOES_ON_MESSAGE: string = `Not every subscriber was sent this notification. ${SubscriberNotificationResend.retryGoesOnMessage}`;

function renderBadge(data: {
  status: StatusPageSubscriberNotificationStatus;
  message?: string;
  confirmation?: SubscriberNotificationResendConfirmation;
  onResend?: MockFunction | null;
}): MockFunction {
  const onResend: MockFunction = data.onResend || getJestMockFunction();

  render(
    <SubscriberNotificationStatus
      status={data.status}
      subscriberNotificationStatusMessage={data.message}
      onResendNotification={
        data.onResend === null
          ? undefined
          : (...args: Array<unknown>) => {
              onResend(...args);
            }
      }
      resendConfirmation={data.confirmation}
    />,
  );

  return onResend;
}

function openDetails(): HTMLElement {
  fireEvent.click(screen.getByRole("button", { name: /more details/ }));

  return screen.getByRole("dialog", { name: "Notification Status Details" });
}

describe("SubscriberNotificationStatus without a confirmation", () => {
  test("a failure offers Retry, which sends it again at once", () => {
    const onResend: MockFunction = renderBadge({
      status: StatusPageSubscriberNotificationStatus.Failed,
      message: "SMTP relay refused.",
    });

    const dialog: HTMLElement = openDetails();

    expect(within(dialog).getByText("SMTP relay refused.")).toBeVisible();
    // It goes to everybody again: there is nothing to choose.
    expect(
      within(dialog).queryByTestId(
        "subscriber-notification-retry-to-everybody",
      ),
    ).toBeNull();

    act(() => {
      fireEvent.click(within(dialog).getByRole("button", { name: "Retry" }));
    });

    expect(onResend).toHaveBeenCalledWith({ isToAllStatusPages: false });
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  test.each([false, true])(
    "a failure whose Retry goes on asks whether everybody is to be told again: %s",
    (isToEverybody: boolean) => {
      const onResend: MockFunction = renderBadge({
        status: StatusPageSubscriberNotificationStatus.Failed,
        message: RETRY_GOES_ON_MESSAGE,
      });

      const dialog: HTMLElement = openDetails();

      expect(within(dialog).getByText(RETRY_GOES_ON_MESSAGE)).toBeVisible();
      expect(
        within(dialog).getByText(
          SubscriberNotificationResendCopy.retryToAllSubscribersLabel,
        ),
      ).toBeVisible();

      const box: HTMLElement = within(dialog).getByTestId(
        "subscriber-notification-retry-to-everybody",
      );
      expect(box).not.toBeChecked();

      if (isToEverybody) {
        act(() => {
          fireEvent.click(box);
        });
      }

      act(() => {
        fireEvent.click(within(dialog).getByRole("button", { name: "Retry" }));
      });

      expect(onResend).toHaveBeenCalledTimes(1);
      expect(onResend).toHaveBeenCalledWith({
        isToAllStatusPages: isToEverybody,
      });
    },
  );

  test("one that is being sent says how far it has come", () => {
    const message: string =
      "This notification is still being sent. So far 40 messages were sent.";

    renderBadge({
      status: StatusPageSubscriberNotificationStatus.InProgress,
      message: message,
    });

    const dialog: HTMLElement = openDetails();

    expect(within(dialog).getByText(message)).toBeVisible();
    expect(within(dialog).queryByRole("button", { name: "Retry" })).toBeNull();
  });

  test("and has no details before anybody was sent it", () => {
    renderBadge({ status: StatusPageSubscriberNotificationStatus.InProgress });

    expect(screen.queryByRole("button", { name: /more details/ })).toBeNull();
  });

  test("a success offers nothing: not even the details button", () => {
    renderBadge({
      status: StatusPageSubscriberNotificationStatus.Success,
      message: "Site 03: 41 email sent.",
    });

    expect(screen.queryByRole("button", { name: /more details/ })).toBeNull();
    expect(screen.getByText("Notifications Sent")).toBeInTheDocument();
  });

  test("a skip shows its reason and only closes", () => {
    const onResend: MockFunction = renderBadge({
      status: StatusPageSubscriberNotificationStatus.Skipped,
      message: "Incident is not visible on status pages.",
    });

    const dialog: HTMLElement = openDetails();

    expect(within(dialog).queryByRole("button", { name: "Retry" })).toBeNull();
    fireEvent.click(within(dialog).getByRole("button", { name: "Close" }));

    expect(onResend).not.toHaveBeenCalled();
  });
});

describe("SubscriberNotificationStatus with a confirmation (the incident-created notification)", () => {
  test("a success offers Resend, which asks first, naming who it reaches", () => {
    const onResend: MockFunction = renderBadge({
      status: StatusPageSubscriberNotificationStatus.Success,
      message: "Site 03: 41 email sent.",
      confirmation: CONFIRMATION,
    });

    const details: HTMLElement = openDetails();

    expect(within(details).getByText("Site 03: 41 email sent.")).toBeVisible();

    fireEvent.click(within(details).getByRole("button", { name: "Resend" }));

    // Nothing is sent from the details: the confirmation asks first.
    expect(onResend).not.toHaveBeenCalled();

    const confirm: HTMLElement = screen.getByRole("dialog", {
      name: SubscriberNotificationResendCopy.resendConfirmTitle,
    });

    expect(
      within(confirm).getByTestId("subscriber-notification-resend-description"),
    ).toHaveTextContent(
      SubscriberNotificationResendCopy.incidentCreatedResendDescription,
    );
    expect(within(confirm).getByTestId("audience")).toHaveTextContent(
      "Will notify: Site 03 (up to 41 email)",
    );
    // A resend always goes to every page: there is nothing to choose.
    expect(
      within(confirm).queryByTestId(
        "subscriber-notification-resend-to-all-pages",
      ),
    ).toBeNull();

    act(() => {
      fireEvent.click(within(confirm).getByRole("button", { name: "Resend" }));
    });

    expect(onResend).toHaveBeenCalledTimes(1);
    expect(onResend).toHaveBeenCalledWith({ isToAllStatusPages: true });
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  test("a success without a message still offers Resend", () => {
    renderBadge({
      status: StatusPageSubscriberNotificationStatus.Success,
      confirmation: CONFIRMATION,
    });

    const details: HTMLElement = openDetails();

    expect(
      within(details).getByText("No additional information available."),
    ).toBeVisible();
    expect(
      within(details).getByRole("button", { name: "Resend" }),
    ).toBeInTheDocument();
  });

  test("a failure offers Retry, which says it goes on with those who were not sent it", () => {
    const onResend: MockFunction = renderBadge({
      status: StatusPageSubscriberNotificationStatus.Failed,
      message: RETRY_GOES_ON_MESSAGE,
      confirmation: CONFIRMATION,
    });

    fireEvent.click(
      within(openDetails()).getByRole("button", { name: "Retry" }),
    );

    const confirm: HTMLElement = screen.getByRole("dialog", {
      name: SubscriberNotificationResendCopy.retryConfirmTitle,
    });

    expect(
      within(confirm).getByTestId("subscriber-notification-resend-description"),
    ).toHaveTextContent(
      SubscriberNotificationResendCopy.incidentCreatedRetryDescription,
    );
    expect(within(confirm).getByTestId("audience")).toBeInTheDocument();

    const toAll: HTMLElement = within(confirm).getByTestId(
      "subscriber-notification-resend-to-all-pages",
    );
    expect(toAll).not.toBeChecked();

    act(() => {
      fireEvent.click(within(confirm).getByRole("button", { name: "Retry" }));
    });

    expect(onResend).toHaveBeenCalledWith({ isToAllStatusPages: false });
  });

  test("one whose message doesn't say that is sent again to whole status pages", () => {
    renderBadge({
      status: StatusPageSubscriberNotificationStatus.Failed,
      message: "Not every subscriber was sent this notification.",
      confirmation: CONFIRMATION,
    });

    fireEvent.click(
      within(openDetails()).getByRole("button", { name: "Retry" }),
    );

    expect(
      within(
        screen.getByRole("dialog", {
          name: SubscriberNotificationResendCopy.retryConfirmTitle,
        }),
      ).getByTestId("subscriber-notification-resend-description"),
    ).toHaveTextContent(
      SubscriberNotificationResendCopy.incidentCreatedRetryStartsOverDescription,
    );
  });

  /*
   * Retry resumes after the pages already sent it in full, so its "Will
   * notify" leaves them out: a separate audience, shown for Retry alone.
   * Ticking "every status page" - or a Resend - shows the full one.
   */
  describe("with a Retry audience of its own", () => {
    const WITH_RETRY_AUDIENCE: SubscriberNotificationResendConfirmation = {
      ...CONFIRMATION,
      retryAudience: (
        <div data-testid="retry-audience">
          Will notify: Site 07 (up to 18 email)
        </div>
      ),
    };

    test("Retry shows who Retry reaches", () => {
      renderBadge({
        status: StatusPageSubscriberNotificationStatus.Failed,
        message: "Not every subscriber was sent this notification.",
        confirmation: WITH_RETRY_AUDIENCE,
      });

      fireEvent.click(
        within(openDetails()).getByRole("button", { name: "Retry" }),
      );

      const confirm: HTMLElement = screen.getByRole("dialog", {
        name: SubscriberNotificationResendCopy.retryConfirmTitle,
      });

      expect(within(confirm).getByTestId("retry-audience")).toBeInTheDocument();
      expect(within(confirm).queryByTestId("audience")).toBeNull();
    });

    test("ticking 'every status page' shows every page it reaches", () => {
      renderBadge({
        status: StatusPageSubscriberNotificationStatus.Failed,
        message: "Not every subscriber was sent this notification.",
        confirmation: WITH_RETRY_AUDIENCE,
      });

      fireEvent.click(
        within(openDetails()).getByRole("button", { name: "Retry" }),
      );

      const confirm: HTMLElement = screen.getByRole("dialog", {
        name: SubscriberNotificationResendCopy.retryConfirmTitle,
      });

      act(() => {
        fireEvent.click(
          within(confirm).getByTestId(
            "subscriber-notification-resend-to-all-pages",
          ),
        );
      });

      expect(within(confirm).getByTestId("audience")).toBeInTheDocument();
      expect(within(confirm).queryByTestId("retry-audience")).toBeNull();
    });

    test("Resend shows every page it reaches", () => {
      renderBadge({
        status: StatusPageSubscriberNotificationStatus.Success,
        message: "Notifications sent successfully to all subscribers.",
        confirmation: WITH_RETRY_AUDIENCE,
      });

      fireEvent.click(
        within(openDetails()).getByRole("button", {
          name: SubscriberNotificationResendCopy.resendButton,
        }),
      );

      const confirm: HTMLElement = screen.getByRole("dialog", {
        name: SubscriberNotificationResendCopy.resendConfirmTitle,
      });

      expect(within(confirm).getByTestId("audience")).toBeInTheDocument();
      expect(within(confirm).queryByTestId("retry-audience")).toBeNull();
    });
  });

  test("ticking 'every status page' turns Retry into 'Resend to all pages'", () => {
    const onResend: MockFunction = renderBadge({
      status: StatusPageSubscriberNotificationStatus.Failed,
      message: "Not every subscriber was sent this notification.",
      confirmation: CONFIRMATION,
    });

    fireEvent.click(
      within(openDetails()).getByRole("button", { name: "Retry" }),
    );

    const confirm: HTMLElement = screen.getByRole("dialog", {
      name: SubscriberNotificationResendCopy.retryConfirmTitle,
    });

    act(() => {
      fireEvent.click(
        within(confirm).getByTestId(
          "subscriber-notification-resend-to-all-pages",
        ),
      );
    });

    expect(
      within(confirm).getByTestId("subscriber-notification-resend-description"),
    ).toHaveTextContent(
      SubscriberNotificationResendCopy.incidentCreatedResendToAllStatusPagesDescription,
    );

    act(() => {
      fireEvent.click(
        within(confirm).getByRole("button", {
          name: SubscriberNotificationResendCopy.resendToAllStatusPagesButton,
        }),
      );
    });

    expect(onResend).toHaveBeenCalledWith({ isToAllStatusPages: true });
  });

  test("the box starts unticked every time the dialog opens", () => {
    renderBadge({
      status: StatusPageSubscriberNotificationStatus.Failed,
      message: "Not every subscriber was sent this notification.",
      confirmation: CONFIRMATION,
    });

    fireEvent.click(
      within(openDetails()).getByRole("button", { name: "Retry" }),
    );
    act(() => {
      fireEvent.click(
        screen.getByTestId("subscriber-notification-resend-to-all-pages"),
      );
    });
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));

    fireEvent.click(
      within(openDetails()).getByRole("button", { name: "Retry" }),
    );

    expect(
      screen.getByTestId("subscriber-notification-resend-to-all-pages"),
    ).not.toBeChecked();
  });

  test("Cancel sends nothing", () => {
    const onResend: MockFunction = renderBadge({
      status: StatusPageSubscriberNotificationStatus.Success,
      confirmation: CONFIRMATION,
    });

    fireEvent.click(
      within(openDetails()).getByRole("button", { name: "Resend" }),
    );
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));

    expect(onResend).not.toHaveBeenCalled();
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  test.each([
    StatusPageSubscriberNotificationStatus.Skipped,
    StatusPageSubscriberNotificationStatus.Pending,
    StatusPageSubscriberNotificationStatus.InProgress,
  ])(
    "a %s notification offers neither",
    (status: StatusPageSubscriberNotificationStatus) => {
      renderBadge({
        status,
        message: "Some message.",
        confirmation: CONFIRMATION,
      });

      const detailsButton: HTMLElement | null = screen.queryByRole("button", {
        name: /more details/,
      });

      if (!detailsButton) {
        return;
      }

      fireEvent.click(detailsButton);

      const dialog: HTMLElement = screen.getByRole("dialog");

      expect(
        within(dialog).queryByRole("button", { name: "Resend" }),
      ).toBeNull();
      expect(
        within(dialog).queryByRole("button", { name: "Retry" }),
      ).toBeNull();
    },
  );

  test("without a way to send it, nothing is offered", () => {
    renderBadge({
      status: StatusPageSubscriberNotificationStatus.Success,
      confirmation: CONFIRMATION,
      onResend: null,
    });

    expect(screen.queryByRole("button", { name: /more details/ })).toBeNull();
  });
});
