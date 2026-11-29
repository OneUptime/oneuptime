import {
  WELCOME_CHECKLIST_COPY,
  WELCOME_MINUTES_COPY,
  WelcomeStepEntry,
  getWelcomeStepEntry,
} from "./WelcomeChecklistCatalog";
import {
  WELCOME_STEP_MINUTES,
  WelcomeStep,
  getWelcomeStepsMinutes,
} from "Common/Types/WelcomeChecklist/WelcomeChecklist";
import IconProp from "Common/Types/Icon/IconProp";
import Icon from "Common/UI/Components/Icon/Icon";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement, useId } from "react";

/*
 * YOUR FIRST STEPS, BESIDE THE QUESTION (#10276). "What do you want to do
 * first?" said only how many steps the goals picked bring and about how
 * long they take, and a wide screen left the rest of the page empty. Beside
 * the goals, from lg up, the steps themselves are listed as they are
 * picked: each one's icon, name and minutes, in the order the checklist
 * will list them - so the person sees what a pick brings before Continue,
 * as a guided setup lists what it sets up beside its steps. Below lg the
 * line beside Continue says how many and how long, as before.
 */

export const GOAL_PLAN_PANEL_COPY: {
  title: string;
  nothingPicked: string;
} = {
  title: translationKey("Your first steps"),
  nothingPicked: translationKey(
    "Pick what you want to do first, and its steps show here.",
  ),
};

export const GOAL_PLAN_PANEL_TEST_IDS: {
  panel: string;
  nothingPicked: string;
  step: (step: WelcomeStep) => string;
} = {
  panel: "welcome-question-steps",
  nothingPicked: "welcome-question-steps-nothing-picked",
  step: (step: WelcomeStep): string => {
    return `welcome-question-step-${step}`;
  },
};

// The panel's column beside the goals: shown from lg up, as tall as they are.
export const GOAL_PLAN_PANEL_CLASS_NAME: string = "max-lg:hidden lg:block";

export interface ComponentProps {
  // The steps the goals picked so far bring, in the checklist's order.
  steps: ReadonlyArray<WelcomeStep>;
}

const GoalPlanPanel: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const titleId: string = `welcome-question-steps-title-${useId()}`;
  const totalMinutes: number = getWelcomeStepsMinutes(props.steps);

  return (
    <aside
      data-testid={GOAL_PLAN_PANEL_TEST_IDS.panel}
      aria-labelledby={titleId}
      className={GOAL_PLAN_PANEL_CLASS_NAME}
    >
      <div className="flex h-full flex-col rounded-xl border border-gray-200 bg-gray-50 p-5">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <h4 id={titleId} className="text-sm font-semibold text-gray-900">
            {translator.translateText(GOAL_PLAN_PANEL_COPY.title)}
          </h4>
          {props.steps.length > 0 ? (
            <span
              data-testid="welcome-question-steps-minutes"
              className="inline-flex items-center gap-1 rounded-md border border-gray-200 bg-white px-2 py-0.5 text-xs font-medium text-gray-600"
            >
              <Icon
                icon={IconProp.Clock}
                className="h-3 w-3 flex-none text-gray-400"
              />
              {translator.translatePlural(
                WELCOME_MINUTES_COPY.about,
                totalMinutes,
              )}
            </span>
          ) : (
            <></>
          )}
        </div>
        {props.steps.length === 0 ? (
          <div className="mt-4 flex flex-1 flex-col justify-between gap-5">
            <div
              data-testid={GOAL_PLAN_PANEL_TEST_IDS.nothingPicked}
              className="flex items-start gap-3 rounded-lg border border-dashed border-gray-300 bg-white px-4 py-4 text-sm text-gray-600"
            >
              <span
                aria-hidden="true"
                className="flex h-8 w-8 flex-none items-center justify-center rounded-lg bg-indigo-50 ring-1 ring-inset ring-indigo-200"
              >
                <Icon
                  icon={IconProp.CursorArrowRays}
                  className="h-4 w-4 text-indigo-600"
                />
              </span>
              <span className="leading-5">
                {translator.translateText(GOAL_PLAN_PANEL_COPY.nothingPicked)}
              </span>
            </div>
            <div aria-hidden="true" className="space-y-3 px-1 opacity-60">
              {[1, 2, 3].map((slot: number): ReactElement => {
                return (
                  <div key={slot} className="flex items-center gap-3">
                    <span className="flex h-7 w-7 flex-none items-center justify-center rounded-full border border-dashed border-gray-300 bg-white text-xs font-medium text-gray-400">
                      {translator.formatNumber(slot)}
                    </span>
                    <div className="flex-1 space-y-1.5">
                      <div className="h-2.5 w-3/4 rounded-full bg-gray-200" />
                      <div className="h-2 w-1/2 rounded-full bg-gray-200" />
                    </div>
                  </div>
                );
              })}
            </div>
            <p className="border-t border-gray-200 pt-3 text-xs leading-5 text-gray-500">
              {translator.translateText(WELCOME_CHECKLIST_COPY.description)}
            </p>
          </div>
        ) : (
          <div className="mt-4 flex flex-1 flex-col justify-between gap-4">
            <ol className="relative space-y-3">
              {props.steps.map(
                (step: WelcomeStep, index: number): ReactElement => {
                  const entry: WelcomeStepEntry = getWelcomeStepEntry(step);
                  const isLast: boolean = index === props.steps.length - 1;

                  return (
                    <li
                      key={step}
                      data-testid={GOAL_PLAN_PANEL_TEST_IDS.step(step)}
                      className="relative flex items-start gap-3"
                    >
                      {!isLast ? (
                        <span
                          aria-hidden="true"
                          className="pointer-events-none absolute start-[15px] top-9 -bottom-3 w-0.5 rounded-full bg-gray-200"
                        />
                      ) : (
                        <></>
                      )}
                      <span
                        aria-hidden="true"
                        className={`relative z-[1] flex h-8 w-8 flex-none items-center justify-center rounded-lg ${entry.iconBackgroundClassName}`}
                      >
                        <Icon
                          icon={entry.icon}
                          className={`h-4 w-4 ${entry.iconColorClassName}`}
                        />
                      </span>
                      <span className="min-w-0 flex-1 pt-0.5">
                        <span className="block text-sm font-medium leading-snug text-gray-900">
                          {translator.translateText(entry.title)}
                        </span>
                        <span className="mt-0.5 block text-xs text-gray-500">
                          {translator.translatePlural(
                            WELCOME_MINUTES_COPY.about,
                            WELCOME_STEP_MINUTES[step],
                          )}
                        </span>
                      </span>
                    </li>
                  );
                },
              )}
            </ol>
            <p className="border-t border-gray-200 pt-3 text-xs leading-5 text-gray-500">
              {translator.translateText(WELCOME_CHECKLIST_COPY.description)}
            </p>
          </div>
        )}
      </div>
    </aside>
  );
};

export default GoalPlanPanel;
