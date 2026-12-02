import FormsCopy from "../../Components/FormBuilder/FormsCopy";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import PageComponentProps from "../PageComponentProps";
import Form from "Common/Models/DatabaseModels/Form";
import Route from "Common/Types/API/Route";
import {
  getDefaultFormFields,
  translateFormFieldDefaults,
} from "Common/Types/Form/FormField";
import FormTargetType, {
  FORM_TARGET_TYPE_TEXT,
  FORM_TARGET_TYPES,
  readFormTargetType,
} from "Common/Types/Form/FormTargetType";
import {
  FORM_TARGET_ICONS,
  getCreateFormDisabledReason,
  getDefaultFormTargetToOffer,
  getFormTargetsToOffer,
} from "../../Components/FormBuilder/OnSubmit/FormTargetChoices";
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import { JSONArray } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import { CardSelectOption } from "Common/UI/Components/CardSelect/CardSelect";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import { ModalWidth } from "Common/UI/Components/Modal/Modal";
import ModelTable from "Common/UI/Components/ModelTable/ModelTable";
import FieldType from "Common/UI/Components/Types/FieldType";
import Navigation from "Common/UI/Utils/Navigation";
import ProjectUtil from "Common/UI/Utils/Project";
import useTranslateValue from "Common/UI/Utils/Translation";
import React, { Fragment, FunctionComponent, ReactElement } from "react";
import useProductFirstRun, {
  ProductFirstRun,
} from "../../Components/ProductOnboarding/UseProductFirstRun";
import ProductShowcase from "../../Components/ProductOnboarding/ProductShowcase";
import { ProductKey } from "../../Components/ProductOnboarding/ProductOnboarding";

/*
 * Forms: every form of the project, what each one creates and whether it is
 * taking submissions.
 *
 * Creating one asks only what a form cannot start without - a name and what
 * its submissions create - and, if you like, a description. The new form
 * opens on its builder, already asking for a title, a description and who is
 * submitting (getDefaultFormFields), so it works the moment it exists and the
 * next step is obvious: adjust the questions, then share the link.
 */

const Forms: FunctionComponent<PageComponentProps> = (
  _props: PageComponentProps,
): ReactElement => {
  // Until the first one, the page explains the product under the empty table.
  const firstRun: ProductFirstRun = useProductFirstRun<Form>({
    modelType: Form,
  });
  const { translateString } = useTranslateValue();

  const tx: (text: string) => string = (text: string): string => {
    return translateString(text) || text;
  };

  /*
   * Every target the reader may set a form up for (#10760, #10943): one
   * known to be refused is left out, Create Form starts on the first one
   * offered, and when none is offered Create Form is locked with why.
   */
  const offeredTargets: Array<FormTargetType> = getFormTargetsToOffer();
  const defaultTarget: FormTargetType | undefined =
    getDefaultFormTargetToOffer(offeredTargets);
  const createDisabledReason: string | undefined =
    getCreateFormDisabledReason(offeredTargets);

  return (
    <Fragment>
      <ModelTable<Form>
        modelType={Form}
        refreshToggle={firstRun.refreshToken}
        showCreateForm={firstRun.showCreateForm}
        emptyState={createDisabledReason ? undefined : firstRun.getEmptyState()}
        // Enable or Disable in each row's ⋯ menu: the one that changes the row.
        rowSwitch={{ column: "isEnabled" }}
        id="forms-table"
        userPreferencesKey="forms-table"
        name="Forms"
        saveFilterProps={{
          tableId: "forms-table",
        }}
        isDeleteable={true}
        isEditable={false}
        isCreateable={true}
        createDisabledReason={createDisabledReason}
        isViewable={true}
        createEditModalWidth={ModalWidth.Large}
        cardProps={{
          title: FormsCopy.productTitle,
          description: FormsCopy.listDescription,
        }}
        documentationLink={new Route("/docs/forms/index")}
        noItemsMessage={FormsCopy.listEmpty}
        query={{
          projectId: ProjectUtil.getCurrentProjectId()!,
        }}
        selectMoreFields={{
          targetType: true,
          isEnabled: true,
        }}
        createInitialValues={
          defaultTarget
            ? {
                targetType: defaultTarget,
              }
            : undefined
        }
        showViewIdButton={true}
        formFields={[
          {
            field: {
              name: true,
            },
            title: "Name",
            description: FormsCopy.nameDescription,
            fieldType: FormFieldSchemaType.Text,
            required: true,
            placeholder: FormsCopy.namePlaceholder,
          },
          {
            field: {
              targetType: true,
            },
            title: FormsCopy.createsTitle,
            description: FormsCopy.createsDescription,
            fieldType: FormFieldSchemaType.CardSelect,
            cardSelectSingleColumn: true,
            /*
             * Every target the reader may set a form up for: each target
             * takes permission to create that kind of record
             * (getFormTargetsToOffer).
             */
            cardSelectOptions: offeredTargets.map(
              (target: FormTargetType): CardSelectOption => {
                return {
                  value: target,
                  title: FORM_TARGET_TYPE_TEXT[target].title,
                  description: FORM_TARGET_TYPE_TEXT[target].description,
                  icon: FORM_TARGET_ICONS[target],
                };
              },
            ),
            required: true,
            defaultValue: defaultTarget,
          },
          {
            field: {
              description: true,
            },
            title: "Description",
            description: FormsCopy.descriptionDescription,
            fieldType: FormFieldSchemaType.Markdown,
            required: false,
            // Shown on the public page, where a private image cannot load.
            allowImageUpload: false,
          },
        ]}
        onBeforeCreate={async (item: Form): Promise<Form> => {
          /*
           * The questions a new form starts with, worded in the language of
           * the dashboard it is created in. Without them the server would
           * add the same questions in English.
           */
          const targetType: FormTargetType = readFormTargetType(
            item.targetType,
          );

          item.fields = translateFormFieldDefaults({
            fields: getDefaultFormFields(targetType),
            targetType: targetType,
            translate: tx,
          }) as unknown as JSONArray;

          return item;
        }}
        onCreateSuccess={async (item: Form): Promise<Form> => {
          firstRun.onRecordCreated();
          // A new form opens on its builder: its questions are the next step.
          if (item._id) {
            Navigation.navigate(
              RouteUtil.populateRouteParams(
                RouteMap[PageMap.FORM_VIEW] as Route,
                { modelId: new ObjectID(item._id.toString()) },
              ),
            );
          }

          return item;
        }}
        showRefreshButton={true}
        viewPageRoute={RouteUtil.populateRouteParams(
          RouteMap[PageMap.FORMS] as Route,
        )}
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
              targetType: true,
            },
            title: FormsCopy.createsTitle,
            type: FieldType.Dropdown,
            filterDropdownOptions: FORM_TARGET_TYPES.map(
              (target: FormTargetType) => {
                return {
                  value: target,
                  label: FORM_TARGET_TYPE_TEXT[target].title,
                };
              },
            ),
          },
          {
            field: {
              isEnabled: true,
            },
            title: FormsCopy.acceptingSubmissions,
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
          },
          {
            field: {
              targetType: true,
            },
            title: FormsCopy.createsTitle,
            type: FieldType.Element,
            getElement: (item: Form): ReactElement => {
              const target: FormTargetType = readFormTargetType(
                item.targetType,
              );

              return (
                <Pill
                  text={FORM_TARGET_TYPE_TEXT[target].title}
                  tone={PillTone.Neutral}
                  isDotHidden={true}
                  dataTestId="form-creates"
                />
              );
            },
            getExportValue: (item: Form): string => {
              return FORM_TARGET_TYPE_TEXT[readFormTargetType(item.targetType)]
                .title;
            },
          },
          {
            field: {
              isEnabled: true,
            },
            title: FormsCopy.statusTitle,
            type: FieldType.Element,
            getElement: (item: Form): ReactElement => {
              const isOn: boolean = item.isEnabled !== false;

              return (
                <span
                  className="inline-flex items-center gap-1.5 text-sm text-gray-700"
                  data-testid="form-status"
                >
                  <span
                    className={`inline-block h-2 w-2 rounded-full ${
                      isOn ? "bg-emerald-500" : "bg-gray-300"
                    }`}
                    aria-hidden="true"
                  />
                  {tx(isOn ? FormsCopy.statusAccepting : FormsCopy.statusOff)}
                </span>
              );
            },
            getExportValue: (item: Form): string => {
              return item.isEnabled !== false
                ? FormsCopy.statusAccepting
                : FormsCopy.statusOff;
            },
          },
        ]}
      />
      {firstRun.isFirstRun && (
        <ProductShowcase
          product={ProductKey.Forms}
          // The empty table above says what the list is for.
          hidesDescription={true}
          startButton={createDisabledReason ? undefined : firstRun.startButton}
        />
      )}
    </Fragment>
  );
};

export default Forms;
