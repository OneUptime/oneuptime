import PageComponentProps from "../../PageComponentProps";
import SourceMapsTable from "../../../Components/Telemetry/SourceMapsTable";
import Navigation from "Common/UI/Utils/Navigation";
import ObjectID from "Common/Types/ObjectID";
import React, { Fragment, FunctionComponent, ReactElement } from "react";

const ServiceSourceMaps: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const modelId: ObjectID = Navigation.getLastParamAsObjectID(1);

  return (
    <Fragment>
      <SourceMapsTable
        serviceId={modelId}
        id="service-source-maps-table"
        name="Service > Source Maps"
        userPreferencesKey="service-source-maps-table"
      />
    </Fragment>
  );
};

export default ServiceSourceMaps;
