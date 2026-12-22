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
  RenderResult,
  screen,
  within,
} from "@testing-library/react";
import fs from "fs";
import { createInstance, i18n } from "i18next";
import path from "path";
import * as React from "react";
import { ReactElement } from "react";
import { I18nextProvider } from "react-i18next";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * A COLLECTOR CONFIG THAT LETS ITS HOSTS' COLLECTORS GROW WHILE ONEUPTIME
 * IS AWAY SAYS SO, AND OFFERS ONEUPTIME'S LIMITS, ON ITS PAGE AND ON THE
 * LIST (#12486).
 *
 * Above its config.yaml, a Collector Config with no memory_limiter in
 * every pipeline, or an exporter that queues without a bound, says its
 * hosts' collectors can grow by hundreds of megabytes while OneUptime is
 * away, with Add OneUptime's limits: the config as it will be, the
 * person's own lines all kept, saved as a new version only on Save. Queue
 * or retry settings of the project's own, a config the page cannot add
 * to, or a reader who may not change the config: Show OneUptime's limits,
 * to copy. A config with both limits says nothing; the Collector Configs
 * list says which have them.
 */

const updateByIdMock: MockFunction = getJestMockFunction();
const toastSuccessMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      updateById: (...args: Array<unknown>): unknown => {
        return updateByIdMock(...args);
      },
    },
  };
});

jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      getFriendlyMessage: (error: unknown): string => {
        return String((error as Error)?.message || error);
      },
    },
  };
});

jest.mock("../../../UI/Utils/Toast", () => {
  return {
    __esModule: true,
    default: {
      success: (...args: Array<unknown>): unknown => {
        return toastSuccessMock(...args);
      },
      error: (): void => {
        // A failure is drawn in the dialog.
      },
    },
  };
});

jest.mock("../../../UI/Components/CodeEditor/CodeEditor", () => {
  return {
    __esModule: true,
    default: (props: { value?: string; dataTestId?: string }): ReactElement => {
      return (
        <pre data-testid={props.dataTestId || "code-editor"}>
          {props.value || ""}
        </pre>
      );
    },
  };
});

import persianLocale from "../../../../App/FeatureSet/Dashboard/src/Locales/fa.json";
import HostCollectorMemoryBoundsNotice, {
  MEMORY_BOUNDS_NOTICE_TEST_ID,
  getDefaultLimitsYaml,
} from "../../../../App/FeatureSet/Dashboard/src/Components/HostCollector/HostCollectorMemoryBoundsNotice";
import HostCollectorMemoryBoundsPill from "../../../../App/FeatureSet/Dashboard/src/Components/HostCollector/HostCollectorMemoryBoundsPill";
import HostCollectorConfig from "../../../Models/DatabaseModels/HostCollectorConfig";
import { HostCollectorOsType } from "../../../Types/HostCollector/HostCollector";
import ObjectID from "../../../Types/ObjectID";
import { getHostCollectorDefaultConfig } from "../../../Utils/HostCollector/HostCollectorDefaultConfig";
import { addMemoryBounds } from "../../../Utils/HostCollector/HostCollectorMemoryBounds";

const CONFIG_ID: string = "4a1b2c3d-1111-4aaa-8bbb-000000000012";

// A config copied from OneUptime's default before #12446.
const OLD_DEFAULT: string = `receivers:
  host_metrics:
    scrapers:
      cpu:

processors:
  # Stamps host.name: this is how OneUptime files the telemetry.
  resource_detection:
    detectors: [system, env]
  batch:

exporters:
  otlp_http/oneuptime:
    endpoint: \${env:ONEUPTIME_URL}/otlp
    headers:
      x-oneuptime-token: \${env:ONEUPTIME_INGESTION_KEY}

service:
  pipelines:
    metrics:
      receivers: [host_metrics]
      processors: [resource_detection, batch]
      exporters: [otlp_http/oneuptime]
`;

// The same, with a bounded queue of its own: only the limiter is missing.
const BOUNDED_QUEUE: string = OLD_DEFAULT.replace(
  "      x-oneuptime-token: ${env:ONEUPTIME_INGESTION_KEY}\n",
  "      x-oneuptime-token: ${env:ONEUPTIME_INGESTION_KEY}\n    sending_queue:\n      sizer: bytes\n      queue_size: 8388608\n",
);

// A limiter of its own, and a queue of its own counted in requests.
const OWN_QUEUE: string = OLD_DEFAULT.replace(
  "  batch:\n",
  "  batch:\n  memory_limiter:\n    check_interval: 1s\n    limit_mib: 200\n",
)
  .replace(
    "[resource_detection, batch]",
    "[memory_limiter, resource_detection, batch]",
  )
  .replace(
    "      x-oneuptime-token: ${env:ONEUPTIME_INGESTION_KEY}\n",
    "      x-oneuptime-token: ${env:ONEUPTIME_INGESTION_KEY}\n    sending_queue:\n      queue_size: 5000\n",
  );

let onSavedCount: number = 0;

function renderNotice(data: {
  configYaml: string | null | undefined;
  canEdit?: boolean;
  provider?: i18n;
}): RenderResult {
  const notice: ReactElement = (
    <HostCollectorMemoryBoundsNotice
      modelId={new ObjectID(CONFIG_ID)}
      configYaml={data.configYaml}
      canEdit={data.canEdit ?? true}
      onSaved={(): void => {
        onSavedCount++;
      }}
    />
  );

  return render(
    data.provider ? (
      <I18nextProvider i18n={data.provider}>{notice}</I18nextProvider>
    ) : (
      notice
    ),
  );
}

// The save's answer, and what the dialog draws after it.
async function flush(): Promise<void> {
  await act(async () => {
    await new Promise<void>((resolve: () => void): void => {
      setTimeout(resolve, 0);
    });
  });
}

function notice(): HTMLElement {
  return screen.getByTestId(MEMORY_BOUNDS_NOTICE_TEST_ID);
}

beforeEach(() => {
  updateByIdMock.mockReset();
  toastSuccessMock.mockReset();
  onSavedCount = 0;
});

afterEach(() => {
  cleanup();
});

describe("a config from the old default", () => {
  test("says what that costs, above its config.yaml, with Add OneUptime's limits", () => {
    renderNotice({ configYaml: OLD_DEFAULT });

    expect(notice()).toHaveTextContent(
      "Collectors can grow by hundreds of megabytes while OneUptime is away",
    );
    expect(notice()).toHaveTextContent(
      "Not every pipeline in this config has a memory_limiter, and its exporter has no limit on how much it queues while it can't send.",
    );
    expect(notice()).toHaveTextContent("Add OneUptime's limits");
    expect(notice()).toHaveAttribute("role", "alert");
  });

  test("Add shows the config as it will be, every line the person wrote kept, before anything is saved", () => {
    renderNotice({ configYaml: OLD_DEFAULT });

    fireEvent.click(notice());

    const dialog: HTMLElement = screen.getByTestId("modal");
    expect(within(dialog).getByTestId("modal-title")).toHaveTextContent(
      "Add OneUptime's memory limits",
    );
    expect(within(dialog).getByTestId("modal-description")).toHaveTextContent(
      "A memory_limiter goes first in every pipeline without one",
    );

    const newYaml: string =
      within(dialog).getByTestId(`${MEMORY_BOUNDS_NOTICE_TEST_ID}-new-yaml`)
        .textContent || "";

    expect(newYaml).toBe(addMemoryBounds(OLD_DEFAULT));
    expect(newYaml).toContain(
      "  # Stamps host.name: this is how OneUptime files the telemetry.",
    );
    expect(newYaml).toContain("  memory_limiter:");
    expect(newYaml).toContain("    sending_queue:");
    // Nothing is saved until Save.
    expect(updateByIdMock).not.toHaveBeenCalled();
    expect(
      within(dialog).getByTestId("modal-footer-submit-button"),
    ).toHaveTextContent("Save as New Version");
  });

  test("Save saves the config with the limits as a new version, says so, and the page reads it again", async () => {
    updateByIdMock.mockImplementation((): Promise<unknown> => {
      return Promise.resolve({});
    });
    renderNotice({ configYaml: OLD_DEFAULT });

    fireEvent.click(notice());
    fireEvent.click(screen.getByTestId("modal-footer-submit-button"));
    await flush();

    expect(updateByIdMock).toHaveBeenCalledTimes(1);
    const [call] = updateByIdMock.mock.calls[0] as [
      {
        modelType: unknown;
        id: ObjectID;
        data: { configYaml: string };
      },
    ];
    expect(call.modelType).toBe(HostCollectorConfig);
    expect(call.id.toString()).toBe(CONFIG_ID);
    expect(call.data).toEqual({ configYaml: addMemoryBounds(OLD_DEFAULT) });
    expect(toastSuccessMock).toHaveBeenCalledWith(
      "Limits added. The hosts get the new version within two minutes.",
    );
    expect(onSavedCount).toBe(1);
    expect(screen.queryByTestId("modal")).toBeNull();
  });

  test("a save that fails says why in the dialog, and the page is not read again", async () => {
    updateByIdMock.mockImplementation((): Promise<unknown> => {
      return Promise.reject(new Error("The config is not valid YAML."));
    });
    renderNotice({ configYaml: OLD_DEFAULT });

    fireEvent.click(notice());
    fireEvent.click(screen.getByTestId("modal-footer-submit-button"));
    await flush();

    expect(screen.getByTestId("modal")).toHaveTextContent(
      "The config is not valid YAML.",
    );
    expect(onSavedCount).toBe(0);
    expect(toastSuccessMock).not.toHaveBeenCalled();
  });

  test("Cancel saves nothing", () => {
    renderNotice({ configYaml: OLD_DEFAULT });

    fireEvent.click(notice());
    fireEvent.click(screen.getByTestId("modal-footer-close-button"));

    expect(screen.queryByTestId("modal")).toBeNull();
    expect(updateByIdMock).not.toHaveBeenCalled();
  });

  test("a reader who may not change the config is shown OneUptime's limits to copy, and nothing to save", () => {
    renderNotice({ configYaml: OLD_DEFAULT, canEdit: false });

    expect(notice()).toHaveTextContent("Show OneUptime's limits");
    expect(notice()).not.toHaveTextContent("Add OneUptime's limits");

    fireEvent.click(notice());

    expect(
      screen.getByTestId(`${MEMORY_BOUNDS_NOTICE_TEST_ID}-default-yaml`)
        .textContent,
    ).toBe(getDefaultLimitsYaml("otlp_http/oneuptime"));
    expect(screen.queryByTestId("modal-footer-submit-button")).toBeNull();
  });
});

describe("a config with some of the limits", () => {
  test("a bounded queue and no limiter says only what is missing", () => {
    renderNotice({ configYaml: BOUNDED_QUEUE });

    expect(notice()).toHaveTextContent(
      "Not every pipeline in this config has a memory_limiter.",
    );
    expect(notice()).not.toHaveTextContent("queues");
    expect(notice()).toHaveTextContent("Add OneUptime's limits");
  });

  test("a queue of the person's own is shown OneUptime's limits to copy, never rewritten", () => {
    renderNotice({ configYaml: OWN_QUEUE });

    expect(notice()).toHaveTextContent(
      "This config's exporter has no limit on how much it queues while it can't send.",
    );
    expect(notice()).toHaveTextContent("Show OneUptime's limits");

    fireEvent.click(notice());

    const dialog: HTMLElement = screen.getByTestId("modal");
    expect(within(dialog).getByTestId("modal-title")).toHaveTextContent(
      "OneUptime's memory limits",
    );
    const shown: string =
      within(dialog).getByTestId(`${MEMORY_BOUNDS_NOTICE_TEST_ID}-default-yaml`)
        .textContent || "";

    // The default's limiter, and its exporter's settings under this one's name.
    expect(shown.startsWith("processors:\n")).toBe(true);
    expect(shown).toContain("\n  memory_limiter:\n    check_interval: 1s\n");
    expect(shown).toContain(
      "\nexporters:\n  otlp_http/oneuptime:\n    # While OneUptime cannot be reached",
    );
    expect(shown).toContain("      sizer: bytes\n");
    expect(
      within(dialog).queryByTestId("modal-footer-submit-button"),
    ).toBeNull();
    expect(updateByIdMock).not.toHaveBeenCalled();
  });
});

describe("a config that says nothing", () => {
  test.each([
    [
      "OneUptime's default for Linux",
      getHostCollectorDefaultConfig(HostCollectorOsType.Linux),
    ],
    [
      "OneUptime's default for Windows",
      getHostCollectorDefaultConfig(HostCollectorOsType.Windows),
    ],
    ["the config once the limits are added", addMemoryBounds(OLD_DEFAULT)],
    ["a config that does not read", "receivers: ["],
    ["a config not read yet", undefined],
  ])("%s", (_name: string, configYaml: string | null | undefined) => {
    renderNotice({ configYaml: configYaml });

    expect(screen.queryByTestId(MEMORY_BOUNDS_NOTICE_TEST_ID)).toBeNull();
  });
});

describe("in Persian", () => {
  test("the notice and its action read in Persian", () => {
    const instance: i18n = createInstance();
    void instance.init({
      lng: "fa",
      fallbackLng: "en",
      resources: { fa: { translation: persianLocale } },
      interpolation: { escapeValue: false },
      keySeparator: false,
      nsSeparator: false,
      initAsync: false,
    });
    const words: Record<string, string> = persianLocale as unknown as Record<
      string,
      string
    >;

    renderNotice({ configYaml: OLD_DEFAULT, provider: instance });

    expect(notice()).toHaveTextContent(
      words[
        "Collectors can grow by hundreds of megabytes while OneUptime is away"
      ]!,
    );
    expect(notice()).toHaveTextContent(words["Add OneUptime's limits"]!);
    expect(notice()).not.toHaveTextContent("limits");
  });
});

describe("the Collector Configs list", () => {
  test.each([
    ["a config from the old default", OLD_DEFAULT, "unbounded", "No limit"],
    ["a config with a queue of its own", OWN_QUEUE, "unbounded", "No limit"],
    [
      "OneUptime's default",
      getHostCollectorDefaultConfig(HostCollectorOsType.Linux),
      "bounded",
      "Limited",
    ],
    [
      "a config once the limits are added",
      addMemoryBounds(OLD_DEFAULT),
      "bounded",
      "Limited",
    ],
  ])(
    "%s says %s",
    (_name: string, configYaml: string | null, state: string, text: string) => {
      render(
        <HostCollectorMemoryBoundsPill
          configYaml={configYaml}
          dataTestId="memory-limit"
        />,
      );

      expect(screen.getByTestId("memory-limit")).toHaveAttribute(
        "data-state",
        state,
      );
      expect(screen.getByTestId("memory-limit")).toHaveTextContent(text);
    },
  );

  test("a config that does not read is a dash: its page says why", () => {
    render(
      <HostCollectorMemoryBoundsPill
        configYaml="receivers: ["
        dataTestId="memory-limit"
      />,
    );

    expect(screen.queryByTestId("memory-limit")).toBeNull();
    expect(screen.getByTestId("memory-limit-unknown")).toBeInTheDocument();
  });

  test("the list reads each config's YAML for its Memory Limit column", () => {
    const source: string = fs.readFileSync(
      path.resolve(
        __dirname,
        "../../../../App/FeatureSet/Dashboard/src/Pages/Host/CollectorConfigs.tsx",
      ),
      "utf8",
    );

    expect(source).toMatch(
      /field: \{ configYaml: true \},[\s\S]*?title: "Memory Limit",[\s\S]*?<HostCollectorMemoryBoundsPill[\s\S]*?configYaml=\{item\.configYaml\}/,
    );
  });
});

describe("the Collector Config page", () => {
  test("draws the notice above config.yaml, saving through the page", () => {
    const source: string = fs.readFileSync(
      path.resolve(
        __dirname,
        "../../../../App/FeatureSet/Dashboard/src/Pages/Host/CollectorConfigView.tsx",
      ),
      "utf8",
    );

    expect(source).toMatch(
      /<HostCollectorMemoryBoundsNotice[\s\S]*?configYaml=\{current\?\.configYaml\}[\s\S]*?canEdit=\{updateGate\.isAllowed\}[\s\S]*?\/>\s*\{configYamlCard\}/,
    );
  });
});
