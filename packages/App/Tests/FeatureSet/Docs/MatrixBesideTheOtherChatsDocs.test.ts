import {
  DOCS_LANGUAGES,
  TRANSLATED_LANGUAGES,
  anchorsOf,
  decodeAnchor,
  readPage,
} from "./DocsContentSupport";
import { readCommonSource, readDashboardSource } from "./DocsDashboardMenus";
import { describe, expect, test } from "@jest/globals";

/*
 * MATRIX, BESIDE SLACK, MICROSOFT TEAMS AND MATTERMOST (#13474).
 *
 * Matrix (#13453) posts wherever a workspace notification rule posts, and
 * its bot answers in rooms as the other chat apps answer in channels. The
 * pages that listed the chat apps a feature posts to still named the other
 * three only. Each sentence below names Matrix now, in every docs language
 * on its English line, beside the code that makes it so. The sentences
 * about what Matrix does not do - a person's own notifications, starting a
 * call, writing a public note from chat - name it nowhere.
 */

const ERROR_BUDGET_POLICY: string = "slo/error-budget-policy";
const VIDEO_CALLS: string = "workspace-connections/video-calls";
const NOTES: string = "incidents/notes-owners-and-feed";

interface ChatSentence {
  page: string;
  // The sentence as the English page writes it.
  sentence: string;
}

const NAMES_MATRIX: ReadonlyArray<ChatSentence> = [
  {
    page: ERROR_BUDGET_POLICY,
    sentence:
      "posts each tier change to the Slack, Microsoft Teams, Mattermost or Matrix channels you pick",
  },
  {
    page: ERROR_BUDGET_POLICY,
    sentence:
      "- [Post to Slack, Microsoft Teams, Mattermost and Matrix](#post-to-slack-microsoft-teams-mattermost-and-matrix): Tell a channel when an SLO enters a tier",
  },
  {
    page: ERROR_BUDGET_POLICY,
    sentence:
      "- The Slack, Microsoft Teams, Mattermost and Matrix channels your rules name get the same post: see [Post to Slack, Microsoft Teams, Mattermost and Matrix](#post-to-slack-microsoft-teams-mattermost-and-matrix).",
  },
  {
    page: ERROR_BUDGET_POLICY,
    sentence: "## Post to Slack, Microsoft Teams, Mattermost and Matrix",
  },
  {
    page: ERROR_BUDGET_POLICY,
    sentence:
      "to the Slack, Microsoft Teams, Mattermost or Matrix channels your team reads, without paging anyone",
  },
  {
    page: ERROR_BUDGET_POLICY,
    sentence:
      "Go to **SLOs** → **Workspace** → **Slack**, or **Microsoft Teams**, or **Mattermost**, or **Matrix**.",
  },
  {
    page: "slo/introduction",
    sentence:
      "A rule can post status changes to Slack, Microsoft Teams, Mattermost or Matrix too",
  },
  {
    page: "monitor/criteria-and-statuses",
    sentence:
      "| **Chat channels** | Matching Slack, Microsoft Teams, Mattermost and Matrix notification rules that post on status changes, incidents or alerts. |",
  },
  {
    page: "on-call/policies",
    sentence:
      "Its Slack, Microsoft Teams, Mattermost and Matrix rules post them to your channels, a hand-off in one line",
  },
  {
    page: "monitor/incoming-request-monitor",
    sentence:
      "it posts to Slack, Microsoft Teams, Mattermost or Matrix through the project's workspace rules, and starts no escalation.",
  },
  {
    page: "notifications/index",
    sentence:
      "**Workspace** shows only when the project has connected Slack, Microsoft Teams, Mattermost or Matrix.",
  },
  {
    page: NOTES,
    sentence:
      "- is not posted to the incident's Slack, Microsoft Teams, Mattermost or Matrix channels, and its owners are told about it only once it is published;",
  },
  {
    page: NOTES,
    sentence:
      "for someone added to the incident's Slack, Mattermost or Matrix channel from its page.",
  },
  {
    page: VIDEO_CALLS,
    sentence:
      "from the messages OneUptime posted in the incidents' Slack, Microsoft Teams, Mattermost and Matrix channels.",
  },
  {
    page: VIDEO_CALLS,
    sentence:
      "What it read is posted to the incident's feed too, and from there to the incident's Slack, Microsoft Teams, Mattermost and Matrix channels.",
  },
  {
    page: VIDEO_CALLS,
    sentence:
      "- What OneUptime AI read goes to the incident's feed and its Slack, Microsoft Teams, Mattermost and Matrix channels:",
  },
  {
    page: "self-hosted/notification-delivery-metrics",
    sentence:
      "| Slack, Microsoft Teams, Mattermost and Matrix: `direct_message` to one person, `channel` for a post into a channel, a Matrix room or a Teams group chat, `incoming_webhook` for an incoming webhook",
  },
  {
    page: "installation/docker-compose",
    sentence:
      "- The API, workflows and the Slack, Microsoft Teams, Mattermost and Matrix apps refuse to create, change or delete the product's records",
  },
  {
    page: "workspace-connections/slack",
    sentence:
      "See [Post to Slack, Microsoft Teams, Mattermost and Matrix](/docs/slo/error-budget-policy#post-to-slack-microsoft-teams-mattermost-and-matrix).",
  },
  {
    page: "workspace-connections/microsoft-teams",
    sentence:
      "See [Post to Slack, Microsoft Teams, Mattermost and Matrix](/docs/slo/error-budget-policy#post-to-slack-microsoft-teams-mattermost-and-matrix).",
  },
];

/*
 * Sentences about what reaches a person's own Slack, Microsoft Teams or
 * Mattermost account, starts a call, or writes a public note from chat:
 * Matrix does none of these yet, so they do not name it.
 */
const LEAVES_MATRIX_OUT: ReadonlyArray<ChatSentence> = [
  {
    page: "telemetry/security-cases",
    sentence:
      "Each person chooses for themselves, under **User Settings → Notification Settings → Security**: the channels for each notification (email, SMS, call, push, Telegram, Slack, Microsoft Teams, Mattermost or webhook)",
  },
  {
    page: NOTES,
    sentence:
      "Each notification goes out on the channels the person turned on in **User Settings → Notification Settings** — email, SMS, voice call, push, WhatsApp, Telegram, Slack, Microsoft Teams, Mattermost or webhook",
  },
  {
    page: NOTES,
    sentence:
      "Every new public note waits, wherever it is written: in the dashboard, through the API, by a workflow or OneUptime AI, from Slack, Microsoft Teams or Mattermost,",
  },
  {
    page: NOTES,
    sentence:
      "**Approving from Slack, Microsoft Teams and Mattermost.** Approvers who turn on Slack, Microsoft Teams or Mattermost for **Public Note Approval**",
  },
  {
    page: VIDEO_CALLS,
    sentence:
      "When a Slack or Microsoft Teams notification rule fires for a new incident or alert, OneUptime starts a dedicated meeting",
  },
];

// The index of the English line that holds the sentence.
function englishLineOf(item: ChatSentence): number {
  return readPage("en", item.page)
    .split("\n")
    .findIndex((line: string): boolean => {
      return line.includes(item.sentence);
    });
}

function countMatrix(line: string): number {
  return line.split("Matrix").length - 1;
}

// The in-page and cross-page anchors a line links into the error budget policy page.
function errorBudgetPolicyAnchorsIn(line: string, page: string): Array<string> {
  const anchors: Array<string> = [];
  const pattern: RegExp =
    page === ERROR_BUDGET_POLICY
      ? /\]\(#([^)\s]+)\)/g
      : /\]\(\/docs\/slo\/error-budget-policy#([^)\s]+)\)/g;

  for (const match of line.matchAll(pattern)) {
    anchors.push(decodeAnchor(match[1] as string));
  }

  return anchors;
}

describe("Matrix beside Slack, Microsoft Teams and Mattermost, in English", () => {
  test.each(
    NAMES_MATRIX.map((item: ChatSentence): [string, string] => {
      return [item.page, item.sentence];
    }),
  )("%s says: %s", (page: string, sentence: string) => {
    expect(readPage("en", page)).toContain(sentence);
  });

  test.each(
    LEAVES_MATRIX_OUT.map((item: ChatSentence): [string, string] => {
      return [item.page, item.sentence];
    }),
  )("%s still names the three only: %s", (page: string, sentence: string) => {
    const index: number = englishLineOf({ page, sentence });

    expect(index).toBeGreaterThan(0);
    expect(readPage("en", page).split("\n")[index]).not.toContain("Matrix");
  });

  test("the posting section keeps no anchor of its old name, on any English page that links it", () => {
    for (const page of [
      ERROR_BUDGET_POLICY,
      "workspace-connections/slack",
      "workspace-connections/microsoft-teams",
    ]) {
      expect({
        page,
        old: readPage("en", page).includes(
          "post-to-slack-microsoft-teams-and-mattermost",
        ),
      }).toEqual({ page, old: false });
    }
  });
});

describe("Matrix beside the other chat apps, in every docs language", () => {
  test.each(
    TRANSLATED_LANGUAGES.flatMap(
      (language: string): Array<[string, string, string]> => {
        return NAMES_MATRIX.map(
          (item: ChatSentence): [string, string, string] => {
            return [language, item.page, item.sentence];
          },
        );
      },
    ),
  )(
    "%s %s names Matrix on the English line of: %s",
    (language: string, page: string, sentence: string) => {
      const index: number = englishLineOf({ page, sentence });
      const english: string = readPage("en", page).split("\n")[index] as string;
      const translated: string | undefined = readPage(language, page).split(
        "\n",
      )[index];

      expect(index).toBeGreaterThan(0);
      expect({
        language,
        page,
        line: index + 1,
        matrix: countMatrix(translated || ""),
      }).toEqual({
        language,
        page,
        line: index + 1,
        matrix: countMatrix(english),
      });
    },
  );

  test.each(
    TRANSLATED_LANGUAGES.flatMap(
      (language: string): Array<[string, string, string]> => {
        return LEAVES_MATRIX_OUT.map(
          (item: ChatSentence): [string, string, string] => {
            return [language, item.page, item.sentence];
          },
        );
      },
    ),
  )(
    "%s %s leaves Matrix out on the English line of: %s",
    (language: string, page: string, sentence: string) => {
      const index: number = englishLineOf({ page, sentence });
      const translated: string = readPage(language, page).split("\n")[
        index
      ] as string;

      // The line that names the other chat apps, without Matrix.
      expect(translated).toContain("Microsoft Teams");
      expect(translated).not.toContain("Matrix");
    },
  );

  test.each(DOCS_LANGUAGES)(
    "%s: every link to the posting section lands on its heading",
    (language: string) => {
      const headings: Set<string> = anchorsOf(language, ERROR_BUDGET_POLICY);
      const unresolved: Array<string> = [];
      let links: number = 0;

      for (const page of [
        ERROR_BUDGET_POLICY,
        "workspace-connections/slack",
        "workspace-connections/microsoft-teams",
      ]) {
        for (const line of readPage(language, page).split("\n")) {
          for (const anchor of errorBudgetPolicyAnchorsIn(line, page)) {
            // The posting section's anchor names Matrix in every language.
            if (!anchor.includes("matrix")) {
              continue;
            }

            links++;

            if (!headings.has(anchor)) {
              unresolved.push(`${page}: #${anchor}`);
            }
          }
        }
      }

      // The page's cards and the tier's list, and the Slack and Teams pages.
      expect({ language, links }).toEqual({ language, links: 4 });
      expect({ language, unresolved }).toEqual({ language, unresolved: [] });
    },
  );
});

describe("what the code does, that the pages say", () => {
  test("a workspace notification rule posts in Matrix as in the other three", () => {
    const service: string = readCommonSource(
      "Server/Services/WorkspaceNotificationRuleService.ts",
    );
    const all: string | undefined = service.match(
      /public static getAllWorkspaceTypes\(\): Array<WorkspaceType> \{\s*return \[([^\]]*)\]/,
    )?.[1];

    expect(all).toContain("WorkspaceType.Mattermost");
    expect(all).toContain("WorkspaceType.Matrix");
  });

  test.each([
    ["Pages/Slo/SideMenu.tsx", "SLOS_WORKSPACE_CONNECTION_MATRIX"],
    [
      "Pages/OnCallDuty/SideMenu.tsx",
      "ON_CALL_DUTY_WORKSPACE_CONNECTION_MATRIX",
    ],
    ["Pages/Alerts/SideMenu.tsx", "ALERTS_WORKSPACE_CONNECTION_MATRIX"],
    ["Pages/Monitor/SideMenu.tsx", "MONITORS_WORKSPACE_CONNECTION_MATRIX"],
    ["Pages/Incidents/SideMenu.tsx", "INCIDENTS_WORKSPACE_CONNECTION_MATRIX"],
    ["Pages/UserSettings/SideMenu.tsx", "USER_SETTINGS_MATRIX_INTEGRATION"],
  ])(
    "%s lists Matrix's page in its Workspace section",
    (menu: string, page: string) => {
      expect(readDashboardSource(menu)).toContain(`matrix: PageMap.${page}`);
    },
  );

  test("Who Is Told reads the rules of every workspace, Matrix's among them", () => {
    const service: string = readCommonSource(
      "Server/Services/WhoIsToldService.ts",
    );
    const start: number = service.indexOf(
      "private static async readWorkspaceRules(",
    );
    const body: string = service.slice(
      start,
      service.indexOf("private static", start + 1),
    );

    expect(start).toBeGreaterThan(0);
    expect(body).toContain("WorkspaceNotificationRuleService.findBy(");
    // No workspace is left out of what it reads.
    expect(body).not.toContain("WorkspaceType.");
  });

  test("Matrix's bot refuses a product the server switched off, as the other apps do", () => {
    expect(
      readCommonSource("Server/Utils/Workspace/Matrix/MatrixActions.ts"),
    ).toContain("WorkspaceProductRefusal.getRefusal(");
  });

  test("a post in a Matrix room is counted as a channel post, under the matrix channel", () => {
    expect(
      readCommonSource("Server/Utils/Workspace/WorkspaceDeliveryMetrics.ts"),
    ).toMatch(
      /case WorkspaceType\.Matrix:\s*return NotificationDeliveryChannel\.Matrix;/,
    );
    expect(
      readCommonSource("Server/Utils/Workspace/Matrix/Matrix.ts"),
    ).toContain("new WorkspaceChannelPosts(");
  });

  test("people are invited to a record's Matrix room from its page, and its feed says so", () => {
    const members: string = readCommonSource(
      "Server/Utils/Workspace/WorkspaceChannelMembers.ts",
    );

    expect(members).toContain("WorkspaceChannelMembers.addToMatrixChannel(");
    expect(members).toContain("IncidentFeedEventType.ChannelMemberAdded");
  });

  test("OneUptime can delete what it posted in a Matrix room, as removing a transcript asks", () => {
    expect(
      readCommonSource("Server/Utils/Workspace/Matrix/Matrix.ts"),
    ).toContain("public static override async deleteMessage(");
  });
});

describe("what the code does not do yet, that the pages leave out", () => {
  test("a person's notification settings have no Matrix channel", () => {
    expect(
      readCommonSource("Models/DatabaseModels/UserNotificationSetting.ts"),
    ).not.toContain("alertByMatrix");
    expect(
      readCommonSource("Server/Services/UserNotificationSettingService.ts"),
    ).not.toContain("WorkspaceType.Matrix");
  });

  test("calls are started by Slack and Microsoft Teams rules only", () => {
    expect(
      readCommonSource("Server/Utils/VideoCall/VideoCallRuleExecutor.ts"),
    ).toMatch(
      /for \(const workspaceType of \[\s*WorkspaceType\.Slack,\s*WorkspaceType\.MicrosoftTeams,\s*\]\)/,
    );
  });

  test("a note written in Matrix is a private note", () => {
    const actions: string = readCommonSource(
      "Server/Utils/Workspace/Matrix/MatrixActions.ts",
    );

    expect(actions).toContain("IncidentInternalNote");
    expect(actions).not.toContain("PublicNote");
  });
});
