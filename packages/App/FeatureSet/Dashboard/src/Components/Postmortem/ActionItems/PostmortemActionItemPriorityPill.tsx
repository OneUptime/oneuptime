import {
  POSTMORTEM_ACTION_ITEMS_TEST_IDS,
  POSTMORTEM_ACTION_ITEM_PRIORITY_LABELS,
  POSTMORTEM_ACTION_ITEM_PRIORITY_NAMES,
} from "./PostmortemActionItemsCopy";
import { Gray500, Orange500, Yellow500 } from "Common/Types/BrandColors";
import Color from "Common/Types/Color";
import PostmortemActionItemPriority, {
  ALL_POSTMORTEM_ACTION_ITEM_PRIORITIES,
} from "Common/Types/Incident/PostmortemActionItemPriority";
import { DropdownOption } from "Common/UI/Components/Dropdown/Dropdown";
import Pill from "Common/UI/Components/Pill/Pill";
import React, { FunctionComponent, ReactElement } from "react";

// Each priority's dot. Red stays with what is overdue.
export const POSTMORTEM_ACTION_ITEM_PRIORITY_COLORS: Readonly<
  Record<PostmortemActionItemPriority, Color>
> = {
  [PostmortemActionItemPriority.High]: Orange500,
  [PostmortemActionItemPriority.Medium]: Yellow500,
  [PostmortemActionItemPriority.Low]: Gray500,
};

// The choices of the dialog's Priority field and the list's Priority filter.
export const POSTMORTEM_ACTION_ITEM_PRIORITY_OPTIONS: Array<DropdownOption> =
  ALL_POSTMORTEM_ACTION_ITEM_PRIORITIES.map(
    (priority: PostmortemActionItemPriority): DropdownOption => {
      return {
        label: POSTMORTEM_ACTION_ITEM_PRIORITY_NAMES[priority],
        value: priority,
        color: POSTMORTEM_ACTION_ITEM_PRIORITY_COLORS[priority],
      };
    },
  );

export interface ComponentProps {
  priority: PostmortemActionItemPriority;
  // Under a column named Priority: "High", and not "High priority".
  isInPriorityColumn?: boolean | undefined;
}

/*
 * How much an action item matters (#16786), as a quiet pill whose dot has
 * the colour.
 */
const PostmortemActionItemPriorityPill: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  return (
    <Pill
      isMinimal={true}
      color={POSTMORTEM_ACTION_ITEM_PRIORITY_COLORS[props.priority]}
      text={
        props.isInPriorityColumn
          ? POSTMORTEM_ACTION_ITEM_PRIORITY_NAMES[props.priority]
          : POSTMORTEM_ACTION_ITEM_PRIORITY_LABELS[props.priority]
      }
      dataTestId={POSTMORTEM_ACTION_ITEMS_TEST_IDS.priority}
    />
  );
};

export default PostmortemActionItemPriorityPill;
