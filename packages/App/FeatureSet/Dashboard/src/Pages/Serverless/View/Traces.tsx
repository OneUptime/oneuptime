import PageComponentProps from "../../PageComponentProps";
import ObjectID from "Common/Types/ObjectID";
import Navigation from "Common/UI/Utils/Navigation";
import ServerlessFunction from "Common/Models/DatabaseModels/ServerlessFunction";
import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import API from "Common/UI/Utils/API/API";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import { PromiseVoidFunction } from "Common/Types/FunctionTypes";
import TracesViewer from "../../../Components/Traces/TracesViewer";

const ServerlessFunctionTraces: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const modelId: ObjectID = Navigation.getLastParamAsObjectID(1);

  const [serverlessFunction, setServerlessFunction] =
    useState<ServerlessFunction | null>(null);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<string>("");

  const fetchData: PromiseVoidFunction = async (): Promise<void> => {
    setIsLoading(true);
    setError("");
    try {
      const item: ServerlessFunction | null = await ModelAPI.getItem({
        modelType: ServerlessFunction,
        id: modelId,
        select: {
          functionIdentifier: true,
          name: true,
        },
      });

      if (!item?.functionIdentifier) {
        setError("Serverless function not found.");
        setIsLoading(false);
        return;
      }

      setServerlessFunction(item);
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    }
    setIsLoading(false);
  };

  useEffect(() => {
    fetchData().catch((err: Error) => {
      setError(API.getFriendlyMessage(err));
    });
  }, []);

  if (isLoading) {
    return <PageSkeleton shape="table" />;
  }

  if (error) {
    return <ErrorMessage message={error} />;
  }

  if (!serverlessFunction?.functionIdentifier) {
    return <ErrorMessage message="Serverless function not found." />;
  }

  return (
    <Fragment>
      {/*
       * The chip's filter value stays the functionIdentifier (what telemetry
       * carries in faas.name); attributeFilterDisplayValues only swaps what
       * the chip reads for the function's friendly name.
       */}
      <TracesViewer
        offersCreateMonitor={true}
        attributeFilters={{
          "resource.faas.name": serverlessFunction.functionIdentifier,
        }}
        attributeFilterDisplayKeys={{
          "resource.faas.name": "Function",
        }}
        attributeFilterDisplayValues={{
          "resource.faas.name":
            serverlessFunction.name || serverlessFunction.functionIdentifier,
        }}
      />
    </Fragment>
  );
};

export default ServerlessFunctionTraces;
