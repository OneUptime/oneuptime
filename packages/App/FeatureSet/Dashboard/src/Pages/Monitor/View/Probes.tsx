import DisabledWarning from "../../../Components/Monitor/DisabledWarning";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import MonitoringIntervalCard from "../../../Components/Monitor/MonitoringIntervalCard";
import ProbeAgreementCard from "../../../Components/Monitor/ProbeAgreementCard";
import ProbesAndIntervalCopy, {
  NOT_CHECKED_BY_PROBES_TEST_ID,
} from "../../../Components/Monitor/ProbesAndIntervalCopy";
import ProbeStatusElement from "../../../Components/Probe/ProbeStatus";
import ProbesTooOldWarning from "../../../Components/Monitor/ProbesTooOldWarning";
import DiffersFromTemplateNotice, {
  canReadTemplateOfMonitor,
} from "../../../Components/Monitor/TemplateChange/DiffersFromTemplateNotice";
import { MonitorTemplatePart } from "../../../Components/Monitor/TemplateChange/MonitorTemplateSyncDialog";
import ProbeUtil from "../../../Utils/Probe";
import PageComponentProps from "../../PageComponentProps";
import BadDataException from "Common/Types/Exception/BadDataException";
import GlossaryTerm from "Common/Types/Docs/GlossaryTerm";
import { PromiseVoidFunction } from "Common/Types/FunctionTypes";
import IconProp from "Common/Types/Icon/IconProp";
import MonitorType, {
  MonitorTypeHelper,
} from "Common/Types/Monitor/MonitorType";
import ObjectID from "Common/Types/ObjectID";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import EmptyState from "Common/UI/Components/EmptyState/EmptyState";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import Modal, { ModalWidth } from "Common/UI/Components/Modal/Modal";
import ModelTable from "Common/UI/Components/ModelTable/ModelTable";
import {
  SwitchActionsResult,
  useSwitchActions,
} from "Common/UI/Components/BulkUpdate/BulkSwitchActions";
import ProbeElement from "Common/UI/Components/Probe/Probe";
import FieldType from "Common/UI/Components/Types/FieldType";
import { GetReactElementFunction } from "Common/UI/Types/FunctionTypes";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import Navigation from "Common/UI/Utils/Navigation";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import MonitorProbe from "Common/Models/DatabaseModels/MonitorProbe";
import Probe from "Common/Models/DatabaseModels/Probe";
import ProjectUtil from "Common/UI/Utils/Project";
import React, {
  Fragment,
  FunctionComponent,
  MutableRefObject,
  ReactElement,
  useRef,
  useState,
} from "react";
import useAsyncEffect from "use-async-effect";
import SummaryInfo from "../../../Components/Monitor/SummaryView/SummaryInfo";
import ProbeMonitorResponse from "Common/Types/Probe/ProbeMonitorResponse";
import ExceptionMessages from "Common/Types/Exception/ExceptionMessages";

/*
 * A monitor's Probes & Interval page: how often it is checked, which probes
 * check it, and how many of them must agree before its status changes, in
 * that order - what Create Monitor asks on its "Probes & Interval" step, and
 * the agreement that counts those probes right under them. The interval had
 * a page of its own and the agreement a card on Settings; their old URL
 * forwards here (see ProbesAndIntervalCopy).
 *
 * Only a monitor that probes check (MonitorTypeHelper.isProbableMonitor) has
 * this page in its menu. Any other one, reached by its URL, is told why it
 * has neither.
 */
const MonitorProbes: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const modelId: ObjectID = Navigation.getLastParamAsObjectID(1);
  /*
   * Keyed on the id's string, not the ObjectID: a new ObjectID is read from
   * the address on every render.
   */
  const modelIdString: string = modelId.toString();
  const [showViewLogsModal, setShowViewLogsModal] = useState<boolean>(false);
  const [logs, setLogs] = useState<Array<ProbeMonitorResponse>>([]);
  const [isLoading, setIsLoading] = useState<boolean>(true);

  const [error, setError] = useState<string>("");

  const [probes, setProbes] = useState<Array<Probe>>([]);

  const [monitor, setMonitor] = useState<Monitor | null>(null);

  // How many times the interval or the probe agreement was saved here.
  const [savedCount, setSavedCount] = useState<number>(0);

  const onIntervalSaved: () => void = (): void => {
    setSavedCount((count: number): number => {
      return count + 1;
    });
  };

  // How many times the probes list was read: the warning reads with it.
  const [probesReadCount, setProbesReadCount] = useState<number>(0);

  /*
   * Bumped by every read. The page stays mounted when the reader follows a
   * link from one monitor's page to another's, so it reads again for the new
   * id, and an answer for a monitor it has moved on from is dropped.
   */
  const readRef: MutableRefObject<number> = useRef<number>(0);

  /*
   * A row is named by its probe - in Enable and Disable's question, in a
   * Delete's, and in a bulk result's lists, which otherwise said "Monitor
   * Probe" for every row.
   */
  const getProbeName: (item: MonitorProbe) => string = (
    item: MonitorProbe,
  ): string => {
    return item.probe?.name || "";
  };

  /*
   * Enable and Disable in Bulk Actions: stopping a few locations from
   * checking this monitor (a region that is down, say) and starting them
   * again, without opening each row's Edit. The rows are Monitor Probes
   * here, as the selection bar, the result and Delete call them.
   */
  const {
    bulkActions: switchBulkActions,
    rowActions: switchRowActions,
  }: SwitchActionsResult<MonitorProbe> = useSwitchActions<MonitorProbe>({
    modelType: MonitorProbe,
    column: "isEnabled",
    getItemName: getProbeName,
  });

  const fetchItem: PromiseVoidFunction = async (): Promise<void> => {
    const read: number = readRef.current + 1;
    readRef.current = read;

    setIsLoading(true);
    setMonitor(null);
    setError("");

    try {
      const item: Monitor | null = await ModelAPI.getItem({
        modelType: Monitor,
        id: modelId,
        select: {
          monitorType: true,
          monitoringInterval: true,
          minimumProbeAgreement: true,
          ...(canReadTemplateOfMonitor()
            ? { monitorTemplate: { _id: true, templateName: true } }
            : {}),
          // Whether its steps need one-time codes, which old probes cannot make.
          monitorSteps: true,
        },
      });

      if (read !== readRef.current) {
        return;
      }

      if (!item) {
        setError(ExceptionMessages.MonitorNotFound);
        setIsLoading(false);
        return;
      }

      const probes: Array<Probe> = await ProbeUtil.getAllProbes();

      if (read !== readRef.current) {
        return;
      }

      setProbes(probes);
      setMonitor(item);
    } catch (err) {
      if (read !== readRef.current) {
        return;
      }

      setError(API.getFriendlyMessage(err));
    }
    setIsLoading(false);
  };

  const monitorType: MonitorType | undefined = monitor?.monitorType;

  useAsyncEffect(async () => {
    await fetchItem();
  }, [modelIdString]);

  const getProbesTable: GetReactElementFunction = (): ReactElement => {
    return (
      <ModelTable<MonitorProbe>
        key={modelIdString}
        modelType={MonitorProbe}
        query={{
          projectId: ProjectUtil.getCurrentProjectId()!,
          monitorId: modelId.toString(),
        }}
        onBeforeCreate={(item: MonitorProbe): Promise<MonitorProbe> => {
          item.monitorId = modelId;
          item.projectId = ProjectUtil.getCurrentProjectId()!;

          return Promise.resolve(item);
        }}
        userPreferencesKey="monitor-probes-table"
        id="probes-table"
        name="Monitor > Monitor Probes"
        saveFilterProps={{
          tableId: "monitor-view-probes-table",
        }}
        /*
         * Keep deletion enabled so a probe can be removed as well as swapped
         * in place via Edit.
         */
        isDeleteable={true}
        getItemName={getProbeName}
        bulkActions={{
          buttons: [...switchBulkActions],
        }}
        /*
         * The probes too old for what this monitor's steps need - a
         * one-time code (#9759), or a request body that is a JSON array, a
         * single value or text (#10788) - read again whenever the list is:
         * a probe added, removed, or switched on or off.
         */
        topContent={
          <ProbesTooOldWarning
            monitorSteps={monitor?.monitorSteps}
            monitorType={monitorType}
            monitorId={modelId}
            refreshToggle={String(probesReadCount)}
          />
        }
        onFetchSuccess={() => {
          setProbesReadCount((count: number): number => {
            return count + 1;
          });
        }}
        isEditable={true}
        isCreateable={true}
        cardProps={{
          title: "Probes",
          description:
            "The probes that check this monitor. Add one to check it from another location.",
          titleGlossaryTerm: GlossaryTerm.Probe,
        }}
        noItemsMessage={
          "No probes check this monitor. Add a probe to start checking it."
        }
        viewPageRoute={Navigation.getCurrentRoute()}
        selectMoreFields={{
          lastMonitoringLog: true,
          // Whether each row is on, for Enable and Disable to count.
          isEnabled: true,
        }}
        actionButtons={[
          // Enable or Disable: the one that changes the row.
          ...switchRowActions,
          {
            title: "View Summary",
            buttonStyleType: ButtonStyleType.NORMAL,
            icon: IconProp.List,
            onClick: async (
              item: MonitorProbe,
              onCompleteAction: VoidFunction,
            ) => {
              setLogs(
                item["lastMonitoringLog"] &&
                  Object.keys(item["lastMonitoringLog"]).length > 0
                  ? (Object.values(
                      item["lastMonitoringLog"],
                    ) as Array<ProbeMonitorResponse>)
                  : [],
              );
              setShowViewLogsModal(true);

              onCompleteAction();
            },
          },
        ]}
        formFields={[
          {
            field: {
              probe: true,
            },
            title: "Probe",
            description:
              "Which probe checks this monitor? Changing it switches checks to the new probe.",
            fieldType: FormFieldSchemaType.Dropdown,
            dropdownOptions: probes.map((probe: Probe) => {
              if (!probe.name || !probe._id) {
                throw new BadDataException(`Probe name or id is missing`);
              }

              return {
                label: probe.name,
                value: probe._id,
                // A probe's name is its owner's, drawn as written.
                isUserContent: true,
              };
            }),
            required: true,
            placeholder: "Probe",
          },

          {
            field: {
              isEnabled: true,
            },
            title: "Enabled",
            description:
              "When off, this probe stops monitoring this resource. It stays on the list so you can turn it back on.",
            fieldType: FormFieldSchemaType.Toggle,
            required: false,
            /*
             * Adding a probe is what puts it to work, so a new one starts on
             * (as the API's MonitorProbe.isEnabled does) and Add Probe asks
             * only which probe. Switching one off is an edit.
             */
            doNotShowWhenCreating: true,
          },
        ]}
        showRefreshButton={true}
        filters={[
          {
            field: {
              probe: {
                name: true,
              },
            },
            type: FieldType.Text,
            title: "Probe Name",
          },
          {
            field: {
              isEnabled: true,
            },
            title: "Enabled",
            type: FieldType.Boolean,
          },
        ]}
        columns={[
          {
            field: {
              probe: {
                name: true,
                iconFileId: true,
              },
            },

            title: "Probe",
            type: FieldType.Entity,
            getElement: (item: MonitorProbe): ReactElement => {
              return <ProbeElement probe={item["probe"]} />;
            },
          },
          {
            field: {
              probe: {
                connectionStatus: true,
                // When a disconnected one was last seen (#9597).
                lastAlive: true,
                /*
                 * Whether it is behind on its monitor checks, since when
                 * and by how much: a probe handed no monitors to check said
                 * Connected here for twelve hours. Its device polls are not
                 * this monitor's.
                 */
                checksLateSince: true,
                checksLastLateAt: true,
                checksLastLateDueAt: true,
              },
            },
            title: "Probe Status",
            type: FieldType.Text,

            getElement: (item: MonitorProbe): ReactElement => {
              return <ProbeStatusElement probe={item["probe"]!} />;
            },
          },
          {
            field: {
              lastPingAt: true,
            },
            title: "Last Monitored At",
            type: FieldType.DateTime,

            noValueMessage: "Will be picked up by this probe soon.",
          },
          {
            field: {
              isEnabled: true,
            },
            title: "Enabled",
            type: FieldType.Boolean,
          },
        ]}
      />
    );
  };

  const getPageContent: GetReactElementFunction = (): ReactElement => {
    /*
     * The error first: a monitor that could not be read has no type, and
     * waiting for one kept the loader up for good.
     */
    if (error) {
      return <ErrorMessage message={error} />;
    }

    if (isLoading || !monitor || !monitorType) {
      return <PageSkeleton shape="table" />;
    }

    if (!MonitorTypeHelper.isProbableMonitor(monitorType)) {
      const isManual: boolean = MonitorTypeHelper.isManualMonitor(monitorType);

      return (
        <EmptyState
          id={NOT_CHECKED_BY_PROBES_TEST_ID}
          icon={IconProp.Signal}
          title={
            isManual
              ? ProbesAndIntervalCopy.manualMonitorTitle
              : ProbesAndIntervalCopy.notCheckedByProbesTitle
          }
          description={
            isManual
              ? ProbesAndIntervalCopy.manualMonitorDescription
              : ProbesAndIntervalCopy.notCheckedByProbesDescription
          }
        />
      );
    }

    return (
      <Fragment>
        <DiffersFromTemplateNotice
          monitorId={modelId}
          part={MonitorTemplatePart.Interval}
          monitorTemplate={monitor.monitorTemplate}
          refreshToggle={savedCount.toString()}
          onSynced={() => {
            void fetchItem();
          }}
        />

        <MonitoringIntervalCard
          key={`interval-${modelIdString}`}
          monitorId={modelId}
          monitorType={monitorType}
          initialInterval={monitor.monitoringInterval}
          onSaved={onIntervalSaved}
        />

        {getProbesTable()}

        <ProbeAgreementCard
          key={`agreement-${modelIdString}`}
          monitorId={modelId}
          initialValue={monitor.minimumProbeAgreement}
          onSaved={onIntervalSaved}
        />
      </Fragment>
    );
  };

  return (
    <Fragment>
      <DisabledWarning monitorId={modelId} />
      {getPageContent()}
      {showViewLogsModal && monitorType && (
        <Modal
          title={"Monitoring Summary"}
          isLoading={false}
          modalWidth={ModalWidth.Large}
          onSubmit={() => {
            setShowViewLogsModal(false);
          }}
          submitButtonText={"Close"}
          submitButtonStyleType={ButtonStyleType.NORMAL}
        >
          <SummaryInfo monitorType={monitorType} probeMonitorResponses={logs} />
        </Modal>
      )}
    </Fragment>
  );
};

export default MonitorProbes;
