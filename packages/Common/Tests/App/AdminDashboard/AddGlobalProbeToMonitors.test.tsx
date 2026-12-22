import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { act, cleanup, render, screen } from "@testing-library/react";
import { createInstance, i18n } from "i18next";
import { I18nextProvider } from "react-i18next";
import fs from "fs";
import path from "path";
import React, { ReactElement } from "react";
import { getJestSpyOn } from "../../Spy";
import AddGlobalProbeToMonitors, {
  ADD_GLOBAL_PROBE_TO_MONITORS_TEST_ID,
} from "../../../../App/FeatureSet/AdminDashboard/src/Components/Probe/AddGlobalProbeToMonitors";
import Probe from "../../../Models/DatabaseModels/Probe";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import URL from "../../../Types/API/URL";
import { JSONObject } from "../../../Types/JSON";
import API from "../../../UI/Utils/API/API";
import Toast from "../../../UI/Utils/Toast";

/*
 * ADD TO EXISTING MONITORS, ON SETTINGS > GLOBAL PROBES (#12954).
 *
 * A global probe's Add to new monitors switch puts it on the monitors made
 * from then on; this dialog puts it on the ones there are already. It asks
 * how many monitors that is before anything changes, and says it, with what
 * else it does; once added, a toast says to how many. A refusal stays in
 * the dialog. With no monitor to add it to, it says so, and why. The
 * dialog and the notice are stood in for, to read what they are handed;
 * the words are the Admin Dashboard's English locale.
 */

type ModalProps = Record<string, any>; // eslint-disable-line @typescript-eslint/no-explicit-any

let mockModalProps: ModalProps | null = null;
let mockNoticeProps: ModalProps | null = null;

jest.mock("../../../UI/Components/Modal/Modal", () => {
  return {
    __esModule: true,
    default: (props: ModalProps): ReactElement => {
      mockModalProps = props;
      return (
        <div data-testid="modal">
          {props["error"] ? (
            <p data-testid="modal-error">{props["error"]}</p>
          ) : null}
          {props["children"]}
        </div>
      );
    },
  };
});

jest.mock("../../../UI/Components/Modal/ConfirmModal", () => {
  return {
    __esModule: true,
    default: (props: ModalProps): ReactElement => {
      mockNoticeProps = props;
      return <div data-testid="notice">{props["description"]}</div>;
    },
  };
});

const LOCALES_DIR: string = path.join(
  __dirname,
  "..",
  "..",
  "..",
  "..",
  "App",
  "FeatureSet",
  "AdminDashboard",
  "src",
  "Locales",
);

async function englishInstance(): Promise<i18n> {
  const instance: i18n = createInstance();

  await instance.init({
    lng: "en",
    fallbackLng: "en",
    resources: {
      en: {
        translation: JSON.parse(
          fs.readFileSync(path.join(LOCALES_DIR, "en.json"), "utf8"),
        ) as Record<string, unknown>,
      },
    },
    interpolation: { escapeValue: false },
  });

  return instance;
}

const PROBE_ID: string = "aaaaaaaa-0000-4000-8000-0000000000aa";

function frankfurt(): Probe {
  const probe: Probe = new Probe();
  probe._id = PROBE_ID;
  probe.name = "Frankfurt";
  return probe;
}

let countAnswer: HTTPResponse<JSONObject> | HTTPErrorResponse;
let addAnswer: HTTPResponse<JSONObject> | HTTPErrorResponse;
let asked: Array<string> = [];
let posted: Array<{ url: string; data: unknown }> = [];
let toasts: Array<string> = [];
let infoToasts: Array<string> = [];
let closed: number = 0;

beforeEach(() => {
  mockModalProps = null;
  mockNoticeProps = null;
  countAnswer = new HTTPResponse<JSONObject>(200, { monitorCount: 340 }, {});
  addAnswer = new HTTPResponse<JSONObject>(200, { addedMonitorCount: 338 }, {});
  asked = [];
  posted = [];
  toasts = [];
  infoToasts = [];
  closed = 0;

  getJestSpyOn(API, "get").mockImplementation(
    async (options: unknown): Promise<unknown> => {
      asked.push((options as { url: URL }).url.toString());
      return countAnswer;
    },
  );

  getJestSpyOn(API, "post").mockImplementation(
    async (options: unknown): Promise<unknown> => {
      const request: { url: URL; data: unknown } = options as {
        url: URL;
        data: unknown;
      };
      posted.push({ url: request.url.toString(), data: request.data });
      return addAnswer;
    },
  );

  getJestSpyOn(Toast, "success").mockImplementation(
    (title: unknown): string => {
      toasts.push(String(title));
      return "toast";
    },
  );
  getJestSpyOn(Toast, "info").mockImplementation((title: unknown): string => {
    infoToasts.push(String(title));
    return "toast";
  });
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

async function flush(): Promise<void> {
  await act(async () => {
    for (let i: number = 0; i < 8; i++) {
      await Promise.resolve();
    }
  });
}

async function open(): Promise<void> {
  const instance: i18n = await englishInstance();

  render(
    <I18nextProvider i18n={instance}>
      <AddGlobalProbeToMonitors
        probe={frankfurt()}
        onClose={() => {
          closed++;
        }}
      />
    </I18nextProvider>,
  );

  await flush();
}

async function confirm(): Promise<void> {
  await act(async () => {
    mockModalProps!["onSubmit"]();
  });
  await flush();
}

describe("the question", () => {
  test("says how many monitors the probe goes on, and what else it does, before anything changes", async () => {
    await open();

    expect(asked).toHaveLength(1);
    expect(
      asked[0]!.endsWith(`/probe/${PROBE_ID}/add-to-existing-monitors`),
    ).toBe(true);
    expect(posted).toEqual([]);

    expect(mockModalProps!["title"]).toBe("Add to Existing Monitors");
    expect(mockModalProps!["submitButtonText"]).toBe(
      "Add to Existing Monitors",
    );
    expect(mockModalProps!["isBodyLoading"]).toBe(false);
    expect(mockModalProps!["disableSubmitButton"]).toBe(false);
    expect(mockModalProps!["onClose"]).toBeDefined();

    const question: HTMLElement = screen.getByTestId(
      `${ADD_GLOBAL_PROBE_TO_MONITORS_TEST_ID}-question`,
    );
    expect(question).toHaveTextContent(
      "Frankfurt is added to 340 monitors that probes check and that do not have it yet, in every project that adds global probes to new monitors.",
    );
    expect(question).toHaveTextContent(
      "A monitor someone took it off gets it back. Monitors made for a network device keep their own probes.",
    );
  });

  test("one monitor reads as one", async () => {
    countAnswer = new HTTPResponse<JSONObject>(200, { monitorCount: 1 }, {});

    await open();

    expect(
      screen.getByTestId(`${ADD_GLOBAL_PROBE_TO_MONITORS_TEST_ID}-question`),
    ).toHaveTextContent(
      "Frankfurt is added to 1 monitor that probes check and that does not have it yet,",
    );
  });

  test("while it counts, there is nothing to confirm", async () => {
    getJestSpyOn(API, "get").mockImplementation(() => {
      return new Promise<unknown>(() => {
        // Never answers.
      });
    });

    await open();

    expect(mockModalProps!["isBodyLoading"]).toBe(true);
    expect(mockModalProps!["disableSubmitButton"]).toBe(true);
  });

  test("a count that failed says why, and offers nothing to confirm", async () => {
    countAnswer = new HTTPErrorResponse(
      400,
      {
        message:
          "Only a global probe can be added to the monitors of every project.",
      },
      {},
    );

    await open();

    expect(mockModalProps!["error"]).toBe(
      "Only a global probe can be added to the monitors of every project.",
    );
    expect(mockModalProps!["isBodyLoading"]).toBe(false);
    expect(mockModalProps!["disableSubmitButton"]).toBe(true);
    expect(posted).toEqual([]);
  });
});

describe("adding it", () => {
  test("asks the server to add it, says to how many monitors, and closes", async () => {
    await open();
    await confirm();

    expect(posted).toHaveLength(1);
    expect(
      posted[0]!.url.endsWith(`/probe/${PROBE_ID}/add-to-existing-monitors`),
    ).toBe(true);

    expect(toasts).toEqual(["Added Frankfurt to 338 monitors."]);
    expect(infoToasts).toEqual([]);
    expect(closed).toBe(1);
  });

  test("one monitor reads as one", async () => {
    addAnswer = new HTTPResponse<JSONObject>(200, { addedMonitorCount: 1 }, {});

    await open();
    await confirm();

    expect(toasts).toEqual(["Added Frankfurt to 1 monitor."]);
  });

  test("when another admin added it meanwhile, says nothing was added", async () => {
    addAnswer = new HTTPResponse<JSONObject>(200, { addedMonitorCount: 0 }, {});

    await open();
    await confirm();

    expect(toasts).toEqual([]);
    expect(infoToasts).toEqual([
      "Frankfurt was on every monitor it can be added to already, so nothing was added.",
    ]);
    expect(closed).toBe(1);
  });

  test("a refusal stays in the dialog, saying what failed and why", async () => {
    addAnswer = new HTTPErrorResponse(
      400,
      {
        message:
          "Only a global probe can be added to the monitors of every project.",
      },
      {},
    );

    await open();
    await confirm();

    expect(mockModalProps!["error"]).toBe(
      "Only a global probe can be added to the monitors of every project.",
    );
    expect(mockModalProps!["errorWhatFailed"]).toBe(
      "The probe was not added to the monitors.",
    );
    expect(mockModalProps!["isLoading"]).toBe(false);
    expect(toasts).toEqual([]);
    expect(closed).toBe(0);
  });
});

describe("with no monitor to add it to", () => {
  test("says so, and why, and closes", async () => {
    countAnswer = new HTTPResponse<JSONObject>(200, { monitorCount: 0 }, {});

    await open();

    expect(screen.queryByTestId("modal")).not.toBeInTheDocument();
    expect(mockNoticeProps!["title"]).toBe("Nothing to Add");
    expect(mockNoticeProps!["onClose"]).toBeUndefined();
    expect(
      screen.getByTestId(`${ADD_GLOBAL_PROBE_TO_MONITORS_TEST_ID}-none`),
    ).toHaveTextContent(
      "Every monitor that Frankfurt can be added to has it already. Projects that do not add global probes to new monitors are left out.",
    );

    await act(async () => {
      mockNoticeProps!["onSubmit"]();
    });

    expect(closed).toBe(1);
    expect(posted).toEqual([]);
  });
});
