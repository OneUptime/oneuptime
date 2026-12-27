import AIInsight from "Common/Models/DatabaseModels/AIInsight";
import AIInsightStatus from "Common/Types/AI/AIInsightStatus";
import Includes from "Common/Types/BaseDatabase/Includes";
import ListResult from "Common/Types/BaseDatabase/ListResult";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import IconProp from "Common/Types/Icon/IconProp";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import Link from "Common/UI/Components/Link/Link";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useState,
} from "react";
import { getInsightRoute } from "./InsightHighlights";
import { getInsightSort, InsightSortValue } from "./InsightListOrdering";
import InsightPanel from "./InsightPanel";
import {
  getInsightTypeLabel,
  getSeverityInlineElement,
} from "./InsightPresentation";
import InsightTitleText from "./InsightTitleText";

/*
 * Insights that most likely have one cause take one row: one of them asks
 * for attention, and the others wait behind it and name it in their evidence
 * (relatedTo). The server says which belong together (ou-ai's
 * insight_scan/related.rs).
 */

// How many insights wait behind each of `insights`, by its id.
export async function countRelatedInsights(
  insights: Array<AIInsight>,
): Promise<Map<string, number>> {
  const counts: Map<string, number> = new Map(
    insights.map((insight: AIInsight): [string, number] => {
      return [insight.id?.toString() || "", 0];
    }),
  );

  if (counts.size === 0) {
    return counts;
  }

  const waiting: ListResult<AIInsight> = await ModelAPI.getList<AIInsight>({
    modelType: AIInsight,
    query: {
      status: AIInsightStatus.Detected,
      evidence: { relatedTo: new Includes([...counts.keys()]) },
    },
    select: { evidence: true },
    sort: {},
    skip: 0,
    limit: LIMIT_PER_PROJECT,
  });

  for (const insight of waiting.data) {
    const relatedTo: string = insight.evidence?.relatedTo || "";
    const count: number | undefined = counts.get(relatedTo);

    if (count !== undefined) {
      counts.set(relatedTo, count + 1);
    }
  }

  return counts;
}

export interface ComponentProps {
  insightId: string;
  isClosed: boolean;
}

/*
 * What was found together with an insight, on its page: what waits behind it
 * or, once it is closed, what was closed with it. The most severe first.
 */
const RelatedInsights: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [related, setRelated] = useState<Array<AIInsight>>([]);
  const [error, setError] = useState<string>("");

  const readRelated: () => Promise<void> =
    useCallback(async (): Promise<void> => {
      try {
        const result: ListResult<AIInsight> = await ModelAPI.getList<AIInsight>(
          {
            modelType: AIInsight,
            query: {
              ...(props.isClosed ? {} : { status: AIInsightStatus.Detected }),
              evidence: { relatedTo: props.insightId },
            },
            select: {
              title: true,
              insightType: true,
              severity: true,
              serviceName: true,
            },
            sort: getInsightSort(InsightSortValue.MostSevere),
            skip: 0,
            limit: LIMIT_PER_PROJECT,
          },
        );

        setRelated(result.data);
        setError("");
      } catch (err) {
        setError(API.getFriendlyMessage(err));
      }
    }, [props.insightId, props.isClosed]);

  useEffect(() => {
    void readRelated();
  }, [readRelated]);

  if (related.length === 0 && !error) {
    return <></>;
  }

  return (
    <InsightPanel
      title="Related Insights"
      icon={IconProp.Layers}
      description="Found together with this insight, most likely with the same cause. OneUptime closes them when this one is closed."
    >
      {error ? (
        <ErrorMessage
          message={error}
          onRefreshClick={() => {
            void readRelated();
          }}
        />
      ) : (
        <ul className="divide-y divide-gray-100">
          {related.map((insight: AIInsight): ReactElement => {
            const id: string = insight.id?.toString() || "";

            return (
              <li
                key={id}
                className="py-3 first:pt-0 last:pb-0"
                data-testid="related-insight"
              >
                <Link
                  to={getInsightRoute(id)}
                  className="text-sm font-medium text-gray-900 [overflow-wrap:anywhere] hover:text-indigo-600"
                >
                  <InsightTitleText text={insight.title || ""} />
                </Link>
                <div className="mt-1 flex flex-wrap items-center gap-x-3 gap-y-1 text-xs text-gray-500">
                  {getSeverityInlineElement(insight.severity)}
                  <span>
                    {translator.translateText(
                      getInsightTypeLabel(insight.insightType),
                    )}
                  </span>
                  {insight.serviceName ? (
                    <span className="min-w-0 truncate">
                      {insight.serviceName}
                    </span>
                  ) : (
                    <></>
                  )}
                </div>
              </li>
            );
          })}
        </ul>
      )}
    </InsightPanel>
  );
};

export default RelatedInsights;
