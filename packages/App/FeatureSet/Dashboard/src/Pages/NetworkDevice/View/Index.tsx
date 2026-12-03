import PageComponentProps from "../../PageComponentProps";
import DeviceStatusHero from "../../../Components/NetworkDevice/DeviceStatusHero";
import DeviceInterfacesPreview from "../../../Components/NetworkDevice/DeviceInterfacesPreview";
import DeviceInventoryCard from "../../../Components/NetworkDevice/DeviceInventoryCard";
import DeviceMonitorLookupUtil, {
  DeviceMonitorContext,
  NO_UNTIED_MONITORS,
  UntiedMonitorsListing,
} from "../../../Components/NetworkDevice/DeviceMonitorLookupUtil";
import DeviceMonitorsCard from "../../../Components/NetworkDevice/DeviceMonitorsCard";
import DeviceVendorTemplateBanner from "../../../Components/NetworkDevice/DeviceVendorTemplateBanner";
import DeviceSnmpTrapRefusals from "../../../Components/NetworkDevice/DeviceSnmpTrapRefusals";
import SnmpEngineIdValue from "../../../Components/Probe/SnmpEngineIdValue";
import DeviceAttachmentCard from "../../../Components/NetworkDevice/DeviceAttachmentCard";
import DeviceDiagnosticsCard from "../../../Components/NetworkDevice/DeviceDiagnosticsCard";
import ResourceActivityCards from "../../../Components/ResourceActivity/ResourceActivityCards";
import { SecurityConnectionKind } from "Common/Types/SecurityCase/SecurityConnection";
import {
  DEVICE_NAME_SOURCE_FIELD_DESCRIPTION,
  DEVICE_NAME_SOURCE_FIELD_TITLE,
  getDeviceNameSourceLabel,
} from "../../../Components/NetworkDevice/DeviceNameSourceDisplay";
import EditInSettingsLink from "../../../Components/TelemetryResource/EditInSettingsLink";
import { RoleNameWithIcon } from "../../../Components/NetworkDevice/RoleIcon";
import { DEVICE_ROLE_FIELD_TITLE } from "../../../Components/NetworkDevice/DeviceRoleFormFields";
import { isDifferentText } from "../../../Components/NetworkDevice/DeviceDetailText";
import AssetFactValue from "../../../Components/Inventory/AssetFactValue";
import {
  isNativeAssetFactSource,
  isUndisputedSavedValue,
} from "../../../Components/Inventory/AssetFactSourceText";
import {
  NetworkDeviceEffectiveInput,
  NetworkDeviceEffectiveInputs,
  getNetworkDeviceEffectiveInputs,
} from "Common/Utils/NetworkDevice/NetworkDeviceAssetFacts";
import { PromiseVoidFunction } from "Common/Types/FunctionTypes";
import ObjectID from "Common/Types/ObjectID";
import Navigation from "Common/UI/Utils/Navigation";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import NetworkDevice from "Common/Models/DatabaseModels/NetworkDevice";
import NetworkDeviceDiagnostic from "Common/Models/DatabaseModels/NetworkDeviceDiagnostic";
import Label from "Common/Models/DatabaseModels/Label";
import CardModelDetail from "Common/UI/Components/ModelDetail/CardModelDetail";
import FieldType from "Common/UI/Components/Types/FieldType";
import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import LabelsElement from "Common/UI/Components/Label/Labels";
import API from "Common/UI/Utils/API/API";
import PermissionGate, { ModelAction } from "Common/UI/Utils/PermissionGate";
import React, {
  Fragment,
  FunctionComponent,
  lazy,
  ReactElement,
  Suspense,
  useEffect,
  useState,
} from "react";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import TableEmptyValue from "Common/UI/Components/Table/TableEmptyValue";

/*
 * What Security Events found about the record downloads when its card
 * draws (#12636), as a monitor's does (#12616): the card's API reads the
 * setup model, which brings the detection rule library with it.
 */
const ResourceSecurityCard: React.LazyExoticComponent<
  typeof import("../../../Components/SecurityConnections/ResourceSecurityCard").default
> = lazy(() => {
  return import("../../../Components/SecurityConnections/ResourceSecurityCard");
});

/*
 * Device Overview — the "is it OK, and what is it?" page. Health hero on
 * top, its open incidents and alerts, and whether it can be reached right
 * now (Connectivity: round-trip time, packet loss, Ping and Traceroute);
 * then identity and inventory, an interfaces digest, and the monitors
 * watching the device. Deep data lives on its own sub-pages (Interfaces,
 * Metrics, Traffic, Monitors), and SNMP credentials live in Settings.
 *
 * The device's details are read here and edited in one place: the Device
 * Settings card on its Settings page, which the "Edit in Settings" link
 * opens. Its name, description, address and site used to be edited here
 * too, in a wizard of their own.
 */
/*
 * One of the device's own details - its DNS name, MAC address, SNMP system
 * name or description - as it stands: the value saved on it or read by its
 * poll, or what discovery read when it has none, with where it came from
 * (OneUptime issue #5185).
 */
type EffectiveDetailKey = "dnsName" | "macAddress" | "sysName" | "sysDescr";

function effectiveDetail(
  item: NetworkDevice,
  key: EffectiveDetailKey,
): NetworkDeviceEffectiveInput {
  const inputs: NetworkDeviceEffectiveInputs =
    getNetworkDeviceEffectiveInputs(item);

  return inputs[key];
}

function effectiveDetailElement(
  item: NetworkDevice,
  key: EffectiveDetailKey,
): ReactElement {
  const detail: NetworkDeviceEffectiveInput = effectiveDetail(item, key);

  if (!detail.value) {
    return <TableEmptyValue />;
  }

  return (
    <AssetFactValue
      value={detail.value}
      source={detail.source}
      /*
       * What the device's own SNMP poll read, and what is saved on it, is
       * what this page shows by default - its Name and Hostname say nothing
       * either. A saved value discovery reads differently says so, above
       * what discovery read.
       */
      hideSource={
        isNativeAssetFactSource(detail.source) ||
        isUndisputedSavedValue(
          detail.source,
          Boolean(detail.discoveredDifferent),
        )
      }
      discoveredDifferent={detail.discoveredDifferent}
      testId={`network-device-details-${key}`}
    />
  );
}

const NetworkDeviceView: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const translator: Translator = useTranslator();
  const modelId: ObjectID = Navigation.getLastParamAsObjectID();

  /*
   * Refresh on the Inventory card reads the device again: once it is
   * answered, the hero and the details card read it again too, so the
   * whole page shows the new reading - not the Inventory card alone.
   */
  const [readAgainCount, setReadAgainCount] = useState<number>(0);
  const [monitors, setMonitors] = useState<Array<Monitor>>([]);
  const [isMonitorBacked, setIsMonitorBacked] = useState<boolean>(false);
  const [isMonitorsLoading, setIsMonitorsLoading] = useState<boolean>(true);
  const [monitorsError, setMonitorsError] = useState<string>("");

  /*
   * Hidden, not disabled, like the topology view's gates: PermissionGate
   * answers "not allowed, nothing honest to say" while the permission
   * snapshot is still in flight, and disabled buttons would accuse a
   * permitted operator of lacking a permission they hold. Only the Ping /
   * Traceroute buttons are behind it; the card's read-only latency trend
   * and latest check show for everyone who can see the device.
   */
  const canRunDiagnostics: boolean = PermissionGate.check(
    new NetworkDeviceDiagnostic(),
    ModelAction.Create,
  ).isAllowed;

  // The same for the Monitors card's "Monitor web UI".
  const canCreateMonitor: boolean = PermissionGate.check(
    new Monitor(),
    ModelAction.Create,
  ).isAllowed;

  /*
   * Bumped when a monitor is added to the device or taken off it, to read
   * its monitors again.
   */
  const [monitorsReadCount, setMonitorsReadCount] = useState<number>(0);
  // The monitors only a person's tie lists on the card (issue #9676).
  const [removableMonitorIds, setRemovableMonitorIds] = useState<Set<string>>(
    new Set<string>(),
  );
  // The monitors on its address tied to no device (issue #9903).
  const [untiedMonitors, setUntiedMonitors] =
    useState<UntiedMonitorsListing>(NO_UNTIED_MONITORS);

  const readMonitorsAgain: () => void = (): void => {
    setMonitorsReadCount((count: number): number => {
      return count + 1;
    });
  };

  useEffect(() => {
    const fetchMonitors: PromiseVoidFunction = async (): Promise<void> => {
      try {
        const context: DeviceMonitorContext =
          await DeviceMonitorLookupUtil.getDeviceMonitorContext(modelId);
        setMonitors(context.monitors);
        setIsMonitorBacked(context.isMonitorBacked);
        setRemovableMonitorIds(context.removableMonitorIds);
        setUntiedMonitors(context.untiedMonitors);
      } catch (err) {
        setMonitorsError(API.getFriendlyMessage(err));
      }

      setIsMonitorsLoading(false);
    };

    fetchMonitors().catch((err: Error) => {
      setMonitorsError(API.getFriendlyMessage(err));
      setIsMonitorsLoading(false);
    });
  }, [monitorsReadCount]);

  return (
    <Fragment>
      {/*
       * The device's health first: it is what the page is opened for. The
       * offer of its vendor's health checks, while it would add any, comes
       * after it rather than above it on every visit.
       */}
      <DeviceStatusHero modelId={modelId} refreshKey={readAgainCount} />
      <DeviceVendorTemplateBanner modelId={modelId} />
      <DeviceSnmpTrapRefusals modelId={modelId} />
      {/*
       * The device's open incidents and alerts (issue #5341): the ones linked
       * to it by a person, by the monitors that report on it, or by
       * OneUptime AI, as every resource's overview counts them. A
       * maintenance window holds the device's monitors, not the device, so
       * there is no maintenance card.
       */}
      <ResourceActivityCards
        modelId={modelId}
        resourceQueryKey="networkDevices"
        incidentsRoute={RouteUtil.populateRouteParams(
          RouteMap[PageMap.NETWORK_DEVICE_VIEW_INCIDENTS] as Route,
          { modelId: modelId },
        )}
        alertsRoute={RouteUtil.populateRouteParams(
          RouteMap[PageMap.NETWORK_DEVICE_VIEW_ALERTS] as Route,
          { modelId: modelId },
        )}
      />
      {/*
       * Whether it can be reached right now, and how well (issue #12546):
       * its round-trip time and packet loss this past hour, the latest ping
       * or traceroute, and the buttons that run one. It sat under the
       * details, the interfaces and what the device is connected to - three
       * cards down, past the fold, for the check people open a device page
       * to run.
       */}
      <DeviceDiagnosticsCard
        modelId={modelId}
        canRunDiagnostics={canRunDiagnostics}
      />
      <CardModelDetail<NetworkDevice>
        name="Network Device Details"
        cardProps={{
          title: "Device Details",
          description:
            "What this device is called, where it is, and the address its probe reaches it at.",
          buttons: [
            <EditInSettingsLink
              key="edit-in-settings"
              to={RouteUtil.populateRouteParams(
                RouteMap[PageMap.NETWORK_DEVICE_VIEW_SETTINGS] as Route,
                { modelId: modelId },
              )}
            />,
          ],
        }}
        modelDetailProps={{
          modelType: NetworkDevice,
          id: "network-device-details",
          modelId: modelId,
          refresher: readAgainCount % 2 === 1,
          /*
           * The name discovery gave the device: the Name Source row below is
           * shown only while the device is still called exactly that. And
           * what discovery read about the device, with when its own poll
           * last did and whether its MAC was learned, so each detail below
           * says where it came from (issue #5185).
           */
          selectMoreFields: {
            discoveredName: true,
            discoveredDetails: true,
            lastSnmpSeenAt: true,
            isMacAddressLearned: true,
          },
          fields: [
            {
              field: {
                name: true,
              },
              title: "Name",
              fieldType: FieldType.Text,
            },
            /*
             * Where the name came from, while a discovery scan's name is
             * still the device's name (OneUptime issue #4518). A later scan
             * that finds a better name renames such a device, and a device
             * that can rename itself has to say so before it does. Hidden for
             * a device a person named, one made by hand, and one imported
             * before #4518 - which is most of them.
             */
            {
              field: {
                discoveredNameSource: true,
              },
              title: DEVICE_NAME_SOURCE_FIELD_TITLE,
              description: DEVICE_NAME_SOURCE_FIELD_DESCRIPTION,
              fieldType: FieldType.Element,
              showIf: (item: NetworkDevice): boolean => {
                return Boolean(getDeviceNameSourceLabel(item));
              },
              getElement: (item: NetworkDevice): ReactElement => {
                return (
                  <span>
                    {translator.translateText(
                      getDeviceNameSourceLabel(item) || "",
                    )}
                  </span>
                );
              },
            },
            {
              field: {
                hostname: true,
              },
              title: "Hostname",
              fieldType: FieldType.Text,
            },
            /*
             * Read-only, and deliberately not in the edit form above (issue
             * #3678). It is a record of the name DNS gave the device — set by
             * discovery import from the PTR record, or kept from the old name
             * when the name was shortened — so the one place it is shown is
             * next to the address it describes. A device with none shows the
             * reverse-DNS name a discovery scan found for its address, said
             * as such (issue #5185). Hidden when neither has one: most
             * hand-made devices never have one.
             */
            {
              field: {
                dnsName: true,
              },
              title: "DNS Name",
              fieldType: FieldType.Element,
              getElement: (item: NetworkDevice): ReactElement => {
                return effectiveDetailElement(item, "dnsName");
              },
              showIf: (item: NetworkDevice): boolean => {
                return Boolean(effectiveDetail(item, "dnsName").value);
              },
            },
            /*
             * Typed, or learned from a router's ARP table - which router, and
             * when, said under it; and a typed MAC the ARP table contradicts
             * is shown with what the table says (issue #5185).
             */
            {
              field: {
                macAddress: true,
              },
              title: "MAC Address",
              fieldType: FieldType.Element,
              getElement: (item: NetworkDevice): ReactElement => {
                return effectiveDetailElement(item, "macAddress");
              },
              showIf: (item: NetworkDevice): boolean => {
                return Boolean(effectiveDetail(item, "macAddress").value);
              },
            },
            {
              field: {
                description: true,
              },
              title: "Description",
              fieldType: FieldType.Text,
              showIf: (item: NetworkDevice): boolean => {
                return Boolean(item.description);
              },
            },
            /*
             * What the device is, with the icon the map draws it with
             * (#12555), when a role is given to it. A device whose role SNMP
             * works out has no row: its Settings say so, and the map shows
             * what was worked out.
             */
            {
              field: {
                networkDeviceRole: {
                  name: true,
                  topologyIcon: true,
                },
              },
              title: DEVICE_ROLE_FIELD_TITLE,
              fieldType: FieldType.Element,
              showIf: (item: NetworkDevice): boolean => {
                return Boolean(item.networkDeviceRole?.name);
              },
              getElement: (item: NetworkDevice): ReactElement => {
                return (
                  <RoleNameWithIcon
                    name={item.networkDeviceRole?.name || ""}
                    icon={item.networkDeviceRole?.topologyIcon}
                  />
                );
              },
            },
            {
              field: {
                site: {
                  name: true,
                },
              },
              title: "Site",
              fieldType: FieldType.Element,
              getElement: (item: NetworkDevice): ReactElement => {
                if (!item.site?.name) {
                  return (
                    <span className="text-gray-500">
                      {translator.translateText("No site assigned")}
                    </span>
                  );
                }
                return <span>{item.site.name}</span>;
              },
            },
            /*
             * The device's SNMP system name and description: what its poll
             * read, or what a discovery scan read at its address when its
             * poll has not (issue #5185), with which.
             */
            {
              field: {
                sysName: true,
              },
              title: "System Name (sysName)",
              fieldType: FieldType.Element,
              getElement: (item: NetworkDevice): ReactElement => {
                return effectiveDetailElement(item, "sysName");
              },
              /*
               * Only when it says something the Name does not: a device
               * named after its SNMP name showed the same word twice.
               */
              showIf: (item: NetworkDevice): boolean => {
                return isDifferentText(
                  effectiveDetail(item, "sysName").value,
                  item.name,
                );
              },
            },
            {
              field: {
                sysDescr: true,
              },
              title: "System Description (sysDescr)",
              fieldType: FieldType.Element,
              getElement: (item: NetworkDevice): ReactElement => {
                return effectiveDetailElement(item, "sysDescr");
              },
              /*
               * Only when it differs from the Description: a discovery import
               * fills the description from it, so the two used to stand one
               * under the other, word for word.
               */
              showIf: (item: NetworkDevice): boolean => {
                return isDifferentText(
                  effectiveDetail(item, "sysDescr").value,
                  item.description,
                );
              },
            },
            /*
             * The engine its agent answered its last poll as (#11172): what
             * its SNMPv3 traps are sent as, which tells them apart from
             * those of devices that share its address. An SNMPv3 poll
             * learns it; since #11405 a v1 or v2c poll reads it too, over
             * the device's community or by SNMPv3 discovery. Hidden until
             * a poll reads one.
             */
            {
              field: {
                snmpEngineId: true,
              },
              title: "SNMPv3 Engine ID",
              description:
                "Read by its polls, over any SNMP version. It tells this device's SNMPv3 traps apart from those of devices that send from the same address.",
              fieldType: FieldType.Element,
              showIf: (item: NetworkDevice): boolean => {
                return Boolean(item.snmpEngineId);
              },
              getElement: (item: NetworkDevice): ReactElement => {
                return (
                  <SnmpEngineIdValue
                    engineId={item.snmpEngineId || ""}
                    dataTestId="network-device-details-snmpEngineId"
                  />
                );
              },
            },
            {
              field: {
                labels: {
                  name: true,
                  color: true,
                },
              },
              title: "Labels",
              fieldType: FieldType.Element,
              getElement: (item: NetworkDevice): ReactElement => {
                return (
                  <LabelsElement labels={item["labels"] as Array<Label>} />
                );
              },
              showIf: (item: NetworkDevice): boolean => {
                const labels: Array<Label> | undefined =
                  (item.labels as Array<Label> | undefined) ?? undefined;
                return Array.isArray(labels) && labels.length > 0;
              },
            },
            /*
             * The device's own ID, and who created it and last modified
             * it, on the line its details end with (#10290).
             */
            {
              field: { _id: true },
              title: "ID",
              fieldType: FieldType.ObjectID,
            },
          ],
        }}
      />
      <DeviceInterfacesPreview modelId={modelId} />
      <DeviceAttachmentCard modelId={modelId} />
      <DeviceInventoryCard
        modelId={modelId}
        onRead={() => {
          setReadAgainCount((count: number): number => {
            return count + 1;
          });
        }}
      />
      <DeviceMonitorsCard
        monitors={monitors}
        isLoading={isMonitorsLoading}
        error={monitorsError}
        networkDeviceId={modelId.toString()}
        isMonitorBacked={isMonitorBacked}
        canCreateMonitor={canCreateMonitor}
        onMonitorAdded={readMonitorsAgain}
        removableMonitorIds={removableMonitorIds}
        onMonitorRemoved={readMonitorsAgain}
        untiedMonitors={untiedMonitors}
      />
      {/*
       * What Security Events found about it this week - firewall and
       * syslog events name a device by its name or its addresses - for
       * whoever may read it (Components/SecurityConnections).
       */}
      <Suspense fallback={<></>}>
        <ResourceSecurityCard
          kind={SecurityConnectionKind.NetworkDevice}
          modelId={modelId}
        />
      </Suspense>
    </Fragment>
  );
};

export default NetworkDeviceView;
