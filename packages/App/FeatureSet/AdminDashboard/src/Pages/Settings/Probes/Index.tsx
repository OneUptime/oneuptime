import useRowsSetByEnvironment, {
  RowsSetByEnvironment,
} from "../../../Components/SetByEnvironment/useRowsSetByEnvironment";
import AdminModelAPI from "../../../Utils/ModelAPI";
import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import { GLOBAL_PROBE } from "../../../Utils/SetByEnvironment";
import DashboardSideMenu from "../SideMenu";
import Route from "Common/Types/API/Route";
import IsNull from "Common/Types/BaseDatabase/IsNull";
import GlobalProbeStatusElement from "../../../Components/Probe/GlobalProbeStatus";
import MoveGlobalProbeMonitors from "../../../Components/Probe/MoveGlobalProbeMonitors";
import AddGlobalProbeToMonitors from "../../../Components/Probe/AddGlobalProbeToMonitors";
import { ErrorFunction, VoidFunction } from "Common/Types/FunctionTypes";
import { ActionButtonPlacement } from "Common/UI/Components/ActionButton/ActionButtonSchema";
import Banner from "Common/UI/Components/Banner/Banner";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import IconProp from "Common/Types/Icon/IconProp";
import { FormFieldCollapsibleSection } from "Common/UI/Components/Forms/Types/Field";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import { getAdvancedFormSection } from "Common/UI/Components/Forms/Utils/AdvancedFormSection";
import ConfirmModal from "Common/UI/Components/Modal/ConfirmModal";
import ModelTable from "Common/UI/Components/ModelTable/ModelTable";
import Page from "Common/UI/Components/Page/Page";
import ProbeElement from "Common/UI/Components/Probe/Probe";
import FieldType from "Common/UI/Components/Types/FieldType";
import Probe from "Common/Models/DatabaseModels/Probe";
import React, { FunctionComponent, ReactElement, useState } from "react";
import { useTranslation } from "react-i18next";
import { drawsItsOwnLines } from "Common/UI/Components/Table/ColumnLineText";

/*
 * Whether new monitors start with a global probe selected
 * (Probe.shouldAutoEnableProbeOnNewMonitors, #12954, #1943), named as a
 * project's custom probes name it (the Dashboard's ProbeOnNewMonitorsCopy).
 * On for a global probe created here, as it is for one that registers
 * itself: the column's default, off, is a custom probe's. A project that
 * turned off Add global probes to new monitors never gets it.
 */
export const GLOBAL_PROBE_ON_NEW_MONITORS_COPY: {
  switchTitle: string;
  columnTitle: string;
  description: string;
} = {
  switchTitle: "Add to new monitors",
  columnTitle: "Added to New Monitors",
  description:
    "New monitors start with this probe selected, in every project that adds global probes to new monitors.",
};

const MORE_FIELDS: FormFieldCollapsibleSection<Probe> =
  getAdvancedFormSection<Probe>();

const Settings: FunctionComponent = (): ReactElement => {
  const { t } = useTranslation();
  const [showKeyModal, setShowKeyModal] = useState<boolean>(false);

  const [currentProbe, setCurrentProbe] = useState<Probe | null>(null);

  // The probe whose monitors Move Monitors moves (#12952), while its dialog is open.
  const [probeToMoveFrom, setProbeToMoveFrom] = useState<Probe | null>(null);

  // The probe Add to Existing Monitors adds (#12954), while its dialog is open.
  const [probeToAddToMonitors, setProbeToAddToMonitors] =
    useState<Probe | null>(null);

  // The probes that register themselves, whose name or description is changed there.
  const setByEnvironment: RowsSetByEnvironment = useRowsSetByEnvironment({
    by: GLOBAL_PROBE,
    route: "/probe/set-by-environment",
  });

  return (
    <Page
      title={t("pages.settings.title")}
      isTitleTranslated={true}
      breadcrumbLinks={[
        {
          title: t("breadcrumbs.adminDashboard"),
          isTitleTranslated: true,
          to: RouteUtil.populateRouteParams(RouteMap[PageMap.HOME] as Route),
        },
        {
          title: t("breadcrumbs.settings"),
          isTitleTranslated: true,
          to: RouteUtil.populateRouteParams(
            RouteMap[PageMap.SETTINGS] as Route,
          ),
        },
        {
          title: t("breadcrumbs.globalProbes"),
          isTitleTranslated: true,
          to: RouteUtil.populateRouteParams(
            RouteMap[PageMap.SETTINGS_PROBES] as Route,
          ),
        },
      ]}
      sideMenu={<DashboardSideMenu />}
    >
      {/* Project Settings View  */}

      <Banner
        openInNewTab={true}
        title={t("pages.settings.probes.bannerTitle")}
        description={t("pages.settings.probes.bannerGuide")}
        link={Route.fromString("/docs/probe/custom-probe")}
        hideOnMobile={true}
      />

      <ModelTable<Probe>
        userPreferencesKey={"admin-probes-table"}
        modelType={Probe}
        id="probes-table"
        name="Settings > Global Probes"
        isDeleteable={true}
        isEditable={true}
        isCreateable={true}
        onFetchSuccess={setByEnvironment.read}
        rowLocksKey={setByEnvironment.key}
        getPartialEditForm={setByEnvironment.getPartialEditForm}
        cardProps={{
          title: t("pages.settings.probes.cardTitle"),
          description: t("pages.settings.probes.cardDescription"),
        }}
        query={{
          projectId: new IsNull(),
          isGlobalProbe: true,
        }}
        modelAPI={AdminModelAPI}
        noItemsMessage={t("pages.settings.probes.emptyMessage")}
        showRefreshButton={true}
        onBeforeCreate={(item: Probe) => {
          item.isGlobalProbe = true;
          // On unless turned off, as for a probe that registers itself.
          if (typeof item.shouldAutoEnableProbeOnNewMonitors !== "boolean") {
            item.shouldAutoEnableProbeOnNewMonitors = true;
          }
          return Promise.resolve(item);
        }}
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
            collapsibleSection: MORE_FIELDS,
          },
          {
            field: {
              shouldAutoEnableProbeOnNewMonitors: true,
            },
            title: GLOBAL_PROBE_ON_NEW_MONITORS_COPY.switchTitle,
            description: GLOBAL_PROBE_ON_NEW_MONITORS_COPY.description,
            fieldType: FormFieldSchemaType.Toggle,
            required: false,
            collapsibleSection: MORE_FIELDS,
            // As a probe that registers itself: on, unless turned off here.
            defaultValue: true,
          },
        ]}
        selectMoreFields={{
          key: true,
          iconFileId: true,
          // Whether it is behind, and how far (GlobalProbeStatus).
          checksLateSince: true,
          checksLastLateAt: true,
          checksLastLateDueAt: true,
          devicePollsLateSince: true,
          devicePollsLastLateAt: true,
          devicePollsLastLateDueAt: true,
        }}
        actionButtons={[
          {
            title: t("pages.settings.probes.showIdKey"),
            icon: IconProp.Key,
            buttonStyleType: ButtonStyleType.NORMAL,
            // Reveals the ID and key for copying - a utility, never the row button.
            placement: ActionButtonPlacement.MoreMenu,
            onClick: async (
              item: Probe,
              onCompleteAction: VoidFunction,
              onError: ErrorFunction,
            ) => {
              try {
                setCurrentProbe(item);
                setShowKeyModal(true);

                onCompleteAction();
              } catch (err) {
                onCompleteAction();
                onError(err as Error);
              }
            },
          },
          {
            /*
             * This probe on the monitors there are already, in every
             * project that adds global probes to new monitors: Add to new
             * monitors puts it on the ones made from now on (#12954).
             */
            title: t("pages.settings.probes.addToExistingMonitors"),
            icon: IconProp.Add,
            buttonStyleType: ButtonStyleType.NORMAL,
            placement: ActionButtonPlacement.MoreMenu,
            onClick: async (
              item: Probe,
              onCompleteAction: VoidFunction,
              onError: ErrorFunction,
            ) => {
              try {
                setProbeToAddToMonitors(item);

                onCompleteAction();
              } catch (err) {
                onCompleteAction();
                onError(err as Error);
              }
            },
          },
          {
            /*
             * Every monitor of this probe, in every project, to another
             * global probe: a probe that came back under a new key left its
             * monitors on its old row (#12952).
             */
            title: t("pages.settings.probes.moveMonitors"),
            icon: IconProp.ArrowCircleRight,
            buttonStyleType: ButtonStyleType.NORMAL,
            placement: ActionButtonPlacement.MoreMenu,
            onClick: async (
              item: Probe,
              onCompleteAction: VoidFunction,
              onError: ErrorFunction,
            ) => {
              try {
                setProbeToMoveFrom(item);

                onCompleteAction();
              } catch (err) {
                onCompleteAction();
                onError(err as Error);
              }
            },
          },
        ]}
        filters={[
          {
            field: {
              name: true,
            },
            title: "Name",
            type: FieldType.Text,
          },
          {
            field: {
              description: true,
            },
            title: "Description",
            type: FieldType.LongText,
          },
          {
            field: {
              shouldAutoEnableProbeOnNewMonitors: true,
            },
            title: GLOBAL_PROBE_ON_NEW_MONITORS_COPY.columnTitle,
            type: FieldType.Boolean,
          },
        ]}
        columns={[
          {
            field: {
              name: true,
            },
            title: "Name",
            type: FieldType.Text,

            // A mark beside the name: the name reads its own way, the cell the page's.
            getLineText: drawsItsOwnLines,
            getElement: (item: Probe): ReactElement => {
              return setByEnvironment.withMark(
                item,
                <ProbeElement probe={item} />,
              );
            },
          },
          {
            field: {
              description: true,
            },
            title: "Description",
            type: FieldType.LongText,
            hideOnMobile: true,
          },
          {
            field: {
              shouldAutoEnableProbeOnNewMonitors: true,
            },
            title: GLOBAL_PROBE_ON_NEW_MONITORS_COPY.columnTitle,
            type: FieldType.Boolean,
            hideOnMobile: true,
          },
          {
            field: {
              lastAlive: true,
            },
            title: "Status",
            type: FieldType.Text,

            // As OneUptime Health shows it: Connected, Behind by how far (#9488) or Disconnected.
            getElement: (item: Probe): ReactElement => {
              return <GlobalProbeStatusElement probe={item} />;
            },
          },
        ]}
      />

      {showKeyModal && currentProbe ? (
        <ConfirmModal
          title={t("pages.settings.probes.keyModalTitle")}
          isTitleTranslated={true}
          description={
            <div>
              <span>{t("pages.settings.probes.keyModalSecret")}</span>
              <br />
              <br />
              <span>
                <b>{t("pages.settings.probes.probeIdLabel")} </b>{" "}
                {currentProbe["_id"]?.toString()}
              </span>
              <br />
              <br />
              <span>
                <b>{t("pages.settings.probes.probeKeyLabel")} </b>{" "}
                {currentProbe["key"]?.toString()}
              </span>
            </div>
          }
          submitButtonText={t("common.close")}
          submitButtonType={ButtonStyleType.NORMAL}
          onSubmit={async () => {
            setShowKeyModal(false);
          }}
        />
      ) : (
        <></>
      )}

      {probeToAddToMonitors ? (
        <AddGlobalProbeToMonitors
          probe={probeToAddToMonitors}
          onClose={() => {
            setProbeToAddToMonitors(null);
          }}
        />
      ) : (
        <></>
      )}

      {probeToMoveFrom ? (
        <MoveGlobalProbeMonitors
          probe={probeToMoveFrom}
          onClose={() => {
            setProbeToMoveFrom(null);
          }}
        />
      ) : (
        <></>
      )}
    </Page>
  );
};

export default Settings;
