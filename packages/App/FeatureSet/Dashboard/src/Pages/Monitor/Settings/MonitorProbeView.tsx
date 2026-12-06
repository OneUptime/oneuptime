import LabelsElement from "Common/UI/Components/Label/Labels";
import { getAdvancedFormSection } from "Common/UI/Components/Forms/Utils/AdvancedFormSection";
import { FormFieldCollapsibleSection } from "Common/UI/Components/Forms/Types/Field";
import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import PageComponentProps from "../../PageComponentProps";
import Route from "Common/Types/API/Route";
import ObjectID from "Common/Types/ObjectID";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import ModelDelete from "Common/UI/Components/ModelDelete/ModelDelete";
import CardModelDetail from "Common/UI/Components/ModelDetail/CardModelDetail";
import FieldType from "Common/UI/Components/Types/FieldType";
import Navigation from "Common/UI/Utils/Navigation";
import getLabelsFormField from "../../../Utils/Form/LabelsFormField";
import Probe, {
  ProbeConnectionStatus,
} from "Common/Models/DatabaseModels/Probe";
import ProbeOwnerTeam from "Common/Models/DatabaseModels/ProbeOwnerTeam";
import ProbeOwnerUser from "Common/Models/DatabaseModels/ProbeOwnerUser";
import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useState,
} from "react";
import OwnersCard from "../../../Components/Owners/OwnersCard";
import ResetObjectID from "Common/UI/Components/ResetObjectID/ResetObjectID";
import ProbeStatusElement from "../../../Components/Probe/ProbeStatus";
import ProbeKeyRefusalElement from "../../../Components/Probe/ProbeKeyRefusal";
import ProbeVersionElement from "../../../Components/Probe/ProbeVersion";
import ProbeAddresses, {
  readProbeAddresses,
} from "../../../Components/Probe/ProbeAddresses";
import { PROBE_ADDRESSES_COPY } from "../../../Components/Probe/ProbeAddressesCopy";
import ProbeChecksElement, {
  PROBE_CHECKS_COPY,
  PROBE_DEVICE_POLLS_COPY,
} from "../../../Components/Probe/ProbeChecks";
import ProbeBehindUtil, {
  ProbeBehindWork,
} from "Common/Types/Probe/ProbeBehind";
import CustomProbeDocumentation from "../../../Components/Probe/CustomProbeDocumentation";
import ProbePacketCaptures from "../../../Components/PacketCapture/ProbePacketCaptures";
import ProbeSnmpTraps from "../../../Components/Probe/ProbeSnmpTraps";
import ProbeRecentProblemsElement from "../../../Components/Probe/ProbeRecentProblems";
import ProbeSelfChecksElement, {
  PROBE_SELF_CHECKS_COPY,
} from "../../../Components/Probe/ProbeSelfChecks";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import { CardButtonSchema } from "Common/UI/Components/Card/Card";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import PermissionGate, { ModelAction } from "Common/UI/Utils/PermissionGate";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import {
  getMonitorThisProbeRoute,
  MONITOR_THIS_PROBE_ICON,
  MONITOR_THIS_PROBE_TITLE,
} from "../../../Utils/MonitorThisProbe";
import { PROBE_ON_NEW_MONITORS_COPY } from "../../../Components/Probe/ProbeOnNewMonitorsCopy";

export enum PermissionType {
  AllowPermissions = "AllowPermissions",
  BlockPermissions = "BlockPermissions",
}

const advancedSection: FormFieldCollapsibleSection<Probe> =
  getAdvancedFormSection<Probe>();

const ProbeView: FunctionComponent<PageComponentProps> = (
  _props: PageComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [modelId] = useState<ObjectID>(Navigation.getLastParamAsObjectID());

  const [probeKey, setProbeKey] = useState<string | null>(null);
  const [detailRefresher, setDetailRefresher] = useState<boolean>(false);

  /*
   * Beside the probe's status: the way to be told, once, when it goes
   * offline - a Probe Status monitor watching this probe.
   */
  const monitorThisProbeButton: CardButtonSchema | null =
    PermissionGate.gateCardButton(
      {
        title: MONITOR_THIS_PROBE_TITLE,
        icon: MONITOR_THIS_PROBE_ICON,
        buttonStyle: ButtonStyleType.NORMAL,
        onClick: () => {
          Navigation.navigate(getMonitorThisProbeRoute(modelId.toString()));
        },
      },
      new Monitor(),
      ModelAction.Create,
    );

  return (
    <Fragment>
      {/* API Key View  */}
      <CardModelDetail<Probe>
        name="Probe Details"
        refresher={detailRefresher}
        cardProps={{
          title: "Probe Details",
        }}
        isEditable={true}
        /*
         * One page, with a real "Save Changes" button: the name and the
         * description, and Advanced folding the logo, the auto-enable switch
         * and the labels (it says "Configured" when any is set). It was
         * meant to be a one-page form long before stepped edit dialogs
         * could save from any step, and the "More" step held only the
         * switch and the labels.
         */
        formFields={[
          {
            field: {
              name: true,
            },
            title: "Name",
            fieldType: FormFieldSchemaType.Text,
            required: true,
            placeholder: "internal-probe",
            validation: {
              minLength: 2,
            },
          },

          {
            field: {
              description: true,
            },
            title: "Description",
            fieldType: FormFieldSchemaType.LongText,
            required: false,
            placeholder: "This probe is to monitor all the internal services.",
          },

          {
            field: {
              iconFile: true,
            },
            title: "Probe Logo",
            fieldType: FormFieldSchemaType.ImageFile,
            required: false,
            placeholder: "Upload logo",
            // The column's description only said "Probe Icon".
            hideColumnDescription: true,
            collapsibleSection: advancedSection,
          },
          {
            field: {
              shouldAutoEnableProbeOnNewMonitors: true,
            },
            title: PROBE_ON_NEW_MONITORS_COPY.switchTitle,
            description: PROBE_ON_NEW_MONITORS_COPY.description,
            fieldType: FormFieldSchemaType.Toggle,
            required: false,
            collapsibleSection: advancedSection,
          },
          getLabelsFormField<Probe>({
            collapsibleSection: advancedSection,
          }),
        ]}
        modelDetailProps={{
          onItemLoaded: (item: Probe) => {
            if (item.key) {
              setProbeKey(item.key);
            }
          },
          modelType: Probe,
          id: "model-detail-team",
          fields: [
            {
              field: {
                _id: true,
              },
              title: "Probe ID",
              fieldType: FieldType.ObjectID,
              /*
               * A custom probe is installed with its ID and its key
               * (PROBE_ID, PROBE_KEY), so the ID stays a field, read beside
               * the key, rather than going to the card's ID line.
               */
              showIdAsField: true,
            },
            {
              field: {
                name: true,
              },
              title: "Name",
            },
            {
              field: {
                description: true,
              },
              title: "Description",
            },
            {
              field: {
                key: true,
              },
              title: "Probe Key",
              fieldType: FieldType.HiddenText,
            },
            {
              /*
               * The edit form sets this, so the card has to show it -
               * otherwise saving the toggle looks like it did nothing.
               */
              field: {
                shouldAutoEnableProbeOnNewMonitors: true,
              },
              title: PROBE_ON_NEW_MONITORS_COPY.columnTitle,
              description: PROBE_ON_NEW_MONITORS_COPY.description,
              fieldType: FieldType.Boolean,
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
              getElement: (item: Probe): ReactElement => {
                return <LabelsElement labels={item["labels"] || []} />;
              },
            },
            {
              /*
               * When it was created, which takes the card's line: with the ID
               * kept as a field above, the line says who created it and who
               * last modified it (#10461).
               */
              field: { createdAt: true },
              title: "Created",
              fieldType: FieldType.DateTime,
            },
          ],
          modelId: modelId,
        }}
      />

      <CardModelDetail<Probe>
        name="Probe Status"
        cardProps={{
          // The title says it all; the button is how to be told it went down.
          title: "Probe Status",
          buttons: monitorThisProbeButton ? [monitorThisProbeButton] : [],
        }}
        isEditable={false}
        modelDetailProps={{
          modelType: Probe,
          id: "model-detail-team",
          /*
           * When its checks, and its device polls, first and last ran
           * late: whether it is behind on either. And when the
           * longest-waiting one was due at the last late reading: how far
           * behind ("Behind by 15 minutes").
           */
          selectMoreFields: {
            checksLastLateAt: true,
            checksLastLateDueAt: true,
            devicePollsLastLateAt: true,
            devicePollsLastLateDueAt: true,
          },
          fields: [
            {
              field: {
                lastAlive: true,
              },
              title: "Last Ping Time",
              fieldType: FieldType.DateTime,
            },
            {
              field: {
                connectionStatus: true,
              },
              title: "Connection Status",
              fieldType: FieldType.Element,
              getElement: (item: Probe): ReactElement => {
                /*
                 * And, when it was refused for its key, why (#12958):
                 * when, from which address, and whether it still sends the
                 * key from before Reset Probe Key.
                 */
                return (
                  <div className="space-y-2">
                    <ProbeStatusElement
                      probe={item}
                      isConnectionOnly={true}
                      isProjectProbe={true}
                    />
                    <ProbeKeyRefusalElement probeId={modelId} probe={item} />
                  </div>
                );
              },
            },
            {
              /*
               * The release the probe says it runs (#9759) - and, for one
               * too old to make one-time codes, that it cannot run the
               * monitors that use a one-time code secret, with how to
               * update it.
               */
              field: {
                reportedVersion: true,
              },
              title: "Version",
              fieldType: FieldType.Element,
              getElement: (item: Probe): ReactElement => {
                return <ProbeVersionElement probe={item} />;
              },
            },
            {
              /*
               * The addresses OneUptime knows it by (#10634): where it
               * checks in from, and what it lists when it does. Read by the
               * probe's readers only - the card leaves out a column its
               * reader may not read - and shown only once it has checked
               * in.
               */
              field: {
                egressIpAddress: true,
              },
              title: PROBE_ADDRESSES_COPY.checkInTitle,
              description: PROBE_ADDRESSES_COPY.checkInDescription,
              fieldType: FieldType.Element,
              showIf: (item: Probe): boolean => {
                return (
                  readProbeAddresses(item.egressIpAddress, false).length > 0
                );
              },
              getElement: (item: Probe): ReactElement => {
                return <ProbeAddresses value={item.egressIpAddress} />;
              },
            },
            {
              field: {
                interfaceIpAddresses: true,
              },
              title: PROBE_ADDRESSES_COPY.interfacesTitle,
              description: PROBE_ADDRESSES_COPY.interfacesDescription,
              fieldType: FieldType.Element,
              showIf: (item: Probe): boolean => {
                return (
                  readProbeAddresses(item.interfaceIpAddresses, true).length > 0
                );
              },
              getElement: (item: Probe): ReactElement => {
                return (
                  <ProbeAddresses
                    value={item.interfaceIpAddresses}
                    isList={true}
                  />
                );
              },
            },
            {
              /*
               * Whether it keeps up with its monitors (#9488): only while
               * it is connected, since a disconnected probe checks nothing.
               */
              field: {
                checksLateSince: true,
              },
              title: PROBE_CHECKS_COPY.title,
              description: PROBE_CHECKS_COPY.description,
              fieldType: FieldType.Element,
              showIf: (item: Probe): boolean => {
                return (
                  item.connectionStatus === ProbeConnectionStatus.Connected
                );
              },
              getElement: (item: Probe): ReactElement => {
                return <ProbeChecksElement probe={item} />;
              },
            },
            {
              /*
               * Whether it keeps up with the network devices it polls
               * (#9499): only while it is connected and behind on them -
               * most probes poll no device, and On Time for none says
               * nothing.
               */
              field: {
                devicePollsLateSince: true,
              },
              title: PROBE_DEVICE_POLLS_COPY.title,
              description: PROBE_DEVICE_POLLS_COPY.description,
              fieldType: FieldType.Element,
              showIf: (item: Probe): boolean => {
                return (
                  item.connectionStatus === ProbeConnectionStatus.Connected &&
                  ProbeBehindUtil.isDevicePollsBehind(item)
                );
              },
              getElement: (item: Probe): ReactElement => {
                return (
                  <ProbeChecksElement
                    probe={item}
                    work={ProbeBehindWork.DevicePolls}
                  />
                );
              },
            },
            {
              /*
               * What its replicas' own self-checks found (#12955): whether
               * it can send ICMP pings - or checks ping monitors over TCP
               * port 80, and why - and run the synthetic browser, with
               * /dev/shm's free space. Only while it is connected: a probe
               * that is not reports none.
               */
              field: {
                connectionStatus: true,
              },
              title: PROBE_SELF_CHECKS_COPY.title,
              description: PROBE_SELF_CHECKS_COPY.description,
              fieldType: FieldType.Element,
              showIf: (item: Probe): boolean => {
                return (
                  item.connectionStatus === ProbeConnectionStatus.Connected
                );
              },
              getElement: (): ReactElement => {
                return <ProbeSelfChecksElement probeId={modelId} />;
              },
            },
          ],
          modelId: modelId,
        }}
      />

      {/*
       * What went wrong on it in the last 24 hours, and the settings it
       * started with (#12964): when it could not reach OneUptime and where
       * its requests stalled, the warnings and errors it logged, and the
       * block it prints at startup. For the project's owners and admins.
       */}
      <ProbeRecentProblemsElement probeId={modelId} />

      {/*
       * Its SNMP trap receiver (#11005): the SNMPv3 engine ID a device that
       * sends informs needs, the SNMPv3 users it takes traps from, and the
       * SNMPv3 traps it refused, with what to change.
       */}
      <ProbeSnmpTraps probeId={modelId} />

      {/*
       * Captures of the traffic this probe sees, started here and downloaded
       * for Wireshark - once whoever runs the probe has turned them on.
       */}
      <ProbePacketCaptures probeId={modelId} />

      {probeKey && (
        <CustomProbeDocumentation probeKey={probeKey} probeId={modelId} />
      )}

      {/*
       * Its owners, people and teams together, added and removed the way
       * the Owners pages and every owners field do.
       */}
      <OwnersCard<ProbeOwnerUser, ProbeOwnerTeam>
        resourceId={modelId}
        resourceIdField="probeId"
        resourceDisplayName="probe"
        ownerUserModelType={ProbeOwnerUser}
        ownerTeamModelType={ProbeOwnerTeam}
        description="People and teams who own this probe. They are alerted when its status changes, and once when it falls a major release behind OneUptime."
        emptyDescription="Add a teammate or a team so they are alerted when this probe changes status or falls a major release behind. Until then, Project Owners are alerted."
      />

      <ResetObjectID<Probe>
        modelType={Probe}
        onUpdateComplete={(updatedKey: ObjectID) => {
          setProbeKey(updatedKey.toString());
          setDetailRefresher((prev: boolean) => {
            return !prev;
          });
        }}
        fieldName={"key"}
        title={"Reset Probe Key"}
        description={
          <span>
            {translator.translateText(
              "The old key stops working at once. Set the new one as PROBE_KEY and restart the probe.",
            )}
          </span>
        }
        modelId={modelId}
      />

      {/* Delete Probe */}
      <ModelDelete
        modelType={Probe}
        modelId={modelId}
        onDeleteSuccess={() => {
          Navigation.navigate(
            RouteUtil.populateRouteParams(
              RouteMap[PageMap.MONITORS_SETTINGS_PROBES] as Route,
              { modelId },
            ),
          );
        }}
      />
    </Fragment>
  );
};

export default ProbeView;
