import React, { Fragment, FunctionComponent, ReactElement } from "react";
import PageComponentProps from "../../PageComponentProps";
import SourceMapsTable from "../../../Components/Telemetry/SourceMapsTable";

const ExceptionsSourceMapsSettingsPage: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  return (
    <Fragment>
      <SourceMapsTable
        id="exceptions-source-maps-table"
        name="Exceptions > Settings > Source Maps"
        userPreferencesKey="exceptions-source-maps-table"
      />
    </Fragment>
  );
};

export default ExceptionsSourceMapsSettingsPage;
