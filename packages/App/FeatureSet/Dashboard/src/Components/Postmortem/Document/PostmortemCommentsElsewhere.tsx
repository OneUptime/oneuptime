import { ThreadsDirection } from "./PostmortemCommentsFollow";
import PostmortemCommentsFollower from "./PostmortemCommentsFollower";
import IconProp from "Common/Types/Icon/IconProp";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";
import React, {
  FunctionComponent,
  MutableRefObject,
  ReactElement,
  useRef,
  useSyncExternalStore,
} from "react";

/*
 * "3 THREADS ABOVE", "4 THREADS BELOW" (#16271).
 *
 * Beside the postmortem the comments show the threads of what is being
 * read. These say, over the list and under it, how many other open threads
 * there are that way, and go to them: nothing is hidden, only elsewhere.
 * Their places are kept while there are none, so the comments do not shift
 * as they come and go.
 *
 * For the keyboard they come before the threads, one after the other - not
 * after two hundred of them - and Tab goes on into the comments where they
 * stand, at the first thread in view, not back to the very first one.
 */

export const THREADS_ABOVE: { one: string; other: string } = {
  one: translationKey("{{count}} thread above"),
  other: translationKey("{{count}} threads above"),
};
export const THREADS_BELOW: { one: string; other: string } = {
  one: translationKey("{{count}} thread below"),
  other: translationKey("{{count}} threads below"),
};

export interface ComponentProps {
  direction: ThreadsDirection;
  follower: PostmortemCommentsFollower;
  className: string;
}

const PostmortemCommentsElsewhere: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const { direction, follower } = props;
  const getCount: () => number = (): number => {
    return follower.getElsewhere()[direction];
  };
  const count: number = useSyncExternalStore(
    follower.subscribe,
    getCount,
    getCount,
  );
  // Whether the button was last worked by a key: then the focus goes where the comments go.
  const isByKeyRef: MutableRefObject<boolean> = useRef<boolean>(false);

  return (
    <div
      className={props.className}
      onPointerDown={(): void => {
        isByKeyRef.current = false;
      }}
      onKeyDown={(event: React.KeyboardEvent<HTMLDivElement>): void => {
        isByKeyRef.current = true;

        const isLastBeforeThreads: boolean =
          direction === "below" || follower.getElsewhere().below === 0;

        if (
          event.key === "Tab" &&
          !event.shiftKey &&
          isLastBeforeThreads &&
          follower.focusThreadInView()
        ) {
          event.preventDefault();
        }
      }}
      data-testid={`postmortem-threads-${direction}`}
    >
      {count > 0 ? (
        <Button
          title={translator.translatePlural(
            direction === "above" ? THREADS_ABOVE : THREADS_BELOW,
            count,
          )}
          isTitleTranslated={true}
          icon={direction === "above" ? IconProp.ArrowUp : IconProp.ArrowDown}
          buttonStyle={ButtonStyleType.SECONDARY_LINK}
          buttonSize={ButtonSize.ExtraSmall}
          className="h-full !text-xs tabular-nums [&_svg]:h-3.5 [&_svg]:w-3.5"
          onClick={(): void => {
            follower.jump(direction, isByKeyRef.current);
          }}
          dataTestId={`postmortem-threads-${direction}-button`}
        />
      ) : (
        <></>
      )}
    </div>
  );
};

export default PostmortemCommentsElsewhere;
