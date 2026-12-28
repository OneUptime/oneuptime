import PageComponentProps from "../PageComponentProps";
import React, { FunctionComponent, ReactElement } from "react";
import MatrixIntegration from "../../Components/Matrix/MatrixIntegration";

const MatrixIntegrationPage: FunctionComponent<PageComponentProps> = (
  _props: PageComponentProps,
): ReactElement => {
  return <MatrixIntegration onConnected={() => {}} onDisconnected={() => {}} />;
};

export default MatrixIntegrationPage;
