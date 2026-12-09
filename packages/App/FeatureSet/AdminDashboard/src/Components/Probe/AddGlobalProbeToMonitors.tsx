import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import { JSONObject } from "Common/Types/JSON";
import GlobalProbeAddToMonitorsUtil, {
  GLOBAL_PROBE_ADD_TO_MONITORS_ROUTE,
  GlobalProbeAddToMonitorsPreview,
  GlobalProbeAddToMonitorsResult,
} from "Common/Types/Probe/GlobalProbeAddToMonitors";
import ConfirmModal from "Common/UI/Components/Modal/ConfirmModal";
import Modal from "Common/UI/Components/Modal/Modal";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import Toast from "Common/UI/Utils/Toast";
import { PluralTemplate, Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import Probe from "Common/Models/DatabaseModels/Probe";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";

/*
 * ADD TO EXISTING MONITORS, ON SETTINGS > GLOBAL PROBES (OneUptime issues
 * #12954, #1943).
 *
 * A global probe's Add to new monitors switch puts it on the monitors made
 * from then on. This dialog puts it on the monitors there are already
 * (Common/Types/Probe/GlobalProbeAddToMonitors): it asks how many that is
 * first, and says it in its question, with what else it does - a monitor
 * someone took the probe off gets it back, and a monitor made for a network
 * device keeps its own probes. Once added, a toast says to how many. When
 * there is no monitor to add it to, it says so, and why, instead.
 */

export const ADD_GLOBAL_PROBE_TO_MONITORS_TEST_ID: string =
  "add-global-probe-to-monitors";

// What the dialog and the toasts after it say.
export const ADD_GLOBAL_PROBE_TO_MONITORS_COPY: {
  title: string;
  question: PluralTemplate;
  whatElse: string;
  notAdded: string;
  noMonitorsTitle: string;
  noMonitors: string;
  added: PluralTemplate;
  addedNone: string;
} = {
  title: "Add to Existing Monitors",
  question: {
    one: "{{probe}} is added to {{count}} monitor that probes check and that does not have it yet, in every project that adds global probes to new monitors.",
    other:
      "{{probe}} is added to {{count}} monitors that probes check and that do not have it yet, in every project that adds global probes to new monitors.",
  },
  whatElse:
    "A monitor someone took it off gets it back. Monitors made for a network device keep their own probes.",
  notAdded: "The probe was not added to the monitors.",
  noMonitorsTitle: "Nothing to Add",
  noMonitors:
    "Every monitor that {{probe}} can be added to has it already. Projects that do not add global probes to new monitors are left out.",
  added: {
    one: "Added {{probe}} to {{count}} monitor.",
    other: "Added {{probe}} to {{count}} monitors.",
  },
  addedNone:
    "{{probe}} was on every monitor it can be added to already, so nothing was added.",
};

// Where the dialog asks how many monitors, and adds the probe to them.
export const getAddToMonitorsUrl: (probeId: string) => URL = (
  probeId: string,
): URL => {
  return URL.fromString(APP_API_URL.toString()).addRoute(
    `/probe/${probeId}${GLOBAL_PROBE_ADD_TO_MONITORS_ROUTE}`,
  );
};

export interface ComponentProps {
  // The global probe to add.
  probe: Probe;
  onClose: () => void;
}

const AddGlobalProbeToMonitors: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const probeId: string = props.probe._id?.toString() || "";
  const probeName: string = props.probe.name || probeId;

  const [preview, setPreview] =
    useState<GlobalProbeAddToMonitorsPreview | null>(null);
  const [isAdding, setIsAdding] = useState<boolean>(false);
  const [error, setError] = useState<string>("");

  // How many monitors, for the question.
  useEffect(() => {
    let isCurrent: boolean = true;

    const count: () => Promise<void> = async (): Promise<void> => {
      try {
        const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
          await API.get<JSONObject>({
            url: getAddToMonitorsUrl(probeId),
          });

        if (!isCurrent) {
          return;
        }

        if (response instanceof HTTPErrorResponse || response.isFailure()) {
          setError(API.getFriendlyMessage(response));
          return;
        }

        setPreview(
          GlobalProbeAddToMonitorsUtil.previewFromJSON(
            response.data as JSONObject,
          ),
        );
      } catch (err) {
        if (isCurrent) {
          setError(API.getFriendlyMessage(err));
        }
      }
    };

    void count();

    return () => {
      isCurrent = false;
    };
  }, [probeId]);

  const add: () => Promise<void> = async (): Promise<void> => {
    setIsAdding(true);
    setError("");

    let result: GlobalProbeAddToMonitorsResult;

    try {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.post<JSONObject>({
          url: getAddToMonitorsUrl(probeId),
          data: {},
        });

      if (response instanceof HTTPErrorResponse || response.isFailure()) {
        setError(API.getFriendlyMessage(response));
        setIsAdding(false);
        return;
      }

      result = GlobalProbeAddToMonitorsUtil.resultFromJSON(
        response.data as JSONObject,
      );
    } catch (err) {
      setError(API.getFriendlyMessage(err));
      setIsAdding(false);
      return;
    }

    if (result.addedMonitorCount > 0) {
      Toast.success(
        translator.translatePlural(
          ADD_GLOBAL_PROBE_TO_MONITORS_COPY.added,
          result.addedMonitorCount,
          { probe: probeName },
        ),
      );
    } else {
      Toast.info(
        translator.translateTemplate(
          ADD_GLOBAL_PROBE_TO_MONITORS_COPY.addedNone,
          { probe: probeName },
        ),
      );
    }

    setIsAdding(false);
    props.onClose();
  };

  if (preview && preview.monitorCount === 0) {
    return (
      <ConfirmModal
        title={ADD_GLOBAL_PROBE_TO_MONITORS_COPY.noMonitorsTitle}
        description={
          <span data-testid={`${ADD_GLOBAL_PROBE_TO_MONITORS_TEST_ID}-none`}>
            {translator.translateTemplate(
              ADD_GLOBAL_PROBE_TO_MONITORS_COPY.noMonitors,
              { probe: probeName },
            )}
          </span>
        }
        submitButtonText="Close"
        onSubmit={props.onClose}
      />
    );
  }

  return (
    <Modal
      title={ADD_GLOBAL_PROBE_TO_MONITORS_COPY.title}
      submitButtonText={ADD_GLOBAL_PROBE_TO_MONITORS_COPY.title}
      onSubmit={() => {
        void add();
      }}
      onClose={props.onClose}
      // Counting, before there is a question to ask.
      isBodyLoading={!preview && !error}
      isLoading={isAdding}
      disableSubmitButton={!preview}
      error={error || undefined}
      errorWhatFailed={
        translator.translateText(ADD_GLOBAL_PROBE_TO_MONITORS_COPY.notAdded) ||
        ADD_GLOBAL_PROBE_TO_MONITORS_COPY.notAdded
      }
    >
      {preview ? (
        <div
          className="space-y-2 text-sm leading-6 text-gray-600"
          data-testid={`${ADD_GLOBAL_PROBE_TO_MONITORS_TEST_ID}-question`}
        >
          <p>
            {translator.translatePlural(
              ADD_GLOBAL_PROBE_TO_MONITORS_COPY.question,
              preview.monitorCount,
              { probe: probeName },
            )}
          </p>
          <p>
            {translator.translateText(
              ADD_GLOBAL_PROBE_TO_MONITORS_COPY.whatElse,
            ) || ADD_GLOBAL_PROBE_TO_MONITORS_COPY.whatElse}
          </p>
        </div>
      ) : (
        <></>
      )}
    </Modal>
  );
};

export default AddGlobalProbeToMonitors;
