import "@testing-library/jest-dom";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
} from "@testing-library/react";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import type { Mock } from "jest-mock";
import * as React from "react";
import TelemetryAiActivityPanel, {
  formatElapsedClock,
  getTelemetryAiProgressPercent,
  TelemetryAiCheckedTrail,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Exceptions/TelemetryAiActivityPanel";
import {
  TelemetryAiProgressStep,
  TelemetryAiStepId,
  TelemetryAiStepStatus,
} from "../../../Types/Telemetry/TelemetryAiProgress";

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (value: string): string => {
          return value;
        },
      };
    },
  };
});

afterEach(() => {
  cleanup();
  jest.useRealTimers();
});

describe("TelemetryAiActivityPanel", () => {
  test("displays the active step headline, real step count, details, and elapsed clock", () => {
    jest.useFakeTimers();
    const startMs: number = Date.now();

    const steps: Array<TelemetryAiProgressStep> = [
      {
        id: TelemetryAiStepId.ReadException,
        status: TelemetryAiStepStatus.Done,
      },
      {
        id: TelemetryAiStepId.ReadLatestOccurrence,
        status: TelemetryAiStepStatus.Done,
        detail: { serviceName: "checkout-api", release: "2.3.2" },
      },
      {
        id: TelemetryAiStepId.ReadDeploys,
        status: TelemetryAiStepStatus.Done,
        detail: { count: 2 },
      },
      {
        id: TelemetryAiStepId.ReadTrace,
        status: TelemetryAiStepStatus.Done,
        detail: { count: 14, errorSpanCount: 2 },
      },
      {
        id: TelemetryAiStepId.ReadLogs,
        status: TelemetryAiStepStatus.Skipped,
        detail: { hasTrace: false },
      },
      {
        id: TelemetryAiStepId.WriteExplanation,
        status: TelemetryAiStepStatus.Running,
      },
    ];

    const onCancel: Mock<() => void> = jest.fn<() => void>();

    render(
      <TelemetryAiActivityPanel
        steps={steps}
        fallbackTitle="Explaining this exception…"
        startedAtMs={startMs}
        onCancel={onCancel}
      />,
    );

    expect(
      screen.getByTestId("telemetry-ai-activity-headline"),
    ).toHaveTextContent("Writing explanation and suggested fix");
    expect(
      screen.getByTestId("telemetry-ai-activity-step-count"),
    ).toHaveTextContent("Step 6 of 6");
    expect(
      screen.getByTestId("telemetry-ai-activity-elapsed"),
    ).toHaveTextContent("0:00");

    expect(
      screen.getByTestId("telemetry-ai-step-detail-read_latest_occurrence"),
    ).toHaveTextContent("checkout-api · release 2.3.2");
    expect(
      screen.getByTestId("telemetry-ai-step-detail-read_deploys"),
    ).toHaveTextContent("2 recent deploys");
    expect(
      screen.getByTestId("telemetry-ai-step-detail-read_trace"),
    ).toHaveTextContent("14 spans (2 with errors)");
    expect(
      screen.getByTestId("telemetry-ai-step-detail-read_logs"),
    ).toHaveTextContent("Latest occurrence has no trace");

    act(() => {
      jest.advanceTimersByTime(5000);
    });

    expect(
      screen.getByTestId("telemetry-ai-activity-elapsed"),
    ).toHaveTextContent("0:05");

    fireEvent.click(screen.getByTestId("telemetry-ai-activity-cancel"));
    expect(onCancel).toHaveBeenCalledTimes(1);
  });

  test("formats elapsed clock and progress percentage safely", () => {
    expect(formatElapsedClock(0)).toBe("0:00");
    expect(formatElapsedClock(9)).toBe("0:09");
    expect(formatElapsedClock(65)).toBe("1:05");
    expect(formatElapsedClock(-3)).toBe("0:00");

    expect(getTelemetryAiProgressPercent([])).toBe(10);
    expect(
      getTelemetryAiProgressPercent([
        {
          id: TelemetryAiStepId.ReadException,
          status: TelemetryAiStepStatus.Running,
        },
        {
          id: TelemetryAiStepId.WriteExplanation,
          status: TelemetryAiStepStatus.Pending,
        },
      ]),
    ).toBe(18);
  });
});

describe("TelemetryAiCheckedTrail", () => {
  test("toggles aria-expanded cleanly and reveals inspected steps with real details", () => {
    const steps: Array<TelemetryAiProgressStep> = [
      {
        id: TelemetryAiStepId.ReadException,
        status: TelemetryAiStepStatus.Done,
      },
      {
        id: TelemetryAiStepId.ReadDeploys,
        status: TelemetryAiStepStatus.Done,
        detail: { count: 0 },
      },
      {
        id: TelemetryAiStepId.WriteExplanation,
        status: TelemetryAiStepStatus.Pending,
      },
    ];

    render(<TelemetryAiCheckedTrail steps={steps} />);

    const toggle: HTMLElement = screen.getByTestId(
      "telemetry-ai-checked-toggle",
    );
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(toggle).toHaveTextContent("Show what AI checked (2 steps)");
    expect(screen.queryByTestId("telemetry-ai-checked-list")).toBeNull();

    fireEvent.click(toggle);
    expect(toggle).toHaveAttribute("aria-expanded", "true");
    expect(toggle).toHaveTextContent("Hide what AI checked");

    const list: HTMLElement = screen.getByTestId("telemetry-ai-checked-list");
    expect(list).toHaveTextContent("Read exception and stack trace");
    expect(list).toHaveTextContent("Checked recent deploys");
    expect(list).toHaveTextContent("No recent deploys");
  });

  test("renders nothing when only pending steps exist", () => {
    const { container } = render(
      <TelemetryAiCheckedTrail
        steps={[
          {
            id: TelemetryAiStepId.ReadException,
            status: TelemetryAiStepStatus.Pending,
          },
        ]}
      />,
    );

    expect(container).toBeEmptyDOMElement();
  });
});
