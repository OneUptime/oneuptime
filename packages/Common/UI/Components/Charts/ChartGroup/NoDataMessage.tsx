import { Translator } from "../../../Utils/TranslateTemplate";
import useTranslator from "../../../Utils/UseTranslator";
import React, {
  Context,
  FunctionComponent,
  ReactElement,
  createContext,
  useContext,
} from "react";

/*
 * Why the charts under it have no data, in the reader's words, where that is
 * known: a dashboard's widget says it of a query that came back empty (issue
 * #22007). The line, area and bar charts all draw it here, so there is no prop
 * for it on every chart between.
 */
export const ChartNoDataReasonContext: Context<string> =
  createContext<string>("");

export const CHART_NO_DATA_REASON_TEST_ID: string = "chart-no-data-reason";

const NoDataMessage: FunctionComponent = (): ReactElement => {
  const translator: Translator = useTranslator();
  const reason: string = useContext(ChartNoDataReasonContext);

  if (reason) {
    /*
     * Over the plot, and scrolled in a widget too small for it. Its words can
     * be selected: a name in them is one to copy.
     */
    return (
      <div className="absolute inset-0 flex p-1 pointer-events-none">
        <div className="pointer-events-auto m-auto max-h-full max-w-sm overflow-y-auto rounded-lg border border-gray-100 bg-white/90 px-4 py-2 text-center shadow-sm">
          <p className="text-sm text-gray-500">
            {translator.translateText("No data available")}
          </p>
          <p
            className="mt-0.5 text-xs text-gray-500 text-balance break-words"
            data-testid={CHART_NO_DATA_REASON_TEST_ID}
          >
            {reason}
          </p>
        </div>
      </div>
    );
  }

  return (
    <div className="absolute inset-0 flex items-center justify-center pointer-events-none">
      <span className="text-sm text-gray-500 bg-white/90 border border-gray-100 rounded-full px-4 py-1.5 shadow-sm">
        {translator.translateText("No data available")}
      </span>
    </div>
  );
};

export default NoDataMessage;
