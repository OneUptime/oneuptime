import PageComponentProps from "../../PageComponentProps";
import CustomFieldsPageBase from "../../Settings/Base/CustomFieldsPageBase";
import ServiceCustomField from "Common/Models/DatabaseModels/ServiceCustomField";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * Project-defined custom fields on Services (cost center, compliance scope,
 * domain, etc.) so teams can keep all service catalog metadata on the
 * canonical Service record.
 */
const ServiceCustomFields: FunctionComponent<PageComponentProps> = (
  props: PageComponentProps,
): ReactElement => {
  return (
    <CustomFieldsPageBase
      {...props}
      title="Service Custom Fields"
      modelType={ServiceCustomField}
    />
  );
};

export default ServiceCustomFields;
