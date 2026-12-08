import PageComponentProps from "../PageComponentProps";
import React, { FunctionComponent, ReactElement } from "react";
import MatrixIntegration from "../../Components/Matrix/MatrixIntegration";
import { ConnectStartPage } from "Common/Types/Workspace/ConnectCallback";

const UserMatrixIntegrationPage: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  return (
    <MatrixIntegration
      onConnected={() => {}}
      onDisconnected={() => {}}
      hideProjectCards={true}
      startPage={ConnectStartPage.UserSettings}
    />
  );
};

export default UserMatrixIntegrationPage;
