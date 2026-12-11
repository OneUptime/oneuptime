import { describe, expect, test } from "@jest/globals";
import WorkspaceChannelTopicText, {
  PLAIN_TOPIC_TEXT,
  WorkspaceChannelTopicFacts,
  WorkspaceChannelTopicFormat,
} from "../../../Utils/Workspace/WorkspaceChannelTopicText";

/*
 * WHAT A RECORD'S OWN CHANNEL SAYS IN ITS TOPIC (#13788).
 *
 * Somebody who joins an incident's channel partway through reads its header
 * first. The topic says how bad it is, where it stands, who leads it and
 * what it is about, in one plain line:
 *
 *   Critical Incident · Acknowledged · Incident Commander: Jane Doe · Payment API latency spike
 *
 * Each part is left out when the record has none, the line is fitted to
 * what the workspace takes - only the title is shortened, so the parts
 * that change while people work stay whole - and it is counted as the
 * workspace stores it, escapes and all.
 */

const SLACK_LIKE: WorkspaceChannelTopicFormat = {
  maxLength: 250,
  escape: PLAIN_TOPIC_TEXT,
};

function topic(
  facts: WorkspaceChannelTopicFacts,
  format: WorkspaceChannelTopicFormat = SLACK_LIKE,
): string {
  return WorkspaceChannelTopicText.getTopic({ facts, format });
}

const INCIDENT: WorkspaceChannelTopicFacts = {
  severityName: "Critical Incident",
  stateName: "Acknowledged",
  leadRoleName: "Incident Commander",
  leadName: "Jane Doe",
  title: "Payment API latency spike",
};

describe("the topic of a record's own channel", () => {
  test("says the severity, the state, who leads and the title, in that order", () => {
    expect(topic(INCIDENT)).toBe(
      "Critical Incident · Acknowledged · Incident Commander: Jane Doe · Payment API latency spike",
    );
  });

  test("leaves out each part the record does not have", () => {
    // An incident nobody leads yet.
    expect(
      topic({ ...INCIDENT, leadName: undefined, leadRoleName: undefined }),
    ).toBe("Critical Incident · Acknowledged · Payment API latency spike");

    // An alert: no commander.
    expect(
      topic({
        severityName: "High",
        stateName: "Created",
        title: "Disk almost full on db-1",
      }),
    ).toBe("High · Created · Disk almost full on db-1");

    // A maintenance event: no severity either.
    expect(topic({ stateName: "Ongoing", title: "Database upgrade" })).toBe(
      "Ongoing · Database upgrade",
    );

    // Only a title.
    expect(topic({ title: "Checkout is slow" })).toBe("Checkout is slow");

    // No title.
    expect(
      topic({ severityName: "Minor Incident", stateName: "Resolved" }),
    ).toBe("Minor Incident · Resolved");
  });

  test("names who leads only with both the role and the person", () => {
    expect(topic({ ...INCIDENT, leadRoleName: "" })).toBe(
      "Critical Incident · Acknowledged · Payment API latency spike",
    );
    expect(topic({ ...INCIDENT, leadName: "   " })).toBe(
      "Critical Incident · Acknowledged · Payment API latency spike",
    );
  });

  test("uses the role's own name, as the project names its primary role", () => {
    expect(topic({ ...INCIDENT, leadRoleName: "Incident Lead" })).toBe(
      "Critical Incident · Acknowledged · Incident Lead: Jane Doe · Payment API latency spike",
    );
  });

  test("says nothing for a record with none of the parts, so the topic is left alone", () => {
    expect(topic({})).toBe("");
    expect(
      topic({ severityName: " ", stateName: "\n", title: "\t", leadName: "x" }),
    ).toBe("");
  });

  test("is one line: line breaks and runs of spaces in a part become one space", () => {
    expect(
      topic({
        severityName: "  Critical\nIncident ",
        stateName: "Acknowledged",
        title: "Payment API\n\nlatency   spike\r\n",
      }),
    ).toBe("Critical Incident · Acknowledged · Payment API latency spike");
  });

  test("shortens only the title when the line is too long, and says it was cut", () => {
    const longTitle: string =
      "Payment API latency spike in every region after the 14:02 deploy of the checkout service ".repeat(
        4,
      );
    const result: string = topic({ ...INCIDENT, title: longTitle });

    expect(result.length).toBeLessThanOrEqual(250);
    expect(
      result.startsWith(
        "Critical Incident · Acknowledged · Incident Commander: Jane Doe · Payment API latency spike",
      ),
    ).toBe(true);
    expect(result.endsWith("…")).toBe(true);
    // Never a space before the ellipsis.
    expect(result.endsWith(" …")).toBe(false);
  });

  test("fits a short limit exactly, never over it", () => {
    for (let maxLength: number = 1; maxLength <= 120; maxLength++) {
      const result: string = topic(INCIDENT, {
        maxLength: maxLength,
        escape: PLAIN_TOPIC_TEXT,
      });

      expect(result.length).toBeLessThanOrEqual(maxLength);
    }
  });

  test("cuts the line itself when not even a letter of the title fits after the status", () => {
    const result: string = topic(INCIDENT, {
      maxLength: 30,
      escape: PLAIN_TOPIC_TEXT,
    });

    expect(result).toBe("Critical Incident · Acknowled…");
  });

  test("counts the line as the workspace stores it, escapes and all", () => {
    // A workspace that escapes & as Slack does: five characters for one.
    const escaping: WorkspaceChannelTopicFormat = {
      maxLength: 40,
      escape: (text: string): string => {
        return text.replace(/&/g, "&amp;");
      },
    };

    const result: string = topic(
      {
        stateName: "Identified",
        title: "R&D & QA & Ops & Sales & Support down",
      },
      escaping,
    );

    expect(result.length).toBeLessThanOrEqual(40);
    expect(result.startsWith("Identified · R&amp;D")).toBe(true);
    // An escape is never cut in half.
    expect(result).not.toMatch(/&(a|am|amp)?…$/);
    expect(result.endsWith("…")).toBe(true);
  });

  test("never cuts an emoji or another character stored in two halves", () => {
    const result: string = topic(
      { stateName: "Ongoing", title: "🚀🚀🚀🚀🚀🚀🚀🚀🚀🚀" },
      { maxLength: 16, escape: PLAIN_TOPIC_TEXT },
    );

    expect(result.length).toBeLessThanOrEqual(16);
    expect(result).toBe("Ongoing · 🚀🚀…");
    // No lone half of a surrogate pair.
    expect(result).not.toMatch(/[\uD800-\uDBFF](?![\uDC00-\uDFFF])/);
  });

  test("gives nothing rather than a line over the limit, or an ellipsis alone", () => {
    expect(topic(INCIDENT, { maxLength: 0, escape: PLAIN_TOPIC_TEXT })).toBe(
      "",
    );
    expect(topic(INCIDENT, { maxLength: 1, escape: PLAIN_TOPIC_TEXT })).toBe(
      "",
    );
    expect(topic(INCIDENT, { maxLength: 2, escape: PLAIN_TOPIC_TEXT })).toBe(
      "C…",
    );
  });

  test("names no one by a mention: a name is text, as every channel line says it", () => {
    expect(topic({ ...INCIDENT, leadName: "Jane Doe" })).not.toContain("<@");
    expect(topic({ ...INCIDENT, leadName: "Jane Doe" })).not.toContain("@");
  });
});
