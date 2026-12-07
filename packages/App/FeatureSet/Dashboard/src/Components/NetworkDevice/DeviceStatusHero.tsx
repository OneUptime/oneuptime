import DeviceStatusUtil, {
  BOUND_MONITOR_PENDING_TOOLTIP,
  DEVICE_BOUND_MONITOR_SELECT,
  DEVICE_PROBE_WAIT_SELECT,
  DEVICE_STATUS_SELECT,
  MONITOR_ARCHIVED_QUALIFIER,
  DeviceReachabilityResult,
  NEVER_POLLED_PENDING_TOOLTIP,
  NO_MONITOR_QUALIFIER,
  NO_PROBE_QUALIFIER,
  NO_SNMP_INTERFACES_LABEL,
  NetworkDeviceStatus,
  PROBE_POLLED_DOWN_TOOLTIP,
  PROBE_POLLED_UP_TOOLTIP,
  SNMP_FAILING_QUALIFIER,
  UNBOUND_MONITOR_BACKED_PENDING_TOOLTIP,
  getBoundMonitorNotCheckedQualifier,
  getStaleQualifierTooltip,
  hasNoSnmpInventory,
  isSnmpFailing,
  isUnboundMonitorBackedDevice,
  isUnpolledProbeDevice,
} from "./DeviceStatusUtil";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import AppLink from "../AppLink/AppLink";
import { getDownInterfacesRoute } from "./InterfaceListRoute";
import { NETWORK_DEVICE_METRIC_DESCRIPTIONS } from "../MetricDescriptions/NetworkDeviceMetricDescriptions";
import MonitoringSwitchCopy, {
  TURN_MONITORING_ON_BUTTON_TEST_ID,
  TURN_MONITORING_ON_ERROR_TEST_ID,
} from "../Monitor/MonitoringSwitchCopy";
import useTurnMonitoringOn, {
  TurnMonitoringOn,
} from "../Monitor/useTurnMonitoringOn";
import Route from "Common/Types/API/Route";
import { Gray500, Green, Red500, Yellow500 } from "Common/Types/BrandColors";
import ObjectID from "Common/Types/ObjectID";
import OneUptimeDate from "Common/Types/Date";
import NetworkDevice from "Common/Models/DatabaseModels/NetworkDevice";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import Pill, { PillSize } from "Common/UI/Components/Pill/Pill";
import { isRecordNameAsWritten } from "Common/Utils/DefaultRecordNames";
import { StateListType } from "Common/Utils/StateOrder";
import WordsWithInfoTooltip from "Common/UI/Components/Tooltip/WordsWithInfoTooltip";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";
import InlineSeparator from "Common/UI/Components/InlineSeparator/InlineSeparator";
import { ErrorInSentence } from "Common/UI/Components/ErrorMessage/ErrorSentence";

export interface ComponentProps {
  modelId: ObjectID;
  /*
   * Bumped by the page once the device was read again (Refresh on its
   * Inventory card): the hero reads it again, in place, with no skeleton.
   */
  refreshKey?: number | undefined;
}

export interface DeviceHeroTileTitleProps {
  title: string;
  // What the tile's value means, in the (i) beside the title.
  description?: string | undefined;
}

/*
 * A hero tile's title, with the (i) that says what the value under it means
 * — "Reachability" and "Monitor Status" in particular read like the same
 * thing until someone explains that one is the last poll and the other is
 * the monitor that raises incidents. Tiles that only name something (Site,
 * Polled By) pass no description and get no (i). The loading skeleton draws
 * no titles at all, so this is the only branch that needs one.
 *
 * The (i) is in the title's own line of text, after its last word
 * (WordsWithInfoTooltip): a title that wraps - German
 * "Hardware-Betriebszeit" in a tile two to a row on a phone - keeps it
 * after the word it ends on, not at the tile's far edge (issue #7348).
 */
export const DeviceHeroTileTitle: FunctionComponent<
  DeviceHeroTileTitleProps
> = (props: DeviceHeroTileTitleProps): ReactElement => {
  const translator: Translator = useTranslator();

  return (
    <div
      className="text-sm font-medium text-gray-500"
      data-testid="device-hero-tile-title"
    >
      <WordsWithInfoTooltip
        text={translator.translateText(props.title) || props.title}
        label={props.title}
        description={props.description}
      />
    </div>
  );
};

export interface DeviceMonitorNotCheckedProps {
  monitorId: ObjectID;
  // Archived wins over turned off (getBoundMonitorNotCheckedQualifier).
  isArchived: boolean;
  // The monitor's own pages, where it is unarchived.
  monitorRoute: Route;
  // Reads the device again once its monitor's monitoring is back on.
  readDeviceAgain: () => Promise<void>;
}

export interface DeviceMonitorNotCheckedActionsProps
  extends DeviceMonitorNotCheckedProps {
  // Spacing from what is above it, which differs by surface.
  className?: string | undefined;
}

/*
 * The ways out for a device whose bound monitor nothing checks (issue
 * #6965): "Turn monitoring on" when its monitoring is off, and "Open
 * monitor" always. The device Overview hero's Monitor Status tile draws
 * them under its words (DeviceMonitorNotChecked), and the Network Map's
 * drawer under the device's status (issue #7346), so the two offer the
 * same press, gated the same way.
 *
 * Turned off, "Turn monitoring on" is the monitor pages' own
 * (useTurnMonitoringOn, gated on the Monitoring switch's column): a
 * one-press fix needs no trip to another page. Archived, only the monitor
 * is opened, whose banner unarchives it - archiving is a bigger decision
 * than a switch.
 *
 * The save stamps the device with its monitor's status before it answers
 * (MonitorService.onUpdateSuccess), so the device is read again right after
 * it, and the press stays busy until that read is in: the surface moves
 * from "turned off" to the monitor's status, with no moment of a live
 * button beside words that are no longer true.
 */
export const DeviceMonitorNotCheckedActions: FunctionComponent<
  DeviceMonitorNotCheckedActionsProps
> = (props: DeviceMonitorNotCheckedActionsProps): ReactElement => {
  const translator: Translator = useTranslator();
  const [isReadingAgain, setIsReadingAgain] = useState<boolean>(false);

  const turnMonitoringOn: TurnMonitoringOn = useTurnMonitoringOn({
    monitorId: props.monitorId,
    onTurnedOn: (): void => {
      setIsReadingAgain(true);
      props
        .readDeviceAgain()
        .catch(() => {
          // A read that fails keeps what the surface shows as it was.
        })
        .finally(() => {
          setIsReadingAgain(false);
        });
    },
  });

  /*
   * Left out only while the permission snapshot has not arrived, as on the
   * monitor's own pages: someone who may not turn monitoring on sees it
   * locked, with why.
   */
  const showsTurnOn: boolean =
    !props.isArchived &&
    (turnMonitoringOn.gate.isAllowed ||
      Boolean(turnMonitoringOn.gate.disabledReason));
  const isBusy: boolean = turnMonitoringOn.isSaving || isReadingAgain;

  return (
    <>
      <div
        className={`flex flex-wrap items-center gap-x-3 text-xs${
          props.className ? ` ${props.className}` : ""
        }`}
      >
        {showsTurnOn && (
          /*
           * A link's look and hover, as the tile's other ways out. Its
           * spinner is drawn at the line's height and inside the tile's
           * edge, so a press neither pushes the link below it down nor
           * sticks out past the words above it. Its words start where the
           * tile's do: a button centres them, and a narrow tile wraps a
           * long one (German's Überwachung einschalten at 390px).
           */
          <Button
            title={MonitoringSwitchCopy.turnOnButton}
            buttonStyle={ButtonStyleType.LINK}
            buttonSize={ButtonSize.ExtraSmall}
            className={`text-start text-xs font-medium [&_svg]:me-1.5 [&_svg]:ms-0 [&_svg]:h-4 [&_svg]:w-4${
              isBusy ? "" : " hover:underline"
            }`}
            dataTestId={TURN_MONITORING_ON_BUTTON_TEST_ID}
            isLoading={isBusy}
            disabled={!turnMonitoringOn.gate.isAllowed}
            tooltip={turnMonitoringOn.gate.disabledReason}
            onClick={turnMonitoringOn.turnOn}
          />
        )}
        <AppLink
          to={props.monitorRoute}
          className="font-medium text-indigo-600 hover:underline"
        >
          {translator.translateText("Open monitor") || ""}
        </AppLink>
      </div>
      {turnMonitoringOn.error ? (
        <p
          role="alert"
          data-testid={TURN_MONITORING_ON_ERROR_TEST_ID}
          className="mt-1 text-xs text-red-700"
        >
          <ErrorInSentence
            message={turnMonitoringOn.error}
            showWhereToLook={true}
          />
        </p>
      ) : (
        <></>
      )}
    </>
  );
};

/*
 * The Monitor Status tile of a device whose bound monitor nothing checks
 * (issue #6965): what the monitor is, in the words its own pages use, and
 * the ways out under it (DeviceMonitorNotCheckedActions).
 */
export const DeviceMonitorNotChecked: FunctionComponent<
  DeviceMonitorNotCheckedProps
> = (props: DeviceMonitorNotCheckedProps): ReactElement => {
  const translator: Translator = useTranslator();

  return (
    <div data-testid="device-hero-monitor-not-checked">
      <div className="text-sm text-gray-500">
        {translator.translateText(
          props.isArchived
            ? "Its monitor is archived"
            : MonitoringSwitchCopy.bannerTitle,
        )}
      </div>
      <DeviceMonitorNotCheckedActions
        monitorId={props.monitorId}
        isArchived={props.isArchived}
        monitorRoute={props.monitorRoute}
        readDeviceAgain={props.readDeviceAgain}
        className="mt-1"
      />
    </div>
  );
};

/*
 * Status hero for the device Overview: answers "is this device OK right
 * now?" in one glance — reachability (from the probe's poll: a ping, plus
 * the SNMP walk when the device has credentials; or from the bound Monitor
 * for a device nothing polls), the walk's own state, monitor-evaluated
 * status, interface up/down bar, hardware uptime, and where the device
 * lives (site + probe) — before the user reads anything else on the page.
 */
const DeviceStatusHero: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [device, setDevice] = useState<NetworkDevice | null>(null);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<string>("");

  type FetchDeviceFunction = (options?: {
    // A read again: one that fails leaves the hero as it is.
    keepsShownOnError?: boolean | undefined;
  }) => Promise<void>;

  const fetchDevice: FetchDeviceFunction = async (options?: {
    keepsShownOnError?: boolean | undefined;
  }): Promise<void> => {
    try {
      const item: NetworkDevice | null = await ModelAPI.getItem<NetworkDevice>({
        modelType: NetworkDevice,
        id: props.modelId,
        select: {
          ...DEVICE_STATUS_SELECT,
          // For the "No monitor" qualifier and the Monitor Status tile's links.
          monitorId: true,
          // For the "Monitoring off" and "Monitor archived" qualifiers.
          ...DEVICE_BOUND_MONITOR_SELECT,
          /*
           * The probe's name for the Polled By tile, and whether it is
           * behind on its device polls, for the Stale pill (#12619).
           */
          ...DEVICE_PROBE_WAIT_SELECT,
          lastRebootedAt: true,
          hostname: true,
          vendor: true,
          deviceModel: true,
          interfacesTotal: true,
          interfacesUp: true,
          interfacesDown: true,
          site: {
            name: true,
            _id: true,
          },
        },
      });

      setDevice(item);
      setError("");
    } catch (err) {
      if (!options?.keepsShownOnError) {
        setError(API.getFriendlyMessage(err));
      }
    }

    setIsLoading(false);
  };

  useEffect(() => {
    fetchDevice().catch((err: Error) => {
      setError(API.getFriendlyMessage(err));
      setIsLoading(false);
    });
  }, []);

  /*
   * Read again after a refresh. A read that fails keeps what the hero
   * shows: the page's details are still the last good ones, and a hero
   * that vanished would say the device had none.
   */
  useEffect(() => {
    if (!props.refreshKey) {
      return;
    }

    fetchDevice({ keepsShownOnError: true }).catch(() => {
      // Kept as it was: see above.
    });
  }, [props.refreshKey]);

  if (isLoading) {
    return (
      <div
        data-testid="device-status-hero-skeleton"
        className="mb-5 rounded-lg bg-white p-6 shadow"
      >
        <div className="grid grid-cols-2 gap-6 sm:grid-cols-3 xl:grid-cols-6">
          {[0, 1, 2, 3, 4, 5].map((index: number) => {
            return (
              <div key={index} className="space-y-2">
                <div className="h-4 w-20 animate-pulse rounded bg-gray-100"></div>
                <div className="h-6 w-24 animate-pulse rounded bg-gray-100"></div>
              </div>
            );
          })}
        </div>
      </div>
    );
  }

  if (error || !device) {
    // The hero is supplementary — the details card below still renders.
    return <></>;
  }

  const reachabilityResult: DeviceReachabilityResult =
    DeviceStatusUtil.getReachability(device);
  const reachability: NetworkDeviceStatus = reachabilityResult.status;

  type GetReachabilityPillFunction = () => ReactElement;

  /*
   * Nothing polls a monitor-backed device, so every sentence this tile can
   * say about a poll is false for one — including the "check that this
   * device's probe is online" staleness note, which the shared rule already
   * suppresses for them.
   */
  const isMonitorBacked: boolean = reachabilityResult.isMonitorBacked;
  /*
   * Monitor-backed with nothing bound: the one Pending that never resolves
   * by itself, so it gets the "No monitor" qualifier and the Monitor Status
   * tile turns into the two ways out (bind one, or create a Ping monitor).
   */
  const isUnbound: boolean =
    isMonitorBacked && isUnboundMonitorBackedDevice(device);
  /*
   * Bound to a monitor that is not checked - its monitoring is off, or it
   * is archived - so the device has no verdict from it (issue #6965). Only
   * beside a Pending: the qualifier says why it will not change on its own.
   */
  const notCheckedQualifier: {
    text: string;
    tooltip: string;
    pendingTooltip: string;
  } | null =
    reachability === NetworkDeviceStatus.Pending
      ? getBoundMonitorNotCheckedQualifier(device)
      : null;
  const isBoundMonitorArchived: boolean =
    notCheckedQualifier === MONITOR_ARCHIVED_QUALIFIER;
  /*
   * The probe-polled counterparts. "No probe" is the Pending that never
   * resolves by itself on THIS kind of device; "SNMP failing" qualifies an
   * Up — the device answers ping, the walk does not, and the interfaces and
   * inventory below are as old as the last walk that did.
   */
  const isUnpolled: boolean = !isMonitorBacked && isUnpolledProbeDevice(device);
  const isWalkFailing: boolean = !isMonitorBacked && isSnmpFailing(device);

  const getReachabilityPill: GetReachabilityPillFunction = (): ReactElement => {
    if (reachability === NetworkDeviceStatus.Up) {
      return (
        <Pill
          text="Up"
          color={Green}
          size={PillSize.Normal}
          tooltip={
            isMonitorBacked
              ? "The monitor bound to this device reports it healthy."
              : PROBE_POLLED_UP_TOOLTIP
          }
        />
      );
    }

    if (reachability === NetworkDeviceStatus.Down) {
      return (
        <Pill
          text="Down"
          color={Red500}
          size={PillSize.Normal}
          tooltip={
            isMonitorBacked
              ? "The monitor bound to this device reports it offline."
              : PROBE_POLLED_DOWN_TOOLTIP
          }
        />
      );
    }

    return (
      <Pill
        text="Pending"
        color={Gray500}
        size={PillSize.Normal}
        tooltip={
          isUnbound
            ? UNBOUND_MONITOR_BACKED_PENDING_TOOLTIP
            : notCheckedQualifier
              ? notCheckedQualifier.pendingTooltip
              : isMonitorBacked
                ? BOUND_MONITOR_PENDING_TOOLTIP
                : NEVER_POLLED_PENDING_TOOLTIP
        }
      />
    );
  };

  const interfacesTotal: number = (device.interfacesTotal as number) || 0;
  const interfacesUp: number = (device.interfacesUp as number) || 0;
  const interfacesDown: number = (device.interfacesDown as number) || 0;
  /*
   * Interfaces that are neither operationally up nor down — typically
   * administratively disabled ports. Shown gray in the bar.
   */
  const interfacesOther: number = Math.max(
    0,
    interfacesTotal - interfacesUp - interfacesDown,
  );

  const lastSeenAt: Date | null = device.lastSeenAt
    ? OneUptimeDate.fromString(device.lastSeenAt)
    : null;

  /*
   * The last ATTEMPT, which is only worth its own line when it is not the
   * last success — that gap is the whole diagnosis when a device reads Down
   * while its interfaces read Up.
   */
  const lastPolledAt: Date | null = device.lastPolledAt
    ? OneUptimeDate.fromString(device.lastPolledAt)
    : null;
  const isPollNewerThanContact: boolean = Boolean(
    lastPolledAt &&
      (!lastSeenAt || lastPolledAt.getTime() > lastSeenAt.getTime()),
  );

  // The last SUCCESSFUL walk — the age of everything the walk collects.
  const lastSnmpSeenAt: Date | null = device.lastSnmpSeenAt
    ? OneUptimeDate.fromString(device.lastSnmpSeenAt)
    : null;

  const uptimeText: string | null = device.lastRebootedAt
    ? OneUptimeDate.differenceBetweenTwoDatesAsFromattedString(
        OneUptimeDate.fromString(device.lastRebootedAt),
        OneUptimeDate.getCurrentDate(),
      )
    : null;

  /*
   * The two ways out of "No monitor bound". The create link carries the
   * device id, so the monitor form seeds a Ping monitor on this device's
   * address and binds it on save; Settings is where an existing monitor is
   * bound instead — and where SNMP credentials are added.
   */
  const createPingMonitorRoute: Route = Route.fromString(
    `${RouteUtil.populateRouteParams(
      RouteMap[PageMap.MONITOR_CREATE] as Route,
    ).toString()}?networkDeviceId=${props.modelId.toString()}`,
  );
  const settingsRoute: Route = RouteUtil.populateRouteParams(
    RouteMap[PageMap.NETWORK_DEVICE_VIEW_SETTINGS] as Route,
    {
      modelId: props.modelId,
    },
  );
  const alertPoliciesRoute: Route = RouteUtil.populateRouteParams(
    RouteMap[PageMap.NETWORK_DEVICE_SETTINGS_ALERT_POLICIES] as Route,
  );
  // The bound monitor, where its monitoring is turned on again or it is unarchived.
  const boundMonitorRoute: Route | null = device.monitorId
    ? RouteUtil.populateRouteParams(RouteMap[PageMap.MONITOR_VIEW] as Route, {
        modelId: new ObjectID(device.monitorId.toString()),
      })
    : null;

  const siteRoute: Route | null = device.site?._id
    ? RouteUtil.populateRouteParams(
        RouteMap[PageMap.NETWORK_SITE_VIEW] as Route,
        {
          modelId: new ObjectID(device.site._id.toString()),
        },
      )
    : null;

  type GetSnmpLineFunction = () => ReactElement;

  /*
   * The walk's own state, separate from reachability. A device that answers
   * ping while its walk fails reads Up — correctly — and this line is where
   * the operator learns that its interfaces and inventory are not being
   * refreshed, and why. NULL is "no walk was attempted": nothing has polled
   * the device yet, or it has been polled and has no usable credentials.
   */
  const getSnmpLine: GetSnmpLineFunction = (): ReactElement => {
    if (device.isSnmpReachable === true) {
      return (
        <span className="text-gray-500">
          {lastSnmpSeenAt
            ? translator.translateTemplate("OK, last walk {{time}}", {
                time: OneUptimeDate.fromNow(lastSnmpSeenAt),
              })
            : translator.translateText("OK")}
        </span>
      );
    }

    if (device.isSnmpReachable === false) {
      return (
        <span className="font-medium text-amber-700">
          {lastSnmpSeenAt
            ? translator.translateTemplate("Failing since {{time}}", {
                time: OneUptimeDate.fromNow(lastSnmpSeenAt),
              })
            : translator.translateText("Failing — no walk has succeeded yet")}
        </span>
      );
    }

    if (!lastPolledAt) {
      return (
        <span className="text-gray-500">
          {translator.translateText("Not polled yet")}
        </span>
      );
    }

    return (
      <span className="text-gray-500">
        <TranslatedSentence
          template="Not configured — add SNMP credentials in {{settings}} for interfaces and inventory"
          slots={{
            settings: (
              <AppLink
                to={settingsRoute}
                className="font-medium text-indigo-600 hover:underline"
              >
                {translator.translateText("Settings") || ""}
              </AppLink>
            ),
          }}
        />
      </span>
    );
  };

  return (
    <div
      data-testid="device-status-hero"
      className="mb-5 rounded-lg bg-white p-6 shadow"
    >
      <div className="grid grid-cols-2 gap-x-6 gap-y-5 sm:grid-cols-3 xl:grid-cols-6">
        <div>
          <DeviceHeroTileTitle
            title="Reachability"
            description={NETWORK_DEVICE_METRIC_DESCRIPTIONS.reachability}
          />
          <div className="mt-1.5 flex flex-wrap items-center gap-2">
            {getReachabilityPill()}
            {isUnbound && (
              <Pill
                text={NO_MONITOR_QUALIFIER.text}
                color={Gray500}
                size={PillSize.Normal}
                tooltip={NO_MONITOR_QUALIFIER.tooltip}
              />
            )}
            {notCheckedQualifier && (
              <Pill
                text={notCheckedQualifier.text}
                color={Gray500}
                size={PillSize.Normal}
                tooltip={notCheckedQualifier.tooltip}
              />
            )}
            {isUnpolled && (
              <Pill
                text={NO_PROBE_QUALIFIER.text}
                color={Gray500}
                size={PillSize.Normal}
                tooltip={NO_PROBE_QUALIFIER.tooltip}
              />
            )}
            {isWalkFailing && (
              <Pill
                text={SNMP_FAILING_QUALIFIER.text}
                color={Yellow500}
                size={PillSize.Normal}
                tooltip={SNMP_FAILING_QUALIFIER.tooltip}
              />
            )}
            {reachabilityResult.isStale && (
              <Pill
                text="Stale"
                color={Yellow500}
                size={PillSize.Normal}
                tooltip={getStaleQualifierTooltip(
                  device,
                  reachabilityResult.staleWindowInMinutes,
                )}
              />
            )}
          </div>
          <div className="mt-1.5 text-xs text-gray-500">
            {/*
             * Not checked: the qualifier beside the verdict names why, and
             * the Monitor Status tile says it in full, so this line says
             * what it means for the verdict - it stays as it is until then.
             */}
            {isUnbound
              ? translator.translateText("Nothing is bound to report on it yet")
              : notCheckedQualifier
                ? translator.translateText(
                    isBoundMonitorArchived
                      ? "Not checked until its monitor is unarchived"
                      : "Not checked until monitoring is back on",
                  )
                : isMonitorBacked
                  ? translator.translateText(
                      "Reported by the monitor bound to this device",
                    )
                  : lastSeenAt
                    ? translator.translateTemplate("Last seen {{time}}", {
                        time: OneUptimeDate.fromNow(lastSeenAt),
                      })
                    : translator.translateText(
                        isUnpolled
                          ? "Nothing polls this device yet"
                          : "Never answered a poll",
                      )}
          </div>
          {!isMonitorBacked && isPollNewerThanContact && lastPolledAt && (
            <div className="mt-0.5 text-xs text-gray-500">
              {translator.translateTemplate("Last polled {{time}}", {
                time: OneUptimeDate.fromNow(lastPolledAt),
              })}
            </div>
          )}
          {!isMonitorBacked && (
            <div
              data-testid="device-status-hero-snmp"
              className="mt-1.5 text-xs"
            >
              <span className="font-medium text-gray-500">
                {translator.translateText("SNMP:")}{" "}
              </span>
              {getSnmpLine()}
            </div>
          )}
        </div>

        <div>
          <DeviceHeroTileTitle
            title="Monitor Status"
            description={NETWORK_DEVICE_METRIC_DESCRIPTIONS.monitorStatus}
          />
          <div className="mt-1.5">
            {device.currentMonitorStatus?.name ? (
              <Pill
                text={device.currentMonitorStatus.name}
                isUserContent={isRecordNameAsWritten(
                  StateListType.MonitorStatus,
                  device.currentMonitorStatus.name,
                )}
                color={device.currentMonitorStatus.color || Gray500}
                size={PillSize.Normal}
              />
            ) : isUnbound ? (
              <div>
                <div className="text-sm text-gray-500">
                  {translator.translateText("No monitor bound")}
                </div>
                <div className="mt-1 flex flex-wrap gap-x-3 text-xs">
                  <AppLink
                    to={createPingMonitorRoute}
                    className="font-medium text-indigo-600 hover:underline"
                  >
                    {translator.translateText("Create Ping monitor") || ""}
                  </AppLink>
                  <AppLink
                    to={settingsRoute}
                    className="font-medium text-indigo-600 hover:underline"
                  >
                    {translator.translateText("Bind a monitor") || ""}
                  </AppLink>
                </div>
              </div>
            ) : notCheckedQualifier && boundMonitorRoute && device.monitorId ? (
              /*
               * A monitor is bound and nothing checks it - its monitoring
               * is off, or it is archived - so there is no report to wait
               * for: it reports again once it is checked, which is done
               * right here, or on the monitor.
               */
              <DeviceMonitorNotChecked
                monitorId={new ObjectID(device.monitorId.toString())}
                isArchived={isBoundMonitorArchived}
                monitorRoute={boundMonitorRoute}
                readDeviceAgain={(): Promise<void> => {
                  return fetchDevice({ keepsShownOnError: true });
                }}
              />
            ) : isMonitorBacked ? (
              /*
               * A monitor is bound and has not reported yet: it is the
               * device's monitor, so there is nothing to set up - only its
               * first check to wait for.
               */
              <div
                className="text-sm text-gray-500"
                data-testid="device-hero-monitor-waiting"
              >
                {translator.translateText("Waiting for its monitor to report")}
              </div>
            ) : (
              /*
               * Polled, but nothing turns a failure into an incident. "Not
               * monitored" beside a green "Up" read as a contradiction - the
               * probe IS watching it - so it says what is missing, and where
               * to add it: an alert policy covers this device and its fleet.
               */
              <div data-testid="device-hero-no-alerts">
                <div className="text-sm text-gray-500">
                  {translator.translateText("No alerts yet")}
                </div>
                <div className="mt-1 text-xs">
                  <AppLink
                    to={alertPoliciesRoute}
                    className="font-medium text-indigo-600 hover:underline"
                  >
                    {translator.translateText("Set up alerts") || ""}
                  </AppLink>
                </div>
              </div>
            )}
          </div>
        </div>

        <div>
          <DeviceHeroTileTitle
            title="Interfaces"
            description={NETWORK_DEVICE_METRIC_DESCRIPTIONS.heroInterfaces}
          />
          {/*
           * Interface counts come from a successful SNMP walk and nothing
           * else. A device that is pinged and never walked has none — "0 up
           * · 0 down" would claim it has no working ports, which is a
           * different and wrong claim.
           */}
          {isMonitorBacked ? (
            <div
              className="mt-1.5 text-sm text-gray-500"
              title={translator.translateText(
                "Interface inventory comes from an SNMP walk, which does not run on a monitor-backed device.",
              )}
            >
              {translator.translateText("Not collected")}
            </div>
          ) : hasNoSnmpInventory(device) ? (
            <div
              className="mt-1.5 text-sm text-gray-500"
              title={translator.translateText(NO_SNMP_INTERFACES_LABEL.tooltip)}
            >
              {translator.translateText(NO_SNMP_INTERFACES_LABEL.text)}
            </div>
          ) : (
            <div className="mt-1.5 text-sm">
              <span className="font-semibold text-emerald-700">
                {translator.translateTemplate("{{count}} up", {
                  count: translator.formatNumber(interfacesUp),
                })}
              </span>
              <span className="text-gray-400">
                <InlineSeparator />
              </span>
              {/*
               * "2 down" opens which two (#9596): the device's Interfaces,
               * its table on the interfaces that are down.
               */}
              {interfacesDown > 0 ? (
                <AppLink
                  to={getDownInterfacesRoute(props.modelId)}
                  dataTestId="device-hero-interfaces-down"
                  className="rounded font-semibold text-red-700 hover:underline focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
                >
                  {translator.translateTemplate("{{count}} down", {
                    count: translator.formatNumber(interfacesDown),
                  })}
                </AppLink>
              ) : (
                <span className="text-gray-500">
                  {translator.translateTemplate("{{count}} down", {
                    count: translator.formatNumber(interfacesDown),
                  })}
                </span>
              )}
            </div>
          )}
          {!isMonitorBacked && interfacesTotal > 0 && (
            <div
              className="mt-2 flex h-1.5 w-full max-w-[10rem] overflow-hidden rounded-full bg-gray-100"
              title={translator.translatePlural(
                {
                  one: "{{up}} up, {{down}} down, {{disabled}} disabled of {{count}} interface",
                  other:
                    "{{up}} up, {{down}} down, {{disabled}} disabled of {{count}} interfaces",
                },
                interfacesTotal,
                {
                  up: interfacesUp,
                  down: interfacesDown,
                  disabled: interfacesOther,
                },
              )}
            >
              {interfacesUp > 0 && (
                <div
                  className="h-full bg-emerald-500"
                  style={{
                    width: `${(interfacesUp / interfacesTotal) * 100}%`,
                  }}
                ></div>
              )}
              {interfacesDown > 0 && (
                <div
                  className="h-full bg-red-500"
                  style={{
                    width: `${(interfacesDown / interfacesTotal) * 100}%`,
                  }}
                ></div>
              )}
            </div>
          )}
        </div>

        <div>
          <DeviceHeroTileTitle
            title="Hardware Uptime"
            description={NETWORK_DEVICE_METRIC_DESCRIPTIONS.hardwareUptime}
          />
          <div className="mt-1.5 text-sm text-gray-900">
            {uptimeText || (
              <span className="text-gray-500">
                {translator.translateText("Unknown")}
              </span>
            )}
          </div>
        </div>

        <div>
          <DeviceHeroTileTitle title="Site" />
          <div className="mt-1.5 text-sm">
            {siteRoute && device.site?.name ? (
              <AppLink
                to={siteRoute}
                className="font-medium text-indigo-600 hover:underline"
              >
                {device.site.name}
              </AppLink>
            ) : (
              <span className="text-gray-500">
                {translator.translateText("No site assigned")}
              </span>
            )}
          </div>
        </div>

        <div>
          <DeviceHeroTileTitle title="Polled By" />
          <div className="mt-1.5 text-sm text-gray-900">
            {isMonitorBacked ? (
              /*
               * A monitor-backed device has no probe BY DESIGN — "No probe"
               * on it reads as a lookup failure and sends operators hunting
               * for one to assign (#3447).
               */
              <span
                className="text-gray-500"
                title={translator.translateText(
                  "Monitor-backed devices are not polled by a probe. Their status comes from the monitor bound to them.",
                )}
              >
                {translator.translateText("Not polled")}
              </span>
            ) : (
              device.probe?.name || (
                <span className="text-gray-500">
                  {translator.translateText("No probe")}
                </span>
              )
            )}
          </div>
          {(device.vendor || device.deviceModel) && (
            <div className="mt-1.5 text-xs text-gray-500">
              {[device.vendor, device.deviceModel].filter(Boolean).join(" · ")}
            </div>
          )}
        </div>
      </div>
    </div>
  );
};

export default DeviceStatusHero;
