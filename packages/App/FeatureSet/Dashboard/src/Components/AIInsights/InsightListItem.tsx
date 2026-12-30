import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import {
  AIInsightExplorerLink,
  buildInsightInvestigationLink,
} from "../../Utils/AIInsightExplorerLinks";
import { formatDroppedScopeHint } from "../../Utils/MetricsCrossSignalPivot";
import {
  getHumanVerdictElement,
  getInsightTypeIcon,
  getInsightTypeLabel,
  getSeverityInlineElement,
  getSeverityTileClasses,
  getStatusElement,
} from "./InsightPresentation";
import { getInsightNotedReason } from "./InsightNotedReason";
import AIInsight from "Common/Models/DatabaseModels/AIInsight";
import { CodeTaskSummaryJSON } from "Common/Types/AI/CodeTask";
import Route from "Common/Types/API/Route";
import OneUptimeDate from "Common/Types/Date";
import IconProp from "Common/Types/Icon/IconProp";
import { getHandDrawnButtonStateClassName } from "Common/UI/Components/Button/ButtonStates";
import Icon from "Common/UI/Components/Icon/Icon";
import Link from "Common/UI/Components/Link/Link";
import { showFullValueWhenCutShort } from "Common/UI/Components/Table/FullValueTitle";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";
import {
  getAvailableQuickTriageActions,
  InsightQuickTriageAction,
} from "./InsightTriageActions";
import InsightTitleText from "./InsightTitleText";

export interface ComponentProps {
  insight: AIInsight;
  /*
   * Where the row opens: AI Insights' own view, or - in a product's AI
   * section - that section's (the Profiler's AI insights).
   */
  viewPage?: PageMap | undefined;
  /*
   * Whether the meta line says what kind of insight it is ("Slow Code"):
   * not in a list that holds one kind only, where every row would say the
   * same. Said unless told otherwise.
   */
  isTypeShown?: boolean | undefined;
  /*
   * The insight's fix task, when it has one the reader may read: its
   * status says where the task stands.
   */
  fixTask?: CodeTaskSummaryJSON | undefined;
  // How many more insights most likely have its cause and wait behind it.
  relatedCount?: number | undefined;
  /*
   * Multi-select checkbox state for bulk triage on the inbox.
   */
  isSelected?: boolean | undefined;
  onToggleSelect?: ((insightId: string) => void) | undefined;
  /*
   * One-click hover/focus quick-triage actions (Confirm, Dismiss, Resolve)
   * shown from md up; only valid transitions for this insight are rendered.
   */
  onQuickAction?:
    | ((insight: AIInsight, action: InsightQuickTriageAction) => void)
    | undefined;
  isBusy?: boolean | undefined;
}

const ROW_CLASS_NAME: string = "flex items-center gap-4 px-4 py-3.5";

interface QuickActionAppearance {
  labelKey: string;
  ariaTemplate: string;
  icon: IconProp;
  testId: string;
  className: string;
}

const QUICK_ACTION_APPEARANCE: Record<
  InsightQuickTriageAction,
  QuickActionAppearance
> = {
  confirm: {
    labelKey: translationKey("Confirm"),
    ariaTemplate: translationKey("Confirm insight: {{title}}"),
    icon: IconProp.Check,
    testId: "ai-insight-quick-confirm",
    className:
      "border-gray-200 bg-white text-emerald-700 hover:border-emerald-200 hover:bg-emerald-50",
  },
  dismiss: {
    labelKey: translationKey("Dismiss (turn down)"),
    ariaTemplate: translationKey("Dismiss insight: {{title}}"),
    icon: IconProp.Close,
    testId: "ai-insight-quick-dismiss",
    className:
      "border-gray-200 bg-white text-rose-700 hover:border-rose-200 hover:bg-rose-50",
  },
  resolve: {
    labelKey: translationKey("Resolve"),
    ariaTemplate: translationKey("Resolve insight: {{title}}"),
    icon: IconProp.CheckCircle,
    testId: "ai-insight-quick-resolve",
    className:
      "border-gray-200 bg-white text-gray-700 hover:bg-gray-100 hover:text-gray-900",
  },
};

interface MetaItem {
  element: ReactElement;
  /*
   * Repeats one of the right-hand columns. Only one of the two copies is ever
   * displayed, so assistive technology never reads the fact twice.
   */
  isNarrowLayoutOnly?: boolean | undefined;
}

/*
 * One row of the insights inbox.
 *
 * From xl up the row is table-aligned: status, detections and last-seen ride
 * in fixed-width right-hand columns under the list's column header, so the eye
 * can run straight down any of them. The gate is xl rather than lg because the
 * page reserves a 15rem side menu — at 1024px the fixed columns would leave the
 * title about 10rem and ellipsize it after a word or two. Below xl the same
 * facts fold into the meta line under the title.
 */
const InsightListItem: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const insight: AIInsight = props.insight;

  const viewRoute: Route = RouteUtil.populateRouteParams(
    RouteMap[props.viewPage || PageMap.AI_INSIGHT_VIEW] as Route,
    { modelId: insight.id! },
  );

  /*
   * The one-click investigate deep link (same builder as the detail page's
   * primary action), scoped to what the insight is about by its stored ID,
   * so rendering the list costs no extra queries. Null (no affordance) for
   * unknown detector types.
   */
  const investigationLink: AIInsightExplorerLink | null =
    buildInsightInvestigationLink({
      insightType: insight.insightType,
      serviceName: insight.serviceName,
      serviceId: insight.telemetryServiceId?.toString(),
      resourceType: insight.resourceType,
      resourceId: insight.resourceId?.toString(),
      telemetryExceptionId: insight.telemetryExceptionId?.toString(),
      metricName: insight.metricName,
      lastSeenAt: insight.lastSeenAt,
    });

  // Where the link goes, and what it leaves out, in the reader's language.
  const investigationTitle: string = investigationLink
    ? [
        translator.translateText(investigationLink.label) ||
          investigationLink.label,
        formatDroppedScopeHint(investigationLink.dropped, translator),
      ]
        .filter((sentence: string) => {
          return sentence.length > 0;
        })
        .join(" — ")
    : "";

  const occurrenceCount: number = insight.occurrenceCount || 0;
  const detectionsLabel: string = translator.translatePlural(
    { one: "{{count}} detection", other: "{{count}} detections" },
    occurrenceCount,
  );

  const lastSeenLabel: string = insight.lastSeenAt
    ? OneUptimeDate.fromNow(insight.lastSeenAt)
    : "";
  // Undefined rather than "" so the attribute is omitted, not rendered empty.
  const lastSeenTitle: string | undefined = insight.lastSeenAt
    ? OneUptimeDate.getDateAsLocalFormattedString(insight.lastSeenAt)
    : undefined;

  const statusElement: ReactElement = getStatusElement(
    insight.status,
    props.fixTask,
    getInsightNotedReason(insight),
  );

  const metaItems: Array<MetaItem> = [];

  if (insight.severity) {
    metaItems.push({ element: getSeverityInlineElement(insight.severity) });
  }

  if (insight.insightType && props.isTypeShown !== false) {
    metaItems.push({
      element: (
        <span>
          {translator.translateText(getInsightTypeLabel(insight.insightType))}
        </span>
      ),
    });
  }

  if (insight.serviceName) {
    metaItems.push({
      element: (
        <span className="inline-flex min-w-0 items-center gap-1">
          <span className="flex-shrink-0">
            <Icon icon={IconProp.Cube} className="h-3.5 w-3.5" />
          </span>
          <span className="truncate" title={insight.serviceName}>
            {insight.serviceName}
          </span>
        </span>
      ),
    });
  }

  if (insight.humanVerdict) {
    metaItems.push({ element: getHumanVerdictElement(insight.humanVerdict) });
  }

  if (insight.status) {
    metaItems.push({ element: statusElement, isNarrowLayoutOnly: true });
  }

  if (occurrenceCount > 0) {
    metaItems.push({
      element: <span>{detectionsLabel}</span>,
      isNarrowLayoutOnly: true,
    });
  }

  if (lastSeenLabel) {
    metaItems.push({
      /*
       * Carries the absolute timestamp too — it used to be reachable only from
       * the wide layout's column, so on a tablet or phone there was no way to
       * turn "3 days ago" into a date.
       */
      element: <span title={lastSeenTitle}>{lastSeenLabel}</span>,
      isNarrowLayoutOnly: true,
    });
  }

  if (props.relatedCount) {
    metaItems.push({
      element: (
        <span data-testid="ai-insight-related-count">
          {translator.translatePlural(
            { one: "+{{count}} related", other: "+{{count}} related" },
            props.relatedCount,
          )}
        </span>
      ),
    });
  }

  const insightId: string = insight.id?.toString() || "";
  const insightTitle: string = insight.title || "";
  const quickActions: Array<InsightQuickTriageAction> = props.onQuickAction
    ? getAvailableQuickTriageActions(insight)
    : [];
  const selectLabel: string = translator.translateTemplate(
    "Select insight: {{title}}",
    { title: insightTitle },
  ) as string;

  return (
    /*
     * Stretched-link row: the title <Link> covers the row via its ::after
     * pseudo-element, while the selection checkbox, quick-triage buttons and
     * investigate link sit as relative z-10 siblings (never nested inside the
     * link — NestedControlsGuard / valid HTML).
     */
    <li
      data-testid="ai-insight-row"
      data-selected={props.isSelected ? "true" : undefined}
      className={`group relative transition-colors ${
        props.isSelected ? "bg-indigo-50/40" : "hover:bg-gray-50"
      }`}
    >
      <div className={ROW_CLASS_NAME}>
        {props.onToggleSelect ? (
          <div className="relative z-10 flex flex-shrink-0 items-center">
            <input
              type="checkbox"
              checked={Boolean(props.isSelected)}
              onChange={() => {
                props.onToggleSelect?.(insightId);
              }}
              data-testid="ai-insight-select"
              aria-label={selectLabel}
              className="h-4 w-4 cursor-pointer rounded border-gray-300 text-indigo-600 focus:ring-indigo-500"
            />
          </div>
        ) : (
          <></>
        )}

        <span
          className={`flex h-10 w-10 flex-shrink-0 items-center justify-center rounded-lg ${getSeverityTileClasses(
            insight.severity,
          )}`}
        >
          <Icon
            icon={getInsightTypeIcon(insight.insightType)}
            className="h-5 w-5"
          />
        </span>

        <div className="min-w-0 flex-1">
          {/*
           * Two lines before it is cut: a finding's title is what it found
           * ("parseOrder takes 34% of the CPU time in checkout"), and one
           * line beside the columns cut it before the number at a laptop's
           * width. A name with no spaces breaks anywhere rather than run
           * under the columns; a title still cut short shows whole under
           * the pointer.
           */}
          <p
            className="line-clamp-2 text-sm font-semibold text-gray-900 [overflow-wrap:anywhere] group-hover:text-indigo-600"
            onMouseEnter={showFullValueWhenCutShort}
          >
            <Link
              to={viewRoute}
              className="rounded after:absolute after:inset-0 after:content-[''] focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
            >
              <InsightTitleText text={insightTitle} />
            </Link>
          </p>

          <div className="mt-1 flex flex-wrap items-center gap-x-2 gap-y-1 text-xs text-gray-500">
            {metaItems.map((item: MetaItem, index: number) => {
              return (
                <React.Fragment key={index}>
                  {index > 0 ? (
                    <span
                      aria-hidden="true"
                      className={`text-gray-300 ${
                        item.isNarrowLayoutOnly ? "xl:hidden" : ""
                      }`}
                    >
                      &bull;
                    </span>
                  ) : (
                    <></>
                  )}
                  <span
                    className={`inline-flex min-w-0 items-center ${
                      item.isNarrowLayoutOnly ? "xl:hidden" : ""
                    }`}
                  >
                    {item.element}
                  </span>
                </React.Fragment>
              );
            })}
          </div>
        </div>

        {/*
         * Hover/focus inline quick-triage actions, visible from md up (not
         * gated to xl). At xl they overlay the right-hand metadata columns on
         * hover/focus so column alignment across rows stays rock-solid.
         */}
        {props.onQuickAction && quickActions.length > 0 ? (
          <div
            data-testid="ai-insight-quick-actions"
            className={`relative z-10 max-md:hidden flex-shrink-0 items-center gap-1 rounded-lg border border-gray-200 bg-white px-1.5 py-1 transition-opacity md:flex xl:absolute xl:right-12 xl:top-1/2 xl:-translate-y-1/2 ${
              props.isBusy
                ? "opacity-100"
                : "opacity-0 group-hover:opacity-100 group-focus-within:opacity-100"
            }`}
          >
            {quickActions.map((action: InsightQuickTriageAction) => {
              const appearance: QuickActionAppearance =
                QUICK_ACTION_APPEARANCE[action];
              const ariaLabel: string = translator.translateTemplate(
                appearance.ariaTemplate,
                { title: insightTitle },
              ) as string;

              return (
                <button
                  key={action}
                  type="button"
                  data-testid={appearance.testId}
                  disabled={Boolean(props.isBusy)}
                  aria-label={ariaLabel}
                  onClick={() => {
                    props.onQuickAction?.(insight, action);
                  }}
                  className={`inline-flex items-center gap-1 rounded-md border px-2 py-1 text-xs font-medium transition-colors focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 ${appearance.className} ${getHandDrawnButtonStateClassName(
                    {
                      isBusy: Boolean(props.isBusy),
                    },
                  )}`}
                >
                  <Icon icon={appearance.icon} className="h-3.5 w-3.5" />
                  <span>{translator.translateText(appearance.labelKey)}</span>
                </button>
              );
            })}
          </div>
        ) : (
          <></>
        )}

        {/*
         * The column header labels these three, but a header row is not table
         * semantics — nothing associates it with the cells. Each cell carries
         * its own unit for assistive technology, which the narrow layout gets
         * from the meta line above.
         */}
        <div className="max-xl:hidden w-52 flex-shrink-0 xl:block">
          {statusElement}
        </div>
        <div className="max-xl:hidden w-24 flex-shrink-0 text-right text-sm tabular-nums text-gray-700 xl:block">
          {occurrenceCount > 0 ? (
            /*
             * The number for the eye, in the reader's digits, and one
             * sentence for a screen reader ("5 detections", the count in it
             * where the language puts it). It read the bare number and then
             * the sentence, the count twice and in English's order (#8483).
             */
            <React.Fragment>
              <span aria-hidden="true">
                {translator.formatNumber(occurrenceCount)}
              </span>
              <span className="sr-only">{detectionsLabel}</span>
            </React.Fragment>
          ) : (
            <React.Fragment>
              <span aria-hidden="true">&mdash;</span>
              <span className="sr-only">
                {translator.translateText("No detections recorded")}
              </span>
            </React.Fragment>
          )}
        </div>
        <div
          className="max-xl:hidden w-36 flex-shrink-0 truncate text-right text-xs text-gray-500 xl:block"
          title={lastSeenTitle}
        >
          {lastSeenLabel ? (
            <>
              <span className="sr-only">
                {translator.translateTemplate("Last seen {{time}}", {
                  time: lastSeenLabel,
                })}
              </span>
              <span aria-hidden="true">{lastSeenLabel}</span>
            </>
          ) : (
            <></>
          )}
        </div>
        {/* Fades out under the investigate affordance that replaces it. */}
        <span
          className={`max-xl:hidden flex-shrink-0 text-gray-300 transition group-hover:text-indigo-500 xl:block ${
            investigationLink
              ? "group-hover:opacity-0 group-focus-within:opacity-0"
              : ""
          }`}
        >
          <Icon icon={IconProp.ChevronRight} className="h-5 w-5" />
        </span>
      </div>

      {investigationLink ? (
        /*
         * The one-click investigate deep link, shown in the chevron's slot
         * on hover/focus from xl up (below xl the detail page carries the
         * same action). pointer-events-none while invisible so the hidden
         * anchor never steals a click meant for the row; keyboard focus is
         * unaffected by pointer-events and reveals it via focus:opacity.
         */
        <Link
          to={investigationLink.route}
          title={investigationTitle}
          isTitleTranslated={true}
          className="pointer-events-none absolute right-2.5 top-1/2 z-10 max-xl:hidden h-9 w-9 -translate-y-1/2 items-center justify-center rounded-full text-gray-400 opacity-0 transition-opacity hover:text-indigo-600 focus:pointer-events-auto focus:opacity-100 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 group-hover:pointer-events-auto group-hover:opacity-100 xl:flex"
        >
          <Icon icon={investigationLink.icon} className="h-5 w-5" />
        </Link>
      ) : (
        <></>
      )}
    </li>
  );
};

export default InsightListItem;
