import Monitor from "Common/Models/DatabaseModels/Monitor";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import BasicFormModal from "Common/UI/Components/FormModal/BasicFormModal";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useMemo,
  useState,
} from "react";
import {
  ADD_SITE_MONITORS_ACTION,
  ADD_SITE_MONITORS_DESCRIPTION,
  ADD_SITE_MONITORS_FIELD_TITLE,
  ADD_SITE_MONITORS_PLACEHOLDER,
  ADD_SITE_MONITORS_TITLE,
  AddedMonitors,
  MonitorsToAddQuery,
  NO_MONITOR_TO_ADD,
  describeAddFailure,
  getMonitorsToAddQuery,
} from "./SiteMonitors";

export interface ComponentProps {
  siteId: ObjectID;
  // Some monitors were put at the site: the tab reads its list again.
  onAdded: () => void;
  onClose: () => void;
}

interface AddMonitorsFormValues {
  monitorIds: Array<string>;
}

/*
 * ADD MONITORS TO A SITE (#22009): monitors that exist already, put at the
 * site together. Each is saved by itself, as its site's health is worked out
 * again with it; when one is refused the others stay added, the dialog says
 * why, and only those that are not at the site yet are left to try again.
 */
const AddMonitorsToSiteModal: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [isAdding, setIsAdding] = useState<boolean>(false);
  const [error, setError] = useState<string>("");
  // What the picker starts with: after a try, those that are not here yet.
  const [monitorIdsLeft, setMonitorIdsLeft] = useState<Array<string>>([]);

  const siteId: string = props.siteId.toString();

  // The picker searches again when its query is another one.
  const monitorsToAdd: MonitorsToAddQuery = useMemo((): MonitorsToAddQuery => {
    return getMonitorsToAddQuery(new ObjectID(siteId));
  }, [siteId]);

  const addMonitors: (monitorIds: Array<string>) => Promise<void> = async (
    monitorIds: Array<string>,
  ): Promise<void> => {
    setIsAdding(true);
    setError("");

    const result: AddedMonitors = {
      added: 0,
      total: monitorIds.length,
      firstError: undefined,
    };
    const notAddedIds: Array<string> = [];

    for (const monitorId of monitorIds) {
      try {
        await ModelAPI.updateById<Monitor>({
          modelType: Monitor,
          id: new ObjectID(monitorId),
          data: { siteId: siteId } as JSONObject,
        });
        result.added++;
      } catch (err) {
        notAddedIds.push(monitorId);
        result.firstError = result.firstError ?? API.getFriendlyMessage(err);
      }
    }

    setMonitorIdsLeft(notAddedIds);
    setIsAdding(false);

    if (result.added > 0) {
      props.onAdded();
    }

    const failure: string | null = describeAddFailure(result, translator);

    if (failure) {
      setError(failure);
      return;
    }

    props.onClose();
  };

  return (
    <BasicFormModal<AddMonitorsFormValues>
      title={ADD_SITE_MONITORS_TITLE}
      name="Add Monitors to Site"
      description={ADD_SITE_MONITORS_DESCRIPTION}
      submitButtonText={ADD_SITE_MONITORS_ACTION}
      isLoading={isAdding}
      error={error || undefined}
      onClose={props.onClose}
      onSubmit={async (values: AddMonitorsFormValues): Promise<void> => {
        await addMonitors(values.monitorIds || []);
      }}
      formProps={{
        id: "add-monitors-to-site",
        initialValues: { monitorIds: monitorIdsLeft },
        fields: [
          {
            field: {
              monitorIds: true,
            },
            title: ADD_SITE_MONITORS_FIELD_TITLE,
            fieldType: FormFieldSchemaType.MultiSelectDropdown,
            required: true,
            placeholder: ADD_SITE_MONITORS_PLACEHOLDER,
            /*
             * Searched on the server as the reader types: every monitor there
             * is, however many the project has, but those at this site.
             */
            dropdownModal: {
              type: Monitor,
              labelField: "name",
              valueField: "_id",
              query: monitorsToAdd,
              emptyListText: NO_MONITOR_TO_ADD,
            },
          },
        ],
      }}
    />
  );
};

export default AddMonitorsToSiteModal;
