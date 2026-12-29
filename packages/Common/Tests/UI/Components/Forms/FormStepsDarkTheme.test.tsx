import Steps from "../../../../UI/Components/Forms/Steps/Steps";
import { FormStep } from "../../../../UI/Components/Forms/Types/FormStep";
import { JSONObject } from "../../../../Types/JSON";
import {
  classesWithoutDarkTheme,
  colourClassesIn,
} from "../../Styles/DarkThemeCoverage";
import { render } from "@testing-library/react";
import React from "react";
import { describe, expect, test } from "@jest/globals";

/*
 * The steps of a form in the dark theme. On a phone they are chips, whose
 * colours are max-lg: classes - and Theme.css remaps a class by its whole
 * name, so none of its rules matched them: "Provider" and "Connection" were
 * pale words on white chips in a dark form (#14913). Every colour a step
 * draws, done, current or still to come, has a dark one now.
 */

const STEPS: Array<FormStep<JSONObject>> = [
  { title: "Provider", id: "provider" },
  { title: "Connection", id: "connection" },
  { title: "Polling", id: "polling" },
];

describe("a form's steps in the dark theme", () => {
  test.each([false, true])(
    "every colour has a dark one (steps not reached yet open: %s)",
    (allowAnyStep: boolean) => {
      const { container } = render(
        <Steps<JSONObject>
          steps={STEPS}
          currentFormStepId="connection"
          formValues={{}}
          allowAnyStep={allowAnyStep}
          onClick={() => {}}
        />,
      );
      const colours: Array<string> = colourClassesIn(container);

      // The chips' own colours are among them, for a narrow screen alone.
      expect(colours).toEqual(
        expect.arrayContaining([
          "max-lg:bg-white",
          "max-lg:bg-indigo-50",
          "max-lg:text-gray-700",
        ]),
      );
      expect(classesWithoutDarkTheme(colours)).toEqual([]);
    },
  );
});
