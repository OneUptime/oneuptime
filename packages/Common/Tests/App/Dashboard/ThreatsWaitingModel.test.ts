import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import germanLocale from "../../../../App/FeatureSet/Dashboard/src/Locales/de.json";
import {
  describeThreatsWaiting,
  readThreatsWaiting,
} from "../../../../App/FeatureSet/Dashboard/src/Components/SecurityEvents/ThreatsWaiting/ThreatsWaitingModel";
import { JSONObject } from "../../../Types/JSON";
import {
  createTranslator,
  Translator,
} from "../../../UI/Utils/TranslateTemplate";

/*
 * What the pages of a log source and of a connected product say while
 * threats wait to open their cases (#17771).
 */

const SINCE: string = "2026-10-19T11:20:00.000Z";

const GERMAN: Translator = createTranslator((text: string) => {
  return (germanLocale as unknown as Record<string, string>)[text];
}, "de");

beforeEach(() => {
  jest.useFakeTimers();
  jest.setSystemTime(new Date("2026-10-19T12:00:00Z"));
});

afterEach(() => {
  jest.useRealTimers();
});

describe("the threats that wait to open their cases", () => {
  test("are read as the server writes them", () => {
    expect(
      readThreatsWaiting({
        waitingForCase: { count: 3, since: SINCE, leftOut: 2 },
      }),
    ).toEqual({ count: 3, since: new Date(SINCE), leftOut: 2 });
  });

  test("are none where the last read says nothing of them, or nothing that can be read", () => {
    const results: Array<JSONObject | undefined> = [
      undefined,
      {},
      { waitingForCase: null },
      { waitingForCase: [] },
      { waitingForCase: { count: 0, since: SINCE, leftOut: 0 } },
      { waitingForCase: { count: "3", since: SINCE } },
      { waitingForCase: { count: 3 } },
    ];

    for (const result of results) {
      expect(readThreatsWaiting(result)).toBeNull();
    }
  });

  test("are told in the reader's language, with those that open no case last", () => {
    expect(
      describeThreatsWaiting({
        waiting: { count: 1200, since: new Date(SINCE), leftOut: 1 },
        translator: GERMAN,
      }),
    ).toEqual([
      "1.200 Bedrohungen warten darauf, ihre Fälle zu eröffnen. Die erste kam vor 40\u00a0Minuten.",
      germanLocale[
        "OneUptime opens them minute by minute, the most severe first."
      ],
      (germanLocale as unknown as Record<string, string>)[
        "{{count}} less severe threats open no case, because too many wait. They are kept as events only._one"
      ]!.replace("{{count}}", "1"),
    ]);
  });
});
