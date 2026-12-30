// UX rule: Docs/ux/README.md#in-every-language
import "@testing-library/jest-dom";
import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import i18next from "i18next";
import React, { ReactElement } from "react";
import { initReactI18next } from "react-i18next";
import { MemoryRouter, Route as RouterRoute, Routes } from "react-router-dom";
import CallSummarySection from "../../../../App/FeatureSet/Dashboard/src/Components/AI/CallSummary/CallSummarySection";
import InsightListItem from "../../../../App/FeatureSet/Dashboard/src/Components/AIInsights/InsightListItem";
import {
  CloudSavingsActionDialogs,
  CloudSavingsWaitingCard,
  useCloudSavingsActionDialogs,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Cloud/Savings/CloudSavingsActionsCards";
import CloudSavingsApi from "../../../../App/FeatureSet/Dashboard/src/Components/Cloud/Savings/CloudSavingsApi";
import {
  ATTENTION_CHANGE_TEST_ID,
  ATTENTION_SELECT_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/DataObservability/AttentionItemList";
import DataObservabilityApi from "../../../../App/FeatureSet/Dashboard/src/Components/DataObservability/DataObservabilityApi";
import DataSourceSuggestionsCard from "../../../../App/FeatureSet/Dashboard/src/Components/DataObservability/DataSourceSuggestionsCard";
import SuggestedDataChecks from "../../../../App/FeatureSet/Dashboard/src/Components/DataObservability/SuggestedDataChecks";
import MonitorRecommendations from "../../../../App/FeatureSet/Dashboard/src/Components/Recommendations/MonitorRecommendations";
import SetupHealthApi from "../../../../App/FeatureSet/Dashboard/src/Components/SetupHealth/SetupHealthApi";
import SetupHealthView from "../../../../App/FeatureSet/Dashboard/src/Components/SetupHealth/SetupHealthView";
import WorkflowPendingApprovals from "../../../../App/FeatureSet/Dashboard/src/Components/Workflow/WorkflowPendingApprovals";
import AIInsightViewPage from "../../../../App/FeatureSet/Dashboard/src/Pages/AIInsights/View/Index";
import DataObservabilityIssuesPage from "../../../../App/FeatureSet/Dashboard/src/Pages/DataObservability/Issues";
import PageComponentProps from "../../../../App/FeatureSet/Dashboard/src/Pages/PageComponentProps";
import AIInsight from "../../../Models/DatabaseModels/AIInsight";
import AlertSeverity from "../../../Models/DatabaseModels/AlertSeverity";
import CloudSavingsAction from "../../../Models/DatabaseModels/CloudSavingsAction";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import IncidentSeverity from "../../../Models/DatabaseModels/IncidentSeverity";
import MonitorStatus from "../../../Models/DatabaseModels/MonitorStatus";
import AIInsightHumanVerdict from "../../../Types/AI/AIInsightHumanVerdict";
import AIInsightSeverity from "../../../Types/AI/AIInsightSeverity";
import AIInsightStatus from "../../../Types/AI/AIInsightStatus";
import AIInsightType from "../../../Types/AI/AIInsightType";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import Route from "../../../Types/API/Route";
import { CloudProvider } from "../../../Types/Cloud/CloudPlatform";
import {
  CloudSavingsActionKind,
  CloudSavingsActionStatus,
  CloudSavingsActionUndo,
} from "../../../Types/Cloud/CloudSavingsAction";
import {
  DataIssueOutcome,
  DataObservabilityIssuesRequest,
  DataObservabilityIssuesResponse,
  DataObservabilitySourceOrigin,
  DataObservabilitySourceSuggestion,
} from "../../../Types/DataObservability/DataObservabilityApiTypes";
import {
  DataAttentionItem,
  DataAttentionKind,
} from "../../../Types/DataObservability/DataObservabilityAttention";
import { JSONObject } from "../../../Types/JSON";
import hostRecommendations from "../../../Types/Monitor/Recommendation/Catalog/HostRecommendations";
import { MonitorRecommendationResourceType } from "../../../Types/Monitor/Recommendation/MonitorRecommendationTypes";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import {
  SETUP_HEALTH_WORDS,
  SetupHealthAnswer,
  SetupHealthCheck,
  SetupHealthFinding,
  SetupHealthFix,
  SetupHealthLevel,
  SetupHealthRecordKind,
  getSetupHealthCounts,
  makeSetupHealthFinding,
} from "../../../Types/SetupHealth/SetupHealth";
import { RootCauseSuggestionStatus } from "../../../Types/VideoCall/CallSummary";
import API from "../../../UI/Utils/API/API";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import PermissionUtil from "../../../UI/Utils/Permission";
import PermissionGate from "../../../UI/Utils/PermissionGate";
import Toast, { ToastItem } from "../../../UI/Utils/Toast";
import { readDashboardLocale } from "../../Helpers/DashboardLocales";
import { withoutIsolateMarks } from "../../Helpers/IsolateMarks";
import { getJestSpyOn } from "../../Spy";
import { INCIDENT_ID, suggestedCall } from "./CallTranscriptFixtures";
import { PROJECT_ID, goTo } from "./SideMenuHarness";

/*
 * "DISMISS" SAYS NO, AND WHAT FOLLOWS SAYS "DISMISSED" (#22202).
 *
 * One text named two things: putting a notice away, and turning down what
 * OneUptime proposes or has found. Most languages word it as their Hide, so
 * a German reader pressed "Ausblenden" (hide) on a saving, was asked "Diese
 * Änderung verwerfen?" and read "Verworfen" on it afterwards: two words for
 * one answer, and the first promised less than it did.
 *
 * The answer has a key of its own now, "Dismiss (turn down)", which English
 * reads as "Dismiss". Each place that takes one is drawn here as the
 * Dashboard draws it, in English, German and Japanese: its button says the
 * answer and never Hide, and what asks before it and speaks after it uses
 * the same verb. Which files look the key up, and the verb of every other
 * language, are held by OneMeaningPerKey and DismissWordsInEveryLanguage.
 */

jest.unmock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Recommendations/RecommendationDismissalUtil",
);

jest.setTimeout(60000);

interface Words {
  // What the button says.
  answer: string;
  // What puts a notice away says, where the language has two words for them.
  putAway?: string | undefined;
  // The verb of both, as a question, a toast and a status inflect it.
  verb: RegExp;
  // How many requests wait, in the corner of the approvals' card.
  oneWaits: string;
}

const WORDS: Readonly<Record<string, Words>> = {
  en: { answer: "Dismiss", verb: /dismiss/i, oneWaits: "1 pending" },
  de: {
    answer: "Verwerfen",
    putAway: "Ausblenden",
    verb: /verw[eo]rf/i,
    oneWaits: "1 ausstehend",
  },
  ja: {
    answer: "却下",
    putAway: "非表示",
    verb: /却下/,
    oneWaits: "保留中 1 件",
  },
};

const LANGUAGES: Array<string> = Object.keys(WORDS);

const WORKFLOW: string = "22202000-0000-4000-8000-0000000000a1";
const APPROVAL: string = "22202000-0000-4000-8000-0000000000a2";
const SAVING: string = "22202000-0000-4000-8000-0000000000a3";
const INSIGHT: string = "22202000-0000-4000-8000-0000000000a4";
const TABLE: string = "22202000-0000-4000-8000-0000000000a5";
const HOST: string = "22202000-0000-4000-8000-0000000000a6";
const POLICY: string = "22202000-0000-4000-8000-0000000000a7";

const nothing: () => void = (): void => {};

let words: Words;
// What the server answers a POST with, by its address.
let answerPost: (path: string, data: JSONObject) => JSONObject;
// The rows of each table a page lists.
let rowsOf: (model: BaseModel) => Array<BaseModel>;

async function inLanguage(language: string): Promise<void> {
  await act(async (): Promise<void> => {
    await i18next.changeLanguage(language);
  });
}

async function draw(page: ReactElement): Promise<void> {
  await act(async () => {
    render(<MemoryRouter>{page}</MemoryRouter>);
  });
}

async function press(control: HTMLElement): Promise<void> {
  await act(async () => {
    fireEvent.click(control);
  });
}

/*
 * No control in `place`, the page unless told otherwise, says Hide. A
 * sentence may: what is dismissed is hidden for everyone in the project.
 */
function expectNoHide(place: HTMLElement = document.body): void {
  if (!words.putAway) {
    return;
  }

  for (const role of ["button", "menuitem"]) {
    expect(within(place).queryAllByRole(role, { name: words.putAway })).toEqual(
      [],
    );
  }
}

// The control says the answer, and none around it Hide.
function expectAnswer(control: HTMLElement, place?: HTMLElement): void {
  expect(control).toHaveAccessibleName(words.answer);
  expectNoHide(place);
}

// A text beside the answer: the question before it, the status after it.
function expectVerb(text: string | null | undefined): void {
  expect(withoutIsolateMarks(text || "")).toMatch(words.verb);
}

function lastToast(): string {
  const toasts: ReadonlyArray<ToastItem> = Toast.getToasts();

  return toasts[toasts.length - 1]?.title || "";
}

function submitButton(): HTMLElement {
  return screen.getByTestId("modal-footer-submit-button");
}

function dialog(): HTMLElement {
  return screen.getByRole("dialog");
}

beforeAll(async () => {
  await i18next.use(initReactI18next).init({
    lng: "en",
    fallbackLng: "en",
    resources: Object.fromEntries(
      LANGUAGES.map(
        (
          language: string,
        ): [string, { translation: Record<string, string> }] => {
          return [language, { translation: readDashboardLocale(language) }];
        },
      ),
    ),
    interpolation: { escapeValue: false },
    keySeparator: false,
    nsSeparator: false,
  });
});

beforeEach(() => {
  goTo(`/dashboard/${PROJECT_ID}/home`);
  answerPost = (): JSONObject => {
    return {};
  };
  rowsOf = (): Array<BaseModel> => {
    return [];
  };

  getJestSpyOn(PermissionGate, "check").mockReturnValue({ isAllowed: true });
  getJestSpyOn(PermissionGate, "checkColumnUpdate").mockReturnValue({
    isAllowed: true,
  });
  getJestSpyOn(PermissionUtil, "getAllPermissions").mockReturnValue([
    Permission.Public,
    Permission.CurrentUser,
    Permission.ProjectUser,
    Permission.ProjectOwner,
  ]);
  getJestSpyOn(ModelAPI, "getCommonHeaders").mockReturnValue({});
  getJestSpyOn(ModelAPI, "getList").mockImplementation(
    async (request: { modelType: { new (): BaseModel } }): Promise<unknown> => {
      const rows: Array<BaseModel> = rowsOf(new request.modelType());

      return { data: rows, count: rows.length, skip: 0, limit: 10 };
    },
  );
  getJestSpyOn(ModelAPI, "count").mockResolvedValue(0);
  getJestSpyOn(API, "post").mockImplementation(
    async (request: { url: unknown; data: JSONObject }): Promise<unknown> => {
      return new HTTPResponse<JSONObject>(
        200,
        answerPost(String(request.url), request.data),
        {},
      );
    },
  );
});

afterEach(() => {
  cleanup();
  Toast.dismissAll();
  jest.restoreAllMocks();
});

afterAll(async () => {
  await inLanguage("en");
});

describe.each(LANGUAGES)(
  "in %s, Dismiss is the answer to",
  (language: string) => {
    beforeEach(async () => {
      words = WORDS[language]!;
      await inLanguage(language);
    });

    test("a request that waits for approval", async () => {
      let isDecided: boolean = false;

      answerPost = (path: string): JSONObject => {
        if (path.includes("/decide")) {
          isDecided = true;

          return { status: "Dismissed" };
        }

        const items: Array<JSONObject> = isDecided
          ? []
          : [
              {
                id: `Workflow:${APPROVAL}`,
                engine: "Workflow",
                engineLabel: "Workflow",
                sourceRecordId: APPROVAL,
                title: "Deploy checkout",
                summary: "Version 42 is ready for production.",
                riskLevel: "High",
                status: "AwaitingApproval",
                requiredApprovals: 1,
                receivedApprovals: 0,
                createdAt: "2026-09-30T10:00:00.000Z",
                subjectId: WORKFLOW,
                canCurrentUserApprove: true,
              },
            ];

        return { items, totalCount: items.length, degradedEngines: [] };
      };

      await draw(
        <WorkflowPendingApprovals
          workflowId={new ObjectID(WORKFLOW)}
          onDecided={nothing}
        />,
      );

      const button: HTMLElement = await screen.findByTestId(
        `closed-loop-dismiss-Workflow:${APPROVAL}`,
      );

      expectAnswer(button);
      expect(
        screen.getByTestId("closed-loop-pending-approvals-count").textContent,
      ).toBe(words.oneWaits);
      await press(button);

      await waitFor(() => {
        expectVerb(lastToast());
      });
    });

    test("a cloud saving that waits for approval", async () => {
      const saving: CloudSavingsAction = new CloudSavingsAction();

      saving.id = new ObjectID(SAVING);
      saving.kind = CloudSavingsActionKind.StopInstance;
      saving.status = CloudSavingsActionStatus.Proposed;
      saving.provider = CloudProvider.AWS;
      saving.resourceName = "orders-dev";
      saving.undo = CloudSavingsActionUndo.Undoable;
      saving.monthlySavings = 61;
      saving.currency = "USD";
      rowsOf = (model: BaseModel): Array<BaseModel> => {
        return model instanceof CloudSavingsAction ? [saving] : [];
      };
      getJestSpyOn(CloudSavingsApi, "dismiss").mockResolvedValue({
        actionId: SAVING,
        status: CloudSavingsActionStatus.Dismissed,
      });

      const Savings: () => ReactElement = (): ReactElement => {
        const dialogs: CloudSavingsActionDialogs =
          useCloudSavingsActionDialogs(nothing);

        return (
          <>
            <CloudSavingsWaitingCard refreshToggle="" dialogs={dialogs} />
            {dialogs.dialogs}
          </>
        );
      };

      await draw(<Savings />);
      await press(
        (await screen.findAllByTestId("row-actions-more-button"))[0]!,
      );

      // The row's own answer, then the dialog that asks why.
      const item: HTMLElement = screen.getByRole("menuitem", {
        name: words.answer,
      });

      await press(item);
      expectAnswer(submitButton());
      expectVerb(within(dialog()).getByRole("heading").textContent);

      fireEvent.change(within(dialog()).getByRole("textbox"), {
        target: { value: "The nightly batch runs on it." },
      });
      await press(submitButton());

      await waitFor(() => {
        expectVerb(lastToast());
      });
    });

    test("the root cause a call's summary suggests", async () => {
      await draw(
        <CallSummarySection
          incidentId={new ObjectID(INCIDENT_ID)}
          calls={[suggestedCall()]}
          onChanged={nothing}
        />,
      );
      expectAnswer(screen.getByTestId("call-summary-dismiss"));

      cleanup();
      await draw(
        <CallSummarySection
          incidentId={new ObjectID(INCIDENT_ID)}
          calls={[
            suggestedCall({
              suggestion: RootCauseSuggestionStatus.Dismissed,
              reviewedBy: "Jordan Patel",
            }),
          ]}
          onChanged={nothing}
        />,
      );

      expectVerb(screen.getByTestId("call-summary-status").textContent);
      // "Jordan Patel dismissed it 2 minutes ago.", with Undo beside it.
      expectVerb(
        screen.getByTestId("call-summary-undo-dismiss").parentElement!
          .textContent,
      );
    });

    const insightWith: (status: AIInsightStatus) => AIInsight = (
      status: AIInsightStatus,
    ): AIInsight => {
      const insight: AIInsight = new AIInsight();

      insight.id = new ObjectID(INSIGHT);
      insight.title = "New exception: 401 in api";
      insight.insightType = AIInsightType.NewException;
      insight.severity = AIInsightSeverity.Medium;
      insight.detailMarkdown = "A new exception.";
      insight.occurrenceCount = 4;
      insight.status = status;

      return insight;
    };

    test("an AI insight, in the inbox", async () => {
      await draw(
        <InsightListItem
          insight={insightWith(AIInsightStatus.ActionRequired)}
          onQuickAction={nothing}
        />,
      );

      /*
       * The row's own words are short, and its name for a screen reader says
       * which insight: both with the answer's verb.
       */
      const button: HTMLElement = screen.getByRole("button", {
        name: words.verb,
      });

      expect(button).toHaveTextContent(words.answer);
      expect(button).toHaveAccessibleName(/New exception: 401 in api/);
      expectNoHide();

      cleanup();
      await draw(
        <InsightListItem insight={insightWith(AIInsightStatus.Dismissed)} />,
      );

      expect(document.body).toHaveTextContent(words.verb);
    });

    test("an AI insight, on its page", async () => {
      let insight: AIInsight = insightWith(AIInsightStatus.ActionRequired);

      getJestSpyOn(ModelAPI, "getItem").mockImplementation(
        async (): Promise<AIInsight> => {
          return insight;
        },
      );
      answerPost = (path: string): JSONObject => {
        if (path.includes("/ai-insight/verdict")) {
          insight = insightWith(AIInsightStatus.Dismissed);
          insight.humanVerdict = AIInsightHumanVerdict.Dismissed;
        }

        return path.includes("/triage-run") ? { run: null, events: [] } : {};
      };
      goTo(`/dashboard/${PROJECT_ID}/ai-insights/${INSIGHT}`);

      await act(async () => {
        render(
          <MemoryRouter initialEntries={[`/${INSIGHT}`]}>
            <Routes>
              <RouterRoute
                path="/:id"
                element={<AIInsightViewPage {...({} as PageComponentProps)} />}
              />
            </Routes>
          </MemoryRouter>,
        );
      });
      await screen.findByText("New exception: 401 in api");

      const button: HTMLElement = screen.getByRole("button", {
        name: words.answer,
      });

      expectAnswer(button);
      await press(button);

      // Both say so: where the insight stands, and what the reader said of it.
      const dismissed: string = readDashboardLocale(language)["Dismissed"]!;

      expectVerb(dismissed);
      await waitFor(() => {
        expect(screen.getAllByText(dismissed)).toHaveLength(2);
      });
    });

    test("an issue of Data Observability, from its row and in bulk", async () => {
      const issue: DataAttentionItem = {
        id: `Table Late:${TABLE}`,
        kind: DataAttentionKind.TableLate,
        name: "orders",
        where: "orders-db",
        message: null,
        overdueBySeconds: 3600,
        since: null,
        dataStoreId: null,
        dataAssetId: TABLE,
        dataPipelineId: null,
        dataCheckId: null,
        dataProductId: null,
        dataReconciliationId: null,
        alert: null,
        dismissal: null,
      };

      getJestSpyOn(DataObservabilityApi, "getIssues").mockImplementation(
        async (
          request: DataObservabilityIssuesRequest,
        ): Promise<DataObservabilityIssuesResponse> => {
          return {
            items: request.isDismissed ? [] : [issue],
            count: request.isDismissed ? 0 : 1,
            totalCount: 1,
            dismissedCount: 0,
            skip: 0,
            limit: 25,
            stores: [],
            owners: [],
          };
        },
      );
      getJestSpyOn(DataObservabilityApi, "changeIssues").mockResolvedValue({
        [issue.id!]: DataIssueOutcome.Changed,
      });

      await draw(
        <DataObservabilityIssuesPage
          {...({
            pageRoute: new Route(
              `/dashboard/${PROJECT_ID}/data-observability/issues`,
            ),
          } as PageComponentProps)}
        />,
      );

      const button: HTMLElement = await screen.findByTestId(
        ATTENTION_CHANGE_TEST_ID,
      );

      expect(button).toHaveTextContent(words.answer);
      expectNoHide();
      await press(button);
      await waitFor(() => {
        expectVerb(lastToast());
      });

      await press(screen.getByTestId(ATTENTION_SELECT_TEST_ID));
      await press(
        screen.getByRole("button", {
          name: readDashboardLocale(language)["Bulk Actions"]!,
        }),
      );
      expectAnswer(screen.getByRole("menuitem", { name: words.verb }));
    });

    test("a check suggested for a table", async () => {
      answerPost = (): JSONObject => {
        return { dismissals: [] };
      };
      getJestSpyOn(
        DataObservabilityApi,
        "getTableSensitivity",
      ).mockResolvedValue([]);

      await draw(
        <SuggestedDataChecks
          dataAssetId={new ObjectID(TABLE)}
          dataStoreId={null}
          tableName="orders"
          columns={[
            { name: "id", dataType: "bigint", isNullable: false, position: 1 },
          ]}
          onChecksAdded={nothing}
        />,
      );

      expectAnswer(await screen.findByRole("button", { name: words.answer }));
    });

    test("a database it could connect", async () => {
      answerPost = (): JSONObject => {
        return { dismissals: [] };
      };
      getJestSpyOn(
        DataObservabilityApi,
        "getSourceSuggestions",
      ).mockResolvedValue([
        {
          id: "traces:orders-db",
          dataStoreId: "22202000-0000-4000-8000-0000000000c1",
          name: "orders-db",
          kind: "PostgreSQL",
          origin: DataObservabilitySourceOrigin.Traces,
          hasSavedConnection: false,
          databaseServerId: null,
          connectionExample: null,
        } as unknown as DataObservabilitySourceSuggestion,
      ]);

      await draw(<DataSourceSuggestionsCard onConnect={nothing} />);

      expectAnswer(await screen.findByRole("button", { name: words.answer }));
    });

    test("a monitor recommended for a resource", async () => {
      answerPost = (): JSONObject => {
        return { dismissals: [] };
      };
      // What a monitor is made with, so that the page offers any.
      rowsOf = (model: BaseModel): Array<BaseModel> => {
        if (model instanceof MonitorStatus) {
          return [
            Object.assign(new MonitorStatus(), {
              _id: "22202000-0000-4000-8000-0000000000b1",
              name: "Operational",
              isOperationalState: true,
              priority: 1,
            }),
            Object.assign(new MonitorStatus(), {
              _id: "22202000-0000-4000-8000-0000000000b2",
              name: "Offline",
              isOfflineState: true,
              priority: 2,
            }),
          ];
        }

        if (
          model instanceof IncidentSeverity ||
          model instanceof AlertSeverity
        ) {
          return [
            Object.assign(model, {
              _id: "22202000-0000-4000-8000-0000000000b3",
              name: "Critical",
              order: 1,
            }),
          ];
        }

        return [];
      };
      goTo(`/dashboard/${PROJECT_ID}/hosts/${HOST}/recommendations`);

      await draw(
        <MonitorRecommendations
          resourceType={MonitorRecommendationResourceType.Host}
          catalogDefinition={hostRecommendations}
          resourceIdentifier="web-1"
          resourceDisplayName="web-1"
          resourceId={new ObjectID(HOST)}
        />,
      );

      /*
       * A card's cross says which monitor, "CPU usage verwerfen", and its
       * dialog asks with the same verb.
       */
      const named: string = readDashboardLocale(language)["Dismiss {{name}}"]!;

      expectVerb(named);

      const cross: HTMLElement = (
        await screen.findAllByRole("button", {
          name: new RegExp(`^${named.replace("{{name}}", ".+")}$`),
        })
      )[0]!;

      await press(cross);

      expectVerb(within(dialog()).getByRole("heading").textContent);
      expectAnswer(submitButton());
    });

    test("a finding of Setup Health", async () => {
      const finding: SetupHealthFinding = makeSetupHealthFinding({
        check: SetupHealthCheck.PolicyHasNoEscalationRules,
        level: SetupHealthLevel.PagesWillNotArrive,
        record: {
          kind: SetupHealthRecordKind.OnCallDutyPolicy,
          id: POLICY,
          name: "Primary",
        },
        fix: SetupHealthFix.OnCallPolicy,
        fixRecordId: POLICY,
        words: SETUP_HEALTH_WORDS.policyHasNoEscalationRules,
        values: { policy: "Primary" },
      });

      getJestSpyOn(SetupHealthApi, "getAnswer").mockResolvedValue({
        findings: [finding],
        dismissed: [
          {
            finding,
            dismissal: {
              id: "22202000-0000-4000-8000-0000000000f1",
              recommendationId: "policy_has_no_escalation_rules",
              resourceType: SetupHealthRecordKind.OnCallDutyPolicy,
              resourceId: POLICY,
              reason: "",
              dismissedByName: "Ana Lopez",
              dismissedAt: null,
            },
          },
        ],
        counts: getSetupHealthCounts([finding]),
        monitorCount: 12,
        checkedAt: new Date().toISOString(),
      } as SetupHealthAnswer);

      await draw(<SetupHealthView />);

      const button: HTMLElement = await screen.findByTestId(
        "setup-health-dismiss",
      );

      // The answer on a finding's row, and what the list below says of another.
      expect(button).toHaveTextContent(words.answer);
      await press(screen.getByTestId("setup-health-dismissed-toggle"));
      expectVerb(screen.getByTestId("setup-health-dismissed-by").textContent);

      await press(button);

      expectVerb(within(dialog()).getByRole("heading").textContent);
      // The list of what was dismissed, folded open under it, has its own Hide.
      expectAnswer(submitButton(), dialog());
    });
  },
);
