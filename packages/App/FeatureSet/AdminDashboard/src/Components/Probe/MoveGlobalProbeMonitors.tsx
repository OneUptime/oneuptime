import AdminModelAPI from "../../Utils/ModelAPI";
import {
  GLOBAL_PROBE_STATUS_WORDS,
  GlobalProbeStatus,
  getGlobalProbeStatus,
} from "./GlobalProbeStatus";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import IsNull from "Common/Types/BaseDatabase/IsNull";
import ListResult from "Common/Types/BaseDatabase/ListResult";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import { JSONObject } from "Common/Types/JSON";
import GlobalProbeMonitorMoveUtil, {
  GLOBAL_PROBE_MOVE_MONITORS_ROUTE,
  GLOBAL_PROBE_MOVE_MONITORS_TO_FIELD,
  GlobalProbeMonitorMoveResult,
} from "Common/Types/Probe/GlobalProbeMonitorMove";
import { DropdownOption } from "Common/UI/Components/Dropdown/Dropdown";
import BasicFormModal from "Common/UI/Components/FormModal/BasicFormModal";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import ConfirmModal from "Common/UI/Components/Modal/ConfirmModal";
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
 * MOVE MONITORS, ON SETTINGS > GLOBAL PROBES (OneUptime issue #12952).
 *
 * A global probe that came back under a new key is a new row of the same
 * name, and every monitor stayed on the old one, Disconnected, never checked
 * again (Common/Types/Probe/GlobalProbeMonitorMove). This dialog moves every
 * monitor of the probe it was opened on - in every project - to the global
 * probe picked, in one step, and says how many moved. A monitor that
 * already ran on both keeps both, and moving again moves nothing more.
 *
 * The probes offered are the other global probes, the ones reporting first,
 * each with its status as the list draws it. With no other global probe,
 * it says so, and what to do instead.
 */

export const MOVE_GLOBAL_PROBE_MONITORS_TEST_ID: string =
  "move-global-probe-monitors";

// What the dialog and the toasts after it say.
export const MOVE_GLOBAL_PROBE_MONITORS_COPY: {
  title: string;
  description: string;
  field: string;
  fieldDescription: string;
  noOtherProbeTitle: string;
  noOtherProbe: string;
  notMoved: string;
  moved: PluralTemplate;
  alreadyOnTarget: PluralTemplate;
  nothingToMove: string;
} = {
  title: "Move Monitors",
  description:
    "Every monitor that {{probe}} checks, in every project, is checked by the global probe you pick instead. Use it when a probe came back under a new key: move its monitors to the new probe, then delete the old one.",
  field: "Move To",
  fieldDescription:
    "The global probe that checks these monitors from now on. Probes that are reporting are listed first.",
  noOtherProbeTitle: "No Other Global Probe",
  noOtherProbe:
    "There is no other global probe to move the monitors of {{probe}} to. Start the probe again, or start another global probe and move them to it.",
  notMoved: "The monitors were not moved.",
  moved: {
    one: "Moved {{count}} monitor to {{probe}}.",
    other: "Moved {{count}} monitors to {{probe}}.",
  },
  alreadyOnTarget: {
    one: "{{count}} monitor already ran on {{probe}} and was left as it was.",
    other:
      "{{count}} monitors already ran on {{probe}} and were left as they were.",
  },
  nothingToMove: "{{probe}} checks no monitors, so there was nothing to move.",
};

// The order the probes are offered in: reporting, behind, then the rest.
const STATUS_ORDER: Record<GlobalProbeStatus, number> = {
  [GlobalProbeStatus.Connected]: 0,
  [GlobalProbeStatus.Behind]: 1,
  [GlobalProbeStatus.Disconnected]: 2,
};

// The global probes to move to: every one but `fromProbeId`, reporting first.
export const getMoveTargets: (
  probes: Array<Probe>,
  fromProbeId: string,
  now?: Date,
) => Array<DropdownOption> = (
  probes: Array<Probe>,
  fromProbeId: string,
  now?: Date,
): Array<DropdownOption> => {
  return probes
    .filter((probe: Probe): boolean => {
      const id: string = probe._id?.toString() || "";
      return Boolean(id) && id !== fromProbeId;
    })
    .map((probe: Probe): { probe: Probe; status: GlobalProbeStatus } => {
      return { probe: probe, status: getGlobalProbeStatus(probe, now) };
    })
    .sort(
      (
        a: { probe: Probe; status: GlobalProbeStatus },
        b: { probe: Probe; status: GlobalProbeStatus },
      ): number => {
        return (
          STATUS_ORDER[a.status] - STATUS_ORDER[b.status] ||
          (a.probe.name || "").localeCompare(b.probe.name || "")
        );
      },
    )
    .map((entry: { probe: Probe; status: GlobalProbeStatus }) => {
      return {
        value: entry.probe._id!.toString(),
        // A probe's name, as its master admin wrote it.
        label: entry.probe.name || entry.probe._id!.toString(),
        isUserContent: true,
        // English, looked up where the option is drawn.
        description: GLOBAL_PROBE_STATUS_WORDS[entry.status],
      };
    });
};

export interface ComponentProps {
  // The global probe whose monitors move.
  probe: Probe;
  onClose: () => void;
}

const MoveGlobalProbeMonitors: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const fromProbeId: string = props.probe._id?.toString() || "";
  const fromProbeName: string = props.probe.name || fromProbeId;

  const [targets, setTargets] = useState<Array<DropdownOption> | null>(null);
  const [isMoving, setIsMoving] = useState<boolean>(false);
  const [error, setError] = useState<string>("");

  useEffect(() => {
    const loadTargets: () => Promise<void> = async (): Promise<void> => {
      try {
        const list: ListResult<Probe> = await AdminModelAPI.getList<Probe>({
          modelType: Probe,
          query: {
            projectId: new IsNull(),
            isGlobalProbe: true,
          },
          select: {
            _id: true,
            name: true,
            lastAlive: true,
            // Whether it is behind (GlobalProbeStatus).
            checksLateSince: true,
            checksLastLateAt: true,
            checksLastLateDueAt: true,
            devicePollsLateSince: true,
            devicePollsLastLateAt: true,
            devicePollsLastLateDueAt: true,
          },
          sort: {
            name: SortOrder.Ascending,
          },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
        });

        setTargets(getMoveTargets(list.data, fromProbeId));
      } catch (err) {
        setError(API.getFriendlyMessage(err));
        setTargets([]);
      }
    };

    void loadTargets();
  }, [fromProbeId]);

  const move: (toProbeId: string) => Promise<void> = async (
    toProbeId: string,
  ): Promise<void> => {
    setIsMoving(true);
    setError("");

    let result: GlobalProbeMonitorMoveResult;

    try {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.post<JSONObject>({
          url: URL.fromString(APP_API_URL.toString()).addRoute(
            `/probe/${fromProbeId}${GLOBAL_PROBE_MOVE_MONITORS_ROUTE}`,
          ),
          data: {
            [GLOBAL_PROBE_MOVE_MONITORS_TO_FIELD]: toProbeId,
          },
        });

      if (response instanceof HTTPErrorResponse || response.isFailure()) {
        setError(API.getFriendlyMessage(response));
        setIsMoving(false);
        return;
      }

      result = GlobalProbeMonitorMoveUtil.fromJSON(response.data as JSONObject);
    } catch (err) {
      setError(API.getFriendlyMessage(err));
      setIsMoving(false);
      return;
    }

    const toProbeName: string =
      targets?.find((option: DropdownOption): boolean => {
        return option.value === toProbeId;
      })?.label || toProbeId;

    if (result.movedMonitorCount > 0) {
      Toast.success(
        translator.translatePlural(
          MOVE_GLOBAL_PROBE_MONITORS_COPY.moved,
          result.movedMonitorCount,
          { probe: toProbeName },
        ),
      );
    }

    if (result.alreadyOnTargetMonitorCount > 0) {
      Toast.info(
        translator.translatePlural(
          MOVE_GLOBAL_PROBE_MONITORS_COPY.alreadyOnTarget,
          result.alreadyOnTargetMonitorCount,
          { probe: toProbeName },
        ),
      );
    }

    if (
      result.movedMonitorCount === 0 &&
      result.alreadyOnTargetMonitorCount === 0
    ) {
      Toast.info(
        translator.translateTemplate(
          MOVE_GLOBAL_PROBE_MONITORS_COPY.nothingToMove,
          { probe: fromProbeName },
        ),
      );
    }

    setIsMoving(false);
    props.onClose();
  };

  if (targets !== null && targets.length === 0 && !error) {
    return (
      <ConfirmModal
        title={MOVE_GLOBAL_PROBE_MONITORS_COPY.noOtherProbeTitle}
        description={
          <span data-testid={`${MOVE_GLOBAL_PROBE_MONITORS_TEST_ID}-none`}>
            {translator.translateTemplate(
              MOVE_GLOBAL_PROBE_MONITORS_COPY.noOtherProbe,
              { probe: fromProbeName },
            )}
          </span>
        }
        submitButtonText="Close"
        onSubmit={props.onClose}
      />
    );
  }

  return (
    <BasicFormModal<JSONObject>
      title={MOVE_GLOBAL_PROBE_MONITORS_COPY.title}
      name={MOVE_GLOBAL_PROBE_MONITORS_TEST_ID}
      description={
        <span data-testid={`${MOVE_GLOBAL_PROBE_MONITORS_TEST_ID}-description`}>
          {translator.translateTemplate(
            MOVE_GLOBAL_PROBE_MONITORS_COPY.description,
            { probe: fromProbeName },
          )}
        </span>
      }
      submitButtonText={MOVE_GLOBAL_PROBE_MONITORS_COPY.title}
      isLoading={targets === null}
      isSubmitting={isMoving}
      error={error || undefined}
      errorWhatFailed={MOVE_GLOBAL_PROBE_MONITORS_COPY.notMoved}
      onClose={props.onClose}
      formProps={{
        name: MOVE_GLOBAL_PROBE_MONITORS_TEST_ID,
        fields: [
          {
            field: {
              [GLOBAL_PROBE_MOVE_MONITORS_TO_FIELD]: true,
            },
            title: MOVE_GLOBAL_PROBE_MONITORS_COPY.field,
            description: MOVE_GLOBAL_PROBE_MONITORS_COPY.fieldDescription,
            fieldType: FormFieldSchemaType.Dropdown,
            dropdownOptions: targets || [],
            required: true,
          },
        ],
      }}
      onSubmit={async (values: JSONObject) => {
        await move(
          String(values[GLOBAL_PROBE_MOVE_MONITORS_TO_FIELD] || "").trim(),
        );
      }}
    />
  );
};

export default MoveGlobalProbeMonitors;
