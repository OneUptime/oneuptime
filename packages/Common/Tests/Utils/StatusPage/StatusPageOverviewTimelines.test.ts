import StatusPageOverviewTimelines from "../../../Utils/StatusPage/StatusPageOverviewTimelines";
import { describe, expect, test } from "@jest/globals";

/*
 * Whether a request for a status page's overview asks for its timeline rows
 * (issue #12393). Every request does, as every request did before they
 * could be left out, but one that says false: the status page's, which
 * sends ?monitorStatusTimelines=false.
 */
describe("StatusPageOverviewTimelines.areAskedFor", () => {
  test("is what the status page sends that leaves them out", () => {
    expect(StatusPageOverviewTimelines.PARAMETER).toBe(
      "monitorStatusTimelines",
    );
    expect(StatusPageOverviewTimelines.LEAVE_OUT).toBe("false");
    expect(
      StatusPageOverviewTimelines.areAskedFor(
        StatusPageOverviewTimelines.LEAVE_OUT,
      ),
    ).toBe(false);
  });

  test("false leaves them out, as a query parameter in any case or in a JSON body", () => {
    for (const value of [false, "false", "FALSE", "False", " false "]) {
      expect({
        value,
        asked: StatusPageOverviewTimelines.areAskedFor(value),
      }).toEqual({ value, asked: false });
    }
  });

  test("anything else asks for them, as every request did before", () => {
    for (const value of [
      undefined,
      null,
      "",
      "true",
      true,
      "0",
      0,
      "no",
      "falsey",
      ["false", "false"],
      { value: "false" },
    ]) {
      expect({
        value,
        asked: StatusPageOverviewTimelines.areAskedFor(value),
      }).toEqual({ value, asked: true });
    }
  });
});
