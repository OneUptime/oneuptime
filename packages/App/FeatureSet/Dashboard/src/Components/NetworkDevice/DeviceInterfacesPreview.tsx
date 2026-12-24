import {
  isProblemInterface,
  isUnknownInterface,
  rankInterfacesForAttention,
} from "./InterfaceAttentionUtil";
import TableSkeleton from "Common/UI/Components/Skeleton/TableSkeleton";
import PageMap from "../../Utils/PageMap";
import { EMPTY_VALUE_MARK } from "Common/Types/EmptyValueMark";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import AppLink from "../AppLink/AppLink";
import { NETWORK_DEVICE_METRIC_DESCRIPTIONS } from "../MetricDescriptions/NetworkDeviceMetricDescriptions";
import Route from "Common/Types/API/Route";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import { PromiseVoidFunction } from "Common/Types/FunctionTypes";
import ObjectID from "Common/Types/ObjectID";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import NetworkInterface from "Common/Models/DatabaseModels/NetworkInterface";
import Card from "Common/UI/Components/Card/Card";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import WordsWithInfoTooltip from "Common/UI/Components/Tooltip/WordsWithInfoTooltip";
import API from "Common/UI/Utils/API/API";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";
import TableEmptyValue from "Common/UI/Components/Table/TableEmptyValue";

export interface ComponentProps {
  modelId: ObjectID;
}

const PREVIEW_ROW_COUNT: number = 6;

const PREVIEW_TITLE: string = "Interfaces";

/*
 * Compact interface digest for the device Overview: the few ports most
 * worth attention (down ports first, then hottest), with a link to the
 * full Interfaces page. Replaces the full interfaces table that used to
 * make the Overview page unscrollable on big switches.
 */
const DeviceInterfacesPreview: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [interfaces, setInterfaces] = useState<Array<NetworkInterface>>([]);
  const [totalCount, setTotalCount] = useState<number>(0);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<string>("");

  const fetchInterfaces: PromiseVoidFunction = async (): Promise<void> => {
    try {
      const result: ListResult<NetworkInterface> =
        await ModelAPI.getList<NetworkInterface>({
          modelType: NetworkInterface,
          query: {
            networkDeviceId: props.modelId.toString(),
          },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: {
            _id: true,
            name: true,
            alias: true,
            interfaceIndex: true,
            isOperationallyUp: true,
            isAdministrativelyUp: true,
            utilizationPercent: true,
            inRateMbps: true,
            outRateMbps: true,
            errorsPerSecond: true,
          },
          sort: {
            interfaceIndex: SortOrder.Ascending,
          },
        });

      setInterfaces(result.data);
      setTotalCount(result.count);
      setError("");
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    }

    setIsLoading(false);
  };

  useEffect(() => {
    fetchInterfaces().catch((err: Error) => {
      setError(API.getFriendlyMessage(err));
      setIsLoading(false);
    });
  }, []);

  const interfacesRoute: Route = RouteUtil.populateRouteParams(
    RouteMap[PageMap.NETWORK_DEVICE_VIEW_INTERFACES] as Route,
    { modelId: props.modelId },
  );

  type GetStatusDotFunction = (row: NetworkInterface) => ReactElement;

  const getStatusDot: GetStatusDotFunction = (
    row: NetworkInterface,
  ): ReactElement => {
    if (isUnknownInterface(row)) {
      return (
        <span
          title={translator.translateText("Unknown")}
          className="inline-block h-2 w-2 rounded-full bg-gray-300"
        ></span>
      );
    }

    if (!row.isAdministrativelyUp) {
      return (
        <span
          title={translator.translateText("Administratively disabled")}
          className="inline-block h-2 w-2 rounded-full bg-gray-400"
        ></span>
      );
    }

    if (row.isOperationallyUp) {
      return (
        <span
          title={translator.translateText("Up")}
          className="inline-block h-2 w-2 rounded-full bg-emerald-500"
        ></span>
      );
    }

    return (
      <span
        title={translator.translateText("Down")}
        className="inline-block h-2 w-2 rounded-full bg-red-500"
      ></span>
    );
  };

  type GetContentFunction = () => ReactElement;

  const getContent: GetContentFunction = (): ReactElement => {
    if (isLoading) {
      return <TableSkeleton rows={5} />;
    }

    if (error) {
      return <ErrorMessage message={error} />;
    }

    if (interfaces.length === 0) {
      return (
        <p className="py-6 text-center text-sm text-gray-500">
          {translator.translateText(
            "No interfaces discovered yet. Interfaces appear after the first successful SNMP poll.",
          )}
        </p>
      );
    }

    const previewRows: Array<NetworkInterface> = rankInterfacesForAttention(
      interfaces,
      PREVIEW_ROW_COUNT,
    );

    const downCount: number = interfaces.filter(
      (row: NetworkInterface): boolean => {
        return isProblemInterface(row);
      },
    ).length;

    return (
      <div>
        {downCount > 0 && (
          <p className="mb-3 text-sm font-medium text-red-700">
            {translator.translatePlural(
              {
                one: "{{count}} interface is down on this device.",
                other: "{{count}} interfaces are down on this device.",
              },
              downCount,
            )}
          </p>
        )}
        <div className="divide-y divide-gray-100">
          {previewRows.map((row: NetworkInterface): ReactElement => {
            return (
              <div
                key={row._id?.toString()}
                className="flex items-center justify-between gap-3 py-2.5"
              >
                <div className="flex min-w-0 items-center gap-2.5">
                  {getStatusDot(row)}
                  <div className="min-w-0">
                    <div className="truncate text-sm font-medium text-gray-900">
                      {row.name ||
                        translator.translateTemplate("ifIndex {{index}}", {
                          index: row.interfaceIndex ?? "",
                        })}
                    </div>
                    {row.alias && (
                      <div className="truncate text-xs text-gray-500">
                        {row.alias}
                      </div>
                    )}
                  </div>
                </div>
                <div className="flex flex-shrink-0 items-center gap-4 text-sm text-gray-600">
                  <span className="max-sm:hidden sm:inline">
                    {row.inRateMbps !== undefined && row.inRateMbps !== null ? (
                      translator.translateTemplate(
                        "{{inRate}} / {{outRate}} Mbps",
                        {
                          inRate: row.inRateMbps,
                          outRate: row.outRateMbps ?? EMPTY_VALUE_MARK,
                        },
                      )
                    ) : (
                      <TableEmptyValue />
                    )}
                  </span>
                  <span
                    className={
                      (row.utilizationPercent || 0) >= 80
                        ? "font-semibold text-amber-700"
                        : "text-gray-500"
                    }
                  >
                    {row.utilizationPercent !== undefined &&
                    row.utilizationPercent !== null
                      ? `${row.utilizationPercent}%`
                      : ""}
                  </span>
                </div>
              </div>
            );
          })}
        </div>
        <div className="mt-3 border-t border-gray-100 pt-3">
          <AppLink
            to={interfacesRoute}
            className="text-sm font-medium text-indigo-600 hover:underline"
          >
            {translator.translatePlural(
              {
                one: "View all {{count}} interface →",
                other: "View all {{count}} interfaces →",
              },
              totalCount,
            )}
          </AppLink>
        </div>
      </div>
    );
  };

  return (
    <Card
      /*
       * The rows carry bare numbers — "12 / 3 Mbps", "84%" — with no column
       * headers, so the (i) is where they are named and their window given.
       */
      title={
        <WordsWithInfoTooltip
          text={translator.translateText(PREVIEW_TITLE) || PREVIEW_TITLE}
          label={PREVIEW_TITLE}
          description={NETWORK_DEVICE_METRIC_DESCRIPTIONS.interfacesPreview}
        />
      }
      description="Ports that need attention first — down ports, then ports with errors, then the busiest."
    >
      {getContent()}
    </Card>
  );
};

export default DeviceInterfacesPreview;
