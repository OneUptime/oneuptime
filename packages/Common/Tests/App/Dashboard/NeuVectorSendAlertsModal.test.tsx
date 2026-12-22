import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react";
import { Mock } from "jest-mock";
import React, { ReactElement } from "react";
import { MemoryRouter } from "react-router-dom";
import {
  CROWDSEC_ALERTS_WATCH_MS,
  getSecurityEventsIngestUrl,
} from "../../../../App/FeatureSet/Dashboard/src/Components/SecurityEvents/CrowdSec/CrowdSecSendAlertsModal";
import NeuVectorSendAlertsModal, {
  NEUVECTOR_SEND_ALERTS_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/SecurityEvents/NeuVector/NeuVectorSendAlertsModal";
import { ComponentProps as IngestionKeySelectorProps } from "../../../../App/FeatureSet/Dashboard/src/Components/Telemetry/IngestionKeySelector";
import SecurityEventConnection from "../../../Models/DatabaseModels/SecurityEventConnection";
import TelemetryIngestionKey from "../../../Models/DatabaseModels/TelemetryIngestionKey";
import ObjectID from "../../../Types/ObjectID";
import SecurityEventConnectorProvider from "../../../Types/SecurityEvent/Connectors/SecurityEventConnectorProvider";
import TelemetryIngestionKeyType from "../../../Types/Telemetry/TelemetryIngestionKeyType";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "../../../UI/Utils/Project";

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Telemetry/IngestionKeySelector",
  () => {
    return {
      __esModule: true,
      default: (props: IngestionKeySelectorProps): ReactElement => {
        return (
          <div
            data-testid="ingestion-key-selector"
            data-key-type={props.keyTypeFilter}
            data-new-key-name={props.newKeyName}
            data-hides-values={String(Boolean(props.hideValues))}
          >
            <button
              type="button"
              onClick={(): void => {
                const key: TelemetryIngestionKey = new TelemetryIngestionKey();
                key.secretKey = new ObjectID(
                  "9a7c3e1f-2b4d-4f6a-8c0e-1d3b5f7a9c2e",
                );
                props.onSelectedKeyChange(key);
              }}
            >
              Pick the NeuVector key
            </button>
          </div>
        );
      },
    };
  },
);

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const CONNECTION_ID: string = "77777777-7777-4777-8777-777777777777";
const TOKEN: string = "9a7c3e1f-2b4d-4f6a-8c0e-1d3b5f7a9c2e";
const NOW: number = new Date("2026-12-01T10:00:00Z").getTime();

function neuVectorConnection(
  overrides: Partial<SecurityEventConnection> = {},
): SecurityEventConnection {
  const connection: SecurityEventConnection = new SecurityEventConnection();
  connection._id = CONNECTION_ID;
  connection.projectId = PROJECT_ID;
  connection.name = "Prod NeuVector";
  connection.provider = SecurityEventConnectorProvider.NeuVector;
  connection.config = {};
  connection.isEnabled = true;
  Object.assign(connection, overrides);
  return connection;
}

function dialog(): HTMLElement {
  return screen.getByRole("dialog");
}

function arrival(): HTMLElement {
  return screen.getByTestId(`${NEUVECTOR_SEND_ALERTS_TEST_ID}-arrival`);
}

function renderModal(connection: SecurityEventConnection): {
  onClose: Mock<() => void>;
} {
  const onClose: Mock<() => void> = jest.fn<() => void>();

  render(
    <MemoryRouter>
      <NeuVectorSendAlertsModal connection={connection} onClose={onClose} />
    </MemoryRouter>,
  );

  return { onClose };
}

function readsBack(lastEventIngestedAt: Date | undefined): void {
  jest
    .spyOn(ModelAPI, "getItem")
    .mockResolvedValue(
      neuVectorConnection(lastEventIngestedAt ? { lastEventIngestedAt } : {}),
    );
}

async function nextWatch(): Promise<void> {
  await act(async (): Promise<void> => {
    jest.advanceTimersByTime(CROWDSEC_ALERTS_WATCH_MS);
  });
  await act(async (): Promise<void> => {
    await Promise.resolve();
  });
}

describe("NeuVector's Send alerts dialog", () => {
  beforeEach((): void => {
    jest.useFakeTimers();
    jest.setSystemTime(NOW);
    jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);
    readsBack(undefined);
  });

  afterEach((): void => {
    cleanup();
    jest.clearAllTimers();
    jest.useRealTimers();
    jest.restoreAllMocks();
  });

  test("walks picking an ingestion key, adding the JSON webhook with Basic Auth, and attaching Response Rules", (): void => {
    renderModal(neuVectorConnection());

    expect(dialog()).toHaveAccessibleName("Send alerts: Prod NeuVector");
    expect(
      within(screen.getByTestId("setup-guide-steps"))
        .getAllByRole("heading", { level: 3 })
        .map((heading: HTMLElement): string => {
          return (heading.textContent || "").replace(/^Step \d+: /, "");
        }),
    ).toEqual([
      "Pick an ingestion key",
      "Add the JSON webhook in NeuVector",
      "Attach it to Response Rules",
    ]);
  });

  test("asks for a Server key named for NeuVector and never puts the secret in the URL", (): void => {
    renderModal(neuVectorConnection());

    const picker: HTMLElement = screen.getByTestId("ingestion-key-selector");
    expect(picker).toHaveAttribute(
      "data-key-type",
      TelemetryIngestionKeyType.Server,
    );
    expect(picker).toHaveAttribute("data-new-key-name", "NeuVector key");
    expect(picker).toHaveAttribute("data-hides-values", "true");

    const address: string = `${getSecurityEventsIngestUrl()}?connection=${CONNECTION_ID}&format=neuvector`;
    expect(dialog().textContent).toContain(address);
    expect(dialog().textContent).toContain("oneuptime");
    expect(dialog().textContent).toContain("JSON");
    expect(dialog().textContent).toContain("<YOUR_ONEUPTIME_TOKEN>");

    fireEvent.click(
      screen.getByRole("button", { name: "Pick the NeuVector key" }),
    );

    // The secret is masked visually and never placed into the URL.
    expect(dialog().textContent).toContain(`${TOKEN.slice(0, 6)}••••••••`);
    expect(address).not.toContain(TOKEN);
  });

  test("waits for the first alert, then flips to arrived with a link to View alerts and a Done button", async (): Promise<void> => {
    renderModal(neuVectorConnection());

    expect(arrival()).toHaveAttribute("data-state", "waiting");
    expect(arrival()).toHaveTextContent(
      "Waiting for the first alert. It arrives within seconds once a NeuVector response rule fires.",
    );

    await nextWatch();
    expect(arrival()).toHaveAttribute("data-state", "waiting");

    readsBack(new Date(NOW + 3_000));
    await nextWatch();

    expect(arrival()).toHaveAttribute("data-state", "arrived");
    expect(arrival()).toHaveTextContent(
      /^An alert arrived at .+: NeuVector's alerts reach this connection\./,
    );
    expect(
      within(arrival()).getByRole("link", { name: "View alerts" }),
    ).toHaveAttribute("href", expect.stringContaining("security-events"));
    expect(
      within(dialog()).getAllByRole("button", { name: "Done" }).length,
    ).toBeGreaterThan(0);
  });

  test("shows when the previous alert arrived if alerts were already received, and warns when disabled", (): void => {
    const earlier: Date = new Date(NOW - 300_000);
    renderModal(
      neuVectorConnection({
        isEnabled: false,
        lastEventIngestedAt: earlier,
      }),
    );

    expect(arrival()).toHaveAttribute("data-state", "waiting");
    expect(arrival()).toHaveTextContent(
      /^Waiting for the next alert\. The last one arrived at /,
    );
    expect(dialog().textContent).toContain("This connection is disabled");
  });
});
