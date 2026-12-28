import LeaveGuard from "../../../Utils/LeaveGuard";
import Navigation from "../../../Utils/Navigation";
import MatchedText from "../../CommandPalette/MatchedText";
import Icon from "../../Icon/Icon";
import {
  getProjectMonogramLetters,
  getProjectMonogramToneClassName,
} from "./ProjectMonogram";
import Route from "../../../../Types/API/Route";
import IconProp from "../../../../Types/Icon/IconProp";
import Project from "../../../../Models/DatabaseModels/Project";
import { Translator } from "../../../Utils/TranslateTemplate";
import useTranslator from "../../../Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * The row the arrow keys are on, while the search box (or list) has focus:
 * the ground Search's (Ctrl K) row takes under its cursor, so a keyboard user
 * sees it at a glance. A hover's light gray (bg-gray-50) is all but white
 * on white, and a row the keyboard is on must stand out from one the
 * pointer only passes over.
 */
export const PROJECT_PICKER_ACTIVE_ROW_CLASS_NAME: string = "bg-indigo-50";

/*
 * The open project's mark: a clear trailing checkmark in the accent color,
 * hidden from screen readers which hear the row's aria-current="true".
 */
export const PROJECT_PICKER_OPEN_PROJECT_MARK_CLASS_NAME: string =
  "flex-shrink-0 text-indigo-600";

export const PROJECT_PICKER_OPEN_PROJECT_MARK_TEST_ID: string =
  "project-picker-open-project";

export interface ComponentProps {
  icon?: IconProp | undefined;
  onProjectSelected: (project: Project) => void;
  project: Project;
  // The row's own id, unique on the page (aria-activedescendant names it).
  id: string;
  // The arrow keys (or the pointer) are on this row.
  isActive?: boolean | undefined;
  // The project the person is in: marked, and aria-current.
  isOpenProject?: boolean | undefined;
  // The row is drawn as the one the keyboard is on.
  showsActive?: boolean | undefined;
  onPointerOver?: (() => void) | undefined;
  /*
   * What is typed in the list's search box: the part of the name it
   * matched is marked, as Search (Cmd/Ctrl+K) marks a match (MatchedText).
   */
  searchText?: string | undefined;
}

/*
 * Opening a project from the list, by a click or by Enter in the list's
 * search box: another project is another page, and the switch reloads the
 * app in it, so a page holding unsaved work asks first, before anything
 * switches (LeaveGuard). Keep Editing leaves the open project as it was - a
 * project switched with its page kept would save into the wrong one.
 */
export const openProjectFromPicker: (
  project: Project,
  onProjectSelected: (project: Project) => void,
) => void = (
  project: Project,
  onProjectSelected: (project: Project) => void,
): void => {
  const route: Route = new Route("/dashboard/" + project.id?.toString());

  LeaveGuard.whenLeaving(route.toString(), () => {
    onProjectSelected(project);
    Navigation.navigate(route);
  });
};

const ProjectPickerMenuItem: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const title: string = props.project.name || "";
  const monogramLetters: string = getProjectMonogramLetters(title);
  const monogramToneClassName: string = getProjectMonogramToneClassName(
    props.project.id?.toString() || title,
  );

  return (
    <li
      className={`text-gray-700 relative select-none py-2 px-2 mx-1.5 sm:px-3 sm:mx-2 cursor-pointer hover:bg-gray-50 rounded-lg transition-colors duration-150 ${
        props.isActive && props.showsActive
          ? PROJECT_PICKER_ACTIVE_ROW_CLASS_NAME
          : ""
      }`}
      id={props.id}
      role="option"
      aria-selected={Boolean(props.isActive)}
      /*
       * The open project, for a screen reader ("current"): the keyboard's
       * row is aria-selected, and starts here, but moves away from it.
       */
      aria-current={props.isOpenProject ? "true" : undefined}
      onMouseMove={() => {
        props.onPointerOver?.();
      }}
      onClick={() => {
        openProjectFromPicker(props.project, props.onProjectSelected);
      }}
    >
      <div className="flex items-center gap-1.5 sm:gap-2.5">
        {props.icon && props.icon !== IconProp.Folder ? (
          <Icon
            icon={props.icon}
            className="h-5 w-5 flex-shrink-0 text-gray-400"
          />
        ) : (
          <span
            aria-hidden="true"
            data-testid="project-picker-monogram"
            className={`flex h-5 w-5 text-[11px] sm:h-6 sm:w-6 sm:text-xs flex-shrink-0 items-center justify-center rounded-md font-semibold select-none ${monogramToneClassName}`}
          >
            {monogramLetters}
          </span>
        )}
        <span
          className={`min-w-0 flex-1 text-sm truncate ${
            props.isOpenProject
              ? "font-semibold text-gray-900"
              : "font-medium text-gray-700"
          }`}
          dir="auto"
        >
          <MatchedText text={title} search={props.searchText || ""} />
        </span>
        {/*
         * A master admin blocked it: still listed, so it is not a project
         * that vanished, and opening it says why it cannot be used.
         */}
        {props.project.isBlocked && (
          <span
            className="ms-auto flex-shrink-0 rounded-full bg-red-50 px-2 py-0.5 text-xs font-medium text-red-700"
            data-testid="project-picker-blocked"
          >
            {translator.translateText("Blocked")}
          </span>
        )}
        {props.isOpenProject && (
          <span
            aria-hidden="true"
            className={PROJECT_PICKER_OPEN_PROJECT_MARK_CLASS_NAME}
            data-testid={PROJECT_PICKER_OPEN_PROJECT_MARK_TEST_ID}
          >
            <Icon icon={IconProp.Check} className="h-4 w-4" />
          </span>
        )}
      </div>
    </li>
  );
};

export default ProjectPickerMenuItem;
