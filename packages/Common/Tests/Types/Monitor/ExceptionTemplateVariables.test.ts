import { describe, expect, test } from "@jest/globals";
import {
  boundExceptionMessage,
  boundStackTrace,
  getListedExceptions,
  MAX_TEMPLATE_EXCEPTION_MESSAGE_LENGTH,
  MAX_TEMPLATE_EXCEPTION_STACK_TRACE_LENGTH,
  MAX_TEMPLATE_EXCEPTIONS,
  placesExceptions,
  TEMPLATE_TEXT_CUT_MARK,
} from "../../../Types/Monitor/ExceptionMonitor/ExceptionTemplateVariables";
import { CheckOn, FilterType } from "../../../Types/Monitor/CriteriaFilter";
import MonitorCriteriaInstance from "../../../Types/Monitor/MonitorCriteriaInstance";
import { FastestRun, fastestRun } from "../../Helpers/FastestRun";

/*
 * What an Exceptions monitor's incident and alert templates can say of its
 * exceptions (#12517), the pure part: which exceptions a criteria is about,
 * whether a template names them at all - nothing is read when none does -
 * and how long each text it places may be.
 */

function criteriaChecking(checkOns: Array<CheckOn>): MonitorCriteriaInstance {
  const instance: MonitorCriteriaInstance = new MonitorCriteriaInstance();
  instance.data = {
    ...instance.data!,
    filters: checkOns.map((checkOn: CheckOn) => {
      return { checkOn, filterType: FilterType.GreaterThan, value: 0 };
    }),
  };
  return instance;
}

describe("the limits", () => {
  test("five exceptions, a message of 1,000 characters, a stack trace of 2,000", () => {
    expect(MAX_TEMPLATE_EXCEPTIONS).toBe(5);
    expect(MAX_TEMPLATE_EXCEPTION_MESSAGE_LENGTH).toBe(1000);
    expect(MAX_TEMPLATE_EXCEPTION_STACK_TRACE_LENGTH).toBe(2000);
  });
});

describe("which exceptions a criteria is about", () => {
  test("the new ones, when it checks New Exceptions", () => {
    expect(
      getListedExceptions(criteriaChecking([CheckOn.NewExceptionCount])),
    ).toEqual({ newExceptions: true, regressedExceptions: false });
  });

  test("the regressed ones, when it checks Regressed Exceptions", () => {
    expect(
      getListedExceptions(
        criteriaChecking([
          CheckOn.ExceptionCount,
          CheckOn.RegressedExceptionCount,
        ]),
      ),
    ).toEqual({ newExceptions: false, regressedExceptions: true });
  });

  test("both, when it checks both", () => {
    expect(
      getListedExceptions(
        criteriaChecking([
          CheckOn.RegressedExceptionCount,
          CheckOn.NewExceptionCount,
        ]),
      ),
    ).toEqual({ newExceptions: true, regressedExceptions: true });
  });

  test.each([
    [CheckOn.ExceptionCount],
    [CheckOn.ExceptionCountIncreasePercent],
    [CheckOn.SessionsWithExceptionsPercent],
    [CheckOn.InstallsWithExceptionsPercent],
  ])("the counted ones, when it checks %s", (checkOn: CheckOn) => {
    expect(getListedExceptions(criteriaChecking([checkOn]))).toEqual({
      newExceptions: false,
      regressedExceptions: false,
    });
  });

  test("the counted ones, for no criteria or one with no filters", () => {
    expect(getListedExceptions(undefined)).toEqual({
      newExceptions: false,
      regressedExceptions: false,
    });
    expect(getListedExceptions(new MonitorCriteriaInstance())).toEqual({
      newExceptions: false,
      regressedExceptions: false,
    });
  });
});

describe("whether a template names {{exceptions}}", () => {
  test.each([
    "{{exceptions}}",
    "{{exceptions[0].message}}",
    "{{ exceptions[0].type }}",
    "{{exceptions.0.type}}",
    "{{exceptions[last].url}}",
    "Errors:\n{{#each exceptions}}\n- {{type}}\n{{/each}}",
    "{{#each   exceptions}}{{/each}}",
  ])("%s does", (template: string) => {
    expect(placesExceptions([template])).toBe(true);
  });

  test.each([
    "{{monitorName}} has exceptions",
    "{{exceptionCount}} exceptions in {{monitorName}}",
    "{{exceptionsSeen}}",
    "{{myexceptions}}",
    "{{#each requestBody.exceptions}}{{/each}}",
    "exceptions[0].message",
    "{exceptions[0].message}",
    "{{exceptions",
  ])("%s does not", (template: string) => {
    expect(placesExceptions([template])).toBe(false);
  });

  test("any of a record's templates naming them is enough, and none is no read", () => {
    expect(
      placesExceptions([
        "{{monitorName}} has exceptions",
        undefined,
        "{{exceptions[0].stackTrace}}",
      ]),
    ).toBe(true);
    expect(placesExceptions([undefined, null, ""])).toBe(false);
    expect(placesExceptions([])).toBe(false);
  });

  test("a long template full of opening braces is read in time", () => {
    /*
     * 200,000 "{{" with no "}}" after them: a read whose time grows with the
     * square of the template - /{{(.*?)}}/g, before TemplatePlaceholders -
     * takes about 50 s on a development machine, on every attempt. The
     * fastest of up to three attempts counts: one timing on a busy runner is
     * noisy.
     */
    const template: string = "{{".repeat(200_000);
    const read: FastestRun<boolean> = fastestRun({
      run: (): boolean => {
        return placesExceptions([template]);
      },
      limitInMs: 2000,
    });

    expect(read.result).toBe(false);
    expect(read.inMs).toBeLessThan(2000);
  });
});

describe("a message", () => {
  test("is placed as it was sent, line breaks and all, when it is short", () => {
    const message: string = "Connection refused\n  at 10.0.0.5:5432";

    expect(boundExceptionMessage(message)).toBe(message);
    expect(boundExceptionMessage("x".repeat(1000))).toBe("x".repeat(1000));
  });

  test("is cut to 1,000 characters, ending in …, when it is longer", () => {
    const bounded: string = boundExceptionMessage(
      `${"a".repeat(1500)} the end`,
    );

    expect(bounded.length).toBe(MAX_TEMPLATE_EXCEPTION_MESSAGE_LENGTH);
    expect(bounded.endsWith(TEMPLATE_TEXT_CUT_MARK)).toBe(true);
    expect(bounded.startsWith("aaa")).toBe(true);
  });

  test("never ends on half of an emoji", () => {
    const bounded: string = boundExceptionMessage(
      `${"a".repeat(998)}😀${"b".repeat(100)}`,
    );

    expect(bounded).toBe(`${"a".repeat(998)}${TEMPLATE_TEXT_CUT_MARK}`);
  });

  test("is empty when there is none", () => {
    expect(boundExceptionMessage(undefined)).toBe("");
    expect(boundExceptionMessage(null)).toBe("");
  });
});

describe("a stack trace", () => {
  function javaTrace(frames: number): string {
    const lines: Array<string> = [
      "java.lang.IllegalStateException: Cart is empty",
    ];

    for (let index: number = 0; index < frames; index++) {
      lines.push(
        `\tat com.shop.cart.CartService.method${index}(CartService.java:${index})`,
      );
    }

    lines.push("Caused by: java.sql.SQLException: Connection is closed");
    lines.push(
      "\tat org.postgresql.jdbc.PgConnection.checkClosed(PgConnection.java:917)",
    );

    return lines.join("\n");
  }

  test("is placed as it was sent when it is short", () => {
    const trace: string = javaTrace(5);

    expect(boundStackTrace(trace)).toBe(trace);
  });

  test("keeps its first and its last lines when it is long, whole, with a line of … between them", () => {
    const trace: string = javaTrace(200);
    const bounded: string = boundStackTrace(trace);

    expect(bounded.length).toBeLessThanOrEqual(
      MAX_TEMPLATE_EXCEPTION_STACK_TRACE_LENGTH,
    );
    // What was thrown, and its root cause at the very end.
    expect(
      bounded.startsWith("java.lang.IllegalStateException: Cart is empty\n"),
    ).toBe(true);
    expect(bounded.endsWith("(PgConnection.java:917)")).toBe(true);
    expect(bounded).toContain(
      "Caused by: java.sql.SQLException: Connection is closed",
    );
    expect(bounded).toContain(`\n${TEMPLATE_TEXT_CUT_MARK}\n`);

    // Every line kept is a whole line of the trace.
    const traceLines: Set<string> = new Set(trace.split("\n"));

    for (const line of bounded.split("\n")) {
      if (line !== TEMPLATE_TEXT_CUT_MARK) {
        expect({ line, whole: traceLines.has(line) }).toEqual({
          line,
          whole: true,
        });
      }
    }
  });

  test("keeps a Python traceback's last line, which says what was raised", () => {
    const lines: Array<string> = ["Traceback (most recent call last):"];

    for (let index: number = 0; index < 100; index++) {
      lines.push(`  File "/app/shop/cart.py", line ${index}, in step_${index}`);
      lines.push(`    total = compute(cart, ${index})`);
    }

    lines.push("ZeroDivisionError: division by zero");

    const bounded: string = boundStackTrace(lines.join("\n"));

    expect(bounded.startsWith("Traceback (most recent call last):")).toBe(true);
    expect(bounded.endsWith("ZeroDivisionError: division by zero")).toBe(true);
  });

  test("a single line longer than the room - a minified script's - is cut where the room runs out", () => {
    const line: string = `${"a".repeat(5000)}${"z".repeat(5000)}`;
    const bounded: string = boundStackTrace(line);

    expect(bounded.length).toBeLessThanOrEqual(
      MAX_TEMPLATE_EXCEPTION_STACK_TRACE_LENGTH,
    );
    expect(bounded.startsWith("aaaa")).toBe(true);
    expect(bounded.endsWith("zzzz")).toBe(true);
    expect(bounded).toContain(`\n${TEMPLATE_TEXT_CUT_MARK}\n`);
  });

  test("a trace with Windows line breaks keeps none astray at the cut", () => {
    const trace: string = javaTrace(200).split("\n").join("\r\n");
    const bounded: string = boundStackTrace(trace);

    expect(bounded).not.toContain(`\r\n${TEMPLATE_TEXT_CUT_MARK}`);
    expect(bounded).toContain(`\n${TEMPLATE_TEXT_CUT_MARK}\n`);
  });

  test("never splits an emoji at either cut", () => {
    const trace: string = "😀".repeat(3000);
    const bounded: string = boundStackTrace(trace);
    const [head, tail] = bounded.split(`\n${TEMPLATE_TEXT_CUT_MARK}\n`) as [
      string,
      string,
    ];

    expect(head.length % 2).toBe(0);
    expect(tail.length % 2).toBe(0);
    expect(
      Array.from(head).every((c: string) => {
        return c === "😀";
      }),
    ).toBe(true);
    expect(
      Array.from(tail).every((c: string) => {
        return c === "😀";
      }),
    ).toBe(true);
  });

  test("is empty when there is none", () => {
    expect(boundStackTrace(undefined)).toBe("");
    expect(boundStackTrace(null)).toBe("");
  });
});
