import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import { Blue500 } from "../../../Types/BrandColors";
import ModelAPI from "../../Utils/ModelAPI/ModelAPI";
import Toast from "../../Utils/Toast";
import {
  translatableTerm,
  translateNamedAction,
  Translator,
} from "../../Utils/TranslateTemplate";
import useTranslator from "../../Utils/UseTranslator";
import { FormType } from "../Forms/ModelForm";
import Fields from "../Forms/Types/Fields";
import FormValues from "../Forms/Types/FormValues";
import { ModalWidth } from "../Modal/Modal";
import ModelFormModal from "../ModelFormModal/ModelFormModal";
import {
  buildQuickCreateFields,
  EntityQuickCreateConfig,
} from "./QuickCreateConfig";
import React, { FunctionComponent, ReactElement, useMemo } from "react";

export interface EntityQuickCreateModalProps {
  modelType: { new (): BaseModel };
  modelAPI?: typeof ModelAPI | undefined;
  labelField: string;
  initialSearchText?: string | undefined;
  config?: EntityQuickCreateConfig | undefined;
  onClose: () => void;
  onCreated: (createdModel: BaseModel) => void;
}

/*
 * Compact nested dialog opened from EntityDropdown's "+ Create new ..." button.
 * Creating the related record automatically selects it in the outer form's
 * dropdown without losing any form progress.
 */
const EntityQuickCreateModal: FunctionComponent<EntityQuickCreateModalProps> = (
  props: EntityQuickCreateModalProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  const tempModel: BaseModel = useMemo(() => {
    return new props.modelType();
  }, [props.modelType]);

  const singularName: string = tempModel.singularName?.trim() || "Item";

  const createActionTitle: string = translateNamedAction(translator, {
    template: "Create {{itemName}}",
    itemName: singularName,
  });

  const modalTitle: string = props.config?.title
    ? translator.translateText(props.config.title) || props.config.title
    : createActionTitle;

  const submitButtonText: string = props.config?.buttonText
    ? translator.translateText(props.config.buttonText) ||
      props.config.buttonText
    : createActionTitle;

  const fields: Fields<BaseModel> = useMemo(() => {
    if (props.config?.fields && props.config.fields.length > 0) {
      return props.config.fields;
    }

    return buildQuickCreateFields(tempModel, props.labelField);
  }, [props.config?.fields, tempModel, props.labelField]);

  const initialValues: FormValues<BaseModel> | undefined = useMemo(() => {
    const trimmedSearch: string = (props.initialSearchText || "").trim();
    const baseInitial: Record<string, unknown> = {
      ...((props.config?.initialValues as Record<string, unknown>) || {}),
    };

    if (trimmedSearch && baseInitial[props.labelField] === undefined) {
      baseInitial[props.labelField] = trimmedSearch;
    }

    const colorColumnName: string | null = tempModel.getFirstColorColumn();

    if (
      !props.config?.fields &&
      colorColumnName &&
      colorColumnName !== props.labelField &&
      baseInitial[colorColumnName] === undefined
    ) {
      baseInitial[colorColumnName] = Blue500;
    }

    if (Object.keys(baseInitial).length === 0) {
      return undefined;
    }

    return baseInitial as FormValues<BaseModel>;
  }, [
    props.config?.fields,
    props.config?.initialValues,
    props.initialSearchText,
    props.labelField,
    tempModel,
  ]);

  return (
    <ModelFormModal<BaseModel>
      title={modalTitle}
      isTitleTranslated={true}
      submitButtonText={submitButtonText}
      modalWidth={ModalWidth.Normal}
      modelType={props.modelType}
      modelAPI={props.modelAPI}
      initialValues={initialValues}
      onClose={props.onClose}
      onSuccess={(createdModel: BaseModel) => {
        Toast.success(
          translator.translateTemplate("{{itemName}} created", {
            itemName: translatableTerm(singularName),
          }),
        );
        props.onCreated(createdModel);
      }}
      formProps={{
        id: "entity-dropdown-quick-create-form",
        modelType: props.modelType,
        formType: FormType.Create,
        fields: fields,
      }}
    />
  );
};

export default EntityQuickCreateModal;
