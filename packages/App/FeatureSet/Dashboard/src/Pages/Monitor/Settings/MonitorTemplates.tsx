import ProjectUtil from "Common/UI/Utils/Project";
import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import PageComponentProps from "../../PageComponentProps";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import ModelTable from "Common/UI/Components/ModelTable/ModelTable";
import FieldType from "Common/UI/Components/Types/FieldType";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import { ModalWidth } from "Common/UI/Components/Modal/Modal";
import IconProp from "Common/Types/Icon/IconProp";
import Route from "Common/Types/API/Route";
import Navigation from "Common/UI/Utils/Navigation";
import getLabelsFormField from "../../../Utils/Form/LabelsFormField";
import MonitorTemplate from "Common/Models/DatabaseModels/MonitorTemplate";
import getMonitorTypeFormField from "../../../Utils/Form/Monitor/MonitorTypeFormField";
import { getAdvancedFormSection } from "Common/UI/Components/Forms/Utils/AdvancedFormSection";
import MonitorType, {
  MonitorTypeHelper,
} from "Common/Types/Monitor/MonitorType";
import MonitorStepsForm from "../../../Components/Form/Monitor/MonitorSteps";
import MonitorStepsType from "Common/Types/Monitor/MonitorSteps";
import NetworkDeviceMonitorTemplateUtil from "Common/Utils/Monitor/NetworkDeviceMonitorTemplateUtil";
import { getMonitoringIntervalOptions } from "../../../Utils/MonitorIntervalDropdownOptions";
import {
  CustomElementProps,
  FormFieldCollapsibleSection,
  FormFieldStyleType,
} from "Common/UI/Components/Forms/Types/Field";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import { VoidFunction } from "Common/Types/FunctionTypes";
import React, { Fragment, FunctionComponent, ReactElement } from "react";

/*
 * Monitor Defaults' More fields: the default description and the labels,
 * folded at the end of the step, as Create Monitor folds a monitor's own.
 * Built once, so both fields fold under the one header.
 */
const MONITOR_DEFAULTS_MORE_FIELDS: FormFieldCollapsibleSection<MonitorTemplate> =
  getAdvancedFormSection<MonitorTemplate>();

const MonitorTemplates: FunctionComponent<PageComponentProps> = (
  props: PageComponentProps,
): ReactElement => {
  return (
    <Fragment>
      <ModelTable<MonitorTemplate>
        modelType={MonitorTemplate}
        enableJsonImportExport={true}
        id="monitor-templates-table"
        userPreferencesKey="monitor-templates-table"
        saveFilterProps={{
          tableId: "monitor-templates-table",
        }}
        name="Settings > Monitor Templates"
        isDeleteable={true}
        isEditable={false}
        isCreateable={true}
        isViewable={true}
        onBeforeCreate={async (
          item: MonitorTemplate,
        ): Promise<MonitorTemplate> => {
          /*
           * Manual monitors skip the criteria step, so its type-change cleanup
           * never mounts when a user returns to Defaults and chooses Manual.
           */
          if (item.monitorType === MonitorType.Manual && item.monitorSteps) {
            const steps: MonitorStepsType = MonitorStepsType.clone(
              item.monitorSteps,
            );
            for (const step of steps.data?.monitorStepsInstanceArray || []) {
              if (step.data) {
                step.data.doNotSyncFields = [];
              }
            }
            item.monitorSteps = steps;
          }

          /*
           * A Network Device template may be saved without picking a sample
           * device; ensure every step still carries the networkDeviceMonitor
           * block that discovery import and alert policies expect to rebind.
           */
          if (
            item.monitorType === MonitorType.NetworkDevice &&
            item.monitorSteps
          ) {
            item.monitorSteps =
              NetworkDeviceMonitorTemplateUtil.ensureTemplateMonitorSteps(
                item.monitorSteps,
              );
          }

          return item;
        }}
        createEditModalWidth={ModalWidth.Large}
        cardProps={{
          title: "Monitor Templates",
          description:
            "Save reusable monitor configurations and create new monitors from them in one click.",
        }}
        actionButtons={[
          {
            title: "Create Monitor",
            buttonStyleType: ButtonStyleType.NORMAL,
            icon: IconProp.Add,
            onClick: async (
              item: MonitorTemplate,
              onCompleteAction: VoidFunction,
            ) => {
              const createRoute: Route = RouteUtil.populateRouteParams(
                RouteMap[PageMap.MONITOR_CREATE] as Route,
              );
              Navigation.navigate(
                createRoute.addQueryParams({
                  monitorTemplateId: item._id?.toString() || "",
                }),
              );
              onCompleteAction();
            },
          },
        ]}
        noItemsMessage={"No monitor templates yet."}
        query={{
          projectId: ProjectUtil.getCurrentProjectId()!,
        }}
        showViewIdButton={true}
        formSteps={[
          {
            title: "Template Info",
            id: "template-info",
          },
          {
            title: "Monitor Defaults",
            id: "monitor-defaults",
          },
          {
            title: "Criteria",
            id: "criteria",
            showIf: (values: FormValues<MonitorTemplate>) => {
              return values.monitorType !== MonitorType.Manual;
            },
          },
          {
            title: "Interval",
            id: "monitoring-interval",
            showIf: (values: FormValues<MonitorTemplate>) => {
              return MonitorTypeHelper.doesMonitorTypeHaveInterval(
                values.monitorType as MonitorType,
              );
            },
          },
        ]}
        formFields={[
          {
            field: {
              templateName: true,
            },
            title: "Template Name",
            fieldType: FormFieldSchemaType.Text,
            stepId: "template-info",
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
            /*
             * Optional: the name usually says what a template is for. No
             * minLength, since a field that may be left blank has no
             * business refusing a one-character description.
             */
            fieldType: FormFieldSchemaType.LongText,
            stepId: "template-info",
            required: false,
            placeholder: "What is this template for?",
            hideColumnDescription: true,
          },
          /*
           * What kind of monitor comes first, as on Create Monitor: the
           * same picker (MonitorTypeFormField), common types first.
           */
          getMonitorTypeFormField<MonitorTemplate>({
            stepId: "monitor-defaults",
            description: "What kind of monitor will this template produce?",
          }),
          {
            field: {
              monitorName: true,
            },
            title: "Default Monitor Name",
            /*
             * Optional since issue #3486. A Network Device auto-import rule
             * names what it provisions "<device> - <this>", so a required
             * field forced the same suffix onto every imported device; blank
             * now means the monitor is named after the device alone.
             *
             * No minLength either: a blank field that accepts nothing shorter
             * than two characters rejects a one-character name while
             * accepting no name at all.
             */
            description:
              "Default name applied to monitors created from this template. Leave it blank to name each monitor after the resource it watches.",
            fieldType: FormFieldSchemaType.Text,
            stepId: "monitor-defaults",
            required: false,
            placeholder: "Monitor Name",
          },
          {
            field: {
              monitorDescription: true,
            },
            title: "Default Monitor Description",
            fieldType: FormFieldSchemaType.LongText,
            stepId: "monitor-defaults",
            required: false,
            placeholder: "Description",
            hideColumnDescription: true,
            collapsibleSection: MONITOR_DEFAULTS_MORE_FIELDS,
          },
          /*
           * Folded under More fields at the end of Monitor Defaults, where
           * Create Monitor folds a monitor's own labels, rather than walked
           * as a last step of its own.
           */
          getLabelsFormField<MonitorTemplate>({
            stepId: "monitor-defaults",
            description:
              "Default labels applied to monitors created from this template.",
            collapsibleSection: MONITOR_DEFAULTS_MORE_FIELDS,
          }),
          {
            field: {
              monitorSteps: true,
            },
            stepId: "criteria",
            styleType: FormFieldStyleType.Heading,
            title: "Monitor Details",
            // As Create Monitor says it: a template's criteria are a monitor's.
            description:
              "What to check, and what counts as a problem. The criteria start with defaults that suit most monitors.",
            fieldType: FormFieldSchemaType.CustomComponent,
            required: true,
            customValidation: (values: FormValues<MonitorTemplate>) => {
              return MonitorStepsType.getValidationError(
                values.monitorSteps as MonitorStepsType | null | undefined,
                values.monitorType as MonitorType,
                { isMonitorTemplate: true },
              );
            },
            getCustomElement: (
              value: FormValues<MonitorTemplate>,
              fieldProps: CustomElementProps,
            ) => {
              /*
               * The template's OWN name stands in when the default monitor
               * name is blank (issue #3486). This string is interpolated into
               * the seeded criteria and incident titles - "Check if {name} is
               * online" - and those strings are persisted into the template's
               * monitorSteps and inherited by every monitor made from it, so
               * an empty one would bake "Check if  is online" in permanently.
               */
              return (
                <MonitorStepsForm
                  {...fieldProps}
                  isMonitorTemplate={true}
                  monitorType={value.monitorType || MonitorType.Manual}
                  monitorName={
                    value.monitorName?.trim() ||
                    value.templateName?.trim() ||
                    ""
                  }
                />
              );
            },
          },
          {
            field: {
              monitoringInterval: true,
            },
            stepId: "monitoring-interval",
            title: "Monitoring Interval",
            fieldType: FormFieldSchemaType.Dropdown,
            required: true,
            // The column's description is the API's, about cron expressions.
            hideColumnDescription: true,
            // What Create Monitor offers the type.
            fetchDropdownOptions: (item: FormValues<MonitorTemplate>) => {
              return Promise.resolve(
                getMonitoringIntervalOptions({
                  monitorType: item?.monitorType as MonitorType | undefined,
                }),
              );
            },
            placeholder: "Select Monitoring Interval",
          },
        ]}
        showRefreshButton={true}
        searchableFields={[
          "templateName",
          "templateDescription",
          "monitorName",
        ]}
        viewPageRoute={RouteUtil.populateRouteParams(props.pageRoute)}
        filters={[
          {
            field: {
              templateName: true,
            },
            title: "Name",
            type: FieldType.Text,
          },
          {
            field: {
              templateDescription: true,
            },
            title: "Description",
            type: FieldType.LongText,
          },
        ]}
        columns={[
          {
            field: {
              templateName: true,
            },
            title: "Name",
            type: FieldType.Text,
          },
          {
            field: {
              templateDescription: true,
            },
            title: "Description",
            type: FieldType.LongText,
          },
          {
            field: {
              monitorType: true,
            },
            title: "Monitor Type",
            type: FieldType.Text,
          },
        ]}
      />
    </Fragment>
  );
};

export default MonitorTemplates;
