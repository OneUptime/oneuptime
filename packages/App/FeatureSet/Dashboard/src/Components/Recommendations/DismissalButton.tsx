import { getHandDrawnButtonStateClassName } from "Common/UI/Components/Button/ButtonStates";
import LockedReason, {
  LOCKED_CONTROL_CLASS_NAME,
} from "Common/UI/Components/Tooltip/LockedReason";
import { PermissionGateResult } from "Common/UI/Utils/PermissionGate";
import React, { FunctionComponent, ReactElement, ReactNode } from "react";

/*
 * DISMISS, OR RESTORE, DRAWN BY HAND: a recommendation card's cross and its
 * link, and the links of a Setup Health finding. For somebody who may not
 * press it, it stays where it is, faded, and says which permission is
 * missing as a locked Button does: under the mouse, on a tap, from the
 * keyboard and to a screen reader. Nothing while their permissions are on
 * their way.
 */

export interface ComponentProps {
  // Whether the reader may press it (RecommendationDismissalGate).
  gate: PermissionGateResult;
  children: ReactNode;
  // Its look at rest, and what the pointer adds while it can be pressed.
  className: string;
  hoverClassName: string;
  /*
   * How it sits where it is drawn, and when it shows: on the button, or on
   * what holds the locked one.
   */
  layoutClassName?: string | undefined;
  isBusy?: boolean | undefined;
  // In the reader's words too, for one drawn without words.
  ariaLabel?: string | undefined;
  title?: string | undefined;
  dataTestId?: string | undefined;
  onClick: () => void;
}

const DismissalButton: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const lockReason: string | undefined = props.gate.disabledReason;
  const isLocked: boolean = !props.gate.isAllowed;

  if (isLocked && !lockReason) {
    return <></>;
  }

  const button: ReactElement = (
    <button
      type="button"
      aria-label={props.ariaLabel}
      title={props.title}
      disabled={isLocked || props.isBusy}
      data-testid={props.dataTestId}
      className={[
        isLocked ? LOCKED_CONTROL_CLASS_NAME : props.layoutClassName,
        props.className,
        getHandDrawnButtonStateClassName({
          isLocked: isLocked,
          isBusy: props.isBusy,
          hoverClassName: props.hoverClassName,
        }),
      ]
        .filter(Boolean)
        .join(" ")}
      onClick={props.onClick}
    >
      {props.children}
    </button>
  );

  if (!isLocked || !lockReason) {
    return button;
  }

  return (
    <LockedReason
      reason={lockReason}
      layoutClassName={["inline-flex", props.layoutClassName]
        .filter(Boolean)
        .join(" ")}
    >
      {button}
    </LockedReason>
  );
};

export default DismissalButton;
