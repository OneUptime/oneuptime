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
import MoveGlobalProbeMonitors, {
  MOVE_GLOBAL_PROBE_MONITORS_TEST_ID,
  getMoveTargets,
} from "../../../../App/FeatureSet/AdminDashboard/src/Components/Probe/MoveGlobalProbeMonitors";
import Probe from "../../../Models/DatabaseModels/Probe";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import URL from "../../../Types/API/URL";
import ListResult from "../../../Types/BaseDatabase/ListResult";
import { JSONObject } from "../../../Types/JSON";
import { DropdownOption } from "../../../UI/Components/Dropdown/Dropdown";
import API from "../../../UI/Utils/API/API";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import Toast from "../../../UI/Utils/Toast";

/*
 * MOVE MONITORS, ON SETTINGS > GLOBAL PROBES (#12952).
 *
 * A global probe that came back under a new key is a new row of its name,
 * and its monitors stay on the old one. Move Monitors, on the old row,
 * offers the other global probes - the ones reporting first, each named as
 * its admin wrote it, with its status - and moves every monitor of the old
 * one to the probe picked: it says how many moved, and how many already ran
 * on both. A refusal stays in the dialog. With no other global probe, it
 * says so, and what to do instead. The dialog's form and the notice are
 * stood in for, to read what they are handed; the words are the Admin
 * Dashboard's English locale.
 */

type FormProps = Record<string, any>; // eslint-disable-line @typescript-eslint/no-explicit-any

let mockFormProps: FormProps | null = null;
let mockNoticeProps: FormProps | null = null;

jest.mock("../../../UI/Components/FormModal/BasicFormModal", () => {
  return {
    __esModule: true,
    default: (props: FormProps): ReactElement => {
      mockFormProps = props;
      return (
        <div data-testid="form-modal">
          {props["description"]}
          {props["error"] ? (
            <p data-testid="form-modal-error">{props["error"]}</p>
          ) : null}
        </div>
      );
    },
  };
});

jest.mock("../../../UI/Components/Modal/ConfirmModal", () => {
  return {
    __esModule: true,
    default: (props: FormProps): ReactElement => {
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

const FROM_ID: string = "aaaaaaaa-0000-4000-8000-0000000000aa";
const AMSTERDAM_ID: string = "bbbbbbbb-0000-4000-8000-0000000000bb";
const BERLIN_ID: string = "cccccccc-0000-4000-8000-0000000000cc";
const ZURICH_ID: string = "dddddddd-0000-4000-8000-0000000000dd";

const NOW: Date = new Date();

function probe(id: string, name: string, lastAlive?: Date): Probe {
  const each: Probe = new Probe();
  each._id = id;
  each.name = name;
  if (lastAlive) {
    each.lastAlive = lastAlive;
  }
  return each;
}

const FROM: Probe = probe(
  FROM_ID,
  "Frankfurt",
  new Date(NOW.getTime() - 7 * 24 * 60 * 60 * 1000),
);
const AMSTERDAM: Probe = probe(AMSTERDAM_ID, "Amsterdam", NOW);
const BERLIN: Probe = probe(BERLIN_ID, "Berlin", NOW);
// Gone for a week: offered last.
const ZURICH: Probe = probe(
  ZURICH_ID,
  "Zurich",
  new Date(NOW.getTime() - 7 * 24 * 60 * 60 * 1000),
);

let globalProbes: Array<Probe> = [];
let moveAnswer: HTTPResponse<JSONObject> | HTTPErrorResponse;
let posted: Array<{ url: string; data: unknown }> = [];
let toasts: Array<string> = [];
let infoToasts: Array<string> = [];
let closed: number = 0;

beforeEach(() => {
  mockFormProps = null;
  mockNoticeProps = null;
  globalProbes = [FROM, ZURICH, BERLIN, AMSTERDAM];
  moveAnswer = new HTTPResponse<JSONObject>(
    200,
    { movedMonitorCount: 12, alreadyOnTargetMonitorCount: 2 },
    {},
  );
  posted = [];
  toasts = [];
  infoToasts = [];
  closed = 0;

  getJestSpyOn(ModelAPI, "getList").mockImplementation(
    async (): Promise<ListResult<Probe>> => {
      return {
        data: globalProbes,
        count: globalProbes.length,
        skip: 0,
        limit: 100,
      };
    },
  );

  getJestSpyOn(API, "post").mockImplementation(
    async (options: unknown): Promise<unknown> => {
      const request: { url: URL; data: unknown } = options as {
        url: URL;
        data: unknown;
      };
      posted.push({ url: request.url.toString(), data: request.data });
      return moveAnswer;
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
      <MoveGlobalProbeMonitors
        probe={FROM}
        onClose={() => {
          closed++;
        }}
      />
    </I18nextProvider>,
  );

  await flush();
}

async function moveTo(id: string): Promise<void> {
  await act(async () => {
    await mockFormProps!["onSubmit"]({ toProbeId: id });
  });
  await flush();
}

describe("the probes it offers", () => {
  test("every other global probe, the ones reporting first, each named as written, with its status", () => {
    const options: Array<DropdownOption> = getMoveTargets(
      [FROM, ZURICH, BERLIN, AMSTERDAM],
      FROM_ID,
      NOW,
    );

    expect(
      options.map((option: DropdownOption) => {
        return [
          option.value,
          option.label,
          option.description,
          option.isUserContent,
        ];
      }),
    ).toEqual([
      [AMSTERDAM_ID, "Amsterdam", "Connected", true],
      [BERLIN_ID, "Berlin", "Connected", true],
      [ZURICH_ID, "Zurich", "Disconnected", true],
    ]);
  });

  test("are what the dialog offers, read from the global probes", async () => {
    await open();

    expect(screen.getByTestId("form-modal")).toBeInTheDocument();
    expect(mockFormProps!["isLoading"]).toBe(false);

    const field: FormProps = mockFormProps!["formProps"]["fields"][0];
    expect(field["required"]).toBe(true);
    expect(
      field["dropdownOptions"].map((option: DropdownOption) => {
        return option.value;
      }),
    ).toEqual([AMSTERDAM_ID, BERLIN_ID, ZURICH_ID]);
  });

  test("the dialog says what it moves, naming the probe", async () => {
    await open();

    expect(
      screen.getByTestId(`${MOVE_GLOBAL_PROBE_MONITORS_TEST_ID}-description`),
    ).toHaveTextContent(
      "Every monitor that Frankfurt checks, in every project, is checked by the global probe you pick instead.",
    );
    expect(mockFormProps!["title"]).toBe("Move Monitors");
    expect(mockFormProps!["submitButtonText"]).toBe("Move Monitors");
  });
});

describe("moving them", () => {
  test("asks the server to move them to the probe picked, says how many moved and how many ran on both, and closes", async () => {
    await open();
    await moveTo(AMSTERDAM_ID);

    expect(posted).toHaveLength(1);
    expect(posted[0]!.url.endsWith(`/probe/${FROM_ID}/move-monitors`)).toBe(
      true,
    );
    expect(posted[0]!.data).toEqual({ toProbeId: AMSTERDAM_ID });

    expect(toasts).toEqual(["Moved 12 monitors to Amsterdam."]);
    expect(infoToasts).toEqual([
      "2 monitors already ran on Amsterdam and were left as they were.",
    ]);
    expect(closed).toBe(1);
  });

  test("one monitor reads as one", async () => {
    moveAnswer = new HTTPResponse<JSONObject>(
      200,
      { movedMonitorCount: 1, alreadyOnTargetMonitorCount: 1 },
      {},
    );

    await open();
    await moveTo(BERLIN_ID);

    expect(toasts).toEqual(["Moved 1 monitor to Berlin."]);
    expect(infoToasts).toEqual([
      "1 monitor already ran on Berlin and was left as it was.",
    ]);
  });

  test("with nothing to move, says so", async () => {
    moveAnswer = new HTTPResponse<JSONObject>(
      200,
      { movedMonitorCount: 0, alreadyOnTargetMonitorCount: 0 },
      {},
    );

    await open();
    await moveTo(BERLIN_ID);

    expect(toasts).toEqual([]);
    expect(infoToasts).toEqual([
      "Frankfurt checks no monitors, so there was nothing to move.",
    ]);
    expect(closed).toBe(1);
  });

  test("a refusal stays in the dialog, saying why", async () => {
    moveAnswer = new HTTPErrorResponse(
      400,
      { message: "The probe to move monitors to is not a global probe." },
      {},
    );

    await open();
    await moveTo(BERLIN_ID);

    expect(mockFormProps!["error"]).toBe(
      "The probe to move monitors to is not a global probe.",
    );
    expect(mockFormProps!["errorWhatFailed"]).toBe(
      "The monitors were not moved.",
    );
    expect(toasts).toEqual([]);
    expect(closed).toBe(0);
  });
});

describe("with no other global probe", () => {
  test("says so, and what to do instead, and closes", async () => {
    globalProbes = [FROM];

    await open();

    expect(screen.queryByTestId("form-modal")).not.toBeInTheDocument();
    expect(mockNoticeProps!["title"]).toBe("No Other Global Probe");
    expect(mockNoticeProps!["onClose"]).toBeUndefined();
    expect(
      screen.getByTestId(`${MOVE_GLOBAL_PROBE_MONITORS_TEST_ID}-none`),
    ).toHaveTextContent(
      "There is no other global probe to move the monitors of Frankfurt to.",
    );

    await act(async () => {
      await mockNoticeProps!["onSubmit"]();
    });

    expect(closed).toBe(1);
    expect(posted).toEqual([]);
  });
});
