import { getHandDrawnButtonStateClassName } from "Common/UI/Components/Button/ButtonStates";
import Icon from "Common/UI/Components/Icon/Icon";
import Tooltip from "Common/UI/Components/Tooltip/Tooltip";
import useTranslateValue from "Common/UI/Utils/Translation";
import React, { FunctionComponent, ReactElement, useId } from "react";
import { NoteVisibility } from "./EventNotesUtil";
import {
  NOTE_VISIBILITY_OPTIONS,
  NOTE_VISIBILITY_SWITCH_CLASS_NAME,
  SwitchOption,
} from "./NotesVisibilitySwitch";

export interface ComponentProps {
  current: NoteVisibility;
  // The kind that is not being written already.
  onSwitch: () => void;
  /*
   * Why the other kind cannot be written here, in the reader's words: they
   * may not add one, or the event is private and takes no public notes.
   */
  otherLockedReason?: string | undefined;
  // The other kind was started too: switching shows what it says.
  isOtherStarted: boolean;
  // Neither can be picked now: the note is being posted.
  isDisabled?: boolean | undefined;
}

// The badge's colours (NoteComposer's AUDIENCE_STYLES) on the kind picked.
const PICKED_CLASS_NAMES: Record<NoteVisibility, string> = {
  private: "bg-amber-50 text-amber-800 ring-amber-200",
  public: "bg-sky-50 text-sky-800 ring-sky-200",
};

const OPTION_CLASS_NAME: string =
  "inline-flex h-7 items-center gap-1.5 rounded-md px-2.5 text-xs transition focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500";

/*
 * Private or Public, in the composer on an event's own page: the note is
 * made the other kind where it is written. It looks like the Notes pages'
 * switch, which goes to the other kind's page (NotesVisibilitySwitch), and
 * the kind picked is in the colours of that kind.
 */
const NoteAudienceSwitch: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { translateString } = useTranslateValue();
  const tx: (value: string) => string = (value: string): string => {
    return translateString(value) || value;
  };
  const lockedReasonId: string = useId();

  return (
    <div
      role="group"
      aria-label={tx("Note type")}
      className={NOTE_VISIBILITY_SWITCH_CLASS_NAME}
      data-testid="note-audience-switch"
    >
      {NOTE_VISIBILITY_OPTIONS.map((option: SwitchOption): ReactElement => {
        const isPicked: boolean = option.visibility === props.current;
        const lockedReason: string | undefined = isPicked
          ? undefined
          : props.otherLockedReason;
        const isLocked: boolean = Boolean(
          !isPicked && (props.isDisabled || lockedReason),
        );

        const button: ReactElement = (
          <button
            key={option.visibility}
            type="button"
            aria-pressed={isPicked}
            aria-disabled={isLocked}
            aria-describedby={lockedReason ? lockedReasonId : undefined}
            data-testid={`note-audience-${option.visibility}`}
            onClick={() => {
              if (!isPicked && !isLocked) {
                props.onSwitch();
              }
            }}
            className={`${OPTION_CLASS_NAME} ${
              isPicked
                ? `cursor-default font-semibold shadow-sm ring-1 ${PICKED_CLASS_NAMES[option.visibility]}`
                : `font-medium text-gray-600 ${getHandDrawnButtonStateClassName(
                    {
                      isLocked: isLocked,
                      hoverClassName: "hover:text-gray-900",
                    },
                  )}`
            }`}
          >
            <Icon icon={option.icon} className="h-3.5 w-3.5 shrink-0" />
            <span>{tx(option.label)}</span>
            {!isPicked && !lockedReason && props.isOtherStarted ? (
              <>
                <span
                  aria-hidden="true"
                  className="h-1.5 w-1.5 shrink-0 rounded-full bg-indigo-500"
                />
                <span className="sr-only">{tx("Draft")}</span>
              </>
            ) : (
              <></>
            )}
          </button>
        );

        if (!lockedReason) {
          return button;
        }

        // Read out with the button, whether or not its tooltip shows.
        return (
          <React.Fragment key={option.visibility}>
            <Tooltip
              text={lockedReason}
              isTextTranslated={true}
              isShownOnPress={true}
              isTriggerAlreadyDescribed={true}
            >
              {button}
            </Tooltip>
            <span id={lockedReasonId} className="sr-only">
              {lockedReason}
            </span>
          </React.Fragment>
        );
      })}
    </div>
  );
};

export default NoteAudienceSwitch;
