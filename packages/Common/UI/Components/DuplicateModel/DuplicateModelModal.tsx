import API from "../../Utils/API/API";
import ModelAPI from "../../Utils/ModelAPI/ModelAPI";
import Navigation from "../../Utils/Navigation";
import Toast from "../../Utils/Toast";
import BasicFormModal from "../FormModal/BasicFormModal";
import { ModelField } from "../Forms/ModelForm";
import FormValues from "../Forms/Types/FormValues";
import { DUPLICATE_DIALOG_DESCRIPTION } from "./DuplicateModel";
import { fetchDuplicateName, getDuplicateNameColumn } from "./DuplicateName";
import {
  translateNamedAction,
  Translator,
} from "../../Utils/TranslateTemplate";
import useTranslator from "../../Utils/UseTranslator";
import ArchivedValuePicker from "../../Utils/ArchivedValuePicker";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import Route from "../../../Types/API/Route";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import Select from "../../../Types/BaseDatabase/Select";
import React, { ReactElement, useEffect, useState } from "react";

export interface DuplicateModelModalProps<TBaseModel extends BaseModel> {
  modelType: { new (): TBaseModel };
  modelId: ObjectID;
  fieldsToDuplicate: Select<TBaseModel>;
  fieldsToChange: Array<ModelField<TBaseModel>>;
  navigateToOnSuccess?: Route | undefined;
  prepareCopy?: ((copy: TBaseModel) => void | Promise<void>) | undefined;
  onDuplicateSuccess?: (item: TBaseModel) => Promise<void> | void;
  onClose: () => void;
}

const DuplicateModelModal: <TBaseModel extends BaseModel>(
  props: DuplicateModelModalProps<TBaseModel>,
) => ReactElement = <TBaseModel extends BaseModel>(
  props: DuplicateModelModalProps<TBaseModel>,
): ReactElement => {
  const translator: Translator = useTranslator();
  const model: TBaseModel = new props.modelType();
  const duplicateTitle: string = translateNamedAction(translator, {
    template: "Duplicate {{itemName}}",
    itemName: model.singularName || "",
  });

  const nameColumn: string | null = getDuplicateNameColumn({
    model,
    fieldsToChange: props.fieldsToChange,
  });

  const [isPreparing, setIsPreparing] = useState<boolean>(Boolean(nameColumn));
  const [isLoading, setIsLoading] = useState<boolean>(false);
  const [initialValues, setInitialValues] = useState<FormValues<TBaseModel>>(
    {},
  );
  const [formError, setFormError] = useState<string>("");

  useEffect(() => {
    let cancelled: boolean = false;

    if (!nameColumn) {
      setIsPreparing(false);
      return;
    }

    setIsPreparing(true);

    fetchDuplicateName<TBaseModel>({
      modelType: props.modelType,
      modelId: props.modelId,
      nameColumn,
    })
      .then((copyName: string) => {
        if (cancelled) {
          return;
        }
        if (copyName) {
          setInitialValues({
            [nameColumn]: copyName,
          } as FormValues<TBaseModel>);
        }
      })
      .catch(() => {
        // Leave name empty if lookup fails.
      })
      .finally(() => {
        if (!cancelled) {
          setIsPreparing(false);
        }
      });

    return () => {
      cancelled = true;
    };
  }, [props.modelId.toString()]);

  const duplicateItem: (
    values: FormValues<TBaseModel>,
  ) => Promise<void> = async (
    values: FormValues<TBaseModel>,
  ): Promise<void> => {
    setInitialValues({ ...values });
    setFormError("");
    setIsLoading(true);

    try {
      const original: TBaseModel | null = await ModelAPI.getItem<TBaseModel>({
        modelType: props.modelType,
        id: props.modelId,
        select: ArchivedValuePicker.getCopySelect(
          props.modelType,
          props.fieldsToDuplicate,
        ),
      });

      if (!original) {
        throw new Error(
          `Could not find ${model.singularName} with id ${props.modelId}.`,
        );
      }

      const item: TBaseModel = ArchivedValuePicker.withoutArchivedValues(
        original,
        props.fieldsToDuplicate,
      );

      const partialModel: TBaseModel = BaseModel.fromJSONObject(
        values as JSONObject,
        props.modelType,
      ) as TBaseModel;

      for (const field of props.fieldsToChange) {
        const key: string | undefined = Object.keys(field.field || {})[0];

        if (!key) {
          continue;
        }

        const value: unknown = partialModel.getValue(key);
        item.setValue(key, value as any);
      }

      await props.prepareCopy?.(item);
      item.removeValue("_id");

      const response: HTTPResponse<TBaseModel> =
        (await ModelAPI.create<TBaseModel>({
          model: item,
          modelType: props.modelType,
        })) as HTTPResponse<TBaseModel>;

      if (!response?.data) {
        throw new Error(`Could not create ${model.singularName}.`);
      }

      const created: TBaseModel = response.data;

      Toast.success(duplicateTitle);
      props.onClose();

      if (props.onDuplicateSuccess) {
        await props.onDuplicateSuccess(created);
      }

      const copyId: string | undefined = created?.id?.toString();

      if (props.navigateToOnSuccess && copyId) {
        Navigation.navigate(
          new Route(props.navigateToOnSuccess.toString()).addRoute(
            `/${copyId}`,
          ),
          {
            forceNavigate: true,
          },
        );
      }
    } catch (err) {
      setFormError(API.getFriendlyMessage(err));
    } finally {
      setIsLoading(false);
    }
  };

  return (
    <BasicFormModal<TBaseModel>
      description={
        props.navigateToOnSuccess
          ? translator.translateText(DUPLICATE_DIALOG_DESCRIPTION) ||
            DUPLICATE_DIALOG_DESCRIPTION
          : undefined
      }
      title={duplicateTitle}
      isTitleTranslated={true}
      isLoading={isPreparing || isLoading}
      error={formError || undefined}
      onSubmit={(values: TBaseModel) => {
        void duplicateItem(values as FormValues<TBaseModel>);
      }}
      onClose={props.onClose}
      submitButtonText={duplicateTitle}
      formProps={{
        fields: props.fieldsToChange,
        initialValues: initialValues,
      }}
    />
  );
};

export default DuplicateModelModal;
