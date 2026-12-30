import LabelsElement from "Common/UI/Components/Label/Labels";
import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import PageComponentProps from "../../PageComponentProps";
import MonitorsTable from "../../../Components/Monitor/MonitorTable";
import { getMonitorTemplateFacetSelection } from "../../../Components/Monitor/MonitorFacets";
import { getMonitorListRouteForFacet } from "../../../Components/Monitor/MonitorListFacetRoute";
import Route from "Common/Types/API/Route";
import IconProp from "Common/Types/Icon/IconProp";
import { ErrorFunction, VoidFunction } from "Common/Types/FunctionTypes";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import ModelDelete from "Common/UI/Components/ModelDelete/ModelDelete";
import CustomFieldsDetail from "Common/UI/Components/CustomFields/CustomFieldsDetail";
import CardModelDetail from "Common/UI/Components/ModelDetail/CardModelDetail";
import FieldType from "Common/UI/Components/Types/FieldType";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import { ModalWidth } from "Common/UI/Components/Modal/Modal";
import API from "Common/UI/Utils/API/API";
import BasicFormModal from "Common/UI/Components/FormModal/BasicFormModal";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "Common/UI/Utils/Project";
import Query from "Common/Types/BaseDatabase/Query";
import Navigation from "Common/UI/Utils/Navigation";
import Toast from "Common/UI/Utils/Toast";
import Label from "Common/Models/DatabaseModels/Label";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import MonitorCustomField from "Common/Models/DatabaseModels/MonitorCustomField";
import MonitorTemplate from "Common/Models/DatabaseModels/MonitorTemplate";
import MonitorTemplateCustomFieldUtil from "Common/Utils/Monitor/MonitorTemplateCustomFieldUtil";
import NetworkDeviceMonitorTemplateUtil from "Common/Utils/Monitor/NetworkDeviceMonitorTemplateUtil";
import {
  getLinkableMonitorsQuery,
  LinkableMonitorsQuery,
} from "Common/Utils/Monitor/MonitorTemplateLinkableMonitors";
import MonitorStepsType from "Common/Types/Monitor/MonitorSteps";
import MonitorType, {
  MonitorTypeHelper,
} from "Common/Types/Monitor/MonitorType";
import getMonitorTypeFormField from "../../../Utils/Form/Monitor/MonitorTypeFormField";
import MonitorStepsForm from "../../../Components/Form/Monitor/MonitorSteps";
import { MonitorTemplateSyncFieldsSummary } from "../../../Components/Form/Monitor/MonitorTemplateSyncFields";
import MonitorStepsViewer from "../../../Components/Monitor/MonitorSteps/MonitorSteps";
import { getMonitoringIntervalOptions } from "../../../Utils/MonitorIntervalDropdownOptions";
import MonitoringIntervalElement from "../../../Components/Monitor/MonitoringIntervalElement";
import { CustomElementProps } from "Common/UI/Components/Forms/Types/Field";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import useTranslator from "Common/UI/Utils/UseTranslator";
import useVisibilityAwareInterval from "Common/UI/Hooks/useVisibilityAwareInterval";
import {
  translatableTerm,
  translationKey,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";
import {
  LINKED_MONITORS_TITLE,
  RESOLVED_BY_SYNC,
  SYNC_TO_LINKED_MONITORS_TITLES,
  SYNCED_MONITOR_RESULT,
} from "./MonitorTemplateLinkedMonitorsWords";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import {
  MonitorTemplateChangeKind,
  MonitorTemplateChangeView,
} from "Common/Types/Monitor/MonitorTemplateChange";
import MonitorTemplateChangeDialog, {
  MonitorTemplateChangeDialogMode,
} from "../../../Components/Monitor/TemplateChange/MonitorTemplateChangeDialog";
import MonitorTemplateDeleteChoice from "../../../Components/Monitor/TemplateChange/MonitorTemplateDeleteChoice";
import {
  APPLY_SETTINGS_DESCRIPTION,
  APPLY_SETTINGS_TITLE,
  DeleteChoice,
  getMonitorsReached,
} from "../../../Components/Monitor/TemplateChange/MonitorTemplateChangeModel";
import {
  getActiveMonitorTemplateChanges,
  getMonitorTemplateDifferences,
  MonitorTemplateDifferences,
  startMonitorTemplateChange,
} from "../../../Components/Monitor/TemplateChange/MonitorTemplateChangeApi";
import MonitorsThatDifferNotice, {
  MONITORS_THAT_DIFFER,
} from "../../../Components/Monitor/TemplateChange/MonitorsThatDifferNotice";
import MonitorTemplateSyncDialog, {
  ComponentProps as MonitorTemplateSyncDialogProps,
  MonitorTemplatePart,
} from "../../../Components/Monitor/TemplateChange/MonitorTemplateSyncDialog";

// How often the line about a change still running is read again.
export const ACTIVE_CHANGE_REFRESH_MS: number = 10 * 1000;

const MonitorTemplatesView: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const translator: Translator = useTranslator();
  /*
   * Memoize modelId so child components (CardModelDetail / ModelDetail) get a
   * stable reference. Without this, Navigation.getLastParamAsObjectID() returns
   * a new ObjectID every render, ModelDetail's useEffect dep changes, and the
   * page re-fetches in a loop — that's the flicker.
   */
  const modelId: ObjectID = useMemo(() => {
    return Navigation.getLastParamAsObjectID();
  }, []);

  /*
   * Memoized so MonitorsTable's underlying ModelTable doesn't see a new query
   * reference every render — that would cancel the in-flight fetch and refetch
   * each time, contributing to the flicker.
   */
  const linkedMonitorsQuery: Query<Monitor> = useMemo(() => {
    return {
      projectId: ProjectUtil.getCurrentProjectId()!,
      monitorTemplateId: modelId,
    };
  }, [modelId]);

  /*
   * monitorType is loaded once at the top so the Criteria and Interval cards
   * can decide whether to render. Each card otherwise fetches its own slice of
   * the template independently.
   */
  const [monitorType, setMonitorType] = useState<MonitorType | undefined>(
    undefined,
  );
  const [templateMonitorSteps, setTemplateMonitorSteps] = useState<
    MonitorStepsType | undefined
  >(undefined);

  /*
   * The default monitor name this template gives the monitors it creates.
   * The criteria form quotes it when it seeds criteria ("Check if <name>
   * is offline"), and compares against those same seeded strings to tell
   * criteria nobody has edited from criteria somebody has - so handing it
   * the wrong name costs both a readable criteria and that comparison.
   *
   * Optional since issue #3486, hence the template's own name beside it:
   * the seeded strings are persisted into monitorSteps and inherited by
   * every monitor made from this template, so a blank here has to fall back
   * to something readable rather than seed "Check if  is offline" forever.
   */
  const [templateMonitorName, setTemplateMonitorName] = useState<string>("");
  const [templateName, setTemplateName] = useState<string>("");

  const criteriaSeedMonitorName: string = templateMonitorName || templateName;

  const [linkedMonitorCount, setLinkedMonitorCount] = useState<number | null>(
    null,
  );

  // The sync somebody asked for, while its dialog asks whether to go on.
  const [askedSync, setAskedSync] = useState<
    MonitorTemplateSyncDialogProps["sync"] | null
  >(null);

  // How the linked monitors differ from the template; null until it is read.
  const [differences, setDifferences] =
    useState<MonitorTemplateDifferences | null>(null);

  /*
   * Reported by the Custom Field Defaults card itself rather than fetched
   * here, so it reflects an edit made on this page without a second read.
   */
  const [templateCustomFields, setTemplateCustomFields] = useState<JSONObject>(
    {},
  );

  const [showLinkModal, setShowLinkModal] = useState<boolean>(false);
  const [isLinking, setIsLinking] = useState<boolean>(false);
  const [linkError, setLinkError] = useState<string>("");

  /*
   * What the picker lists, searched on the server (#10399): the project's
   * monitors of the template's type that are not linked to it, archived
   * ones left out. Memoized, as the query is part of what the picker
   * searches again on.
   */
  const linkableMonitorsQuery: LinkableMonitorsQuery | undefined =
    useMemo(() => {
      if (!monitorType) {
        return undefined;
      }

      return getLinkableMonitorsQuery({
        monitorTemplateId: modelId,
        monitorType: monitorType,
      });
    }, [monitorType, modelId]);

  /*
   * A change of the linked monitors' template (issues #11260, #11266): one
   * monitor's Unlink from Template, or the progress of a change the server
   * runs - Link Existing Monitors, the table's Move to Another Template and
   * Unlink from Template, a Delete that clears the monitors first.
   */
  const [templateChangeDialog, setTemplateChangeDialog] = useState<{
    mode: MonitorTemplateChangeDialogMode;
    monitors?: Array<Monitor> | undefined;
    changeId?: string | undefined;
  } | null>(null);

  // A change of this template's monitors still running, for anyone opening the page.
  const [activeChange, setActiveChange] =
    useState<MonitorTemplateChangeView | null>(null);

  // What the template's Delete does to the monitors linked to it.
  const [deleteChoice, setDeleteChoice] = useState<DeleteChoice>(
    DeleteChoice.KeepSettings,
  );
  // The change a Delete that clears the monitors first started, for its progress.
  const deleteChangeIdRef: React.MutableRefObject<string | null> = useRef<
    string | null
  >(null);

  // Bumping this triggers a refetch in the linked-monitors MonitorTable.
  const [tableRefreshToggle, setTableRefreshToggle] = useState<string>(
    Math.random().toString(),
  );

  const fetchLinkedMonitorCount: () => Promise<void> =
    async (): Promise<void> => {
      try {
        const count: number = await ModelAPI.count<Monitor>({
          modelType: Monitor,
          query: {
            projectId: ProjectUtil.getCurrentProjectId()!,
            monitorTemplateId: modelId,
          },
        });
        setLinkedMonitorCount(count);
      } catch {
        /*
         * Surface as 0 — the table is the source of truth and will still
         * render whatever monitors actually match.
         */
        setLinkedMonitorCount(0);
      }
    };

  const fetchDifferences: () => Promise<void> = async (): Promise<void> => {
    try {
      setDifferences(await getMonitorTemplateDifferences(modelId.toString()));
    } catch {
      // Nothing is said of what could not be compared: the sync buttons stay.
      setDifferences(null);
    }
  };

  // The running change the page shows, to tell when it has finished.
  const shownActiveChangeId: React.MutableRefObject<string | null> = useRef<
    string | null
  >(null);

  // Everything the page says about the linked monitors, read again.
  const readLinkedMonitors: () => void = (): void => {
    void fetchLinkedMonitorCount();
    void fetchDifferences();
    setTableRefreshToggle(Math.random().toString());
  };

  const fetchActiveChange: () => Promise<void> = async (): Promise<void> => {
    try {
      const changes: Array<MonitorTemplateChangeView> =
        await getActiveMonitorTemplateChanges(modelId.toString());
      const next: MonitorTemplateChangeView | null = changes[0] || null;

      // A change that was running has finished: what it changed is read again.
      if (
        shownActiveChangeId.current &&
        shownActiveChangeId.current !== next?.id
      ) {
        readLinkedMonitors();
      }

      shownActiveChangeId.current = next?.id || null;
      setActiveChange(next);
    } catch {
      // Nothing to show: the change, if any, still runs on the server.
      setActiveChange(null);
    }
  };

  const onTemplateChanged: () => void = (): void => {
    readLinkedMonitors();
    void fetchActiveChange();
  };

  const goToTemplates: () => void = (): void => {
    Navigation.navigate(
      RouteUtil.populateRouteParams(
        RouteMap[PageMap.MONITORS_SETTINGS_TEMPLATES] as Route,
        { modelId },
      ),
    );
  };

  /*
   * A change running while its dialog is closed: the line about it is read
   * again every ten seconds, so its count moves, and it goes - the page
   * reading its monitors again - once the change is done. The dialog, when
   * open, follows the change itself. Paused while the tab is hidden, once on
   * coming back, and never on top of a read still running (#12692).
   */
  const activeChangeId: string | null = activeChange?.id || null;
  const isTemplateChangeDialogOpen: boolean = Boolean(templateChangeDialog);

  useVisibilityAwareInterval(
    fetchActiveChange,
    activeChangeId && !isTemplateChangeDialogOpen
      ? ACTIVE_CHANGE_REFRESH_MS
      : null,
  );

  useEffect(() => {
    void fetchLinkedMonitorCount();
    void fetchDifferences();
    void fetchActiveChange();

    const fetchMonitorType: () => Promise<void> = async (): Promise<void> => {
      try {
        const item: MonitorTemplate | null =
          await ModelAPI.getItem<MonitorTemplate>({
            modelType: MonitorTemplate,
            id: modelId,
            select: {
              monitorType: true,
              monitorSteps: true,
              monitorName: true,
              templateName: true,
            },
          });
        setMonitorType(item?.monitorType);
        setTemplateMonitorSteps(item?.monitorSteps);
        setTemplateMonitorName(item?.monitorName?.trim() || "");
        setTemplateName(item?.templateName?.trim() || "");
      } catch {
        // Leave undefined — the dependent cards will simply not render.
      }
    };

    fetchMonitorType();
  }, []);

  const askToSyncLinkedMonitors: (part: MonitorTemplatePart) => void = (
    part: MonitorTemplatePart,
  ): void => {
    setAskedSync({ part: part, linkedMonitorCount: linkedMonitorCount ?? 0 });
  };

  const onMonitorSynced: (monitor: Monitor, resolvedCount: number) => void = (
    monitor: Monitor,
    resolvedCount: number,
  ): void => {
    setAskedSync(null);
    Toast.success(
      translator.translateTemplate(SYNCED_MONITOR_RESULT, {
        monitorName: monitor.name || translatableTerm("this monitor"),
      }),
      {
        description:
          resolvedCount > 0
            ? translator.translatePlural(RESOLVED_BY_SYNC, resolvedCount)
            : undefined,
      },
    );
    readLinkedMonitors();
  };

  /*
   * Link Existing Monitors (issues #11260, #11266): every monitor picked, as
   * one change the server runs - with the template's criteria and interval,
   * unless switched off - and its progress in a dialog of its own. It used
   * to be a request per monitor from the browser, which refused every
   * monitor an import had made ("851 of 851 monitors could not be linked")
   * and stopped when the page closed.
   */
  const onLinkSubmit: (formData: {
    monitorIds: Array<string>;
    applyTemplateSettings?: boolean | undefined;
  }) => Promise<void> = async (formData: {
    monitorIds: Array<string>;
    applyTemplateSettings?: boolean | undefined;
  }): Promise<void> => {
    const monitorIds: Array<string> = formData.monitorIds || [];
    if (monitorIds.length === 0) {
      setLinkError("Select at least one monitor to link.");
      return;
    }

    setIsLinking(true);
    setLinkError("");

    try {
      const started: MonitorTemplateChangeView =
        await startMonitorTemplateChange({
          monitorTemplateId: modelId.toString(),
          settings: {
            kind: MonitorTemplateChangeKind.Link,
            applyTemplateSettings: formData.applyTemplateSettings !== false,
            clearTemplateSettings: false,
            deleteTemplateWhenDone: false,
          },
          monitorIds: monitorIds,
        });

      setShowLinkModal(false);
      setTemplateChangeDialog({
        mode: MonitorTemplateChangeDialogMode.Progress,
        changeId: started.id,
      });
      void fetchActiveChange();
    } catch (e) {
      setLinkError(API.getFriendlyMessage(e));
    } finally {
      setIsLinking(false);
    }
  };

  const syncCriteriaButtonTitle: string =
    linkedMonitorCount === null
      ? "Sync Criteria to Linked Monitors"
      : translator.translatePlural(
          SYNC_TO_LINKED_MONITORS_TITLES.criteria,
          linkedMonitorCount,
        );

  const syncIntervalButtonTitle: string =
    linkedMonitorCount === null
      ? "Sync Interval to Linked Monitors"
      : translator.translatePlural(
          SYNC_TO_LINKED_MONITORS_TITLES.interval,
          linkedMonitorCount,
        );

  const syncLabelsButtonTitle: string =
    linkedMonitorCount === null
      ? "Sync Labels to Linked Monitors"
      : translator.translatePlural(
          SYNC_TO_LINKED_MONITORS_TITLES.labels,
          linkedMonitorCount,
        );

  const syncCustomFieldsButtonTitle: string =
    linkedMonitorCount === null
      ? "Sync Custom Fields to Linked Monitors"
      : translator.translatePlural(
          SYNC_TO_LINKED_MONITORS_TITLES.customFields,
          linkedMonitorCount,
        );

  /*
   * A template with no defaults set has nothing to push: its button says so,
   * and stays visible so the sentence has somewhere to hang.
   */
  const customFieldDefaultNames: Array<string> = Object.keys(
    MonitorTemplateCustomFieldUtil.getDefaults(templateCustomFields),
  );

  const hasCustomFieldDefaults: boolean = customFieldDefaultNames.length > 0;

  /*
   * What the page says of the monitors that differ, above the card they
   * differ from, with that card's sync button. Not while a change runs: it
   * may be the one that brings them in line.
   */
  const criteriaDiffer: boolean =
    !activeChange && Boolean(differences?.criteria.count);
  const intervalDiffers: boolean =
    !activeChange && Boolean(differences?.interval.count);

  /*
   * The count goes in the title rather than only inside the sync buttons: "how
   * many monitors would a template edit touch" is the question this page is
   * open to answer, and it should be answerable without reading a button that
   * is about to overwrite them.
   */
  const linkedMonitorsTitle: string =
    linkedMonitorCount === null
      ? "Linked Monitors"
      : translator.translateTemplate(LINKED_MONITORS_TITLE, {
          count: translator.formatNumber(linkedMonitorCount),
        });

  return (
    <Fragment>
      {/* Template Info — identity of the template itself. */}
      <CardModelDetail<MonitorTemplate>
        name="Template Info"
        cardProps={{
          title: "Template Info",
          description: "Identity for this monitor template.",
          buttons: [
            {
              title: "Create Monitor from Template",
              icon: IconProp.Add,
              buttonStyle: ButtonStyleType.PRIMARY,
              onClick: () => {
                const createRoute: Route = RouteUtil.populateRouteParams(
                  RouteMap[PageMap.MONITOR_CREATE] as Route,
                );
                Navigation.navigate(
                  createRoute.addQueryParams({
                    monitorTemplateId: modelId.toString(),
                  }),
                );
              },
            },
          ],
        }}
        isEditable={true}
        editButtonText="Edit Template Info"
        formFields={[
          {
            field: {
              templateName: true,
            },
            title: "Template Name",
            fieldType: FormFieldSchemaType.Text,
            required: true,
            placeholder: "Production API Health",
            hideColumnDescription: true,
            validation: {
              minLength: 2,
            },
          },
          {
            field: {
              templateDescription: true,
            },
            title: "Template Description",
            // Optional, and clearable back to blank (see Monitor Templates).
            fieldType: FormFieldSchemaType.LongText,
            required: false,
            placeholder: "What is this template for?",
            hideColumnDescription: true,
          },
        ]}
        /*
         * The template's own name is the stand-in the criteria editor seeds
         * with while the optional default monitor name is blank (issue
         * #3486), so a rename here has to reach that state too.
         */
        onSaveSuccess={(item: MonitorTemplate) => {
          if (item.templateName?.trim()) {
            setTemplateName(item.templateName.trim());
          }
        }}
        modelDetailProps={{
          showDetailsInNumberOfColumns: 2,
          modelType: MonitorTemplate,
          id: "model-detail-monitor-template-info",
          fields: [
            {
              field: {
                _id: true,
              },
              title: "Monitor Template ID",
              fieldType: FieldType.ObjectID,
            },
            {
              field: {
                templateName: true,
              },
              title: "Template Name",
              fieldType: FieldType.Text,
            },
            {
              field: {
                templateDescription: true,
              },
              title: "Template Description",
              fieldType: FieldType.LongText,
              placeholder: "No description",
            },
            {
              field: {
                createdAt: true,
              },
              title: "Created At",
              fieldType: FieldType.DateTime,
            },
          ],
          modelId: modelId,
        }}
      />

      {/* Monitor Defaults — what new monitors created from this template start with. */}
      <CardModelDetail<MonitorTemplate>
        name="Monitor Defaults"
        cardProps={{
          title: "Monitor Defaults",
          description:
            "Default name, description, and type applied to monitors created from this template.",
        }}
        createEditModalWidth={ModalWidth.Large}
        isEditable={true}
        editButtonText="Edit Monitor Defaults"
        formFields={[
          {
            field: {
              monitorName: true,
            },
            title: "Default Monitor Name",
            /*
             * Optional, and clearable back to blank, since issue #3486 - see
             * the note on the model column. No minLength, because a field
             * that accepts nothing at all has no business rejecting a
             * one-character name.
             */
            description:
              "Default name applied to monitors created from this template. Leave it blank to name each monitor after the resource it watches.",
            fieldType: FormFieldSchemaType.Text,
            required: false,
            placeholder: "Monitor Name",
          },
          {
            field: {
              monitorDescription: true,
            },
            title: "Default Monitor Description",
            fieldType: FormFieldSchemaType.LongText,
            required: false,
            placeholder: "Description",
            hideColumnDescription: true,
          },
          // The same picker as Create Monitor (MonitorTypeFormField).
          getMonitorTypeFormField<MonitorTemplate>({
            description: "What kind of monitor will this template produce?",
          }),
        ]}
        onSaveSuccess={(item: MonitorTemplate) => {
          if (item.monitorType) {
            setMonitorType(item.monitorType as MonitorType);
          }

          /*
           * Assigned unconditionally: the name is clearable now, and a
           * truthiness guard here would leave the criteria editor quoting a
           * default name the template no longer carries.
           */
          setTemplateMonitorName(item.monitorName?.trim() || "");
        }}
        modelDetailProps={{
          showDetailsInNumberOfColumns: 2,
          modelType: MonitorTemplate,
          id: "model-detail-monitor-template-defaults",
          onItemLoaded: (item: MonitorTemplate) => {
            if (item.monitorType && !monitorType) {
              setMonitorType(item.monitorType as MonitorType);
            }

            if (item.monitorName?.trim() && !templateMonitorName) {
              setTemplateMonitorName(item.monitorName.trim());
            }
          },
          fields: [
            {
              field: {
                monitorName: true,
              },
              title: "Default Monitor Name",
              fieldType: FieldType.Text,
              /*
               * Rendered when the column is empty. Without it the row is a
               * labelled blank, which reads as a failed load rather than as
               * the deliberate "name monitors after the resource" choice.
               */
              placeholder: "Named after the resource",
            },
            {
              field: {
                monitorType: true,
              },
              title: "Monitor Type",
              fieldType: FieldType.Text,
            },
            {
              field: {
                monitorDescription: true,
              },
              title: "Default Monitor Description",
              fieldType: FieldType.LongText,
            },
          ],
          modelId: modelId,
        }}
      />

      {differences && criteriaDiffer && (
        <MonitorsThatDifferNotice
          sentence={MONITORS_THAT_DIFFER.criteria}
          linkedMonitors={differences.linkedMonitors}
          differ={differences.criteria}
          buttonTitle={syncCriteriaButtonTitle}
          isButtonTitleTranslated={linkedMonitorCount !== null}
          onSync={() => {
            askToSyncLinkedMonitors(MonitorTemplatePart.Criteria);
          }}
          dataTestId="monitor-template-criteria-differ"
        />
      )}

      {/* Criteria — only meaningful for non-Manual monitor types. */}
      {monitorType && monitorType !== MonitorType.Manual && (
        <CardModelDetail<MonitorTemplate>
          key={monitorType}
          name="Criteria"
          cardProps={{
            title: "Criteria",
            description:
              "What this template watches for and when it should fire.",
            buttons: criteriaDiffer
              ? []
              : [
                  {
                    title: syncCriteriaButtonTitle,
                    icon: IconProp.Refresh,
                    buttonStyle: ButtonStyleType.NORMAL,
                    disabled: linkedMonitorCount === 0,
                    onClick: () => {
                      askToSyncLinkedMonitors(MonitorTemplatePart.Criteria);
                    },
                  },
                ],
          }}
          createEditModalWidth={ModalWidth.Large}
          isEditable={true}
          editButtonText="Edit Criteria"
          onBeforeUpdate={async (
            item: MonitorTemplate,
          ): Promise<MonitorTemplate> => {
            if (
              monitorType === MonitorType.NetworkDevice &&
              item.monitorSteps
            ) {
              item.monitorSteps =
                NetworkDeviceMonitorTemplateUtil.ensureTemplateMonitorSteps(
                  item.monitorSteps,
                );
            }

            return item;
          }}
          onSaveSuccess={(item: MonitorTemplate) => {
            setTemplateMonitorSteps(item.monitorSteps);
            void fetchDifferences();
          }}
          formFields={[
            {
              field: {
                monitorSteps: true,
              },
              title: "Monitor Details",
              fieldType: FormFieldSchemaType.CustomComponent,
              required: true,
              hideColumnDescription: true,
              customValidation: (values: FormValues<MonitorTemplate>) => {
                return MonitorStepsType.getValidationError(
                  values.monitorSteps as MonitorStepsType | null | undefined,
                  monitorType,
                  { isMonitorTemplate: true },
                );
              },
              getCustomElement: (
                _value: FormValues<MonitorTemplate>,
                fieldProps: CustomElementProps,
              ) => {
                return (
                  <MonitorStepsForm
                    {...fieldProps}
                    isMonitorTemplate={true}
                    monitorType={monitorType}
                    monitorName={criteriaSeedMonitorName}
                  />
                );
              },
            },
          ]}
          modelDetailProps={{
            showDetailsInNumberOfColumns: 1,
            modelType: MonitorTemplate,
            id: "model-detail-monitor-template-criteria",
            onItemLoaded: (item: MonitorTemplate) => {
              setTemplateMonitorSteps(item.monitorSteps);
            },
            fields: [
              {
                field: {
                  monitorSteps: true,
                },
                title: "",
                fieldType: FieldType.Element,
                getElement: (item: MonitorTemplate): ReactElement => {
                  if (!item.monitorSteps) {
                    return (
                      <p>
                        {translator.translateText("No criteria configured.")}
                      </p>
                    );
                  }
                  return (
                    <>
                      <MonitorTemplateSyncFieldsSummary
                        monitorSteps={item.monitorSteps as MonitorStepsType}
                        monitorType={monitorType}
                      />
                      <MonitorStepsViewer
                        monitorSteps={item.monitorSteps as MonitorStepsType}
                        monitorType={monitorType}
                      />
                    </>
                  );
                },
              },
            ],
            modelId: modelId,
          }}
        />
      )}

      {differences && intervalDiffers && (
        <MonitorsThatDifferNotice
          sentence={MONITORS_THAT_DIFFER.interval}
          linkedMonitors={differences.linkedMonitors}
          differ={differences.interval}
          buttonTitle={syncIntervalButtonTitle}
          isButtonTitleTranslated={linkedMonitorCount !== null}
          onSync={() => {
            askToSyncLinkedMonitors(MonitorTemplatePart.Interval);
          }}
          dataTestId="monitor-template-interval-differ"
        />
      )}

      {/* Monitoring Interval — only for monitor types that have an interval. */}
      {monitorType &&
        MonitorTypeHelper.doesMonitorTypeHaveInterval(monitorType) && (
          <CardModelDetail<MonitorTemplate>
            name="Monitoring Interval"
            cardProps={{
              title: "Monitoring Interval",
              description:
                "How often monitors created from this template will be evaluated, and how many probes must agree before the status changes.",
              buttons: intervalDiffers
                ? []
                : [
                    {
                      title: syncIntervalButtonTitle,
                      icon: IconProp.Refresh,
                      buttonStyle: ButtonStyleType.NORMAL,
                      disabled: linkedMonitorCount === 0,
                      onClick: () => {
                        askToSyncLinkedMonitors(MonitorTemplatePart.Interval);
                      },
                    },
                  ],
            }}
            isEditable={true}
            editButtonText="Edit Interval"
            onSaveSuccess={() => {
              void fetchDifferences();
            }}
            formFields={[
              {
                field: {
                  monitoringInterval: true,
                },
                title: "Monitoring Interval",
                fieldType: FormFieldSchemaType.Dropdown,
                required: true,
                hideColumnDescription: true,
                /*
                 * What Create Monitor offers the type, and the template's own
                 * interval even when that is one the type is not offered, so
                 * the dialog shows it rather than an empty dropdown.
                 */
                fetchDropdownOptions: (item: FormValues<MonitorTemplate>) => {
                  return Promise.resolve(
                    getMonitoringIntervalOptions({
                      monitorType: monitorType,
                      currentInterval: item?.monitoringInterval as
                        | string
                        | undefined,
                    }),
                  );
                },
                placeholder: "Select Monitoring Interval",
              },
              {
                field: {
                  minimumProbeAgreement: true,
                },
                title: "Minimum Probe Agreement",
                description:
                  "Minimum number of probes that must agree before a status change. Leave blank to require all enabled probes to agree.",
                fieldType: FormFieldSchemaType.Number,
                required: false,
                placeholder: "e.g. 2",
                /*
                 * As on a monitor's own Probe Agreement card: zero would let
                 * a linked monitor's status change with no probe agreeing.
                 */
                validation: {
                  minValue: 1,
                },
              },
            ]}
            modelDetailProps={{
              showDetailsInNumberOfColumns: 2,
              modelType: MonitorTemplate,
              id: "model-detail-monitor-template-interval",
              fields: [
                {
                  field: {
                    monitoringInterval: true,
                  },
                  title: "Monitoring Interval",
                  // "Every 5 Minutes", not the cron it is stored as.
                  getElement: (item: MonitorTemplate): ReactElement => {
                    return (
                      <MonitoringIntervalElement
                        monitoringInterval={item.monitoringInterval}
                      />
                    );
                  },
                },
                {
                  field: {
                    minimumProbeAgreement: true,
                  },
                  title: "Minimum Probe Agreement",
                  fieldType: FieldType.Number,
                  placeholder: "All probes must agree",
                },
              ],
              modelId: modelId,
            }}
          />
        )}

      {/* Labels — applied to monitors created from this template. */}
      <CardModelDetail<MonitorTemplate>
        name="Labels"
        cardProps={{
          title: "Labels",
          description:
            "Default labels applied to monitors created from this template.",
          buttons: [
            {
              title: syncLabelsButtonTitle,
              icon: IconProp.Refresh,
              buttonStyle: ButtonStyleType.NORMAL,
              disabled: linkedMonitorCount === 0,
              onClick: () => {
                askToSyncLinkedMonitors(MonitorTemplatePart.Labels);
              },
            },
          ],
        }}
        isEditable={true}
        editButtonText="Edit Labels"
        formFields={[
          {
            field: {
              labels: true,
            },
            title: "Labels",
            description:
              "Default labels applied to monitors created from this template.",
            fieldType: FormFieldSchemaType.MultiSelectDropdown,
            dropdownModal: {
              type: Label,
              labelField: "name",
              valueField: "_id",
            },
            required: false,
            placeholder: "Labels",
          },
        ]}
        modelDetailProps={{
          showDetailsInNumberOfColumns: 1,
          modelType: MonitorTemplate,
          id: "model-detail-monitor-template-labels",
          fields: [
            {
              field: {
                labels: {
                  name: true,
                  color: true,
                },
              },
              title: "Labels",
              fieldType: FieldType.Element,
              getElement: (item: MonitorTemplate): ReactElement => {
                return <LabelsElement labels={item.labels || []} />;
              },
            },
          ],
          modelId: modelId,
        }}
      />

      {/*
       * Custom field defaults (issue #3548). Written onto every monitor this
       * template provisions — including the ones an auto-import rule creates
       * from a discovery scan, which is the case where filling them in by hand
       * afterwards means opening a thousand monitors one at a time.
       *
       * `hideIfEmpty` for the same reason the resource overview pages use it:
       * a project that has defined no Monitor Custom Fields has nothing to
       * default, and reading the schema is gated on a billing plan besides.
       */}
      <CustomFieldsDetail
        title="Custom Field Defaults"
        description="Custom field values written onto every monitor created from this template — including monitors provisioned automatically by auto-import rules and alert policies. Fields left blank here are not defaulted."
        modelType={MonitorTemplate}
        customFieldType={MonitorCustomField}
        name="Monitor Template Custom Field Defaults"
        projectId={ProjectUtil.getCurrentProject()!.id!}
        modelId={modelId}
        hideIfEmpty={true}
        onValuesLoaded={setTemplateCustomFields}
        additionalButtons={[
          {
            title: syncCustomFieldsButtonTitle,
            icon: IconProp.Refresh,
            buttonStyle: ButtonStyleType.NORMAL,
            disabled: linkedMonitorCount === 0 || !hasCustomFieldDefaults,
            tooltip: hasCustomFieldDefaults
              ? undefined
              : "Set at least one default above before syncing.",
            onClick: () => {
              askToSyncLinkedMonitors(MonitorTemplatePart.CustomFields);
            },
          },
        ]}
      />

      {activeChange && (
        <Alert
          type={AlertType.INFO}
          dataTestId="monitor-template-active-change"
          title={translator.translatePlural(
            {
              one: "A change of this template's monitors is running: {{done}} of {{count}} monitor done.",
              other:
                "A change of this template's monitors is running: {{done}} of {{count}} monitors done.",
            },
            activeChange.progress.total,
            {
              done: translator.formatNumber(
                getMonitorsReached(activeChange.progress),
              ),
              count: translator.formatNumber(activeChange.progress.total),
            },
          )}
          textOnRight={translator.translateText("Show progress") as string}
          onClick={() => {
            setTemplateChangeDialog({
              mode: MonitorTemplateChangeDialogMode.Progress,
              changeId: activeChange.id,
            });
          }}
        />
      )}

      <MonitorsTable
        title={linkedMonitorsTitle}
        description="Monitors created from or linked to this template. Use the sync buttons on the cards above to push the template's criteria, monitoring interval, labels, or custom field defaults onto every linked monitor."
        noItemsMessage="No monitors are linked to this template yet."
        disableCreate={true}
        /*
         * The template's linked monitors: the row's way out of this list is
         * Unlink from Template. Deleting a monitor from here would delete it
         * everywhere, not unlink it - that belongs on the Monitors list,
         * which Open in Monitors List opens on these same rows.
         */
        isDeleteable={false}
        query={linkedMonitorsQuery}
        linkedToTemplate={
          monitorType
            ? {
                id: modelId.toString(),
                name: templateName || templateMonitorName,
                monitorType: monitorType,
              }
            : undefined
        }
        cardButtons={[
          {
            /*
             * The same rows, on the page where monitors are actually worked
             * with — bulk actions, saved views, every other chip. The Template
             * chip travels in the monitor list's own facet URL namespace, so
             * the list arrives with a real, editable chip rather than a filter
             * hidden under the table.
             */
            title: "Open in Monitors List",
            icon: IconProp.ExternalLink,
            buttonStyle: ButtonStyleType.NORMAL,
            onClick: () => {
              Navigation.navigate(
                getMonitorListRouteForFacet(
                  getMonitorTemplateFacetSelection(modelId.toString()),
                ),
              );
            },
          },
          {
            title: "Link Existing Monitors",
            icon: IconProp.Add,
            buttonStyle: ButtonStyleType.NORMAL,
            disabled: !monitorType,
            onClick: () => {
              setLinkError("");
              setShowLinkModal(true);
            },
          },
        ]}
        actionButtons={[
          {
            title: "Sync from Template",
            icon: IconProp.Refresh,
            buttonStyleType: ButtonStyleType.NORMAL,
            onClick: (
              monitor: Monitor,
              onCompleteAction: VoidFunction,
              _onError: ErrorFunction,
            ) => {
              setAskedSync({ monitor: monitor });
              onCompleteAction();
            },
          },
          {
            title: "Unlink from Template",
            icon: IconProp.Close,
            buttonStyleType: ButtonStyleType.NORMAL,
            onClick: (
              monitor: Monitor,
              onCompleteAction: VoidFunction,
              _onError: ErrorFunction,
            ) => {
              setTemplateChangeDialog({
                mode: MonitorTemplateChangeDialogMode.Unlink,
                monitors: [monitor],
              });
              onCompleteAction();
            },
          },
        ]}
        refreshToggle={tableRefreshToggle}
      />

      {/*
       * What a deleted template leaves on its monitors, asked before the
       * delete (issues #11260, #11266): they keep its criteria as their own
       * by default, as the delete always left them; or its criteria are
       * cleared from each first, by a change on the server, and the template
       * goes once nothing is linked to it.
       */}
      <ModelDelete
        modelType={MonitorTemplate}
        modelId={modelId}
        confirmationContent={
          (linkedMonitorCount || 0) > 0 ? (
            <MonitorTemplateDeleteChoice
              templateName={templateName || templateMonitorName}
              linkedMonitorCount={linkedMonitorCount || 0}
              onChange={(choice: DeleteChoice) => {
                setDeleteChoice(choice);
              }}
            />
          ) : undefined
        }
        hideDeleteToast={
          (linkedMonitorCount || 0) > 0 &&
          deleteChoice === DeleteChoice.ClearCriteria
        }
        onDelete={async () => {
          deleteChangeIdRef.current = null;

          if (
            (linkedMonitorCount || 0) > 0 &&
            deleteChoice === DeleteChoice.ClearCriteria
          ) {
            const started: MonitorTemplateChangeView =
              await startMonitorTemplateChange({
                monitorTemplateId: modelId.toString(),
                settings: {
                  kind: MonitorTemplateChangeKind.Unlink,
                  applyTemplateSettings: false,
                  clearTemplateSettings: true,
                  deleteTemplateWhenDone: true,
                },
                allLinkedToTemplate: true,
              });

            deleteChangeIdRef.current = started.id;
            return;
          }

          await ModelAPI.deleteItem<MonitorTemplate>({
            modelType: MonitorTemplate,
            id: modelId,
          });
        }}
        onDeleteSuccess={() => {
          // Cleared first: the template goes once its monitors are done.
          if (deleteChangeIdRef.current) {
            setTemplateChangeDialog({
              mode: MonitorTemplateChangeDialogMode.Progress,
              changeId: deleteChangeIdRef.current,
            });
            return;
          }

          goToTemplates();
        }}
      />

      {askedSync && (
        <MonitorTemplateSyncDialog
          monitorTemplateId={modelId.toString()}
          monitorType={monitorType || MonitorType.Manual}
          monitorSteps={templateMonitorSteps}
          customFieldNames={customFieldDefaultNames}
          sync={askedSync}
          onClose={() => {
            setAskedSync(null);
          }}
          onStarted={(change: MonitorTemplateChangeView) => {
            setAskedSync(null);
            setTemplateChangeDialog({
              mode: MonitorTemplateChangeDialogMode.Progress,
              changeId: change.id,
            });
            void fetchActiveChange();
          }}
          onSynced={onMonitorSynced}
        />
      )}

      {showLinkModal && linkableMonitorsQuery && (
        <BasicFormModal<{
          monitorIds: Array<string>;
          applyTemplateSettings: boolean;
        }>
          title="Link Existing Monitors"
          description={translator.translateTemplate(
            "Pick {{monitorType}} monitors to link to this template. Monitors linked to another template move to this one.",
            {
              monitorType: translatableTerm(linkableMonitorsQuery.monitorType),
            },
          )}
          submitButtonText="Link"
          isLoading={isLinking}
          error={linkError}
          onClose={() => {
            setShowLinkModal(false);
            setLinkError("");
          }}
          onSubmit={onLinkSubmit}
          formProps={{
            initialValues: { monitorIds: [], applyTemplateSettings: true },
            fields: [
              {
                field: {
                  monitorIds: true,
                },
                title: "Monitors",
                fieldType: FormFieldSchemaType.MultiSelectDropdown,
                required: true,
                /*
                 * Searched on the server as the reader types, 50 names at a
                 * time, within linkableMonitorsQuery (#10399): every monitor
                 * it may link, however many the project has, and none it
                 * has linked. A monitor's name is drawn as written.
                 */
                dropdownModal: {
                  type: Monitor,
                  labelField: "name",
                  valueField: "_id",
                  query: linkableMonitorsQuery,
                  emptyListText: translationKey("No monitors to link yet."),
                },
              },
              {
                field: {
                  applyTemplateSettings: true,
                },
                title: APPLY_SETTINGS_TITLE,
                description: APPLY_SETTINGS_DESCRIPTION,
                fieldType: FormFieldSchemaType.Toggle,
                required: false,
              },
            ],
          }}
        />
      )}

      {templateChangeDialog && (
        <MonitorTemplateChangeDialog
          mode={templateChangeDialog.mode}
          monitors={templateChangeDialog.monitors}
          changeId={templateChangeDialog.changeId}
          template={{
            id: modelId.toString(),
            name: templateName || templateMonitorName,
            monitorType: monitorType,
          }}
          onChanged={onTemplateChanged}
          onTemplateDeleted={goToTemplates}
          onClose={() => {
            setTemplateChangeDialog(null);
            void fetchActiveChange();
          }}
        />
      )}
    </Fragment>
  );
};

export default MonitorTemplatesView;
