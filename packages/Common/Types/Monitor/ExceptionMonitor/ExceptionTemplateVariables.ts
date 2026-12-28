import { findTemplatePlaceholders } from "../../../Utils/TemplatePlaceholders";
import { CheckOn, CriteriaFilter } from "../CriteriaFilter";
import MonitorCriteriaInstance from "../MonitorCriteriaInstance";

/*
 * WHAT AN EXCEPTIONS MONITOR'S INCIDENTS AND ALERTS CAN SAY ABOUT ITS
 * EXCEPTIONS (#12517).
 *
 * The title, description and remediation notes of an incident or alert an
 * Exceptions monitor opens can place {{exceptionCount}} - the occurrences
 * the monitor counted in its window - and {{exceptions}}: the exceptions the
 * incident or alert is about, each with its type, message, stack trace,
 * service, environment, occurrences in the window and the link to its page
 * (ExceptionMonitorTemplateExceptions reads them, MonitorTemplateUtil places
 * them).
 *
 * Which exceptions: the ones the criteria that opened it judged. A criteria
 * that checks New Exceptions is about the exceptions first seen in the
 * window, one that checks Regressed Exceptions about those that came back -
 * a title naming the noisiest old exception would name the wrong one. Any
 * other criteria is about the exceptions the monitor counted. The most
 * occurrences in the window first, at most MAX_TEMPLATE_EXCEPTIONS.
 *
 * What goes out is read on a phone, in a chat, in an email, so each text is
 * bounded here, and a stack trace by its first and its last lines: where a
 * Java or a JavaScript trace says what was thrown and where, and where a
 * Python traceback, or the last "Caused by:" of a Java one, does.
 *
 * Pure: shared by the reader, the template variables catalog and the tests
 * that hold the docs to the code.
 */

// The most exceptions an incident or alert lists.
export const MAX_TEMPLATE_EXCEPTIONS: number = 5;

// The longest message placed, in characters.
export const MAX_TEMPLATE_EXCEPTION_MESSAGE_LENGTH: number = 1000;

// The longest stack trace placed, in characters, its gap line included.
export const MAX_TEMPLATE_EXCEPTION_STACK_TRACE_LENGTH: number = 2000;

// Where a long text was cut, and the line where a stack trace's middle was.
export const TEMPLATE_TEXT_CUT_MARK: string = "…";

// The fields of each of {{exceptions}}, as a template names them.
export interface ExceptionTemplateItem {
  type: string;
  message: string;
  stackTrace: string;
  serviceName: string;
  environment: string;
  occurrenceCount: number;
  url: string;
}

// The fields of an item that are text OneUptime builds, not one an exception sent.
export const EXCEPTION_TEMPLATE_LINK_FIELDS: ReadonlyArray<string> = ["url"];

// Which exceptions an incident or alert is about, by its criteria.
export interface ListedExceptions {
  // Those first seen in the window: the criteria checks New Exceptions.
  newExceptions: boolean;
  // Those that came back in the window: it checks Regressed Exceptions.
  regressedExceptions: boolean;
}

export function getListedExceptions(
  criteriaInstance: MonitorCriteriaInstance | undefined,
): ListedExceptions {
  const filters: Array<CriteriaFilter> = (criteriaInstance?.data?.filters ||
    []) as Array<CriteriaFilter>;

  return {
    newExceptions: filters.some((filter: CriteriaFilter): boolean => {
      return filter?.checkOn === CheckOn.NewExceptionCount;
    }),
    regressedExceptions: filters.some((filter: CriteriaFilter): boolean => {
      return filter?.checkOn === CheckOn.RegressedExceptionCount;
    }),
  };
}

/*
 * What a placeholder names first: "exceptions" in {{exceptions}},
 * {{exceptions[0].message}}, {{exceptions.0.type}} and
 * {{#each exceptions}}.
 */
const NAMES_EXCEPTIONS: RegExp = /^(?:#each\s+)?exceptions(?:$|[.[\s])/;

/*
 * Whether any of these templates places {{exceptions}}: only then are the
 * exceptions read, so a monitor whose templates never name them reads
 * nothing more than it always did.
 */
export function placesExceptions(
  templates: ReadonlyArray<string | null | undefined>,
): boolean {
  return templates.some((template: string | null | undefined): boolean => {
    if (typeof template !== "string") {
      return false;
    }

    return findTemplatePlaceholders(template).some(
      (placeholder: { inner: string }): boolean => {
        return NAMES_EXCEPTIONS.test(placeholder.inner.trim());
      },
    );
  });
}

// `text` up to `end`, never ending on the first half of a surrogate pair.
function sliceToEnd(text: string, end: number): string {
  const lastCharCode: number = text.charCodeAt(end - 1);

  if (lastCharCode >= 0xd800 && lastCharCode <= 0xdbff) {
    return text.slice(0, end - 1);
  }

  return text.slice(0, end);
}

// `text` from `start`, never starting on the second half of a surrogate pair.
function sliceFromStart(text: string, start: number): string {
  const firstCharCode: number = text.charCodeAt(start);

  if (firstCharCode >= 0xdc00 && firstCharCode <= 0xdfff) {
    return text.slice(start + 1);
  }

  return text.slice(start);
}

/*
 * An exception's message as a template places it: as it was sent, up to
 * MAX_TEMPLATE_EXCEPTION_MESSAGE_LENGTH characters, ending in "…" when it
 * was longer. The start of a message says what went wrong.
 */
export function boundExceptionMessage(
  message: string | null | undefined,
): string {
  const text: string = typeof message === "string" ? message : "";

  if (text.length <= MAX_TEMPLATE_EXCEPTION_MESSAGE_LENGTH) {
    return text;
  }

  return `${sliceToEnd(
    text,
    MAX_TEMPLATE_EXCEPTION_MESSAGE_LENGTH - TEMPLATE_TEXT_CUT_MARK.length,
  )}${TEMPLATE_TEXT_CUT_MARK}`;
}

/*
 * An exception's stack trace as a template places it: as it was sent, or,
 * when it is longer than MAX_TEMPLATE_EXCEPTION_STACK_TRACE_LENGTH
 * characters, its first lines and its last lines with a line of "…" between
 * them. Each half is cut at a line break when there is one in its second
 * half, so whole frames are kept; a single line longer than that - a
 * minified script's - is cut where the room runs out.
 */
export function boundStackTrace(stackTrace: string | null | undefined): string {
  const text: string = typeof stackTrace === "string" ? stackTrace : "";

  if (text.length <= MAX_TEMPLATE_EXCEPTION_STACK_TRACE_LENGTH) {
    return text;
  }

  const gap: string = `\n${TEMPLATE_TEXT_CUT_MARK}\n`;
  const half: number = Math.floor(
    (MAX_TEMPLATE_EXCEPTION_STACK_TRACE_LENGTH - gap.length) / 2,
  );

  let head: string = sliceToEnd(text, half);
  const headBreak: number = head.lastIndexOf("\n");

  if (headBreak >= half / 2) {
    head = head.slice(0, headBreak);
  }

  let tail: string = sliceFromStart(text, text.length - half);
  const tailBreak: number = tail.indexOf("\n");

  if (tailBreak >= 0 && tailBreak < half / 2) {
    tail = tail.slice(tailBreak + 1);
  }

  return `${head.replace(/\r$/, "")}${gap}${tail}`;
}
