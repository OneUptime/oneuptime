import ProjectUtil from "Common/UI/Utils/Project";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import ObjectID from "Common/Types/ObjectID";
import Query from "Common/Types/BaseDatabase/Query";
import AnalyticsModelTable from "Common/UI/Components/ModelTable/AnalyticsModelTable";
import FieldType from "Common/UI/Components/Types/FieldType";
import Span, { SpanStatus } from "Common/Models/AnalyticsModels/Span";
import SpanUtil from "../../Utils/SpanUtil";
import { LLM_CALLS_TABLE_ID } from "./LlmCallsRoute";
import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useMemo,
  useState,
} from "react";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import PageMap from "../../Utils/PageMap";
import Route from "Common/Types/API/Route";
import Service from "Common/Models/DatabaseModels/Service";
import ServiceElement from "../Service/ServiceElement";
import SpanStatusElement from "../Span/SpanStatusElement";
import { DropdownOption } from "Common/UI/Components/Dropdown/Dropdown";
import InlineValueSkeleton from "Common/UI/Components/Skeleton/InlineValueSkeleton";
import {
  TelemetryServicesOnPage,
  useTelemetryServicesOnPage,
} from "../Telemetry/TelemetryServicesOnPage";
import { getUnknownServiceScopeOption } from "../Telemetry/TelemetryServiceScope";
import {
  LlmServiceNames,
  useLlmServiceNames,
} from "../LlmConversations/useLlmServiceNames";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import OneUptimeDate from "Common/Types/Date";
import IconProp from "Common/Types/Icon/IconProp";
import { getLlmProviderTitle } from "Common/Types/Telemetry/LlmProviders";
import { formatLlmDuration } from "../LlmConversations/LlmConversationFormat";
import {
  LlmEmptyViewState,
  getLlmEmptyViewState,
} from "./SetupCheck/LlmEmptyViewDiagnosis";
import useLlmSetupCheck, {
  LlmSetupCheckState,
} from "./SetupCheck/useLlmSetupCheck";
import {
  formatReaderDollars,
  getReaderNumberLocale,
} from "Common/Types/DateLanguage";
import TableEmptyValue from "Common/UI/Components/Table/TableEmptyValue";
import {
  isLlmCallNameHidden,
  readLlmCallPerson,
  readLlmCallTeam,
} from "Common/Utils/Telemetry/LlmCallIdentity";
import LlmHiddenByScrubRule, {
  getLlmHiddenByScrubRuleText,
} from "../LlmConversations/LlmHiddenByScrubRule";

export interface ComponentProps {
  // Extra query (merged with isLlmSpan + projectId).
  query?: Query<Span> | undefined;
  title?: string | undefined;
  description?: string | undefined;
  disablePagination?: boolean | undefined;
}

const LlmCallsTable: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  /*
   * The services the shown calls ran in, read by their ids as each page of
   * calls arrives - never the project's first 10,000 by name, past which a
   * call's service read "Unknown" (#10764).
   */
  const servicesOnPage: TelemetryServicesOnPage = useTelemetryServicesOnPage();
  // The apps the setup check names, read by their ids as it draws them.
  const appNames: LlmServiceNames = useLlmServiceNames();
  /*
   * The list came back with nothing: ask the project's setup check why,
   * and lead the empty state with what it finds (LlmEmptyViewDiagnosis).
   */
  const [isEmpty, setIsEmpty] = useState<boolean>(false);
  const setupCheck: LlmSetupCheckState = useLlmSetupCheck({
    enabled: isEmpty,
  });

  /*
   * Calls without a service.name are tagged with the projectId
   * (ServiceType.Unknown) and have no Service row: the filter offers them
   * as "Unknown Service" beside its search.
   */
  const unknownServiceOptions: Array<DropdownOption> = useMemo(() => {
    const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

    return projectId
      ? [getUnknownServiceScopeOption(projectId.toString())]
      : [];
  }, []);

  const computedQuery: Query<Span> = useMemo(() => {
    const query: Query<Span> = {
      ...(props.query || {}),
      isLlmSpan: true,
    };

    const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();
    if (projectId) {
      query.projectId = projectId;
    }

    return query;
  }, [props.query]);

  const renderServiceElement: (span: Span) => ReactElement = (
    span: Span,
  ): ReactElement => {
    const telemetryService: Service | undefined = servicesOnPage.getService(
      span.primaryEntityId,
    );

    if (!telemetryService) {
      // Its name is on its way: never "Unknown" meanwhile.
      if (servicesOnPage.isReading(span.primaryEntityId)) {
        return <InlineValueSkeleton widthClassName="w-24" />;
      }

      return (
        <p className="text-gray-500">{translator.translateText("Unknown")}</p>
      );
    }

    return <ServiceElement service={telemetryService} />;
  };

  /*
   * The employee who made the call, as one value. Email is preferred and the
   * id is the fallback rather than a second column, because an emitter almost
   * always populates exactly one of the two — the coding-agent CLIs stamp
   * user.email natively while the gateways report a key-owner id — so a
   * dedicated column for each would be empty on nearly every row.
   *
   * Note what is NOT consulted here: the caller's own downstream-customer
   * identity (gen_ai.user and friends, see LlmEndUserAttributeKeys) is never
   * denormalized into these columns, precisely so it can never be read as the
   * person to charge.
   *
   * Both are read past what a scrub rule left, as the Usage tab and
   * Conversations read them (LlmCallIdentity, #10631): an email a rule hid
   * falls back to the id, and a call whose every name was hidden is the
   * hidden key - drawn "Hidden by a scrub rule", never as "[REDACTED]", a
   * mask or a token. A call that names nobody stays the quiet dash.
   */
  const getUserLabel: (span: Span) => string = (span: Span): string => {
    return readLlmCallPerson({ email: span.llmUserEmail, id: span.llmUserId });
  };

  // The team the call is charged to, read past what a scrub rule left too.
  const getTeamLabel: (span: Span) => string = (span: Span): string => {
    return readLlmCallTeam(span.llmTeam);
  };

  /*
   * A person or a team as the cell draws it: the quiet dash for none, the
   * muted "Hidden by a scrub rule" for one a rule hid, else the name.
   */
  const renderNameElement: (label: string) => ReactElement = (
    label: string,
  ): ReactElement => {
    if (!label) {
      return <TableEmptyValue />;
    }

    if (isLlmCallNameHidden(label)) {
      return <LlmHiddenByScrubRule />;
    }

    return <span className="text-xs text-gray-700">{label}</span>;
  };

  // What an export says for the cell: what the reader sees, never the placeholder.
  const getNameExportValue: (label: string) => string = (
    label: string,
  ): string => {
    return isLlmCallNameHidden(label)
      ? getLlmHiddenByScrubRuleText(translator)
      : label;
  };

  const emptyView: LlmEmptyViewState = getLlmEmptyViewState({
    view: "calls",
    check: setupCheck,
    translator: translator,
    serviceName: appNames.nameOf,
    now: OneUptimeDate.getCurrentDate(),
  });

  /*
   * The model a call asked for and, when it differs, the one that served
   * it: an Azure OpenAI call names its deployment ("support-chat") and is
   * served - and priced - by a model ("gpt-4o-2024-08-06"). A dated
   * snapshot of the model asked for ("gpt-4o" served by
   * "gpt-4o-2024-08-06") is the same model and is not repeated.
   */
  const renderModelElement: (span: Span) => ReactElement = (
    span: Span,
  ): ReactElement => {
    const requested: string = span.llmRequestModel?.toString().trim() || "";
    const served: string = span.llmResponseModel?.toString().trim() || "";
    const shown: string = requested || served;

    if (!shown) {
      return <TableEmptyValue />;
    }

    const showsServed: boolean =
      Boolean(requested) &&
      Boolean(served) &&
      !served.toLowerCase().startsWith(requested.toLowerCase());

    return (
      <div className="min-w-0">
        <div className="text-sm text-gray-900">{shown}</div>
        {showsServed ? (
          <div
            className="text-xs text-gray-500"
            data-testid="llm-call-served-model"
          >
            {served}
          </div>
        ) : (
          <></>
        )}
      </div>
    );
  };

  const renderUserElement: (span: Span) => ReactElement = (
    span: Span,
  ): ReactElement => {
    return renderNameElement(getUserLabel(span));
  };

  const renderTeamElement: (span: Span) => ReactElement = (
    span: Span,
  ): ReactElement => {
    return renderNameElement(getTeamLabel(span));
  };

  return (
    <AnalyticsModelTable<Span>
      modelType={Span}
      id="llm-calls-table"
      name="LLM Calls"
      singularName="LLM Call"
      pluralName="LLM Calls"
      /*
       * Also its URL state's namespace: LLM Usage's error rate opens this
       * list on the calls that failed (LlmCallsRoute, #9750).
       */
      userPreferencesKey={LLM_CALLS_TABLE_ID}
      isDeleteable={false}
      isEditable={false}
      isCreateable={false}
      isViewable={true}
      disablePagination={props.disablePagination}
      cardProps={{
        title: props.title || "AI / LLM Calls",
        description:
          props.description ||
          "Every LLM, embedding, agent and tool span ingested via OpenTelemetry GenAI conventions. Click a call to open it in the trace viewer.",
      }}
      query={computedQuery}
      sortBy="startTime"
      sortOrder={SortOrder.Descending}
      emptyState={{
        title: emptyView.title,
        description: (
          <span data-testid="llm-calls-diagnosis">{emptyView.description}</span>
        ),
        icon: IconProp.Sparkles,
        actions: emptyView.actions,
        hideCreateButton: true,
      }}
      onFetchSuccess={(data: Array<Span>, totalCount: number) => {
        setIsEmpty(totalCount === 0);
        // The services the page's calls ran in, read by their ids.
        void servicesOnPage.readServicesOf(
          data.map((span: Span): ObjectID | undefined => {
            return span.primaryEntityId;
          }),
        );
      }}
      showRefreshButton={true}
      showViewIdButton={true}
      onViewPage={(span: Span) => {
        let route: Route = RouteUtil.populateRouteParams(
          RouteMap[PageMap.TRACE_VIEW]!,
          {
            modelId: span.traceId!.toString(),
          },
        );

        if (span.spanId) {
          route = new Route(route.toString()).addQueryParams({
            spanId: span.spanId.toString(),
          });
        }

        return Promise.resolve(route);
      }}
      filters={[
        {
          field: {
            primaryEntityId: true,
          },
          type: FieldType.MultiSelectDropdown,
          /*
           * Searched on the server as it is typed in, 50 by name; what the
           * filter holds - from a link or a saved view - is named by its
           * ids, one gone as "No longer available" (#10764). Archived
           * services keep sending calls: offered, marked.
           */
          filterEntityType: Service,
          filterDropdownField: { label: "name", value: "_id" },
          marksArchivedRecords: true,
          filterDropdownOptions: unknownServiceOptions,
          title: "Service",
        },
        {
          field: {
            llmSystem: true,
          },
          type: FieldType.Text,
          title: "Provider",
        },
        {
          field: {
            llmRequestModel: true,
          },
          type: FieldType.Text,
          title: "Model",
        },
        {
          field: {
            llmOperation: true,
          },
          type: FieldType.Text,
          title: "Operation",
        },
        /*
         * Employee identity is filtered as free text rather than a dropdown:
         * unlike services, the set of people who have made an LLM call is not
         * a bounded list the page can fetch upfront — it is whatever the
         * instrumentation happened to stamp, across the whole retention
         * window.
         *
         * Email and id are separate filters even though they render as one
         * "User" column, because a filter narrows one stored column and most
         * emitters populate exactly one of the two. Folding them into a
         * single input would silently return nothing for the half of the
         * fleet that reports the other one.
         */
        {
          field: {
            llmUserEmail: true,
          },
          type: FieldType.Text,
          title: "User Email",
        },
        {
          field: {
            llmUserId: true,
          },
          type: FieldType.Text,
          title: "User ID",
        },
        {
          field: {
            llmTeam: true,
          },
          type: FieldType.Text,
          title: "Team",
        },
        {
          field: {
            llmConversationId: true,
          },
          type: FieldType.Text,
          title: "Conversation ID",
        },
        /*
         * Whether the call failed: what LLM Usage's error rate counts, and
         * opens set to Error (#9750). The traces list's options.
         */
        {
          field: {
            statusCode: true,
          },
          type: FieldType.MultiSelectDropdown,
          filterDropdownOptions: SpanUtil.getSpanStatusDropdownOptions(),
          title: "Status",
        },
        {
          field: {
            startTime: true,
          },
          type: FieldType.DateTime,
          title: "Seen At",
        },
      ]}
      selectMoreFields={{
        spanId: true,
        traceId: true,
        statusCode: true,
        llmInputTokens: true,
        llmOutputTokens: true,
        llmResponseModel: true,
        llmConversationId: true,
        // Why a failed call failed, under its status.
        statusMessage: true,
        /*
         * The User column reads llmUserEmail (its declared field) but falls
         * back to llmUserId, which no column declares on its own — without
         * this the fallback would render "Unknown" for every emitter that
         * reports an id and no email.
         */
        llmUserId: true,
      }}
      columns={[
        {
          field: {
            startTime: true,
          },
          title: "Seen At",
          type: FieldType.DateTime,
        },
        {
          field: {
            primaryEntityId: true,
          },
          title: "Service",
          type: FieldType.Element,
          getElement: renderServiceElement,
        },
        /*
         * Provider and Operation are shipped hidden so the two identity
         * columns below do not widen the table: adding them to the eight
         * columns this table already had would have pushed cost and status
         * off the side of a laptop screen.
         *
         * These two are the ones that earn their place least in the DEFAULT
         * view, and they are still one click away in the column picker and
         * still filterable. Provider is largely readable off the model name
         * for the dominant vendors (gpt-*, claude-*, gemini-*), and Operation
         * is "chat" on the overwhelming majority of rows — neither is the
         * reason someone opens this table, whereas "who spent this" is.
         *
         * Viewers who have already customized this table keep them: a stored
         * layout that lists a column in `order` wins over isHiddenByDefault
         * (see ColumnPreference.getCustomizableColumns), so this only
         * re-shapes the default for people who never opened the picker.
         */
        {
          field: {
            llmSystem: true,
          },
          title: "Provider",
          type: FieldType.Element,
          isHiddenByDefault: true,
          // "Azure OpenAI", not "azure.ai.openai".
          getElement: (span: Span): ReactElement => {
            const title: string = getLlmProviderTitle(
              span.llmSystem?.toString(),
            );

            return title ? (
              <span className="text-sm text-gray-900">{title}</span>
            ) : (
              <TableEmptyValue />
            );
          },
          getExportValue: (span: Span): string => {
            return span.llmSystem?.toString() || "";
          },
        },
        {
          field: {
            llmRequestModel: true,
          },
          title: "Model",
          type: FieldType.Element,
          getElement: renderModelElement,
          getExportValue: (span: Span): string => {
            return span.llmRequestModel?.toString() || "";
          },
        },
        {
          field: {
            llmOperation: true,
          },
          title: "Operation",
          type: FieldType.Text,
          isHiddenByDefault: true,
        },
        {
          field: {
            llmUserEmail: true,
          },
          title: "User",
          type: FieldType.Element,
          getElement: renderUserElement,
          /*
           * The cell renders a fallback the declared field does not carry,
           * and words for a person a scrub rule hid.
           */
          getExportValue: (span: Span): string => {
            return getNameExportValue(getUserLabel(span));
          },
        },
        {
          field: {
            llmTeam: true,
          },
          title: "Team",
          type: FieldType.Element,
          getElement: renderTeamElement,
          getExportValue: (span: Span): string => {
            return getNameExportValue(getTeamLabel(span));
          },
        },
        {
          field: {
            llmTotalTokens: true,
          },
          title: "Tokens (in / out)",
          type: FieldType.Element,
          getElement: (span: Span): ReactElement => {
            const input: number = Number(span.llmInputTokens || 0);
            const output: number = Number(span.llmOutputTokens || 0);
            const total: number = Number(span.llmTotalTokens || 0);
            return (
              <span className="font-mono text-xs text-gray-700">
                {input.toLocaleString(getReaderNumberLocale())} /{" "}
                {output.toLocaleString(getReaderNumberLocale())}
                <span className="text-gray-500">
                  {" "}
                  ({total.toLocaleString(getReaderNumberLocale())})
                </span>
              </span>
            );
          },
        },
        {
          field: {
            llmCost: true,
          },
          title: "Cost",
          type: FieldType.Element,
          getElement: (span: Span): ReactElement => {
            const cost: number = Number(span.llmCost || 0);
            if (cost <= 0) {
              return <TableEmptyValue />;
            }
            return (
              <span className="font-mono text-xs text-gray-700">
                {formatReaderDollars(cost, { decimals: 6 })}
              </span>
            );
          },
        },
        /*
         * How long the call took: the latency a person most often opens a
         * call for, after what it cost. Narrow ("850 ms", "2.3 s", some
         * 90px): with real app and user names the default table already
         * scrolls sideways under a laptop's width, its actions held at the
         * end, and this adds little to that.
         */
        {
          field: {
            durationUnixNano: true,
          },
          title: "Duration",
          type: FieldType.Element,
          getElement: (span: Span): ReactElement => {
            const nanos: number = Number(span.durationUnixNano || 0);

            if (!Number.isFinite(nanos) || nanos <= 0) {
              return <TableEmptyValue />;
            }

            return (
              <span className="font-mono text-xs text-gray-700">
                {formatLlmDuration(nanos / 1_000_000)}
              </span>
            );
          },
          getExportValue: (span: Span): string => {
            const nanos: number = Number(span.durationUnixNano || 0);
            return Number.isFinite(nanos) && nanos > 0
              ? formatLlmDuration(nanos / 1_000_000)
              : "";
          },
        },
        {
          field: {
            statusCode: true,
          },
          title: "Status",
          type: FieldType.Element,
          getElement: (span: Span): ReactElement => {
            /*
             * Why a failed call failed, in the provider's or the SDK's own
             * words (the span's status message): two lines at most, the
             * whole of it on hover, the rest in the trace viewer (#9750).
             */
            const error: string =
              span.statusCode === SpanStatus.Error
                ? span.statusMessage?.toString().trim() || ""
                : "";

            return (
              <Fragment>
                <SpanStatusElement
                  traceId={span.traceId?.toString()}
                  spanStatusCode={span.statusCode!}
                  title={span.spanId?.toString()}
                />
                {error ? (
                  <p
                    data-testid="llm-call-error"
                    title={error}
                    className="mt-1 line-clamp-2 max-w-xs text-xs text-red-700 [overflow-wrap:anywhere]"
                  >
                    <bdi>{error}</bdi>
                  </p>
                ) : (
                  <></>
                )}
              </Fragment>
            );
          },
        },
      ]}
    />
  );
};

export default LlmCallsTable;
