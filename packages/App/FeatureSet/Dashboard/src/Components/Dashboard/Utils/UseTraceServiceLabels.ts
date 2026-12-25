import ServiceType from "Common/Types/Telemetry/ServiceType";
import { TelemetryEntityNameMap } from "Common/UI/Utils/Telemetry/TelemetryEntityDisplay";
import useTelemetryEntityNames from "Common/UI/Utils/Telemetry/UseTelemetryEntityNames";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import { useMemo } from "react";
import {
  buildTraceAnalyticsValueLabels,
  isTraceEntityFacetKey,
} from "../../Traces/TracesEntityDisplay";

// The server leaves everything but services out of a split by service.
const SERVICE_ONLY: Array<ServiceType> = [ServiceType.OpenTelemetry];

const NO_LABELS: Map<string, string> = new Map<string, string>();

export type UseTraceServiceLabelsFunction = (data: {
  groupByAttribute: string | undefined;
  // The values of the split, as the server answered them.
  values: Array<string>;
  translator: Translator;
}) => Map<string, string>;

/*
 * What a trace widget that is split by service calls each of them. The server
 * answers a split by host or by cluster with their names, but a split by
 * service with IDs, which the Traces page names by itself. The widgets showed
 * those IDs (issue #18126).
 *
 * By ID. Two services with one name are told apart, a service that is gone
 * keeps its ID, and any other split has no labels here.
 */
const useTraceServiceLabels: UseTraceServiceLabelsFunction = (data: {
  groupByAttribute: string | undefined;
  values: Array<string>;
  translator: Translator;
}): Map<string, string> => {
  const key: string = data.groupByAttribute || "";
  const isSplitByService: boolean = isTraceEntityFacetKey(key);

  const names: TelemetryEntityNameMap = useTelemetryEntityNames(
    isSplitByService ? data.values : undefined,
    { entityTypes: SERVICE_ONLY },
  );

  return useMemo((): Map<string, string> => {
    if (!isSplitByService) {
      return NO_LABELS;
    }

    return buildTraceAnalyticsValueLabels({
      key,
      values: data.values,
      serviceNameMap: {},
      entityNames: names,
      translator: data.translator,
    });
    // The translator is new on every render; its language is what it adds.
  }, [isSplitByService, key, data.values, names, data.translator.language]);
};

export default useTraceServiceLabels;
