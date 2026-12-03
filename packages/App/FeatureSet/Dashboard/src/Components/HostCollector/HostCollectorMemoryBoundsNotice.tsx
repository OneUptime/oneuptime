import HostCollectorConfig from "Common/Models/DatabaseModels/HostCollectorConfig";
import CodeType from "Common/Types/Code/CodeType";
import ObjectID from "Common/Types/ObjectID";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import CodeEditor from "Common/UI/Components/CodeEditor/CodeEditor";
import Modal, { ModalWidth } from "Common/UI/Components/Modal/Modal";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import Toast from "Common/UI/Utils/Toast";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import {
  HOST_COLLECTOR_EXPORTER_BOUNDS,
  HOST_COLLECTOR_MEMORY_LIMITER,
} from "Common/Utils/HostCollector/HostCollectorDefaultConfig";
import {
  MemoryBoundsCheck,
  MemoryBoundsState,
  addMemoryBounds,
  checkMemoryBounds,
} from "Common/Utils/HostCollector/HostCollectorMemoryBounds";
import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useMemo,
  useState,
} from "react";

/*
 * A COLLECTOR CONFIG THAT LETS ITS HOSTS' COLLECTORS GROW WHILE ONEUPTIME
 * IS AWAY SAYS SO, WHERE IT IS EDITED (#12486).
 *
 * Since #12446, OneUptime's default host collector config bounds what the
 * collector keeps while OneUptime cannot be reached: memory_limiter first
 * in every pipeline, and an exporter that holds at most 32 MiB per signal
 * and gives a request up after two minutes. A Collector Config saved before
 * then, or written by hand, may have neither (HostCollectorMemoryBounds):
 * while OneUptime is away, a busy host's collector grows by hundreds of
 * megabytes, and nothing said so on the config's page.
 *
 * Above its config.yaml, the page now says so, with one way on:
 *
 *   - Add OneUptime's limits shows the config as it will be, the default's
 *     limits added and nothing else changed, saved as a new version only
 *     when the person presses Save - the hosts get it within two minutes,
 *     and Put back undoes it;
 *   - an exporter with queue or retry settings of the project's own, a
 *     config the page cannot add to without rewriting it, or a reader who
 *     may not change the config: Show OneUptime's limits, to copy. A
 *     person's own settings are never rewritten for them.
 *
 * A config with both limits, or one that does not read as YAML (its editor
 * says why), shows nothing. The Collector Configs list flags the same
 * configs (HostCollectorMemoryBoundsPill).
 */

export const MEMORY_BOUNDS_NOTICE_TITLE: string = translationKey(
  "Collectors can grow by hundreds of megabytes while OneUptime is away",
);

const NO_LIMITER: string = translationKey(
  "Not every pipeline in this config has a memory_limiter.",
);
const NO_QUEUE_BOUND: string = translationKey(
  "This config's exporter has no limit on how much it queues while it can't send.",
);
const NEITHER: string = translationKey(
  "Not every pipeline in this config has a memory_limiter, and its exporter has no limit on how much it queues while it can't send.",
);

export const ADD_LIMITS: string = translationKey("Add OneUptime's limits");
export const SHOW_LIMITS: string = translationKey("Show OneUptime's limits");

const ADD_TITLE: string = translationKey("Add OneUptime's memory limits");
const ADD_DESCRIPTION: string = translationKey(
  "A memory_limiter goes first in every pipeline without one, and unbounded exporters get OneUptime's queue and retry settings. Nothing else changes.",
);
const SAVE: string = translationKey("Save as New Version");
const ADDED: string = translationKey(
  "Limits added. The hosts get the new version within two minutes.",
);
const NOT_ADDED: string = translationKey("The limits were not added.");

const SHOW_TITLE: string = translationKey("OneUptime's memory limits");
const SHOW_DESCRIPTION: string = translationKey(
  "From OneUptime's default. Add memory_limiter to your processors, first in every pipeline, and give your exporter these settings instead of its own.",
);

const YAML_VIEW_MAX_HEIGHT: string = "min(60vh, 32rem)";

// The default's limits, as a config writes them, under its exporter's name.
export function getDefaultLimitsYaml(exporter: string): string {
  return `processors:
${HOST_COLLECTOR_MEMORY_LIMITER}

exporters:
  ${exporter}:
${HOST_COLLECTOR_EXPORTER_BOUNDS}`;
}

// The default's exporter, for a config whose exporters all have a bound.
const DEFAULT_EXPORTER_NAME: string = "otlp_http/oneuptime";

export const MEMORY_BOUNDS_NOTICE_TEST_ID: string =
  "host-collector-memory-bounds";

export interface ComponentProps {
  modelId: ObjectID;
  // The config's YAML as it is now; undefined while it is read.
  configYaml: string | null | undefined;
  // Whether the reader may change the config: only then is Add offered.
  canEdit: boolean;
  // After the limits are saved: the page reads the config again.
  onSaved: () => void;
}

type Shown = "add" | "show" | null;

const HostCollectorMemoryBoundsNotice: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [shown, setShown] = useState<Shown>(null);
  const [isSaving, setIsSaving] = useState<boolean>(false);
  const [error, setError] = useState<string>("");

  const check: MemoryBoundsCheck = useMemo(() => {
    return checkMemoryBounds(props.configYaml);
  }, [props.configYaml]);

  // The config with the default's limits added, when they can be.
  const withLimits: string | null = useMemo(() => {
    return check.state === MemoryBoundsState.Unbounded
      ? addMemoryBounds(props.configYaml)
      : null;
  }, [check.state, props.configYaml]);

  if (check.state !== MemoryBoundsState.Unbounded) {
    return <Fragment />;
  }

  const canAdd: boolean = props.canEdit && withLimits !== null;

  const save: () => Promise<void> = async (): Promise<void> => {
    if (!withLimits) {
      return;
    }

    setIsSaving(true);
    setError("");

    try {
      await ModelAPI.updateById<HostCollectorConfig>({
        modelType: HostCollectorConfig,
        id: props.modelId,
        data: {
          configYaml: withLimits,
        },
      });
      setShown(null);
      Toast.success(translator.translateText(ADDED) || ADDED);
      props.onSaved();
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    }

    setIsSaving(false);
  };

  return (
    <Fragment>
      <Alert
        className="mb-5"
        type={AlertType.WARNING}
        strongTitle={MEMORY_BOUNDS_NOTICE_TITLE}
        title={
          check.pipelines.length > 0
            ? check.exporters.length > 0
              ? NEITHER
              : NO_LIMITER
            : NO_QUEUE_BOUND
        }
        textOnRight={canAdd ? ADD_LIMITS : SHOW_LIMITS}
        dataTestId={MEMORY_BOUNDS_NOTICE_TEST_ID}
        onClick={() => {
          setError("");
          setShown(canAdd ? "add" : "show");
        }}
      />

      {shown === "add" && withLimits ? (
        <Modal
          title={ADD_TITLE}
          description={ADD_DESCRIPTION}
          modalWidth={ModalWidth.Large}
          onClose={() => {
            setShown(null);
            setError("");
          }}
          submitButtonText={SAVE}
          onSubmit={() => {
            void save();
          }}
          isLoading={isSaving}
          error={error || undefined}
          errorWhatFailed={translator.translateText(NOT_ADDED) || NOT_ADDED}
        >
          <CodeEditor
            type={CodeType.YAML}
            value={withLimits}
            readOnly={true}
            dataTestId={`${MEMORY_BOUNDS_NOTICE_TEST_ID}-new-yaml`}
            maxHeight={YAML_VIEW_MAX_HEIGHT}
          />
        </Modal>
      ) : (
        <></>
      )}

      {shown === "show" ? (
        <Modal
          title={SHOW_TITLE}
          description={SHOW_DESCRIPTION}
          modalWidth={ModalWidth.Large}
          onClose={() => {
            setShown(null);
          }}
          closeButtonText="Close"
        >
          <CodeEditor
            type={CodeType.YAML}
            value={getDefaultLimitsYaml(
              check.exporters[0] || DEFAULT_EXPORTER_NAME,
            )}
            readOnly={true}
            dataTestId={`${MEMORY_BOUNDS_NOTICE_TEST_ID}-default-yaml`}
            maxHeight={YAML_VIEW_MAX_HEIGHT}
          />
        </Modal>
      ) : (
        <></>
      )}
    </Fragment>
  );
};

export default HostCollectorMemoryBoundsNotice;
