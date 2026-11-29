import AppLink from "../AppLink/AppLink";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import SnmpEngineIdValue from "./SnmpEngineIdValue";
import {
  SNMP_TRAP_REFUSAL_DEVICES,
  SNMP_TRAP_REFUSAL_DEVICES_NAMED,
  SNMP_TRAP_REFUSAL_ENGINE_ID_FIX,
  SNMP_TRAP_REFUSAL_FIXES,
  SNMP_TRAP_REFUSAL_HEADLINE,
  SNMP_TRAP_REFUSAL_MORE_DEVICES,
  SNMP_TRAP_REFUSAL_REASONS,
  SNMP_TRAP_REFUSAL_WHEN,
} from "./SnmpTrapReceiverCopy";
import Route from "Common/Types/API/Route";
import OneUptimeDate from "Common/Types/Date";
import ObjectID from "Common/Types/ObjectID";
import {
  SnmpTrapRefusal,
  SnmpTrapRefusalReason,
} from "Common/Types/Probe/SnmpTrapReceiver";
import IsolatedText from "Common/UI/Components/IsolatedText/IsolatedText";
import IsolatedTextList from "Common/UI/Components/IsolatedText/IsolatedTextList";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import { Translator, composedValue } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";

// A device a refusal came from, as its reader may read it.
export interface SnmpTrapRefusalDevice {
  // In lower case, as a refusal names it.
  id: string;
  name: string;
}

export interface ComponentProps {
  refusals: Array<SnmpTrapRefusal>;
  dataTestId?: string | undefined;
  /*
   * The probe's SNMPv3 engine ID, where the list is drawn away from the
   * probe's own page: an inform sent to another engine ID then says the
   * right one, to copy (#11173).
   */
  probeEngineId?: string | undefined;
  /*
   * The devices the refusals name that this reader may read, by ID in lower
   * case (#11557): on the probe's page each refusal then says which of them
   * it came from. A device this reader may not read is not in it, and is
   * neither named nor counted. Absent on a device's own pages.
   */
  devicesById?: Map<string, SnmpTrapRefusalDevice> | undefined;
}

/*
 * The devices one refusal came from: "Devices: core-sw-01, core-sw-02,
 * edge-fw, and 2 more devices", each name as written and linked to its
 * device's page, the first SNMP_TRAP_REFUSAL_DEVICES_NAMED by name and the
 * rest counted, the items set apart the reader's way (IsolatedTextList).
 */
const RefusalDevices: FunctionComponent<{
  devices: Array<SnmpTrapRefusalDevice>;
}> = (props: { devices: Array<SnmpTrapRefusalDevice> }): ReactElement => {
  const translator: Translator = useTranslator();

  const named: Array<SnmpTrapRefusalDevice> = props.devices.slice(
    0,
    SNMP_TRAP_REFUSAL_DEVICES_NAMED,
  );
  const more: number = props.devices.length - named.length;

  const texts: Array<string | ReactElement> = named.map(
    (device: SnmpTrapRefusalDevice): ReactElement => {
      return (
        <AppLink
          key={device.id}
          to={RouteUtil.populateRouteParams(
            RouteMap[PageMap.NETWORK_DEVICE_VIEW] as Route,
            { modelId: new ObjectID(device.id) },
          )}
          className="font-medium text-indigo-600 hover:underline [overflow-wrap:anywhere]"
          dataTestId="snmp-trap-refusal-device"
        >
          <IsolatedText text={device.name} />
        </AppLink>
      );
    },
  );

  if (more > 0) {
    texts.push(
      <span key="more" data-testid="snmp-trap-refusal-more-devices">
        {translator.translatePlural(SNMP_TRAP_REFUSAL_MORE_DEVICES, more)}
      </span>,
    );
  }

  return (
    <p
      className="mt-1 text-sm text-gray-600"
      data-testid="snmp-trap-refusal-devices"
    >
      <TranslatedSentence
        template={SNMP_TRAP_REFUSAL_DEVICES}
        count={props.devices.length}
        slots={{ devices: <IsolatedTextList texts={texts} /> }}
      />
    </p>
  );
};

/*
 * Refused SNMPv3 traps, one source, reason and user a row (#11005): what
 * failed, in one sentence - "12 SNMPv3 traps from 10.20.0.5 failed: unknown
 * user san-monitor" - the devices it came from on the probe's page (#11557),
 * what to change so it stops, and when it last happened. The probe's page
 * lists them all; a device's pages list its own.
 */
const SnmpTrapRefusalList: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  // The devices of a refusal this reader may read, by name.
  const devicesOf: (
    refusal: SnmpTrapRefusal,
  ) => Array<SnmpTrapRefusalDevice> = (
    refusal: SnmpTrapRefusal,
  ): Array<SnmpTrapRefusalDevice> => {
    const devicesById: Map<string, SnmpTrapRefusalDevice> | undefined =
      props.devicesById;

    if (!devicesById || devicesById.size === 0) {
      return [];
    }

    const devices: Array<SnmpTrapRefusalDevice> = [];

    for (const deviceId of refusal.deviceIds || []) {
      const device: SnmpTrapRefusalDevice | undefined = devicesById.get(
        deviceId.toLowerCase(),
      );

      if (device && !devices.includes(device)) {
        devices.push(device);
      }
    }

    return devices.sort(
      (a: SnmpTrapRefusalDevice, b: SnmpTrapRefusalDevice): number => {
        return (
          a.name.localeCompare(b.name, translator.language, {
            numeric: true,
            sensitivity: "base",
          }) || a.id.localeCompare(b.id)
        );
      },
    );
  };

  return (
    <ul
      className="divide-y divide-gray-100"
      data-testid={props.dataTestId || "snmp-trap-refusals"}
    >
      {props.refusals.map((refusal: SnmpTrapRefusal): ReactElement => {
        const headline: string = translator.translatePlural(
          SNMP_TRAP_REFUSAL_HEADLINE,
          refusal.count,
          {
            address: refusal.sourceAddress,
            reason: composedValue((sentence: Translator): string => {
              return sentence.translateTemplate(
                SNMP_TRAP_REFUSAL_REASONS[refusal.reason],
                { user: refusal.userName },
              );
            }),
          },
        );

        const devices: Array<SnmpTrapRefusalDevice> = devicesOf(refusal);

        return (
          <li
            key={`${refusal.sourceAddress}|${refusal.reason}|${refusal.userName}`}
            className="py-3 first:pt-0 last:pb-0"
            data-testid="snmp-trap-refusal"
          >
            <p className="text-sm font-medium text-gray-900 break-words">
              {headline}
            </p>
            {devices.length > 0 && <RefusalDevices devices={devices} />}
            {props.probeEngineId &&
            refusal.reason === SnmpTrapRefusalReason.UnknownEngineId ? (
              <div
                className="mt-1 space-y-1"
                data-testid="snmp-trap-refusal-engine-id-fix"
              >
                <p className="text-sm text-gray-600">
                  {translator.translateText(SNMP_TRAP_REFUSAL_ENGINE_ID_FIX)}
                </p>
                <SnmpEngineIdValue
                  engineId={props.probeEngineId}
                  dataTestId="snmp-trap-refusal-probe-engine-id"
                />
              </div>
            ) : (
              <p className="mt-1 text-sm text-gray-600">
                {translator.translateText(
                  SNMP_TRAP_REFUSAL_FIXES[refusal.reason],
                )}
              </p>
            )}
            <p className="mt-1 text-xs text-gray-500">
              {translator.translateTemplate(SNMP_TRAP_REFUSAL_WHEN, {
                time: OneUptimeDate.fromNow(
                  OneUptimeDate.fromString(refusal.lastSeenAt),
                ),
                first: OneUptimeDate.fromNow(
                  OneUptimeDate.fromString(refusal.firstSeenAt),
                ),
              })}
            </p>
          </li>
        );
      })}
    </ul>
  );
};

export default SnmpTrapRefusalList;
