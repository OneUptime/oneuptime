import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { cleanup, render, screen } from "@testing-library/react";
import React from "react";
import OneUptimeDate from "../../../../Types/Date";
import WorkingHours from "../../../../Types/OnCallDutyPolicy/WorkingHours";
import ServiceHoursNote, {
  SERVICE_HOURS_NOTE_TEST_ID,
} from "../../../../UI/Components/ServiceHours/ServiceHoursNote";
import LazyServiceHoursNote from "../../../../UI/Components/ServiceHours/LazyServiceHoursNote";
import { ServiceHoursOfRecord } from "../../../../Utils/ServiceHours";

/*
 * THE LINE UNDER NUMBERS THAT ARE MEASURED DURING SERVICE HOURS (#1599), on an
 * SLO's pages, a widget and a status page. In a table it is three words, with
 * the hours under the pointer.
 */

const OFFICE: ServiceHoursOfRecord = {
  serviceHours: WorkingHours.fromRows({
    rows: [{ days: [0, 1, 2, 3, 4], from: "09:00", to: "17:00" }],
    timezone: "Europe/London",
  }),
  serviceHoursTimezone: "Europe/London",
};

const SENTENCE: string =
  "Measured during service hours: Mon–Fri 09:00–17:00 (Europe/London)";

const plain: (text: string | null) => string = (
  text: string | null,
): string => {
  return (text || "").replace(/[⁠⁨⁩]/g, "");
};

let clock: { mockRestore: () => void } | null = null;

beforeEach(() => {
  clock = jest
    .spyOn(OneUptimeDate, "getUserPrefers12HourFormat")
    .mockReturnValue(false);
});

afterEach(() => {
  clock?.mockRestore();
  cleanup();
});

describe("ServiceHoursNote", () => {
  test("says the hours in a sentence", () => {
    render(<ServiceHoursNote record={OFFICE} />);

    const note: HTMLElement = screen.getByTestId(SERVICE_HOURS_NOTE_TEST_ID);
    expect(plain(note.textContent)).toBe(SENTENCE);
    expect(note.tagName).toBe("P");
    expect(note).not.toHaveAttribute("title");
  });

  test("in a table it is short, and the sentence is its tooltip", () => {
    render(<ServiceHoursNote record={OFFICE} isBrief={true} />);

    const note: HTMLElement = screen.getByTestId(SERVICE_HOURS_NOTE_TEST_ID);
    expect(note).toHaveTextContent(/^During service hours$/);
    expect(plain(note.getAttribute("title"))).toBe(SENTENCE);
  });

  test("the times are on the reader's clock", () => {
    clock?.mockRestore();
    clock = jest
      .spyOn(OneUptimeDate, "getUserPrefers12HourFormat")
      .mockReturnValue(true);
    render(<ServiceHoursNote record={OFFICE} />);

    expect(
      plain(screen.getByTestId(SERVICE_HOURS_NOTE_TEST_ID).textContent),
    ).toMatch(/Mon–Fri 9:00\sAM\s–\s5:00\sPM \(Europe\/London\)$/);
  });

  test("nothing is drawn for a record that is measured around the clock", () => {
    const { container } = render(
      <>
        <ServiceHoursNote record={null} />
        <ServiceHoursNote record={{ serviceHours: null }} isBrief={true} />
      </>,
    );

    expect(container).toBeEmptyDOMElement();
  });
});

describe("LazyServiceHoursNote, on a public status page", () => {
  test("keeps the note's line free until it arrives, then says the hours", async () => {
    const { container } = render(
      <LazyServiceHoursNote record={OFFICE} className="mt-2" />,
    );
    expect(container.querySelector("[aria-hidden='true']")).toHaveClass(
      "h-4",
      "mt-2",
    );

    const note: HTMLElement = await screen.findByTestId(
      SERVICE_HOURS_NOTE_TEST_ID,
    );
    expect(plain(note.textContent)).toBe(SENTENCE);
    expect(note).toHaveClass("mt-2");
    expect(container.querySelector("[aria-hidden='true']")).toBeNull();
  });

  test.each([
    ["no record", null],
    ["a page measured around the clock", { serviceHours: null }],
  ])("draws nothing for %s", (_name: string, record: unknown) => {
    const { container } = render(
      <LazyServiceHoursNote record={record as ServiceHoursOfRecord | null} />,
    );
    expect(container).toBeEmptyDOMElement();
  });
});
