import PageComponentProps from "../PageComponentProps";
import LatencyMatrixGrid from "../../Components/NetworkDevice/LatencyMatrixGrid";
import { parseLatencyMatrixResponse } from "../../Components/NetworkDevice/LatencyMatrixResponse";
import { NETWORK_DEVICE_METRIC_DESCRIPTIONS } from "../../Components/MetricDescriptions/NetworkDeviceMetricDescriptions";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import { PromiseVoidFunction } from "Common/Types/FunctionTypes";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONObject } from "Common/Types/JSON";
import LatencyMatrix from "Common/Types/Monitor/LatencyMatrix";
import Card from "Common/UI/Components/Card/Card";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import WordsWithInfoTooltip from "Common/UI/Components/Tooltip/WordsWithInfoTooltip";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "Common/UI/Utils/Project";
import { APP_API_URL } from "Common/UI/Config";
import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";

const EMPTY_MATRIX: LatencyMatrix = { monitors: [], probes: [], cells: {} };

const MATRIX_TITLE: string = "Probe Latency Matrix";

const NetworkDeviceLatencyMatrix: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const [matrix, setMatrix] = useState<LatencyMatrix>(EMPTY_MATRIX);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<string>("");

  const fetchMatrix: PromiseVoidFunction = async (): Promise<void> => {
    setIsLoading(true);
    setError("");

    try {
      const url: URL = URL.fromString(APP_API_URL.toString()).addRoute(
        "/network-device/latency-matrix",
      );

      /*
       * Project scoping is attached automatically via the tenantid header
       * that ModelAPI.getCommonHeaders() sets from the current project.
       */
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.post<JSONObject>({
          url,
          data: {
            projectId: ProjectUtil.getCurrentProjectId()?.toString(),
          },
          headers: { ...ModelAPI.getCommonHeaders() },
        });

      if (response instanceof HTTPErrorResponse) {
        throw response;
      }

      setMatrix(parseLatencyMatrixResponse(response.data));
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    }

    setIsLoading(false);
  };

  useEffect(() => {
    fetchMatrix().catch((err: Error) => {
      setError(API.getFriendlyMessage(err));
    });
  }, []);

  if (isLoading) {
    return <PageSkeleton />;
  }

  if (error) {
    return <ErrorMessage message={error} />;
  }

  return (
    <Fragment>
      <Card
        /*
         * The cells are bare "N ms" with no unit story of their own: a
         * ping's round trip in one row, a page's response time in the
         * next. The (i) says which check each cell is, what Offline, the
         * dash and a faded cell mean, and why a global probe never gets a
         * column (the endpoint lists the project's own probes only).
         */
        title={
          <WordsWithInfoTooltip
            text={MATRIX_TITLE}
            label={MATRIX_TITLE}
            description={NETWORK_DEVICE_METRIC_DESCRIPTIONS.latencyMatrix}
          />
        }
        description="Latest response time each probe measured for every target — spot slow paths at a glance."
        buttons={[
          {
            title: "Refresh",
            buttonStyle: ButtonStyleType.NORMAL,
            icon: IconProp.Refresh,
            onClick: () => {
              fetchMatrix().catch((err: Error) => {
                setError(API.getFriendlyMessage(err));
              });
            },
          },
        ]}
      >
        <LatencyMatrixGrid matrix={matrix} />
      </Card>
    </Fragment>
  );
};

export default NetworkDeviceLatencyMatrix;
