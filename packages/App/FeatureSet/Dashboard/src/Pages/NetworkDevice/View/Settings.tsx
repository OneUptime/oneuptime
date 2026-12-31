import PageComponentProps from "../../PageComponentProps";
import ObjectID from "Common/Types/ObjectID";
import SnmpOid from "Common/Types/Monitor/SnmpMonitor/SnmpOid";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import { CustomElementProps } from "Common/UI/Components/Forms/Types/Field";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import Navigation from "Common/UI/Utils/Navigation";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import NetworkDevice from "Common/Models/DatabaseModels/NetworkDevice";
import NetworkDeviceOidTemplate from "Common/Models/DatabaseModels/NetworkDeviceOidTemplate";
import NetworkSite from "Common/Models/DatabaseModels/NetworkSite";
import Label from "Common/Models/DatabaseModels/Label";
import LabelsElement from "Common/UI/Components/Label/Labels";
import getLabelsFormField from "../../../Utils/Form/LabelsFormField";
import SnmpOidListUtil from "Common/Types/Monitor/SnmpMonitor/SnmpOidListUtil";
import {
  HOSTNAME_FIELD_DESCRIPTION,
  MONITORING_METHOD_FIELD_DESCRIPTION,
  MONITORING_METHOD_OPTIONS,
  MONITOR_BINDING_FIELD_DESCRIPTION,
  MONITOR_BINDING_FIELD_PLACEHOLDER,
  PROBE_FIELD_DESCRIPTION,
  SNMP_STEP_DESCRIPTION,
  isMonitorBackedDevice,
  isProbePolledDevice,
} from "../../../Components/NetworkDevice/MonitoringMethodFormFields";
import NetworkSnmpCredentialProfile from "Common/Models/DatabaseModels/NetworkSnmpCredentialProfile";
import { NetworkDeviceMonitoringMethodUtil } from "Common/Types/NetworkDevice/NetworkDeviceMonitoringMethod";
import {
  DEVICE_ROLE_DROPDOWN_MODAL,
  DEVICE_ROLE_FIELD_DESCRIPTION,
  DEVICE_ROLE_FIELD_PLACEHOLDER,
  DEVICE_ROLE_FIELD_TITLE,
  getDeviceRoleSettingsLink,
} from "../../../Components/NetworkDevice/DeviceRoleFormFields";
import CardModelDetail from "Common/UI/Components/ModelDetail/CardModelDetail";
import { ModelField } from "Common/UI/Components/Forms/ModelForm";
import FieldType from "Common/UI/Components/Types/FieldType";
import ArchiveResourceCard from "../../../Components/TelemetryResource/ArchiveResourceCard";
import DeviceHealthOidsFormField from "../../../Components/NetworkDevice/DeviceHealthOidsFormField";
import DeviceSnmpPort from "../../../Components/NetworkDevice/DeviceSnmpPort";
import SnmpTableEditor from "../../../Components/NetworkDevice/SnmpTableEditor";
import { RoleNameWithIcon } from "../../../Components/NetworkDevice/RoleIcon";
import { SnmpTableDefinition } from "Common/Types/Monitor/SnmpMonitor/SnmpTable";
import SnmpTableListUtil, {
  MAX_DEVICE_SPECIFIC_TABLES,
} from "Common/Types/Monitor/SnmpMonitor/SnmpTableListUtil";
import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import { getNetworkDeviceSnmpFormFields } from "../SnmpConfigFormFields";
import { getDevicePollingFormFields } from "../DevicePollingFormFields";
import { getMacAddressFormField } from "../MacAddressFormField";
import { getOtherAddressesFormField } from "../OtherAddressesFormField";
import ProbeUtil from "../../../Utils/Probe";
import {
  ADD_PROBE_LINK_TEXT,
  getGroupedProbeDropdownOptions,
} from "../../../Components/NetworkDevice/ProbeOptions";
import useRefreshProbesOnFocus from "../../../Components/NetworkDevice/useRefreshProbesOnFocus";
import {
  NetworkQuickAction,
  getNetworkQuickActionRoute,
} from "../../../Components/Network/NetworkQuickActions";
import { BILLING_ENABLED } from "Common/UI/Config";
import Probe from "Common/Models/DatabaseModels/Probe";
import ProbeElement from "Common/UI/Components/Probe/Probe";
import ListResult from "Common/Types/BaseDatabase/ListResult";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "Common/UI/Utils/Project";
import API from "Common/UI/Utils/API/API";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import { PromiseVoidFunction } from "Common/Types/FunctionTypes";
import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";

/*
 * The "Ping only" checkbox on the SNMP step is not a column: it empties the
 * credential fields in the form on the way to a save. Kept out of the device
 * payload through overrideFieldKey, and ignored by the server.
 */
export const PING_ONLY_FIELD_KEY: string = "pingOnly";

const PING_ONLY_CLEARED_COLUMNS: Array<string> = [
  "snmpCommunityString",
  "snmpV3Username",
  "snmpV3AuthKey",
  "snmpV3PrivKey",
];

function isPingOnly(values: FormValues<NetworkDevice>): boolean {
  return Boolean(
    (values as unknown as Record<string, unknown>)[PING_ONLY_FIELD_KEY],
  );
}

/*
 * A device that is only pinged has no SNMP settings of its own: none is asked
 * for, and one that is stored is removed, also for someone who may change the
 * credentials and not read them.
 */
function withoutOnPingOnly(
  field: ModelField<NetworkDevice>,
): ModelField<NetworkDevice> {
  return {
    ...field,
    showIf: (values: FormValues<NetworkDevice>): boolean => {
      return !isPingOnly(values) && (!field.showIf || field.showIf(values));
    },
    ...(PING_ONLY_CLEARED_COLUMNS.includes(Object.keys(field.field || {})[0]!)
      ? { doesBlankRemoveStoredValue: isPingOnly }
      : {}),
  };
}

const NetworkDeviceSettings: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const translator: Translator = useTranslator();
  const modelId: ObjectID = Navigation.getLastParamAsObjectID(1);

  /*
   * The probe list is fetched rather than pulled in through a dropdownModal:
   * global probes are not project rows and only come back from the dedicated
   * /probe/global-probes endpoint, which ProbeUtil merges in. A plain model
   * dropdown would silently offer an empty list on any install whose probes
   * are all global.
   */
  const [probes, setProbes] = useState<Array<Probe>>([]);

  // Back from the "Add a probe" tab: the new probe is in the list at once.
  useRefreshProbesOnFocus(setProbes);

  /*
   * The project's OID Collection Templates, WITH their OID lists.
   *
   * For the EDIT FORM, and only for it. The editor has to show the OIDs of
   * the template the form currently has SELECTED, which is not necessarily
   * the one the device is saved with — the operator picks a different
   * template in the dropdown and expects to see what it would contribute
   * before saving — and no query on this device can answer for a template it
   * is not linked to yet.
   *
   * Nothing else here needs it. The dropdown fetches and searches its own
   * options server-side (an entity-backed `dropdownModal` renders an
   * EntityDropdown), and the read-only Health OIDs row below reads the saved
   * template's OIDs straight through the device's own `oidTemplate`
   * relation, which `oids` permits (canReadOnRelationQuery on the column).
   */
  const [oidTemplates, setOidTemplates] = useState<
    Array<NetworkDeviceOidTemplate>
  >([]);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<string>("");
  /*
   * Whether this device is a bound-monitor override. The polling card below
   * asks for a probe, an interval and a polling toggle, none of which mean
   * anything for a device nothing polls — so it hides those for a Monitor
   * device and shows a sentence instead. Refreshed after the Device Settings
   * card saves, because that is where the method is changed.
   */
  const [isDeviceMonitorBacked, setIsDeviceMonitorBacked] =
    useState<boolean>(false);
  /*
   * Toggled after the Device Settings card saves. Changing the monitoring
   * method makes the server rewrite isPollingEnabled, which the polling card
   * shows - and that card has no other reason to look again.
   */
  const [pollingCardRefresher, setPollingCardRefresher] =
    useState<boolean>(false);

  const fetchMonitoringMethod: PromiseVoidFunction =
    async (): Promise<void> => {
      try {
        const device: NetworkDevice | null =
          await ModelAPI.getItem<NetworkDevice>({
            modelType: NetworkDevice,
            id: modelId,
            select: {
              monitoringMethod: true,
            },
          });

        setIsDeviceMonitorBacked(
          NetworkDeviceMonitoringMethodUtil.isMonitorBacked(
            device?.monitoringMethod,
          ),
        );
      } catch {
        // Non-fatal: the polling card simply keeps its full form.
      }
    };

  /*
   * Deliberately swallows its own errors instead of failing the page.
   *
   * A reader with ReadNetworkDevice but no ReadNetworkDeviceOidTemplate gets
   * a 401 here, and this list is an enrichment for the editor — losing it
   * costs the selected template's OID bodies, not the ability to see or edit
   * the device's polling settings. The editor is told which of the two it
   * got (areTemplateOidsResolved) so an unloadable template reads as
   * incomplete rather than as empty.
   */
  const fetchOidTemplates: PromiseVoidFunction = async (): Promise<void> => {
    try {
      const listResult: ListResult<NetworkDeviceOidTemplate> =
        await ModelAPI.getList<NetworkDeviceOidTemplate>({
          modelType: NetworkDeviceOidTemplate,
          query: {
            projectId: ProjectUtil.getCurrentProjectId()!,
          },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: {
            _id: true,
            name: true,
            oids: true,
          },
          sort: {},
        });

      setOidTemplates(listResult.data);
    } catch {
      setOidTemplates([]);
    }
  };

  /*
   * Both fetches gate the loader. The probe list must — it becomes the Probe
   * dropdown's options — and the template list rides along on purpose: the
   * cards do not mount until this resolves, so the closure the Health OIDs
   * editor is built from never captures a half-loaded list.
   */
  const fetchPageData: PromiseVoidFunction = async (): Promise<void> => {
    setIsLoading(true);
    try {
      const [fetchedProbes]: [Array<Probe>, void, void] = await Promise.all([
        ProbeUtil.getAllProbes(),
        fetchOidTemplates(),
        fetchMonitoringMethod(),
      ]);

      setProbes(fetchedProbes);
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    }
    setIsLoading(false);
  };

  useEffect(() => {
    fetchPageData().catch((err: Error) => {
      setError(API.getFriendlyMessage(err));
    });
  }, []);

  type FindOidTemplateFunction = (
    templateId: string | undefined,
  ) => NetworkDeviceOidTemplate | undefined;

  const findOidTemplate: FindOidTemplateFunction = (
    templateId: string | undefined,
  ): NetworkDeviceOidTemplate | undefined => {
    if (!templateId) {
      return undefined;
    }

    return oidTemplates.find((template: NetworkDeviceOidTemplate): boolean => {
      return template._id?.toString() === templateId;
    });
  };

  type GetSelectedOidTemplateIdFunction = (
    values: FormValues<NetworkDevice>,
  ) => string | undefined;

  /*
   * The template the FORM currently has selected, which is not necessarily
   * the one the device was saved with — ModelForm reduces an entity relation
   * to its id, and EntityDropdown hands back an id (or null on clear), so
   * both shapes arrive here as something with a toString().
   */
  const getSelectedOidTemplateId: GetSelectedOidTemplateIdFunction = (
    values: FormValues<NetworkDevice>,
  ): string | undefined => {
    const selected: unknown = values.oidTemplate;

    if (!selected) {
      return undefined;
    }

    return String(selected);
  };

  if (isLoading) {
    return <PageSkeleton />;
  }

  if (error) {
    return <ErrorMessage message={error} />;
  }

  return (
    <Fragment>
      <CardModelDetail<NetworkDevice>
        name="Device Settings"
        cardProps={{
          title: "Device Settings",
          description:
            "Identity, monitoring method and SNMP credentials. Without credentials the device is only pinged.",
        }}
        isEditable={true}
        editButtonText="Edit Settings"
        onSaveSuccess={() => {
          setPollingCardRefresher((prev: boolean) => {
            return !prev;
          });
          fetchMonitoringMethod().catch(() => {
            // handled inside.
          });
        }}
        /*
         * What the device is, where it is, and how it is watched: one step
         * of seven fields before. Device Details and Address are the
         * Overview card's own steps, so a field sits under the same step
         * name on both cards. Monitoring comes last, right before the SNMP
         * step its method shows or hides - never on that step itself.
         */
        formSteps={[
          {
            title: "Device Details",
            id: "device-details",
          },
          {
            title: "Address",
            id: "address",
          },
          {
            title: "Monitoring",
            id: "monitoring",
          },
          {
            /*
             * Optional for a probe-polled device (it is pinged either way)
             * and absent for a bound-monitor override: nothing polls that,
             * so a community string has nothing to be used for.
             */
            title: "SNMP Credentials",
            id: "snmp",
            showIf: isProbePolledDevice,
          },
        ]}
        formFields={[
          {
            field: {
              name: true,
            },
            title: "Name",
            stepId: "device-details",
            fieldType: FormFieldSchemaType.Text,
            required: true,
            placeholder: "core-switch-01",
          },
          {
            field: {
              monitoringMethod: true,
            },
            title: "Monitoring Method",
            stepId: "monitoring",
            description: MONITORING_METHOD_FIELD_DESCRIPTION,
            fieldType: FormFieldSchemaType.Dropdown,
            dropdownOptions: MONITORING_METHOD_OPTIONS,
            required: true,
            placeholder: "Monitoring method",
          },
          {
            field: {
              monitor: true,
            },
            title: "Monitor",
            stepId: "monitoring",
            showIf: isMonitorBackedDevice,
            description: MONITOR_BINDING_FIELD_DESCRIPTION,
            fieldType: FormFieldSchemaType.Dropdown,
            dropdownModal: {
              type: Monitor,
              labelField: "name",
              valueField: "_id",
            },
            // Optional here, on the create form and in every other path.
            required: false,
            placeholder: MONITOR_BINDING_FIELD_PLACEHOLDER,
          },
          {
            field: {
              networkDeviceRole: true,
            },
            title: DEVICE_ROLE_FIELD_TITLE,
            stepId: "device-details",
            description: DEVICE_ROLE_FIELD_DESCRIPTION,
            fieldType: FormFieldSchemaType.Dropdown,
            dropdownModal: DEVICE_ROLE_DROPDOWN_MODAL,
            sideLink: getDeviceRoleSettingsLink(),
            required: false,
            placeholder: DEVICE_ROLE_FIELD_PLACEHOLDER,
          },
          {
            field: {
              description: true,
            },
            title: "Description",
            stepId: "device-details",
            fieldType: FormFieldSchemaType.LongText,
            required: false,
            placeholder: "Core switch in the US East datacenter",
          },
          /*
           * The site and the labels are edited here too, now that this is
           * the one place a device's details are edited: the Overview's
           * Device Details card is read-only, with a link here. The labels
           * fold under Advanced, last on the step.
           */
          {
            field: {
              site: true,
            },
            title: "Site",
            stepId: "device-details",
            description:
              "The network site this device belongs to. Site health rolls up from its devices.",
            fieldType: FormFieldSchemaType.Dropdown,
            dropdownModal: {
              type: NetworkSite,
              labelField: "name",
              valueField: "_id",
            },
            required: false,
            placeholder: "Select Site",
          },
          getLabelsFormField<NetworkDevice>({
            stepId: "device-details",
          }),
          {
            field: {
              hostname: true,
            },
            title: "Hostname",
            stepId: "address",
            fieldType: FormFieldSchemaType.Text,
            required: true,
            placeholder: "10.0.0.1 or switch-01.example.com",
            description: HOSTNAME_FIELD_DESCRIPTION,
          },
          /*
           * Editable here as well as on create: a MAC learned from a
           * router's ARP table lands in this column, and this is where an
           * operator corrects one the router got wrong or types one no
           * router will ever learn.
           */
          getMacAddressFormField({ stepId: "address" }),
          /*
           * The addresses besides the hostname that the device's flow
           * records, traps and syslog come from. The Traffic page's "It is
           * one of my devices" adds to it as well.
           */
          getOtherAddressesFormField({ stepId: "address" }),
          {
            field: {
              snmpCredentialProfile: true,
            },
            title: "SNMP Credential Profile",
            stepId: "snmp",
            sectionTitle: "SNMP",
            sectionDescription: SNMP_STEP_DESCRIPTION,
            description:
              "A saved set of credentials. The device's own credentials below win; its site can carry a default.",
            sideLink: {
              text: "Manage credential profiles",
              url: RouteUtil.populateRouteParams(
                RouteMap[
                  PageMap.NETWORK_DEVICE_SETTINGS_SNMP_CREDENTIAL_PROFILES
                ] as Route,
              ),
              openLinkInNewTab: true,
            },
            fieldType: FormFieldSchemaType.Dropdown,
            dropdownModal: {
              type: NetworkSnmpCredentialProfile,
              labelField: "name",
              valueField: "_id",
            },
            required: false,
            placeholder: "No profile — use the credentials below",
          },
          {
            /*
             * Not a column. "Ping only" is the clear way OFF SNMP: a v3 device
             * cannot otherwise be made ping-only without knowing that the
             * username is what the probe keys on. Ticking it takes the
             * credentials out of the form, so the save removes them and the
             * next poll pings without walking.
             */
            overrideField: {
              [PING_ONLY_FIELD_KEY]: true,
            },
            overrideFieldKey: PING_ONLY_FIELD_KEY,
            showEvenIfPermissionDoesNotExist: true,
            title: "Ping only — clear this device's own SNMP credentials",
            stepId: "snmp",
            description:
              "Removes this device's own community string and v3 username. It is still pinged.",
            fieldType: FormFieldSchemaType.Checkbox,
            required: false,
            onChange: (
              value: unknown,
              currentFormValues: FormValues<NetworkDevice>,
              setNewFormValues: (
                currentFormValues: FormValues<NetworkDevice>,
              ) => void,
            ): void => {
              if (!value) {
                return;
              }

              const nextValues: Record<string, unknown> = {
                ...currentFormValues,
              };

              for (const column of PING_ONLY_CLEARED_COLUMNS) {
                nextValues[column] = null;
              }

              setNewFormValues(nextValues as FormValues<NetworkDevice>);
            },
          } as ModelField<NetworkDevice>,
          ...getNetworkDeviceSnmpFormFields({ stepId: "snmp" }).map(
            withoutOnPingOnly,
          ),
        ]}
        modelDetailProps={{
          modelType: NetworkDevice,
          id: "network-device-settings",
          modelId: modelId,
          selectMoreFields: {
            snmpCredentialProfileId: true,
          },
          fields: [
            {
              field: {
                name: true,
              },
              title: "Name",
              fieldType: FieldType.Text,
            },
            {
              field: {
                description: true,
              },
              title: "Description",
              fieldType: FieldType.Text,
              // Hidden while empty, like the Overview's Description row.
              showIf: (item: NetworkDevice): boolean => {
                return Boolean(item.description);
              },
            },
            {
              field: {
                site: {
                  name: true,
                  snmpCredentialProfileId: true,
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
            {
              field: {
                hostname: true,
              },
              title: "Hostname",
              fieldType: FieldType.Text,
            },
            {
              field: {
                macAddress: true,
              },
              title: "MAC Address",
              fieldType: FieldType.Text,
              /*
               * Hidden while empty, like the Overview's Description row:
               * most devices are walked over SNMP and never need one, and
               * a blank "MAC Address" row on every switch would read as
               * something missing rather than something optional.
               */
              showIf: (item: NetworkDevice): boolean => {
                return Boolean(item.macAddress);
              },
            },
            {
              field: {
                otherAddresses: true,
              },
              title: "Other Addresses",
              fieldType: FieldType.Text,
              // Hidden while empty, like the MAC Address row above.
              showIf: (item: NetworkDevice): boolean => {
                return Boolean(item.otherAddresses);
              },
            },
            {
              field: {
                monitoringMethod: true,
              },
              title: "Monitoring Method",
              fieldType: FieldType.Element,
              getElement: (item: NetworkDevice): ReactElement => {
                return (
                  <span>
                    {NetworkDeviceMonitoringMethodUtil.isMonitorBacked(
                      item.monitoringMethod,
                    )
                      ? translator.translateText(
                          "Bound monitor — the bound monitor's status is this device's status",
                        )
                      : translator.translateText(
                          "Probe — pinged by the assigned probe; walked over SNMP when credentials are set",
                        )}
                  </span>
                );
              },
            },
            {
              field: {
                snmpCredentialProfile: {
                  name: true,
                },
              },
              title: "SNMP Credential Profile",
              fieldType: FieldType.Element,
              getElement: (item: NetworkDevice): ReactElement => {
                if (!item.snmpCredentialProfile?.name) {
                  return (
                    <span className="text-sm text-gray-500">
                      {translator.translateText(
                        "None — this device's own credentials, or its site's profile",
                      )}
                    </span>
                  );
                }
                return <span>{item.snmpCredentialProfile.name}</span>;
              },
            },
            {
              field: {
                snmpPort: true,
              },
              title: "SNMP Port",
              fieldType: FieldType.Element,
              getElement: (item: NetworkDevice): ReactElement => {
                return (
                  <DeviceSnmpPort
                    port={item.snmpPort}
                    credentialProfileId={
                      item.snmpCredentialProfileId ||
                      item.site?.snmpCredentialProfileId
                    }
                  />
                );
              },
            },
            {
              /*
               * Only on a device polled in a context of its own - a Brocade
               * logical switch's "VF:128": which logical switch this is.
               */
              field: {
                snmpV3ContextName: true,
              },
              title: "SNMP v3 Context",
              fieldType: FieldType.Text,
              showIf: (item: NetworkDevice): boolean => {
                return Boolean(item.snmpV3ContextName?.trim());
              },
            },
            {
              field: {
                monitor: {
                  name: true,
                },
              },
              title: "Monitor",
              fieldType: FieldType.Text,
              /*
               * Shown when a monitor is bound, or when the device is on the
               * bound-monitor override (where an empty row says nothing is
               * bound yet). A probe-polled device with no monitor - most of
               * them - has no blank Monitor row to wonder about.
               */
              showIf: (item: NetworkDevice): boolean => {
                return (
                  Boolean(item.monitor?.name) ||
                  NetworkDeviceMonitoringMethodUtil.isMonitorBacked(
                    item.monitoringMethod,
                  )
                );
              },
            },
            {
              /*
               * The role's NAME, not its key. The old string column rendered
               * the raw stored value here, so a device assigned the wireless
               * access point role read "wirelessAccessPoint".
               */
              field: {
                networkDeviceRole: {
                  name: true,
                  topologyIcon: true,
                },
              },
              title: DEVICE_ROLE_FIELD_TITLE,
              fieldType: FieldType.Element,
              getElement: (item: NetworkDevice): ReactElement => {
                if (!item.networkDeviceRole?.name) {
                  return (
                    <span className="text-sm text-gray-500">
                      {translator.translateText("Worked out from SNMP")}
                    </span>
                  );
                }
                // With the icon the map draws the role with (#12555).
                return (
                  <RoleNameWithIcon
                    name={item.networkDeviceRole.name}
                    icon={item.networkDeviceRole.topologyIcon}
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
                  <LabelsElement
                    labels={(item.labels as Array<Label> | undefined) || []}
                  />
                );
              },
            },
          ],
        }}
      />
      <CardModelDetail<NetworkDevice>
        name="Polling & Data Collection"
        cardProps={{
          title: "Polling & Data Collection",
          description: isDeviceMonitorBacked
            ? "This device is a bound-monitor override: nothing polls it. Switch to Probe above to have a probe ping it."
            : "The probe pings this device and, with SNMP credentials, walks it for inventory, interfaces and health.",
        }}
        isEditable={!isDeviceMonitorBacked}
        refresher={pollingCardRefresher}
        editButtonText="Edit Polling"
        formSteps={[
          {
            title: "Polling",
            id: "polling",
          },
          {
            title: "Health OIDs",
            id: "health-oids",
          },
          {
            title: "SNMP Tables",
            id: "snmp-tables",
          },
        ]}
        formFields={[
          {
            field: {
              probe: true,
            },
            title: "Probe",
            stepId: "polling",
            description: PROBE_FIELD_DESCRIPTION,
            /*
             * The same list as Add Device's: the project's own probes under
             * their heading, OneUptime's apart, and a way to add one without
             * losing this form. A probe row with no name is listed by its id
             * (the page used to throw on one, blanking the whole page).
             */
            sideLink: {
              text: ADD_PROBE_LINK_TEXT,
              url: getNetworkQuickActionRoute(NetworkQuickAction.AddProbe),
              openLinkInNewTab: true,
            },
            fieldType: FormFieldSchemaType.Dropdown,
            dropdownOptions: getGroupedProbeDropdownOptions(probes, {
              isOneUptimeCloud: BILLING_ENABLED,
            }),
            required: true,
            placeholder: "Probe",
          },
          ...getDevicePollingFormFields({ stepId: "polling" }),
          {
            field: {
              oidTemplate: true,
            },
            title: "OID Collection Template",
            stepId: "health-oids",
            description:
              "A shared list of health OIDs. Editing the template changes what every linked device collects.",
            sideLink: {
              text: "Manage templates",
              url: RouteUtil.populateRouteParams(
                RouteMap[
                  PageMap.NETWORK_DEVICE_SETTINGS_OID_TEMPLATES
                ] as Route,
              ),
              openLinkInNewTab: true,
            },
            fieldType: FormFieldSchemaType.Dropdown,
            dropdownModal: {
              type: NetworkDeviceOidTemplate,
              labelField: "name",
              valueField: "_id",
            },
            required: false,
            placeholder: "No template — device-specific OIDs only",
          },
          {
            field: {
              snmpOids: true,
            },
            title: "Device-Specific Health OIDs",
            stepId: "health-oids",
            description:
              "Extra OIDs only this device collects, on top of its template's. Recorded as device metrics.",
            /*
             * Where to find an OID worth adding (issue #5184): the device's
             * own SNMP walk, which adds one in a click.
             */
            sideLink: {
              text: "Find OIDs with an SNMP walk",
              url: RouteUtil.populateRouteParams(
                RouteMap[PageMap.NETWORK_DEVICE_VIEW_SNMP_WALK] as Route,
                { modelId: modelId },
              ),
              openLinkInNewTab: true,
            },
            fieldType: FormFieldSchemaType.CustomComponent,
            required: false,
            getCustomElement: (
              value: FormValues<NetworkDevice>,
              customElementProps: CustomElementProps,
            ): ReactElement => {
              const selectedTemplateId: string | undefined =
                getSelectedOidTemplateId(value);

              const selectedTemplate: NetworkDeviceOidTemplate | undefined =
                findOidTemplate(selectedTemplateId);

              return (
                <DeviceHealthOidsFormField
                  {...customElementProps}
                  /*
                   * Re-passed AFTER the spread on purpose. FormField hands a
                   * CustomComponent `currentValues[fieldName] || ""`, so an
                   * untouched form supplies an empty STRING rather than an
                   * empty list.
                   */
                  initialValue={
                    (value.snmpOids as Array<SnmpOid> | undefined) || []
                  }
                  /*
                   * Spread conditionally: the PRESENCE of templateOids is
                   * what tells the editor a template is linked, so an
                   * explicit undefined would read as "no template" and put
                   * the vendor copy dropdown back on screen next to it.
                   * areTemplateOidsResolved carries the rest: an empty list
                   * for a template the fetch could not resolve means "linked,
                   * collected, and not listable here", which is the opposite
                   * of "this template is empty" and has to read differently.
                   */
                  {...(selectedTemplateId
                    ? {
                        templateOids: selectedTemplate?.oids || [],
                        areTemplateOidsResolved: Boolean(selectedTemplate),
                      }
                    : {})}
                  {...(selectedTemplate?.name
                    ? { templateName: selectedTemplate.name }
                    : {})}
                />
              );
            },
          },
          {
            field: {
              autoApplyVendorHealthTemplate: true,
            },
            title: "Auto-Apply Vendor Health Template",
            stepId: "health-oids",
            fieldType: FormFieldSchemaType.Toggle,
            required: false,
            description:
              "Fills an empty Health OID list with the vendor's template on the next poll. A list you set is never touched.",
          },
          {
            field: {
              snmpTables: true,
            },
            title: "Device-Specific SNMP Tables",
            stepId: "snmp-tables",
            description: translator.translateTemplate(
              "Extra tables only this device walks, on top of its template's. Up to {{max}}.",
              { max: MAX_DEVICE_SPECIFIC_TABLES },
            ),
            fieldType: FormFieldSchemaType.CustomComponent,
            required: false,
            getCustomElement: (
              value: FormValues<NetworkDevice>,
              customElementProps: CustomElementProps,
            ): ReactElement => {
              return (
                <SnmpTableEditor
                  showVendorPrefill={true}
                  value={
                    (value.snmpTables as
                      | Array<SnmpTableDefinition>
                      | undefined) || []
                  }
                  onChange={(tables: Array<SnmpTableDefinition>): void => {
                    customElementProps.onChange?.(tables);
                  }}
                />
              );
            },
          },
        ]}
        modelDetailProps={{
          modelType: NetworkDevice,
          id: "network-device-polling-settings",
          modelId: modelId,
          fields: [
            {
              field: {
                probe: {
                  name: true,
                  iconFileId: true,
                },
              },
              title: "Probe",
              fieldType: FieldType.Element,
              getElement: (item: NetworkDevice): ReactElement => {
                if (!item.probe) {
                  return (
                    <p>{translator.translateText("No probe assigned.")}</p>
                  );
                }
                return <ProbeElement probe={item.probe} />;
              },
            },
            {
              field: {
                isPollingEnabled: true,
              },
              title: "Polling Enabled",
              fieldType: FieldType.Boolean,
            },
            {
              field: {
                pollingIntervalInMinutes: true,
              },
              title: "Polling Interval (Minutes)",
              fieldType: FieldType.Number,
            },
            {
              field: {
                walkInterfaces: true,
              },
              title: "Walk Interfaces",
              fieldType: FieldType.Boolean,
            },
            {
              field: {
                collectEndpoints: true,
              },
              title: "Collect Connected Endpoints",
              fieldType: FieldType.Boolean,
            },
            {
              /*
               * The EFFECTIVE list, and the only place it is visible.
               *
               * A linked template is resolved at poll time and never copied
               * onto the device, so `snmpOids` on its own stopped being an
               * answer to "what does this device collect?" the moment
               * templates existed — it is only the device's own additions.
               *
               * Both halves of the template come through the device's own
               * relation: `name` and `oids` each carry canReadOnRelationQuery,
               * so one query answers this whole row and there is no state
               * where the link is known but its contents are not. The FK is
               * selected alongside them and is what "linked" is read from: it
               * IS the link, where the joined row is only whatever the join
               * happened to return for it.
               */
              field: {
                snmpOids: true,
                oidTemplateId: true,
                oidTemplate: {
                  name: true,
                  oids: true,
                },
              },
              title: "Health OIDs",
              fieldType: FieldType.Element,
              getElement: (item: NetworkDevice): ReactElement => {
                const templateName: string | undefined = item.oidTemplateId
                  ? item.oidTemplate?.name || "the linked template"
                  : undefined;

                const templateOids: Array<SnmpOid> =
                  item.oidTemplate?.oids || [];
                const deviceOids: Array<SnmpOid> = item.snmpOids || [];

                const effectiveOids: Array<SnmpOid> =
                  SnmpOidListUtil.mergeOidLists(templateOids, deviceOids);

                if (effectiveOids.length === 0) {
                  return (
                    <span>
                      {templateName
                        ? translator.translateTemplate(
                            "No health OIDs collected — {{templateName}} is empty and this device adds none of its own.",
                            { templateName: templateName },
                          )
                        : translator.translateText(
                            "No health OIDs configured.",
                          )}
                    </span>
                  );
                }

                const fromTemplate: Set<string> = new Set(
                  templateOids.map((oid: SnmpOid): string => {
                    return SnmpOidListUtil.normalizeOid(oid.oid);
                  }),
                );

                const overriddenByDevice: Set<string> = new Set(
                  deviceOids.map((oid: SnmpOid): string => {
                    return SnmpOidListUtil.normalizeOid(oid.oid);
                  }),
                );

                const templateCount: number = effectiveOids.filter(
                  (oid: SnmpOid): boolean => {
                    return fromTemplate.has(oid.oid);
                  },
                ).length;

                const summary: string = templateName
                  ? `${effectiveOids.length} collected on each poll — ${templateCount} from ${templateName}, ${
                      effectiveOids.length - templateCount
                    } specific to this device.`
                  : `${effectiveOids.length} collected on each poll, all specific to this device. No OID Collection Template is linked.`;

                return (
                  <div
                    className="space-y-2"
                    data-testid="network-device-effective-health-oids"
                  >
                    <p className="text-sm text-gray-500">{summary}</p>
                    <ul className="space-y-1 text-sm text-gray-700">
                      {effectiveOids.map((oid: SnmpOid, index: number) => {
                        const isFromTemplate: boolean = fromTemplate.has(
                          oid.oid,
                        );

                        return (
                          <li
                            key={`${oid.oid}-${index}`}
                            className="flex flex-wrap items-baseline gap-x-2"
                          >
                            <span className="font-medium text-gray-900">
                              {oid.name || oid.oid}
                            </span>
                            {oid.name ? (
                              <span className="text-gray-500">{oid.oid}</span>
                            ) : (
                              <></>
                            )}
                            {isFromTemplate ? (
                              <span className="text-gray-500">
                                {overriddenByDevice.has(oid.oid)
                                  ? translator.translateText(
                                      "from template, overridden by this device",
                                    )
                                  : translator.translateText("from template")}
                              </span>
                            ) : (
                              <></>
                            )}
                          </li>
                        );
                      })}
                    </ul>
                  </div>
                );
              },
            },
            {
              field: {
                snmpTables: true,
                oidTemplateId: true,
                oidTemplate: {
                  name: true,
                  tables: true,
                },
              },
              title: "SNMP Tables",
              fieldType: FieldType.Element,
              getElement: (item: NetworkDevice): ReactElement => {
                const templateTables: Array<SnmpTableDefinition> =
                  item.oidTemplate?.tables || [];
                const templateKeys: Set<string> = new Set(
                  templateTables.map((table: SnmpTableDefinition): string => {
                    return SnmpTableListUtil.normalizeKey(
                      table.key || table.name,
                    );
                  }),
                );

                const effectiveTables: Array<SnmpTableDefinition> =
                  SnmpTableListUtil.resolveEffectiveTables({
                    templateTables: templateTables,
                    deviceTables: item.snmpTables,
                  }).tables;

                if (effectiveTables.length === 0) {
                  return (
                    <span>
                      {translator.translateText(
                        "No SNMP tables collected. Add them here or on the device's OID Collection Template.",
                      )}
                    </span>
                  );
                }

                return (
                  <ul
                    className="space-y-1 text-sm text-gray-700"
                    data-testid="network-device-effective-snmp-tables"
                  >
                    {effectiveTables.map(
                      (table: SnmpTableDefinition): ReactElement => {
                        return (
                          <li
                            key={table.key}
                            className="flex flex-wrap items-baseline gap-x-2"
                          >
                            <span className="font-medium text-gray-900">
                              {table.name}
                            </span>
                            <span className="text-gray-500">
                              {translator.translatePlural(
                                {
                                  one: "{{count}} column",
                                  other: "{{count}} columns",
                                },
                                table.columns.length,
                              )}
                            </span>
                            {templateKeys.has(table.key) ? (
                              <span className="text-gray-500">
                                {translator.translateText("from template")}
                              </span>
                            ) : (
                              <></>
                            )}
                          </li>
                        );
                      },
                    )}
                  </ul>
                );
              },
            },
          ],
        }}
      />
      <ArchiveResourceCard<NetworkDevice>
        modelType={NetworkDevice}
        modelId={modelId}
        singularName="device"
        listRoute={RouteUtil.populateRouteParams(
          RouteMap[PageMap.NETWORK_DEVICES] as Route,
        )}
      />
    </Fragment>
  );
};

export default NetworkDeviceSettings;
