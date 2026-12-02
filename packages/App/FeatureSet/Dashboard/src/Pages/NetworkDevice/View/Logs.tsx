import PageComponentProps from "../../PageComponentProps";
import AppLink from "../../../Components/AppLink/AppLink";
import DashboardLogsViewer from "../../../Components/Logs/LogsViewer";
import DeviceSnmpTrapRefusals from "../../../Components/NetworkDevice/DeviceSnmpTrapRefusals";
import DeviceProbeSnmpEngineId from "../../../Components/NetworkDevice/DeviceProbeSnmpEngineId";
import { DEVICE_SNMPV3_TRAPS_HELP } from "../../../Components/Probe/SnmpTrapReceiverCopy";
import {
  buildSavedViewScope,
  SavedViewScopeKind,
} from "Common/Utils/Telemetry/SavedViewScope";
import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import ObjectID from "Common/Types/ObjectID";
import Card from "Common/UI/Components/Card/Card";
import Navigation from "Common/UI/Utils/Navigation";
import Query from "Common/Types/BaseDatabase/Query";
import Log from "Common/Models/AnalyticsModels/Log";
import NetworkDevice from "Common/Models/DatabaseModels/NetworkDevice";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import { PromiseVoidFunction } from "Common/Types/FunctionTypes";
import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useEffect,
  useMemo,
  useState,
} from "react";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";

const NETWORK_DEVICE_ID_ATTR: string = "networkDevice.id";

// Label for the locked chip built from the pinned `networkDevice.id` attribute.
const LOG_ATTRIBUTE_DISPLAY_KEYS: Record<string, string> = {
  [NETWORK_DEVICE_ID_ATTR]: "Network Device",
};

/*
 * Logs page for one device: syslog messages and SNMP traps that the
 * probe forwarded into the telemetry Logs pipeline, scoped to this
 * device via the `networkDevice.id` log attribute.
 */
const NetworkDeviceLogs: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const translator: Translator = useTranslator();
  const modelId: ObjectID = Navigation.getLastParamAsObjectID(1);

  const [deviceName, setDeviceName] = useState<string>("");
  const [isLoading, setIsLoading] = useState<boolean>(true);

  /*
   * The logs are scoped by the device's id, so without the name the locked
   * chip reads "networkDevice.id: 84858d6c-…". Fetch the name for the chip
   * only: a failed lookup must not hide the logs, so errors fall through to
   * rendering the viewer with the id as the chip value.
   */
  const fetchDeviceName: PromiseVoidFunction = async (): Promise<void> => {
    setIsLoading(true);
    try {
      const item: NetworkDevice | null = await ModelAPI.getItem({
        modelType: NetworkDevice,
        id: modelId,
        select: {
          name: true,
        },
      });

      setDeviceName(item?.name || "");
    } catch {
      setDeviceName("");
    }
    setIsLoading(false);
  };

  useEffect(() => {
    fetchDeviceName().catch(() => {
      setIsLoading(false);
    });
  }, []);

  const logQuery: Query<Log> = useMemo(() => {
    /*
     * Using `any` to sidestep a TS2589 "excessively deep type instantiation"
     * error on the Query<Log> generic when inline attribute maps are used.
     */
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const q: any = {
      attributes: {
        [NETWORK_DEVICE_ID_ATTR]: modelId.toString(),
      },
    };
    return q as Query<Log>;
  }, [modelId]);

  /*
   * Only override the chip value once the name is known — an empty override
   * would blank the chip instead of falling back to the id.
   */
  const attributeFilterDisplayValues: Record<string, string> | undefined =
    useMemo(() => {
      if (!deviceName) {
        return undefined;
      }

      return {
        [NETWORK_DEVICE_ID_ATTR]: deviceName,
      };
    }, [deviceName]);

  if (isLoading) {
    return <PageSkeleton shape="table" />;
  }

  return (
    <Fragment>
      {/*
       * Its SNMPv3 traps the probe refused (#11005): why they are not in
       * the list below, and what to change.
       */}
      <DeviceSnmpTrapRefusals modelId={modelId} />
      <DashboardLogsViewer
        offersCreateMonitor={true}
        id={`network-device-logs-${modelId.toString()}`}
        savedViewScope={buildSavedViewScope(
          SavedViewScopeKind.NetworkDevice,
          modelId,
        )}
        logQuery={logQuery}
        attributeFilterDisplayKeys={LOG_ATTRIBUTE_DISPLAY_KEYS}
        attributeFilterDisplayValues={attributeFilterDisplayValues}
        showFilters={true}
        enableRealtime={true}
        noLogsMessage="Point the device's syslog and SNMP trap forwarding at the probe, and its messages appear here."
      />
      <div className="mt-4">
        <Card
          title="Setting up device logging"
          description="How log data gets here, if this page is empty."
        >
          <div className="space-y-3 text-sm text-gray-600">
            <p>
              <TranslatedSentence
                template="Device logs are collected by your {{probe}}. It listens for {{snmpTraps}} on UDP port 162 and for {{syslog}} on port 5140, over UDP and TCP. Point this device's syslog and trap destinations at the probe's IP address and messages appear here within a minute."
                slots={{
                  probe: <strong>{translator.translateText("probe")}</strong>,
                  snmpTraps: (
                    <strong>{translator.translateText("SNMP traps")}</strong>
                  ),
                  syslog: <strong>{translator.translateText("syslog")}</strong>,
                }}
              />
            </p>
            <p className="text-gray-500">
              {translator.translateText(
                "On most routers and switches this is two steps: add a remote syslog server pointing at the probe, then add the probe as an SNMP trap receiver. Messages are matched to this device by the address they come from: its hostname, or one of its Other Addresses.",
              )}
            </p>
            <p className="text-gray-500">
              {translator.translateText(DEVICE_SNMPV3_TRAPS_HELP)}
            </p>
            {/*
             * The engine ID SNMPv3 informs are sent to: the one place a
             * device on a global probe can read it (#11173).
             */}
            <DeviceProbeSnmpEngineId modelId={modelId} />
            <p className="text-gray-500">
              <TranslatedSentence
                template="What OneUptime reads out of these messages as events - a link going down, a tunnel, a restart - is on this device's {{events}} page, with each vendor's set-up steps."
                slots={{
                  events: (
                    <AppLink
                      to={RouteUtil.populateRouteParams(
                        RouteMap[PageMap.NETWORK_DEVICE_VIEW_EVENTS] as Route,
                        { modelId: modelId },
                      )}
                      className="font-medium text-indigo-600 hover:underline"
                    >
                      {translator.translateText("Events") || ""}
                    </AppLink>
                  ),
                }}
              />
            </p>
          </div>
        </Card>
      </div>
    </Fragment>
  );
};

export default NetworkDeviceLogs;
