import {
  RuleRunAction,
  RuleRunResourceNouns,
  RuleRunResult,
  RuleRunType,
  RuleRunTypeMetadata,
  RuleRunTypeUtil,
} from "../../../Types/Rules/RuleRun";
import RuleRunSummary from "../../../Utils/Rules/RuleRunSummary";
import ModelAPI from "../../Utils/ModelAPI/ModelAPI";
import RuleRunClient, {
  RuleRunOutcome,
  StoppedRuleRun,
} from "../../Utils/Rules/RuleRunClient";
import { ButtonStyleType } from "../Button/Button";
import CheckboxElement from "../Checkbox/Checkbox";
import ConfirmModal from "../Modal/ConfirmModal";
import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useState,
} from "react";
import { translatableTerm, Translator } from "../../Utils/TranslateTemplate";
import useTranslator from "../../Utils/UseTranslator";

export interface ComponentProps {
  ruleType: RuleRunType;
  ruleId: string;
  // Shown in the title when the rule has a name.
  ruleName?: string | undefined;
  onClose: () => void;
  // Called once a run has ended, with what it did (null if nothing ran).
  onRunComplete?: ((result: RuleRunResult | null) => void) | undefined;
  /*
   * What the page calls the records the rule runs over, when not the
   * model's word: App Platforms' environments, which the cloud rules call
   * cloud resources.
   */
  nouns?: RuleRunResourceNouns | undefined;
}

/*
 * "Run now" for one rule: a confirmation first - owner rules ask whether to
 * notify the owners the run adds, and that choice belongs before the run - then
 * a progress line while passes chain, then the same modal turned into the
 * report of what the run did - with a way to go on, when the run stopped at
 * its bound before the end of the project.
 */
const RunRuleNowModal: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [isRunning, setIsRunning] = useState<boolean>(false);
  const [error, setError] = useState<string>("");
  const [summary, setSummary] = useState<string>("");
  const [progress, setProgress] = useState<string>("");
  const [notifyOwners, setNotifyOwners] = useState<boolean>(false);
  const [stoppedRun, setStoppedRun] = useState<StoppedRuleRun | undefined>(
    undefined,
  );

  const meta: RuleRunTypeMetadata = RuleRunTypeUtil.getMetadata(
    props.ruleType,
    props.nouns,
  );
  const isOwnerRule: boolean = meta.action === RuleRunAction.AddOwners;

  const runRule: () => Promise<void> = useCallback(async (): Promise<void> => {
    setIsRunning(true);
    setError("");
    setProgress("");
    setSummary("");

    const outcome: RuleRunOutcome = await RuleRunClient.run({
      ruleType: props.ruleType,
      ruleId: props.ruleId,
      notifyOwners: isOwnerRule && notifyOwners,
      headers: ModelAPI.getCommonHeaders(),
      nouns: props.nouns,
      goOnFrom: stoppedRun,
      onProgress: (result: RuleRunResult): void => {
        setProgress(
          RuleRunSummary.describeProgress({
            ruleType: props.ruleType,
            result: result,
            nouns: props.nouns,
          }),
        );
      },
    });

    setProgress("");

    if (outcome.isSuccess) {
      setSummary(outcome.message);
      setStoppedRun(outcome.stopped);
    } else {
      setError(outcome.message);
    }

    setIsRunning(false);

    if (props.onRunComplete) {
      props.onRunComplete(outcome.result);
    }
  }, [
    props.ruleType,
    props.ruleId,
    props.onRunComplete,
    props.nouns,
    isOwnerRule,
    notifyOwners,
    stoppedRun,
  ]);

  const title: string = props.ruleName
    ? `Run "${props.ruleName}" Now`
    : "Run This Rule Now";

  /*
   * Once the run has answered, the modal stops being a confirmation and
   * becomes the report: one button, and it closes. The report of a run that
   * stopped before the end has another, which goes on with it.
   */
  if (summary && stoppedRun) {
    return (
      <ConfirmModal
        title={title}
        description={summary}
        submitButtonText="Continue"
        onSubmit={runRule}
        closeButtonText="Close"
        onClose={props.onClose}
      />
    );
  }

  if (summary) {
    return (
      <ConfirmModal
        title={title}
        description={summary}
        submitButtonText="Close"
        onSubmit={props.onClose}
      />
    );
  }

  return (
    <ConfirmModal
      title={title}
      description={RuleRunSummary.describeConfirmation(
        props.ruleType,
        props.nouns,
      )}
      error={error || undefined}
      isLoading={isRunning}
      submitButtonText={stoppedRun ? "Continue" : "Run Rule"}
      /*
       * Explicit, because Cancel is taken away while the run is in flight and
       * a ConfirmModal without a Cancel draws its button plain.
       */
      submitButtonType={ButtonStyleType.PRIMARY}
      onSubmit={runRule}
      onClose={isRunning ? undefined : props.onClose}
    >
      <div>
        {isOwnerRule ? (
          <CheckboxElement
            title="Notify the owners this run adds"
            description={translator.translateTemplate(
              "Works only when the rule has Notify Owners on. Each owner gets a notification for every {{resource}} they are added to.",
              {
                resource: translatableTerm(meta.resourceSingular, {
                  inSentence: true,
                }),
              },
            )}
            value={notifyOwners}
            dataTestId="run-rule-notify-owners-checkbox"
            onChange={(value: boolean) => {
              setNotifyOwners(value);
            }}
          />
        ) : (
          <></>
        )}
        {progress ? (
          <p
            className="mt-3 text-sm text-gray-600"
            data-testid="run-rule-progress"
          >
            {progress}
          </p>
        ) : (
          <></>
        )}
      </div>
    </ConfirmModal>
  );
};

export default RunRuleNowModal;
