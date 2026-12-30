import React from "react";
import { Route as PageRoute, Routes } from "react-router-dom";
import Span, { SpanKind, SpanStatus } from "Common/Models/AnalyticsModels/Span";
import AIInsight from "Common/Models/DatabaseModels/AIInsight";
import Form from "Common/Models/DatabaseModels/Form";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import Service from "Common/Models/DatabaseModels/Service";
import StatusPage from "Common/Models/DatabaseModels/StatusPage";
import StatusPageGroup from "Common/Models/DatabaseModels/StatusPageGroup";
import StatusPageResource from "Common/Models/DatabaseModels/StatusPageResource";
import TeamMember from "Common/Models/DatabaseModels/TeamMember";
import User from "Common/Models/DatabaseModels/User";
import AIInsightSeverity from "Common/Types/AI/AIInsightSeverity";
import AIInsightStatus from "Common/Types/AI/AIInsightStatus";
import AIInsightType from "Common/Types/AI/AIInsightType";
import { CodeTaskOriginType, CodeTaskState } from "Common/Types/AI/CodeTask";
import AIRunStatus from "Common/Types/AI/AIRunStatus";
import CodeFixTaskType from "Common/Types/AI/CodeFixTaskType";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import Route from "Common/Types/API/Route";
import Color from "Common/Types/Color";
import CustomFieldType from "Common/Types/CustomField/CustomFieldType";
import Email from "Common/Types/Email";
import { FormFieldSource } from "Common/Types/Form/FormField";
import FormTargetType from "Common/Types/Form/FormTargetType";
import Name from "Common/Types/Name";
import ObjectID from "Common/Types/ObjectID";
import Permission from "Common/Types/Permission";
import AnalyticsModelAPI from "Common/UI/Utils/AnalyticsModelAPI/AnalyticsModelAPI";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import PermissionUtil from "Common/UI/Utils/Permission";
import AIInsightsPage from "../../App/FeatureSet/Dashboard/src/Pages/AIInsights/Insights";
import AIInsightsLayout from "../../App/FeatureSet/Dashboard/src/Pages/AIInsights/Layout";
import CodeTaskConversation from "../../App/FeatureSet/Dashboard/src/Pages/Code/Task/Conversation";
import CodeTaskLayout from "../../App/FeatureSet/Dashboard/src/Pages/Code/Task/Layout";
import FormBuild from "../../App/FeatureSet/Dashboard/src/Pages/Forms/View/Build";
import FormViewLayout from "../../App/FeatureSet/Dashboard/src/Pages/Forms/View/Layout";
import StatusPageBranding from "../../App/FeatureSet/Dashboard/src/Pages/StatusPages/View/Branding";
import StatusPageViewLayout from "../../App/FeatureSet/Dashboard/src/Pages/StatusPages/View/Layout";
import StatusPageResources from "../../App/FeatureSet/Dashboard/src/Pages/StatusPages/View/Resources";
import TraceViewPage from "../../App/FeatureSet/Dashboard/src/Pages/Traces/View/Index";
import TracesViewLayout from "../../App/FeatureSet/Dashboard/src/Pages/Traces/View/Layout";
import UserViewLayout from "../../App/FeatureSet/Dashboard/src/Pages/Users/View/Layout";
import UserViewOnCallLayout from "../../App/FeatureSet/Dashboard/src/Pages/Users/View/OnCall/Layout";
import DashboardFrame from "./DashboardFrame";
import { PROJECT_ID } from "./HeaderFixture";
import { LongPage } from "./LongPage";

/*
 * ?header=true&panels=true: the pages with a panel or a strip that stays in
 * view as they scroll (#22181), under the production header and product bar
 * and in their production layouts, each long enough to scroll well past the
 * place its panel sticks. StickyPanels.spec.ts scrolls them. Addresses, under
 * the project's:
 *
 *   ai/insights                     the bar for the insights that are ticked
 *   users/<id>/on-call-readiness    whose on-call set-up is being edited
 *   status-pages/<id>/resources     the groups of a status page
 *   status-pages/<id>/branding      the preview of a status page
 *   code/tasks/<id>                 what a task of Code's is about
 *   forms/<id>                      the questions that can be added to a form
 *   traces/view/<id>                the span that was picked in a trace
 *
 * Every record is made up for this fixture. A read it does not answer is
 * answered with nothing, as an empty project answers. The reader is a Project
 * Admin: somebody else's on-call set-up and a form's questions are edited.
 */

const PAGE_ID = "00000000-0000-4000-8000-000000000c01";
const NOW = Date.now();
const MINUTE = 60 * 1000;

const idOf = (kind, index) => {
  return `00000000-0000-4000-8${kind}-${String(index).padStart(12, "0")}`;
};

const times = (count, make) => {
  return Array.from({ length: count }, (_value, index) => {
    return make(index);
  });
};

const make = (Model, fields) => {
  return Object.assign(new Model(), fields);
};

// AI Insights: enough of them for several screens.
const INSIGHTS = times(25, (index) => {
  return make(AIInsight, {
    _id: idOf("100", index + 1),
    title: `Latency of checkout-${index + 1} has doubled since Tuesday`,
    insightType: AIInsightType.TraceLatencyRegression,
    severity: AIInsightSeverity.High,
    status: AIInsightStatus.ActionRequired,
    occurrenceCount: index + 2,
    firstSeenAt: new Date(NOW - 3 * 24 * 60 * MINUTE),
    lastSeenAt: new Date(NOW - (index + 1) * 10 * MINUTE),
  });
});

// The person whose on-call set-up somebody else has open.
const ADA = make(User, {
  _id: PAGE_ID,
  name: new Name("Ada Lovelace"),
  email: new Email("ada@acme.test"),
});

// A status page: twelve groups, and forty monitors in the first one.
const GROUPS = times(12, (index) => {
  return make(StatusPageGroup, {
    _id: idOf("200", index + 1),
    name: `Region ${index + 1}`,
    order: index + 1,
  });
});

const RESOURCES = times(40, (index) => {
  return make(StatusPageResource, {
    _id: idOf("300", index + 1),
    order: index + 1,
    displayName: `Service ${index + 1}`,
    statusPageGroupId: new ObjectID(GROUPS[0]._id),
    monitor: make(Monitor, {
      _id: idOf("400", index + 1),
      name: `Service ${index + 1}`,
    }),
  });
});

// A form that asks a lot.
const QUESTIONS = times(20, (index) => {
  return {
    id: `question-${index + 1}`,
    source: FormFieldSource.Question,
    type: CustomFieldType.Text,
    label: `Question ${index + 1}`,
    isRequired: false,
  };
});

// A trace of one request: a service that asks a database many times.
const SERVICE_ID = idOf("500", 1);

const SPANS = times(80, (index) => {
  const startNano = (NOW - 5 * MINUTE + index * 4) * 1000000;
  const durationNano = (index === 0 ? 400 : 3) * 1000000;

  return make(Span, {
    traceId: PAGE_ID,
    spanId: `span${String(index + 1).padStart(12, "0")}`,
    parentSpanId: index === 0 ? "" : "span000000000001",
    name: index === 0 ? "POST /checkout" : `SELECT order ${index}`,
    kind: index === 0 ? SpanKind.Server : SpanKind.Client,
    statusCode: SpanStatus.Ok,
    primaryEntityId: new ObjectID(SERVICE_ID),
    primaryEntityType: "OpenTelemetry",
    startTime: new Date(startNano / 1000000),
    endTime: new Date((startNano + durationNano) / 1000000),
    startTimeUnixNano: startNano,
    endTimeUnixNano: startNano + durationNano,
    durationUnixNano: durationNano,
    attributes: { "service.name": "checkout" },
    events: [],
    links: [],
  });
});

// A task of Code's, with a conversation to scroll through.
const REPOSITORY = {
  id: idOf("600", 1),
  name: "acme/checkout",
  organizationName: "acme",
  repositoryName: "checkout",
  mainBranchName: "main",
  repositoryUrl: "https://github.com/acme/checkout",
  isConnected: true,
  provider: "GitHub",
};

const PERSON = { id: idOf("700", 1), name: "Grace Hopper" };

const at = (minutesAgo) => {
  return new Date(NOW - minutesAgo * MINUTE).toISOString();
};

const TURNS = times(8, (index) => {
  const startedAt = 600 - index * 60;

  return {
    runId: idOf("800", index + 1),
    recipe: CodeFixTaskType.CodeRequest,
    status: AIRunStatus.Completed,
    state: CodeTaskState.Done,
    createdAt: at(startedAt),
    startedAt: at(startedAt),
    completedAt: at(startedAt - 12),
    requestedBy: PERSON,
    request: {
      message: `Step ${index + 1}: move the retries of the payment client into one place, and say in the log which attempt it was.`,
      context: [],
    },
    steps: [],
    outcome: {
      reply:
        "The retries are in one place now.\n\n- The payment client asks up to three times.\n- Each attempt is in the log with its number.\n- The tests cover a payment that fails twice and then goes through.",
    },
    pullRequests: [],
    needsInput: false,
  };
});

const CODE_TASK = {
  task: {
    id: PAGE_ID,
    taskNumber: 42,
    title: "Payment retries in one place",
    recipe: CodeFixTaskType.CodeRequest,
    state: CodeTaskState.Done,
    isQueued: false,
    createdAt: at(600),
    lastActivityAt: at(168),
    requestedBy: PERSON,
    origin: { type: CodeTaskOriginType.Request, label: "" },
    turnCount: TURNS.length,
    codeRepositoryId: REPOSITORY.id,
    changes: { files: 6, additions: 214, deletions: 87 },
  },
  turns: TURNS,
  repository: REPOSITORY,
  canAsk: true,
  canSeeChanges: true,
  canReadLogContent: true,
  blocker: null,
};

PermissionUtil.getAllPermissions = () => {
  return [Permission.ProjectAdmin];
};

PermissionUtil.getProjectPermissions = () => {
  return null;
};

// Whose reads are answered with what, by the model they ask for.
const LISTS = new Map([
  [AIInsight, INSIGHTS],
  [TeamMember, [make(TeamMember, { _id: idOf("900", 1), user: ADA })]],
  [StatusPageGroup, GROUPS],
  [StatusPageResource, RESOURCES],
  [
    Service,
    [
      make(Service, {
        _id: SERVICE_ID,
        name: "checkout",
        serviceColor: new Color("#4f46e5"),
      }),
    ],
  ],
]);

const page = (rows, options) => {
  const skip = Number(options.skip || 0);
  const limit = Number(options.limit || 10);

  return {
    data: rows.slice(skip, skip + limit),
    count: rows.length,
    skip: skip,
    limit: limit,
  };
};

const readHeaderList = ModelAPI.getList;

ModelAPI.getList = async (options) => {
  const rows = LISTS.get(options.modelType);

  return rows ? page(rows, options) : readHeaderList(options);
};

ModelAPI.countByGroup = async (options) => {
  return {
    groups:
      options.modelType === AIInsight
        ? [
            {
              values: { status: AIInsightStatus.ActionRequired },
              count: INSIGHTS.length,
            },
          ]
        : [],
    hasMore: false,
  };
};

ModelAPI.getItem = async (options) => {
  const fields = { _id: options.id.toString() };

  if (options.modelType === StatusPage) {
    fields.name = "Acme status";
    fields.pageTitle = "Acme status";
  }

  if (options.modelType === Form) {
    fields.name = "Report a problem";
    fields.description = "What went wrong, and for whom.";
    fields.targetType = FormTargetType.Incident;
    fields.fields = QUESTIONS;
  }

  return make(options.modelType, fields);
};

AnalyticsModelAPI.getCommonHeaders = () => {
  return { tenantid: PROJECT_ID };
};

AnalyticsModelAPI.getList = async (options) => {
  if (options.modelType !== Span) {
    return page([], options);
  }

  const spanId = options.query && options.query.spanId;

  return page(
    SPANS.filter((span) => {
      return !spanId || span.spanId === String(spanId);
    }),
    options,
  );
};

AnalyticsModelAPI.count = async (modelType) => {
  return modelType === Span ? SPANS.length : 0;
};

const postHeader = API.post;

API.post = async (options) => {
  return options.url.toString().includes("/code-task/get/")
    ? new HTTPResponse(200, CODE_TASK, {})
    : postHeader(options);
};

const PAGE_PROPS = {
  pageRoute: new Route("/"),
  currentProject: null,
  hasPaymentMethod: true,
};

export default function StickyPanelsFixture() {
  return (
    <Routes>
      <PageRoute path="/dashboard/:projectId" element={<DashboardFrame />}>
        <PageRoute
          path="ai/insights"
          element={<AIInsightsLayout {...PAGE_PROPS} />}
        >
          <PageRoute index element={<AIInsightsPage {...PAGE_PROPS} />} />
        </PageRoute>
        <PageRoute path="users/:id" element={<UserViewLayout />}>
          <PageRoute element={<UserViewOnCallLayout />}>
            <PageRoute path="on-call-readiness" element={<LongPage />} />
          </PageRoute>
        </PageRoute>
        <PageRoute
          path="status-pages/:id"
          element={<StatusPageViewLayout {...PAGE_PROPS} />}
        >
          <PageRoute
            path="resources"
            element={<StatusPageResources {...PAGE_PROPS} />}
          />
          <PageRoute
            path="branding"
            element={<StatusPageBranding {...PAGE_PROPS} />}
          />
        </PageRoute>
        <PageRoute
          path="code/tasks/:id"
          element={<CodeTaskLayout {...PAGE_PROPS} />}
        >
          <PageRoute index element={<CodeTaskConversation {...PAGE_PROPS} />} />
        </PageRoute>
        <PageRoute
          path="forms/:id"
          element={<FormViewLayout {...PAGE_PROPS} />}
        >
          <PageRoute index element={<FormBuild {...PAGE_PROPS} />} />
        </PageRoute>
        <PageRoute
          path="traces/view/:id"
          element={<TracesViewLayout {...PAGE_PROPS} />}
        >
          <PageRoute index element={<TraceViewPage {...PAGE_PROPS} />} />
        </PageRoute>
      </PageRoute>
    </Routes>
  );
}
