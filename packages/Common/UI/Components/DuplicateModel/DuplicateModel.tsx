import PermissionGate, {
  ModelAction,
  PermissionGateResult,
} from "../../Utils/PermissionGate";
import { Translator } from "../../Utils/TranslateTemplate";
import useTranslator from "../../Utils/UseTranslator";
import { ButtonStyleType } from "../Button/Button";
import Card from "../Card/Card";
import { DuplicatePlan } from "./DuplicatePlan";
import useDuplicateDialog, {
  DuplicateDialog,
  getCopyRouteInList,
  getDuplicateDescription,
  getDuplicateTitle,
} from "./useDuplicateDialog";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../../Types/API/Route";
import IconProp from "../../../Types/Icon/IconProp";
import ObjectID from "../../../Types/ObjectID";
import React, { ReactElement } from "react";

export interface ComponentProps<TBaseModel extends BaseModel> {
  // How records of this kind are copied, from here and from their list.
  plan: DuplicatePlan<TBaseModel>;
  modelId: ObjectID;
  /*
   * Where the copy opens: the copy's id is added to this route - a list's
   * route, so the copy's own page.
   */
  navigateToOnSuccess?: Route | undefined;
}

/*
 * The Duplicate card of a record's Settings page. It says what the copy has
 * and what stays with the original; its button opens the dialog that makes
 * the copy (useDuplicateDialog), busy while the copy's name is looked up.
 */
const DuplicateModel: <TBaseModel extends BaseModel>(
  props: ComponentProps<TBaseModel>,
) => ReactElement = <TBaseModel extends BaseModel>(
  props: ComponentProps<TBaseModel>,
): ReactElement => {
  const translator: Translator = useTranslator();
  const dialog: DuplicateDialog = useDuplicateDialog<TBaseModel>({
    plan: props.plan,
    getCopyRoute: getCopyRouteInList<TBaseModel>(props.navigateToOnSuccess),
  });
  const title: string = getDuplicateTitle(props.plan.modelType, translator);

  // Duplicating writes a brand new record, so it needs create permission.
  const createGate: PermissionGateResult = PermissionGate.check(
    new props.plan.modelType(),
    ModelAction.Create,
  );

  return (
    <>
      <Card
        title={title}
        description={getDuplicateDescription(props.plan, translator)}
        buttons={[
          {
            title: title,
            buttonStyle: ButtonStyleType.NORMAL,
            disabled: !createGate.isAllowed,
            tooltip: createGate.disabledReason,
            onClick: () => {
              if (createGate.isAllowed) {
                void dialog.open(props.modelId);
              }
            },
            isLoading: dialog.isBusy,
            icon: IconProp.Copy,
          },
        ]}
      />

      {dialog.element}
    </>
  );
};

export default DuplicateModel;
