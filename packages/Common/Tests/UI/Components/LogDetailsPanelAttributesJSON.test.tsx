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
import React from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";
import Log from "../../../Models/AnalyticsModels/Log";
import LogSeverity from "../../../Types/Log/LogSeverity";
import ObjectID from "../../../Types/ObjectID";
import { JSONObject } from "../../../Types/JSON";
import Clipboard from "../../../UI/Utils/Clipboard";
import {
  ATTRIBUTES_VIEW_PREFERENCE,
  resetPreferencesForTesting,
} from "../../../UI/Components/AttributesJSON/AttributesJSONPreferences";

/*
 * A log's attributes in the details panel: "Copy JSON" copies them with
 * their types (the old copy quoted every number and boolean), the format
 * menu offers the nested shape, and the List / JSON switch shows the same
 * JSON in place. The panel's own per-row copy and filter controls stay.
 */

const postMock: MockFunction = getJestMockFunction();
const getListMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      post: (...args: Array<any>) => {
        return postMock(...args);
      },
      getFriendlyErrorMessage: () => {
        return "mocked error";
      },
    },
  };
});

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getCommonHeaders: () => {
        return {};
      },
    },
  };
});

jest.mock("../../../UI/Utils/AnalyticsModelAPI/AnalyticsModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (...args: Array<any>) => {
        return getListMock(...args);
      },
    },
  };
});

import LogDetailsPanel, {
  LOG_ATTRIBUTE_KEY_CLASS_NAME,
} from "../../../UI/Components/LogsViewer/components/LogDetailsPanel";

const SERVICE_ID: ObjectID = new ObjectID(
  "bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb",
);

const LOG_ATTRIBUTES: JSONObject = {
  "http.request.method": "POST",
  "http.response.status_code": 502,
  "retry.attempt": 3,
  "cache.hit": false,
  "k8s.pod.name": "checkout-7d9f",
  "user.roles": ["admin", "support"],
};

const copyMock: Mock<(text: string) => Promise<boolean>> =
  jest.fn<(text: string) => Promise<boolean>>();

function makeLog(attributes: JSONObject | undefined): Log {
  const log: Log = new Log();
  log.body = "upstream request failed";
  log.time = new Date("2026-09-23T10:15:00.000Z");
  log.severityText = LogSeverity.Error;
  log.primaryEntityId = SERVICE_ID;
  if (attributes) {
    log.attributes = attributes;
  }
  return log;
}

function copied(index: number = 0): unknown {
  return JSON.parse(copyMock.mock.calls[index]![0]);
}

function copyControl(): HTMLElement {
  return screen.getByTestId("log-attributes-copy-json");
}

beforeEach(() => {
  window.localStorage.clear();
  resetPreferencesForTesting();
  postMock.mockReset();
  getListMock.mockReset();
  postMock.mockResolvedValue({ data: { before: [], after: [] } });
  getListMock.mockResolvedValue({ data: [], count: 0 });
  copyMock.mockReset();
  copyMock.mockResolvedValue(true);
  jest
    .spyOn(Clipboard, "copyToClipboard")
    .mockImplementation(
      copyMock as unknown as typeof Clipboard.copyToClipboard,
    );
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("LogDetailsPanel attributes as JSON", () => {
  test("Copy JSON copies the log's attributes with their types intact", async () => {
    render(<LogDetailsPanel log={makeLog(LOG_ATTRIBUTES)} serviceMap={{}} />);

    await act(async () => {
      fireEvent.click(
        within(copyControl()).getByRole("button", { name: "Copy JSON" }),
      );
    });

    expect(copyMock).toHaveBeenCalledTimes(1);
    expect(copied()).toEqual({
      "cache.hit": false,
      "http.request.method": "POST",
      "http.response.status_code": 502,
      "k8s.pod.name": "checkout-7d9f",
      "retry.attempt": 3,
      "user.roles": ["admin", "support"],
    });
  });

  test("the format menu copies the nested shape", async () => {
    render(<LogDetailsPanel log={makeLog(LOG_ATTRIBUTES)} serviceMap={{}} />);

    await act(async () => {
      fireEvent.click(
        within(copyControl()).getByRole("button", {
          name: "Choose JSON format",
        }),
      );
    });
    await act(async () => {
      fireEvent.click(screen.getByRole("menuitemradio", { name: /Nested/ }));
    });

    expect(copied()).toEqual({
      cache: { hit: false },
      http: { request: { method: "POST" }, response: { status_code: 502 } },
      k8s: { pod: { name: "checkout-7d9f" } },
      retry: { attempt: 3 },
      user: { roles: ["admin", "support"] },
    });
  });

  test("the header counts the attributes", () => {
    render(<LogDetailsPanel log={makeLog(LOG_ATTRIBUTES)} serviceMap={{}} />);

    const header: HTMLElement = copyControl().closest("header") as HTMLElement;
    expect(header).toHaveTextContent("Attributes");
    expect(header).toHaveTextContent("6");
  });

  test("the JSON view replaces the list, and List brings it back", () => {
    render(<LogDetailsPanel log={makeLog(LOG_ATTRIBUTES)} serviceMap={{}} />);

    expect(screen.getByTitle("Copy http.request.method")).toBeInTheDocument();

    const toggle: HTMLElement = screen.getByTestId(
      "log-attributes-view-toggle",
    );
    fireEvent.click(within(toggle).getByRole("button", { name: "JSON" }));

    const json: HTMLElement = screen.getByTestId("log-attributes-json");
    expect(json).toHaveTextContent('"http.response.status_code": 502');
    expect(json).toHaveTextContent('"cache.hit": false');
    expect(
      screen.queryByTitle("Copy http.request.method"),
    ).not.toBeInTheDocument();
    expect(
      window.localStorage.getItem(ATTRIBUTES_VIEW_PREFERENCE.storageKey),
    ).toBe("json");

    fireEvent.click(within(toggle).getByRole("button", { name: "List" }));

    expect(screen.queryByTestId("log-attributes-json")).not.toBeInTheDocument();
    expect(screen.getByTitle("Copy http.request.method")).toBeInTheDocument();
  });

  test("opens in the JSON view when that was the last choice", () => {
    window.localStorage.setItem(ATTRIBUTES_VIEW_PREFERENCE.storageKey, "json");

    render(<LogDetailsPanel log={makeLog(LOG_ATTRIBUTES)} serviceMap={{}} />);

    expect(screen.getByTestId("log-attributes-json")).toBeInTheDocument();
  });

  test("filter-by and per-row copy still work in the list", () => {
    const onFilterByAttribute: ReturnType<typeof jest.fn> = jest.fn();

    render(
      <LogDetailsPanel
        log={makeLog(LOG_ATTRIBUTES)}
        serviceMap={{}}
        onFilterByAttribute={onFilterByAttribute}
      />,
    );

    fireEvent.click(screen.getByTitle("Filter by retry.attempt: 3"));
    expect(onFilterByAttribute).toHaveBeenCalledWith("retry.attempt", "3");
    expect(screen.getByTitle("Copy retry.attempt")).toBeInTheDocument();
  });

  /*
   * Regression: a key was 14rem wide at every width, so on a 390px phone
   * its value had a letter's width and ran down the row a letter a line
   * ("G", "E", "T"). Seen while adding Copy Link to the panel (#9794).
   */
  test("on a phone a key takes two fifths of the line, so its value has the rest", () => {
    render(<LogDetailsPanel log={makeLog(LOG_ATTRIBUTES)} serviceMap={{}} />);

    const key: HTMLElement = screen.getByTitle("retry.attempt");

    expect(LOG_ATTRIBUTE_KEY_CLASS_NAME.split(" ")).toEqual(
      expect.arrayContaining(["w-2/5", "sm:w-56", "flex-none", "truncate"]),
    );
    expect(LOG_ATTRIBUTE_KEY_CLASS_NAME.split(" ")).not.toContain("w-56");

    for (const className of LOG_ATTRIBUTE_KEY_CLASS_NAME.split(" ")) {
      expect(key).toHaveClass(className);
    }
  });

  test("a log without attributes has no attributes section", () => {
    render(<LogDetailsPanel log={makeLog(undefined)} serviceMap={{}} />);

    expect(
      screen.queryByTestId("log-attributes-copy-json"),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByTestId("log-attributes-view-toggle"),
    ).not.toBeInTheDocument();
  });
});

describe("a log's body reads the way it is written", () => {
  test("an English body left to right, a Persian one right to left; JSON is code", () => {
    const english: Log = makeLog(undefined);
    english.body = "Payment provider timed out after 30s.";

    const { unmount } = render(
      <LogDetailsPanel log={english} serviceMap={{}} />,
    );

    expect(
      screen.getByText("Payment provider timed out after 30s."),
    ).toHaveAttribute("dir", "ltr");
    unmount();

    const persian: Log = makeLog(undefined);
    persian.body = "پرداخت با موفقیت انجام شد.";
    render(<LogDetailsPanel log={persian} serviceMap={{}} />);

    expect(screen.getByText("پرداخت با موفقیت انجام شد.")).toHaveAttribute(
      "dir",
      "rtl",
    );
  });

  /*
   * Regression: an attribute's key and value were the panel's own text, so
   * on a Persian page "/api/w/admins" put its first slash at its end
   * ("api/w/admins/"). Seen while adding Copy Link to the panel (#9794).
   */
  test("an attribute's key and value read the way they are written: a path left to right, a Persian note right to left", () => {
    render(
      <LogDetailsPanel
        log={makeLog({
          "url.path": "/api/w/admins/../../etc/passwd",
          "user.note": "پرداخت انجام شد",
          "http.status_code": 403,
        })}
        serviceMap={{}}
      />,
    );

    const isolate: (text: string) => HTMLElement = (
      text: string,
    ): HTMLElement => {
      const element: HTMLElement = screen.getByText(text);

      expect(element.tagName).toBe("BDI");
      /*
       * Its own code font: the page sets every element's font
       * (`* { font-family: Inter }`), so it would not take its row's.
       */
      expect(element).toHaveClass("font-mono");

      return element;
    };

    expect(isolate("url.path")).toHaveAttribute("dir", "ltr");
    expect(isolate("/api/w/admins/../../etc/passwd")).toHaveAttribute(
      "dir",
      "ltr",
    );
    expect(isolate("پرداخت انجام شد")).toHaveAttribute("dir", "rtl");
    // A number has no letters: the isolate reads it by itself.
    expect(isolate("403")).not.toHaveAttribute("dir");
  });
});

describe("LogDetailsPanel craft: exclude action, attribute filter, and JSON body highlighting", () => {
  test("renders side-by-side Include and Exclude attribute buttons wired to callbacks", () => {
    const onFilterByAttribute: ReturnType<typeof jest.fn> = jest.fn();
    const onExcludeByAttribute: ReturnType<typeof jest.fn> = jest.fn();

    render(
      <LogDetailsPanel
        log={makeLog(LOG_ATTRIBUTES)}
        serviceMap={{}}
        onFilterByAttribute={onFilterByAttribute}
        onExcludeByAttribute={onExcludeByAttribute}
      />,
    );

    fireEvent.click(screen.getByTitle("Filter by retry.attempt: 3"));
    expect(onFilterByAttribute).toHaveBeenCalledWith("retry.attempt", "3");

    fireEvent.click(screen.getByTitle("Exclude retry.attempt: 3"));
    expect(onExcludeByAttribute).toHaveBeenCalledWith("retry.attempt", "3");
  });

  test("shows inline attribute filter only when > 8 attributes and filters by key and value", () => {
    const eightAttrs: JSONObject = {};
    for (let i: number = 1; i <= 8; i++) {
      eightAttrs[`attr.key_${i}`] = `value_${i}`;
    }

    const { rerender } = render(
      <LogDetailsPanel log={makeLog(eightAttrs)} serviceMap={{}} />,
    );
    expect(screen.queryByTestId("log-attributes-filter-input")).toBeNull();

    const nineAttrs: JSONObject = {
      ...eightAttrs,
      "k8s.pod.name": "payments-api-7f9c",
    };
    rerender(<LogDetailsPanel log={makeLog(nineAttrs)} serviceMap={{}} />);

    const filterInput: HTMLElement = screen.getByTestId(
      "log-attributes-filter-input",
    );
    expect(filterInput).toHaveAttribute("placeholder", "Filter 9 attributes");

    fireEvent.change(filterInput, { target: { value: "payments" } });
    expect(screen.getByText("k8s.pod.name")).toBeInTheDocument();
    expect(screen.queryByText("attr.key_1")).toBeNull();

    fireEvent.change(filterInput, { target: { value: "does-not-exist" } });
    expect(
      screen.getByText("No attributes match this filter."),
    ).toBeInTheDocument();
  });

  test("syntax-highlights JSON log body, toggles Pretty | Raw, and copies the active format", async () => {
    const rawJsonBody: string =
      '{"status":502,"ok":false,"service":"payments-api"}';
    const jsonLog: Log = makeLog(undefined);
    jsonLog.body = rawJsonBody;

    render(<LogDetailsPanel log={jsonLog} serviceMap={{}} />);

    const toggle: HTMLElement = screen.getByTestId("log-body-format-toggle");
    const prettyBody: HTMLElement = screen.getByTestId("log-body-json");

    // Syntax-highlighted spans from tokenizeJSONLine + JSON_TOKEN_CLASS_NAMES
    expect(prettyBody.querySelectorAll("span").length).toBeGreaterThan(4);
    expect(prettyBody).toHaveTextContent('"status"');
    expect(prettyBody).toHaveTextContent("502");

    // Copy in Pretty mode copies pretty-printed JSON
    await act(async () => {
      fireEvent.click(screen.getByTitle("Copy log body"));
    });
    expect(copyMock).toHaveBeenLastCalledWith(
      JSON.stringify(JSON.parse(rawJsonBody), null, 2),
    );

    // Switch to Raw mode and verify display + Copy format
    fireEvent.click(within(toggle).getByRole("button", { name: "Raw" }));
    const rawBody: HTMLElement = screen.getByTestId("log-body-json");
    expect(rawBody.querySelectorAll("span").length).toBe(0);
    expect(rawBody).toHaveTextContent(rawJsonBody);

    await act(async () => {
      fireEvent.click(screen.getByTitle("Copy log body"));
    });
    expect(copyMock).toHaveBeenLastCalledWith(rawJsonBody);
  });
});
