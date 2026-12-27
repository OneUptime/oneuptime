import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import FormDuplicatePlan from "../../../Utils/DuplicatePlans/FormDuplicatePlan";
import PageComponentProps from "../../PageComponentProps";
import Form from "Common/Models/DatabaseModels/Form";
import Route from "Common/Types/API/Route";
import ObjectID from "Common/Types/ObjectID";
import DuplicateModel from "Common/UI/Components/DuplicateModel/DuplicateModel";
import Navigation from "Common/UI/Utils/Navigation";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * Duplicate Form: asks only the copy's name (DuplicateModel fills in
 * "<name> 2"), and opens the copy on its builder.
 */
const FormDuplicate: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  // .../forms/<id>/duplicate: the form is the next-to-last segment.
  const modelId: ObjectID = Navigation.getLastParamAsObjectID(1);

  return (
    <DuplicateModel<Form>
      plan={FormDuplicatePlan}
      modelId={modelId}
      navigateToOnSuccess={RouteUtil.populateRouteParams(
        RouteMap[PageMap.FORMS] as Route,
      )}
    />
  );
};

export default FormDuplicate;
