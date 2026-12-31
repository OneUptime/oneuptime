import "@testing-library/jest-dom";
import { afterEach, beforeAll, describe, expect, test } from "@jest/globals";
import { cleanup, render, screen } from "@testing-library/react";
import fs from "fs";
import { createInstance, i18n } from "i18next";
import path from "path";
import React from "react";
import { I18nextProvider } from "react-i18next";
import EventStatusPanel, {
  ComponentProps,
  EventStatusFact,
} from "../../../../App/FeatureSet/Dashboard/src/Components/EventView/EventStatusPanel";
import {
  EVENT_HEADER_FACT_LABEL_TEXT_CLASS_NAME,
  EVENT_HEADER_TEST_IDS,
} from "../../../../App/FeatureSet/Dashboard/src/Components/EventView/EventHeaderLayout";
import { getCommanderFact } from "../../../../App/FeatureSet/Dashboard/src/Components/EventView/EventPeopleFacts";
import Color from "../../../Types/Color";
import IconProp from "../../../Types/Icon/IconProp";
import {
  CLAMPED_LINES_ALIGNED_AS_THE_PAGE_CLASS_NAME,
  LINE_ALIGNED_AS_THE_PAGE_CLASS_NAME,
} from "../../../UI/Utils/LineDirection";
import { StateListType } from "../../../Utils/StateOrder";

/*
 * AN EVENT'S HEADER, ITS TYPED LINES READ THE WAY THEY ARE WRITTEN (#7086).
 *
 * The header of an incident, an alert, an episode and a maintenance event
 * draws lines someone typed: the names of the project's states, on the
 * strip that says where the record stands, and - over the person who holds
 * it - the name the project gave its primary role. On an Arabic or Persian
 * page, laid out from the right, an English name wrapped with each of its
 * lines lined up on the right, and its full stop or bracket at its end was
 * drawn at its start (".(Waiting for the vendor (EU").
 *
 * Each is a line of its own that reads the way it is written
 * (IsolatedLine). A name that reads the page's way is drawn exactly as it
 * was, and so is everything on an English page. (The record's own title is
 * the page's: PageRecordHeading.test.tsx.) The header is drawn here with
 * the real Dashboard locales.
 */

const LOCALES: string = path.resolve(
  __dirname,
  "../../../../App/FeatureSet/Dashboard/src/Locales",
);

const readLocale: (language: string) => Record<string, string> = (
  language: string,
): Record<string, string> => {
  return JSON.parse(
    fs.readFileSync(path.join(LOCALES, `${language}.json`), "utf8"),
  ) as Record<string, string>;
};

const RIGHT_TO_LEFT_LANGUAGES: Array<string> = ["ar", "fa"];

const ENGLISH_STATE: string = "Waiting for the vendor (EU).";
const ARABIC_STATE: string = "بانتظار المورّد.";

const ENGLISH_ROLE: string = "Incident Lead (EU on-call)";
const ARABIC_ROLE: string = "قائد الاستجابة";

const instances: Record<string, i18n> = {};
const locales: Record<string, Record<string, string>> = {};

beforeAll(async () => {
  for (const language of ["en", "ar", "fa"]) {
    const instance: i18n = createInstance();

    locales[language] = readLocale(language);

    await instance.init({
      lng: language,
      fallbackLng: "en",
      resources: { [language]: { translation: locales[language]! } },
      interpolation: { escapeValue: false },
      keySeparator: false,
      nsSeparator: false,
    });

    instances[language] = instance;
  }
});

afterEach(() => {
  cleanup();
});

const drawHeader: (
  language: string,
  overrides: Partial<ComponentProps>,
) => void = (language: string, overrides: Partial<ComponentProps>): void => {
  const props: ComponentProps = {
    stateList: StateListType.IncidentState,
    states: [
      { id: "identified", name: "Identified", color: new Color("#64748b") },
      { id: "resolved", name: "Resolved", color: new Color("#10b981") },
    ],
    identifier: "INC-42",
    currentStateId: "identified",
    actions: [],
    onActionClick: (): void => {},
    ...overrides,
  };

  render(
    <I18nextProvider i18n={instances[language]!}>
      <EventStatusPanel {...props} />
    </I18nextProvider>,
  );
};

const CLAMPED_CLASSES: Array<string> =
  CLAMPED_LINES_ALIGNED_AS_THE_PAGE_CLASS_NAME.split(" ");

describe("a state's name on the strip", () => {
  type StepNameFunction = (words: string) => HTMLElement;

  // The box a state's name is drawn in, over its time and who moved it there.
  const stepName: StepNameFunction = (words: string): HTMLElement => {
    const name: HTMLElement | undefined = screen
      .getAllByTestId("event-state-track-name")
      .find((element: HTMLElement): boolean => {
        return element.textContent === words;
      });

    expect(name).toBeDefined();

    return name!;
  };

  const drawStates: (language: string, name: string) => void = (
    language: string,
    name: string,
  ): void => {
    drawHeader(language, {
      states: [
        { id: "identified", name: "Identified", color: new Color("#64748b") },
        { id: "waiting", name: name, color: new Color("#8b5cf6") },
        { id: "resolved", name: "Resolved", color: new Color("#10b981") },
      ],
    });
  };

  test.each(RIGHT_TO_LEFT_LANGUAGES)(
    "%s: the project's own, in English, wraps from its own start",
    (language: string) => {
      drawStates(language, ENGLISH_STATE);

      const name: HTMLElement = stepName(ENGLISH_STATE);

      expect(name).toHaveAttribute("dir", "ltr");
      // As wide as its words at the page's start: never lined up by its end.
      expect(name).toHaveClass(...CLAMPED_CLASSES);
      expect(name).not.toHaveClass(LINE_ALIGNED_AS_THE_PAGE_CLASS_NAME);
      // The strip and the step keep the page's way.
      expect(name.closest("ol")).not.toHaveAttribute("dir");
      expect(name.closest("li")).not.toHaveAttribute("dir");
    },
  );

  test.each(RIGHT_TO_LEFT_LANGUAGES)(
    "%s: one in Arabic, and OneUptime's own in the reader's words, are drawn with no box of their own",
    (language: string) => {
      const identified: string = locales[language]!["Identified"]!;

      expect(identified).toBeTruthy();
      expect(identified).not.toBe("Identified");

      drawStates(language, ARABIC_STATE);

      for (const words of [ARABIC_STATE, identified]) {
        expect(stepName(words)).not.toHaveAttribute("dir");
        expect(stepName(words)).not.toHaveClass("w-fit");
      }
    },
  );

  test("on an English page an English name has no box of its own, and an Arabic one reads right to left", () => {
    drawStates("en", ARABIC_STATE);

    expect(stepName("Identified")).not.toHaveAttribute("dir");
    expect(stepName("Identified")).not.toHaveClass("w-fit");
    expect(stepName(ARABIC_STATE)).toHaveAttribute("dir", "rtl");
    expect(stepName(ARABIC_STATE)).toHaveClass(...CLAMPED_CLASSES);
  });

  test.each(RIGHT_TO_LEFT_LANGUAGES)(
    "%s: the pills beside them keep the page's way",
    (language: string) => {
      drawStates(language, ENGLISH_STATE);

      expect(
        screen.getByTestId(EVENT_HEADER_TEST_IDS.chips),
      ).not.toHaveAttribute("dir");
    },
  );
});

describe("the commander fact's label: the project's name for its primary role", () => {
  const commanderFact: (roleName: string) => EventStatusFact = (
    roleName: string,
  ): EventStatusFact => {
    return getCommanderFact({
      holding: {
        role: {
          id: "0193c0de-7086-4aaa-8bbb-000000000001",
          name: roleName,
          isPrimaryRole: true,
        },
        members: [
          {
            roleId: "0193c0de-7086-4aaa-8bbb-000000000001",
            userId: "0193c0de-7086-4aaa-8bbb-000000000002",
            name: "Maya Chen",
            hasProfilePicture: false,
          },
        ],
      },
    })!;
  };

  // The label's words: the dt's last child, after its icon.
  const labelWordsOf: (labelText: string) => HTMLElement = (
    labelText: string,
  ): HTMLElement => {
    const facts: HTMLElement = screen.getByTestId(EVENT_HEADER_TEST_IDS.facts);
    const label: HTMLElement | undefined = Array.from(
      facts.querySelectorAll("dt"),
    ).find((element: HTMLElement): boolean => {
      return element.textContent === labelText;
    });

    expect(label).toBeDefined();

    return label!.lastElementChild as HTMLElement;
  };

  test("the commander fact says its label is a name someone typed", () => {
    const fact: EventStatusFact = commanderFact(ENGLISH_ROLE);

    expect(fact.label).toBe(ENGLISH_ROLE);
    expect(fact.isLabelTyped).toBe(true);
    expect(fact.icon).toBe(IconProp.ShieldCheck);
  });

  test.each(RIGHT_TO_LEFT_LANGUAGES)(
    "%s: an English role name wraps from its own start beside its icon",
    (language: string) => {
      drawHeader(language, {
        facts: [commanderFact(ENGLISH_ROLE)],
      });

      const words: HTMLElement = labelWordsOf(ENGLISH_ROLE);
      const label: HTMLElement = words.parentElement as HTMLElement;

      expect(label.tagName).toBe("DT");
      expect(words.tagName).toBe("SPAN");
      expect(words.textContent).toBe(ENGLISH_ROLE);
      expect(words).toHaveAttribute("dir", "ltr");
      expect(words.getAttribute("class")).toBe(
        `${EVENT_HEADER_FACT_LABEL_TEXT_CLASS_NAME} ${CLAMPED_LINES_ALIGNED_AS_THE_PAGE_CLASS_NAME}`,
      );
      expect(words).not.toHaveClass(LINE_ALIGNED_AS_THE_PAGE_CLASS_NAME);

      // The label keeps the page's way: its icon first, at the page's start.
      expect(label).not.toHaveAttribute("dir");
      expect(label.children).toHaveLength(2);
      expect(label.firstElementChild).not.toBe(words);
      expect(label.firstElementChild!.querySelector("svg")).not.toBeNull();
      expect(label.firstElementChild).not.toHaveAttribute("dir");
    },
  );

  test.each(RIGHT_TO_LEFT_LANGUAGES)(
    "%s: the built-in name is the reader's word for it, drawn as it was",
    (language: string) => {
      const word: string = locales[language]!["Incident Commander"]!;

      expect(word).toBeTruthy();
      expect(word).not.toBe("Incident Commander");

      drawHeader(language, {
        facts: [commanderFact("Incident Commander")],
      });

      const words: HTMLElement = labelWordsOf(word);

      expect(words).not.toHaveAttribute("dir");
      expect(words.getAttribute("class")).toBe(
        EVENT_HEADER_FACT_LABEL_TEXT_CLASS_NAME,
      );
    },
  );

  test.each(RIGHT_TO_LEFT_LANGUAGES)(
    "%s: an Arabic role name reads the page's way, drawn as it was",
    (language: string) => {
      drawHeader(language, {
        facts: [commanderFact(ARABIC_ROLE)],
      });

      const words: HTMLElement = labelWordsOf(ARABIC_ROLE);

      expect(words).not.toHaveAttribute("dir");
      expect(words.getAttribute("class")).toBe(
        EVENT_HEADER_FACT_LABEL_TEXT_CLASS_NAME,
      );
    },
  );

  test("on an English page an English role name has the markup of any other label", () => {
    drawHeader("en", {
      facts: [
        commanderFact(ENGLISH_ROLE),
        { label: ENGLISH_ROLE, icon: IconProp.ShieldCheck, value: "Maya Chen" },
      ],
    });

    const labels: Array<HTMLElement> = Array.from(
      screen
        .getByTestId(EVENT_HEADER_TEST_IDS.facts)
        .querySelectorAll<HTMLElement>("dt"),
    );

    expect(labels).toHaveLength(2);
    // The typed label and a product label of the same words: the same markup.
    expect(labels[0]!.outerHTML).toBe(labels[1]!.outerHTML);
    expect(labels[0]!.lastElementChild).not.toHaveAttribute("dir");
    expect(labels[0]!.lastElementChild!.getAttribute("class")).toBe(
      EVENT_HEADER_FACT_LABEL_TEXT_CLASS_NAME,
    );
  });

  test("on an English page an Arabic role name reads right to left", () => {
    drawHeader("en", {
      facts: [commanderFact(ARABIC_ROLE)],
    });

    const words: HTMLElement = labelWordsOf(ARABIC_ROLE);

    expect(words).toHaveAttribute("dir", "rtl");
    expect(words).toHaveClass(...CLAMPED_CLASSES);
  });

  test.each(RIGHT_TO_LEFT_LANGUAGES)(
    "%s: a label that is the product's own words is left as it was, even in English",
    (language: string) => {
      /*
       * The product's labels are looked up in the reader's language; one
       * not worded there yet is not a typed name, and keeps the markup every
       * label had.
       */
      drawHeader(language, {
        facts: [
          {
            label: "Zz product label not worded yet",
            icon: IconProp.Info,
            value: "-",
          },
        ],
      });

      const words: HTMLElement = labelWordsOf(
        "Zz product label not worded yet",
      );

      expect(words).not.toHaveAttribute("dir");
      expect(words.getAttribute("class")).toBe(
        EVENT_HEADER_FACT_LABEL_TEXT_CLASS_NAME,
      );
    },
  );

  test.each(RIGHT_TO_LEFT_LANGUAGES)(
    "%s: the commander's name under the label reads its own way too",
    (language: string) => {
      drawHeader(language, {
        facts: [commanderFact(ENGLISH_ROLE)],
      });

      const person: HTMLElement = screen.getByTestId("event-person-name");

      expect(person.textContent).toBe("Maya Chen");
      expect(person).toHaveAttribute("dir", "ltr");
    },
  );
});
