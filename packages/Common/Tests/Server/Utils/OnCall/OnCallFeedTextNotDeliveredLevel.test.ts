import { describe, expect, test } from "@jest/globals";
import OnCallFeedText, {
  OnCallStepFeedTextInput,
} from "../../../../Server/Utils/OnCall/OnCallFeedText";
import OnCallDutyExecutionLogTimelineStatus from "../../../../Types/OnCallDutyPolicy/OnCalDutyExecutionLogTimelineStatus";
import { ON_CALL_LEVEL_NOT_DELIVERED_TIMELINE_MESSAGE } from "../../../../Types/OnCallDutyPolicy/OnCallUndeliveredLevel";
import FeedMarkdown, {
  MarkdownText,
} from "../../../../Utils/Markdown/FeedMarkdown";

/*
 * A LEVEL NONE OF WHOSE PAGES WAS DELIVERED, IN THE RECORD'S FEED (#12945).
 *
 * A carrier reports Ana's SMS undelivered two minutes after it went out, and
 * nothing else of her page can reach her: the run moves on at once rather
 * than wait out Level 1. The feed has said how her page failed already, in
 * an entry of its own; the level's line then says why the policy did not
 * wait, and the next level's entries follow in the same minute:
 *
 *   03:02  On-call policy Payments could not page Ana Lopez via SMS: ...
 *   03:02  On-call policy Payments reached nobody at Level 1 of 2: no page
 *          was delivered, so the next level was paged at once.
 *   03:02  On-call policy Payments paged Bob Smith at Level 2 of 2.
 */

const POLICY: MarkdownText = FeedMarkdown.link(
  "Payments",
  "https://oneuptime.com/dashboard/p/on-call-duty/policies/x",
);

const POLICY_MD: string =
  "**[Payments](https://oneuptime.com/dashboard/p/on-call-duty/policies/x)**";

function levelLine(more: Partial<OnCallStepFeedTextInput> = {}): string {
  return OnCallFeedText.getStepMarkdown({
    status: OnCallDutyExecutionLogTimelineStatus.Skipped,
    policyLink: POLICY,
    ruleOrder: 1,
    ruleCount: 2,
    statusMessage: ON_CALL_LEVEL_NOT_DELIVERED_TIMELINE_MESSAGE,
    ...more,
  });
}

describe("a level none of whose pages was delivered", () => {
  test("says it reached nobody, why, and that the next level was paged at once", () => {
    expect(levelLine()).toBe(
      `On-call policy ${POLICY_MD} reached nobody at **Level 1 of 2**: no page was delivered, so the next level was paged at once.`,
    );
  });

  test("a named level is named, then its place", () => {
    expect(
      levelLine({ ruleName: "First line", ruleOrder: 1, ruleCount: 3 }),
    ).toBe(
      `On-call policy ${POLICY_MD} reached nobody at **First line** (Level 1 of 3): no page was delivered, so the next level was paged at once.`,
    );
  });

  test("with the levels not counted, it says the policy moved on at once - not where to", () => {
    expect(levelLine({ ruleCount: undefined })).toBe(
      `On-call policy ${POLICY_MD} reached nobody at **Level 1**: no page was delivered, so the policy moved on at once.`,
    );
  });

  test("says it once, in its own words: never that it paged nobody, nor the line's message again", () => {
    const entry: string = levelLine();

    expect(entry).not.toContain("paged nobody");
    expect(entry).not.toContain("no responders");
    expect(entry).not.toContain(ON_CALL_LEVEL_NOT_DELIVERED_TIMELINE_MESSAGE);
    expect(entry).not.toContain("\n\n");
    expect(entry.split("at once").length - 1).toBe(1);
  });

  test("a name somebody typed is text, never Markdown", () => {
    expect(
      levelLine({ ruleName: "**Leads** [here](https://example.com)" }),
    ).not.toContain("[here](https://example.com)");
  });
});
