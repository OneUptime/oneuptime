import PageComponentProps from "../../PageComponentProps";
import ObjectID from "Common/Types/ObjectID";
import CustomFieldsDetail from "Common/UI/Components/CustomFields/CustomFieldsDetail";
import Navigation from "Common/UI/Utils/Navigation";
import ProjectUtil from "Common/UI/Utils/Project";
import Service from "Common/Models/DatabaseModels/Service";
import ServiceCustomField from "Common/Models/DatabaseModels/ServiceCustomField";
import React, { Fragment, FunctionComponent, ReactElement } from "react";

const ServiceViewCustomFields: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const modelId: ObjectID = Navigation.getLastParamAsObjectID(1);

  return (
    <Fragment>
      <CustomFieldsDetail
        title="Custom Fields"
        description="Your project's own fields on this service. Define which fields exist under Services settings."
        modelType={Service}
        customFieldType={ServiceCustomField}
        name="Service Custom Fields"
        projectId={ProjectUtil.getCurrentProject()!.id!}
        modelId={modelId}
      />
    </Fragment>
  );
};

export default ServiceViewCustomFields;
