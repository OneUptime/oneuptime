import PageComponentProps from "../../PageComponentProps";
import ObjectID from "Common/Types/ObjectID";
import ServiceLifecycle from "Common/Types/Service/ServiceLifecycle";
import ServiceTier from "Common/Types/Service/ServiceTier";
import TechStack from "Common/Types/Service/TechStack";
import EmptyValue from "Common/UI/Components/Detail/EmptyValue";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import Link from "Common/UI/Components/Link/Link";
import CardModelDetail from "Common/UI/Components/ModelDetail/CardModelDetail";
import FieldType from "Common/UI/Components/Types/FieldType";
import DropdownUtil from "Common/UI/Utils/Dropdown";
import Navigation from "Common/UI/Utils/Navigation";
import OnCallDutyPolicy from "Common/Models/DatabaseModels/OnCallDutyPolicy";
import Service from "Common/Models/DatabaseModels/Service";
import AppLink from "../../../Components/AppLink/AppLink";
import ArchiveResourceCard from "../../../Components/TelemetryResource/ArchiveResourceCard";
import { UsedByImpactForRecord } from "../../../Components/UsedBy/UsedByImpact";
import { UsedByRecordKind } from "Common/Types/UsedBy/UsedBy";
import ResourceDetailsCard from "../../../Components/TelemetryResource/ResourceDetailsCard";
import TelemetryResourceMoreSettings from "../../../Components/TelemetryResource/TelemetryResourceMoreSettings";
import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import React, { Fragment, FunctionComponent, ReactElement } from "react";

const ServiceSettings: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const modelId: ObjectID = Navigation.getLastParamAsObjectID(1);

  return (
    <Fragment>
      <ResourceDetailsCard<Service>
        modelType={Service}
        modelId={modelId}
        id="service-details"
        title="Service Details"
        description="How this resource is named, described and labelled everywhere it appears."
        nameField={{
          title: "Display Name",
          description:
            "Shown everywhere this service appears. Telemetry is matched by Service Name (service.name), so renaming is safe.",
          placeholder: "Checkout API",
        }}
        descriptionField={{
          placeholder: "Description",
        }}
        identityFields={[
          {
            column: "telemetryServiceName",
            title: "Service Name (service.name)",
            description:
              "Matches OpenTelemetry service.name. Leave blank without telemetry. Changing this means telemetry that still reports the old name creates a new service.",
            placeholder: "checkout-api",
            required: false,
          },
        ]}
      />
      <CardModelDetail
        name="Service Settings"
        cardProps={{
          title: "Service Settings",
          description: "Configure settings for your service.",
        }}
        isEditable={true}
        editButtonText="Edit Settings"
        formFields={[
          {
            field: {
              serviceColor: true,
            },
            title: "Service Color",
            description: "Choose a color for your service.",
            fieldType: FormFieldSchemaType.Color,
            required: true,
          },
          {
            field: {
              techStack: true,
            },
            title: "Tech Stack",
            /*
             * Edited here only: the Overview's Service Details card is
             * read-only. Optional - left blank, the language detected from
             * the service's telemetry is shown instead.
             */
            description:
              "Optional. The language or framework used to build this service. Leave blank to use the language detected from this service's telemetry.",
            fieldType: FormFieldSchemaType.MultiSelectDropdown,
            required: false,
            placeholder: "Tech Stack",
            dropdownOptions: DropdownUtil.getDropdownOptionsFromEnum(TechStack),
          },
        ]}
        modelDetailProps={{
          modelType: Service,
          id: "model-detail-service",
          fields: [
            {
              field: {
                serviceColor: true,
              },
              title: "Service Color",
              description: "Color for your service.",
              fieldType: FieldType.Color,
            },
            {
              field: {
                techStack: true,
              },
              title: "Tech Stack",
              description:
                "Tech stack used in the service. This will help other developers understand the service better.",
              fieldType: FieldType.ArrayOfText,
            },
          ],
          modelId: modelId,
        }}
      />
      <CardModelDetail<Service>
        name="Operational Metadata"
        cardProps={{
          title: "Operational Metadata",
          description:
            "Operational metadata for this service: criticality tier, lifecycle stage, default on-call policy, repository and runbook links.",
        }}
        isEditable={true}
        editButtonText="Edit Operational Metadata"
        formSteps={[
          {
            title: "Classification",
            id: "classification",
          },
          {
            title: "Links",
            id: "links",
          },
        ]}
        formFields={[
          {
            field: {
              serviceTier: true,
            },
            stepId: "classification",
            title: "Service Tier",
            description: "Business criticality tier of this service.",
            fieldType: FormFieldSchemaType.Dropdown,
            required: false,
            placeholder: "Select tier",
            dropdownOptions:
              DropdownUtil.getDropdownOptionsFromEnum(ServiceTier),
          },
          {
            field: {
              lifecycle: true,
            },
            stepId: "classification",
            title: "Lifecycle",
            description: "Current operational stage of this service.",
            fieldType: FormFieldSchemaType.Dropdown,
            required: false,
            placeholder: "Select lifecycle stage",
            dropdownOptions:
              DropdownUtil.getDropdownOptionsFromEnum(ServiceLifecycle),
          },
          {
            field: {
              defaultOnCallDutyPolicy: true,
            },
            stepId: "classification",
            title: "Default On-Call Policy",
            description:
              "On-call policy primarily responsible for this service.",
            fieldType: FormFieldSchemaType.Dropdown,
            required: false,
            placeholder: "Select on-call policy",
            dropdownModal: {
              type: OnCallDutyPolicy,
              labelField: "name",
              valueField: "_id",
            },
          },
          {
            field: {
              repositoryUrl: true,
            },
            stepId: "links",
            title: "Repository URL",
            description: "Link to this service's source code repository.",
            fieldType: FormFieldSchemaType.URL,
            required: false,
            placeholder: "https://github.com/acme/checkout-api",
          },
          {
            field: {
              runbookUrl: true,
            },
            stepId: "links",
            title: "Primary Runbook URL",
            description: "Link to this service's operational runbook.",
            fieldType: FormFieldSchemaType.URL,
            required: false,
            placeholder: "https://wiki.example.com/runbooks/checkout-api",
          },
        ]}
        modelDetailProps={{
          modelType: Service,
          id: "model-detail-service-catalog",
          showDetailsInNumberOfColumns: 2,
          fields: [
            {
              field: {
                serviceTier: true,
              },
              title: "Service Tier",
              fieldType: FieldType.Text,
            },
            {
              field: {
                lifecycle: true,
              },
              title: "Lifecycle",
              fieldType: FieldType.Text,
            },
            {
              field: {
                defaultOnCallDutyPolicy: {
                  _id: true,
                  name: true,
                },
              },
              title: "Default On-Call Policy",
              fieldType: FieldType.Element,
              getElement: (item: Service): ReactElement => {
                if (
                  !item.defaultOnCallDutyPolicy?._id ||
                  !item.defaultOnCallDutyPolicy?.name
                ) {
                  return <EmptyValue />;
                }

                return (
                  <AppLink
                    to={RouteUtil.populateRouteParams(
                      RouteMap[PageMap.ON_CALL_DUTY_POLICY_VIEW] as Route,
                      {
                        modelId: new ObjectID(
                          item.defaultOnCallDutyPolicy._id.toString(),
                        ),
                      },
                    )}
                    className="text-indigo-600 hover:text-indigo-800 hover:underline"
                  >
                    {item.defaultOnCallDutyPolicy.name}
                  </AppLink>
                );
              },
            },
            {
              field: {
                repositoryUrl: true,
              },
              title: "Repository URL",
              fieldType: FieldType.Element,
              getElement: (item: Service): ReactElement => {
                if (!item.repositoryUrl) {
                  return <EmptyValue />;
                }
                return (
                  <Link
                    to={item.repositoryUrl}
                    openInNewTab={true}
                    className="break-all text-indigo-600 hover:text-indigo-800 hover:underline"
                  >
                    {item.repositoryUrl.toString()}
                  </Link>
                );
              },
            },
            {
              field: {
                runbookUrl: true,
              },
              title: "Primary Runbook URL",
              fieldType: FieldType.Element,
              getElement: (item: Service): ReactElement => {
                if (!item.runbookUrl) {
                  return <EmptyValue />;
                }
                return (
                  <Link
                    to={item.runbookUrl}
                    openInNewTab={true}
                    className="break-all text-indigo-600 hover:text-indigo-800 hover:underline"
                  >
                    {item.runbookUrl.toString()}
                  </Link>
                );
              },
            },
          ],
          modelId: modelId,
        }}
      />
      <TelemetryResourceMoreSettings<Service>
        modelType={Service}
        modelId={modelId}
        resourceName="service"
        modelDetailIdPrefix="model-detail-service"
      />
      <ArchiveResourceCard<Service>
        modelType={Service}
        modelId={modelId}
        singularName="service"
        listRoute={RouteUtil.populateRouteParams(
          RouteMap[PageMap.SERVICES] as Route,
        )}
        archiveConfirmationContent={
          <UsedByImpactForRecord
            recordKind={UsedByRecordKind.Service}
            recordId={modelId}
          />
        }
      />
    </Fragment>
  );
};

export default ServiceSettings;
