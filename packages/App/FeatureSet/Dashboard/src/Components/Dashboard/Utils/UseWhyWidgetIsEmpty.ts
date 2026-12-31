import { useEffect } from "react";
import DataSourceQueryConfig from "Common/Types/DataSource/DataSourceQueryConfig";
import { ProjectMetricsDataSourceUtil } from "Common/Types/DataSource/ProjectMetricsDataSource";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import {
  EmptyPromQLQuery,
  EmptyPromQLReason,
} from "../../../Utils/EmptyPromQLQuery";
import { writeEmptyPromQLReason } from "../../Metrics/PromQL/EmptyPromQLReasonCopy";
import useEmptyPromQLReasons from "../../Metrics/PromQL/UseEmptyPromQLReasons";
import { isPublicDashboard } from "./PublicDashboardContext";

/*
 * WHY A DATA SOURCE WIDGET HAS NOTHING TO DRAW (issue #22007).
 *
 * A widget says that it has no data, and under it why, where its query reads
 * this project's metrics: a name typed wrong looks like a quiet night
 * otherwise. Another system's queries are not OneUptime's to explain. Nor are
 * a public dashboard's: which metrics and labels a project has is for its
 * people, and the server tells nobody else.
 */
export interface EmptyWidgetQuery {
  /*
   * As the widget's settings hold it: the editor finds the query by it, and
   * says nothing more of one that was changed since.
   */
  writtenQuery: string;
  ran: EmptyPromQLQuery;
}

// The query as it was run, if it came back empty and that can be explained.
export const getEmptyWidgetQuery: (data: {
  queryConfig: DataSourceQueryConfig;
  // With the dashboard's variables filled in.
  filledQuery: string;
  isEmpty: boolean;
  startDate: Date;
  endDate: Date;
  isInstant?: boolean | undefined;
}) => EmptyWidgetQuery | null = (data: {
  queryConfig: DataSourceQueryConfig;
  filledQuery: string;
  isEmpty: boolean;
  startDate: Date;
  endDate: Date;
  isInstant?: boolean | undefined;
}): EmptyWidgetQuery | null => {
  const isExplained: boolean =
    data.isEmpty &&
    !isPublicDashboard() &&
    ProjectMetricsDataSourceUtil.isProjectMetrics(
      data.queryConfig.dataSourceId,
    );

  return isExplained
    ? {
        writtenQuery: data.queryConfig.query,
        ran: {
          query: data.filledQuery,
          startDate: data.startDate,
          endDate: data.endDate,
          isInstant: data.isInstant,
        },
      }
    : null;
};

/*
 * Why the widget has nothing to draw, in the reader's words, once that is
 * known: the most serious reason of the first of its queries that came back
 * empty. The settings' live preview is told of all of them.
 */
const useWhyWidgetIsEmpty: (data: {
  emptyQueries: ReadonlyArray<EmptyWidgetQuery>;
  // Another query's series, or words of its own for no data.
  isSomethingDrawn: boolean;
  onEmptyQueriesChange:
    | ((emptyQueries: ReadonlyArray<EmptyWidgetQuery>) => void)
    | undefined;
}) => string = (data: {
  emptyQueries: ReadonlyArray<EmptyWidgetQuery>;
  isSomethingDrawn: boolean;
  onEmptyQueriesChange:
    | ((emptyQueries: ReadonlyArray<EmptyWidgetQuery>) => void)
    | undefined;
}): string => {
  const translator: Translator = useTranslator();
  const { emptyQueries, onEmptyQueriesChange } = data;

  useEffect(() => {
    onEmptyQueriesChange?.(emptyQueries);
  }, [emptyQueries, onEmptyQueriesChange]);

  const query: EmptyPromQLQuery | null = data.isSomethingDrawn
    ? null
    : emptyQueries[0]?.ran || null;
  const reason: EmptyPromQLReason | undefined = useEmptyPromQLReasons(query)[0];

  return reason
    ? writeEmptyPromQLReason({
        reason,
        isInstant: Boolean(query?.isInstant),
        translator,
      })
    : "";
};

export default useWhyWidgetIsEmpty;
