import { afterEach, describe, expect, test } from "@jest/globals";
import { act, cleanup, renderHook } from "@testing-library/react";
import useRecordOnPage, {
  RecordOnPage,
  setRecordOnPage,
} from "../../../UI/Utils/RecordOnPage";

/*
 * Whose page is on the screen (RecordOnPage): a record's page says it, and
 * the top bar reads it, wherever each of them is drawn and whichever is
 * drawn first.
 */

function recordNamed(name: string): RecordOnPage {
  return { name: name, title: document.createElement("h1") };
}

afterEach(() => {
  cleanup();
});

describe("whose page is on the screen", () => {
  test("nobody's, until a record's page says so, and again once it is gone", () => {
    const { result } = renderHook(useRecordOnPage);

    expect(result.current).toBeNull();

    const schedule: RecordOnPage = recordNamed("Primary");
    let takeBack: () => void = () => {};

    act(() => {
      takeBack = setRecordOnPage(schedule);
    });
    expect(result.current).toBe(schedule);

    act(() => {
      takeBack();
    });
    expect(result.current).toBeNull();
  });

  test("a bar drawn after the page reads it too", () => {
    const schedule: RecordOnPage = recordNamed("Primary");
    const takeBack: () => void = setRecordOnPage(schedule);

    const { result } = renderHook(useRecordOnPage);

    expect(result.current).toBe(schedule);
    act(takeBack);
  });

  test("the page that goes away does not take the next one's name with it", () => {
    const { result } = renderHook(useRecordOnPage);
    const secondary: RecordOnPage = recordNamed("Secondary");
    let takeBackPrimary: () => void = () => {};
    let takeBackSecondary: () => void = () => {};

    act(() => {
      takeBackPrimary = setRecordOnPage(recordNamed("Primary"));
      takeBackSecondary = setRecordOnPage(secondary);
    });
    act(() => {
      takeBackPrimary();
    });
    expect(result.current).toBe(secondary);

    act(() => {
      takeBackSecondary();
    });
    expect(result.current).toBeNull();
  });
});
