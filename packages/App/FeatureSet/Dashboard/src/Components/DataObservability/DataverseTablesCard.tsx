import DataObservabilityApi from "./DataObservabilityApi";
import WatchedTablesCost from "./WatchedTablesCost";
import { DataObservabilityDataverseTables } from "Common/Types/DataObservability/DataObservabilityApiTypes";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import BasicFormModal from "Common/UI/Components/FormModal/BasicFormModal";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import API from "Common/UI/Utils/API/API";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement, useState } from "react";

export interface ComponentProps {
  dataStoreId: ObjectID;
  tables: DataObservabilityDataverseTables;
  canEdit: boolean;
  // The tables were saved: the page reads them again.
  onSaved: () => void;
}

/*
 * THE TABLES A DATAVERSE ENVIRONMENT IS WATCHED FOR (#12552), on its
 * database's Settings page.
 *
 * Its core tables and its own custom tables are watched by default, and
 * never Microsoft's other tables, hundreds of which an environment holds.
 * Any other one - a Dynamics 365 table such as Field Service's Work Orders
 * - is named here, by its logical name, and its next collection watches
 * it. The tables the connection string names are watched too, and shown,
 * so every table watched beyond the default ones is on this card.
 */
const DataverseTablesCard: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [isEditing, setIsEditing] = useState<boolean>(false);
  const [isSaving, setIsSaving] = useState<boolean>(false);
  const [error, setError] = useState<string>("");
  const { watched, namedInConnection } = props.tables;

  const close: () => void = (): void => {
    setIsEditing(false);
    setError("");
  };

  const save: (values: FormValues<JSONObject>) => Promise<void> = async (
    values: FormValues<JSONObject>,
  ): Promise<void> => {
    setError("");
    setIsSaving(true);

    try {
      // As written: the server reads a name a line, and says back what is no logical name.
      await DataObservabilityApi.updateStore(props.dataStoreId, {
        watchedTables: String(values["watchedTables"] || ""),
      });
      setIsSaving(false);
      close();
      props.onSaved();
    } catch (err) {
      setError(API.getFriendlyMessage(err));
      setIsSaving(false);
    }
  };

  return (
    <>
      <Card
        title="Tables to Watch"
        description="Dataverse's core tables, such as account and incident, and your own custom tables are watched. Name any other table here to watch it too."
        buttons={
          props.canEdit
            ? [
                {
                  title: "Edit Tables",
                  buttonStyle: ButtonStyleType.NORMAL,
                  icon: IconProp.Edit,
                  onClick: () => {
                    setError("");
                    setIsEditing(true);
                  },
                },
              ]
            : []
        }
      >
        <dl className="space-y-4" data-testid="dataverse-tables">
          <div>
            <dt className="text-sm font-medium text-gray-500">
              {translator.translateText("Other Tables Watched")}
            </dt>
            <dd className="mt-1">
              {watched.length > 0 ? (
                <TableNames names={watched} testId="dataverse-tables-named" />
              ) : (
                <span className="text-sm text-gray-500">
                  {translator.translateText(
                    "None yet. Name a table, such as msdyn_workorder, to watch it.",
                  )}
                </span>
              )}
            </dd>
          </div>
          {namedInConnection.length > 0 ? (
            <div>
              <dt className="text-sm font-medium text-gray-500">
                {translator.translateText("Named in the Connection String")}
              </dt>
              <dd className="mt-1 space-y-1">
                <TableNames
                  names={namedInConnection}
                  testId="dataverse-tables-in-connection"
                />
                <p className="text-xs text-gray-500">
                  {translator.translateText(
                    "Watched too. Change Connection changes these.",
                  )}
                </p>
              </dd>
            </div>
          ) : (
            <></>
          )}
        </dl>
      </Card>

      {isEditing ? (
        <BasicFormModal<JSONObject>
          title="Edit Tables to Watch"
          description="Name each table by its logical name, as Power Apps shows it. A table no longer watched is forgotten, with its checks and history."
          name="Data Observability > Edit Tables to Watch"
          beforeFormElement={<WatchedTablesCost />}
          submitButtonText="Save Tables"
          isSubmitting={isSaving}
          error={error || undefined}
          onClose={close}
          formProps={{
            name: "Edit Tables to Watch",
            initialValues: { watchedTables: watched.join("\n") },
            fields: [
              {
                field: { watchedTables: true },
                title: "Tables",
                description:
                  "One logical name a line. Its next collection reads them.",
                placeholder: "msdyn_workorder\nmsdyn_customerasset",
                fieldType: FormFieldSchemaType.LongText,
                required: false,
              },
            ],
          }}
          onSubmit={(values: FormValues<JSONObject>) => {
            void save(values);
          }}
        />
      ) : (
        <></>
      )}
    </>
  );
};

// Table names, each as code: a logical name is what Power Apps and the API call it.
const TableNames: FunctionComponent<{
  names: Array<string>;
  testId: string;
}> = (props: { names: Array<string>; testId: string }): ReactElement => {
  return (
    <div className="flex flex-wrap gap-1.5" data-testid={props.testId}>
      {props.names.map((name: string): ReactElement => {
        return (
          <code
            key={name}
            className="rounded bg-gray-100 px-1.5 py-0.5 text-xs text-gray-700"
          >
            {name}
          </code>
        );
      })}
    </div>
  );
};

export default DataverseTablesCard;
