import { render } from "@testing-library/react";
import React, {
  FunctionComponent,
  ReactElement,
  RefObject,
  useLayoutEffect,
  useRef,
} from "react";

interface FirstFrameProps {
  children: ReactElement;
  onDrawn: (page: HTMLElement) => void;
}

const FirstFrame: FunctionComponent<FirstFrameProps> = (
  props: FirstFrameProps,
): ReactElement => {
  const page: RefObject<HTMLDivElement> = useRef<HTMLDivElement>(null);

  useLayoutEffect(() => {
    props.onDrawn(page.current!.cloneNode(true) as HTMLElement);
  }, []);

  return <div ref={page}>{props.children}</div>;
};

/*
 * An element as the browser is first given it to paint: a copy, taken while
 * React runs the layout effects. Whatever an element reads in an effect of
 * its own - the window's width, the browser's storage - is not in it yet,
 * and would show a moment later as a jump. `render` alone cannot tell: it
 * returns once those effects have run as well.
 */
export const firstFrameOf: (element: ReactElement) => HTMLElement = (
  element: ReactElement,
): HTMLElement => {
  const frames: Array<HTMLElement> = [];

  render(
    <FirstFrame
      onDrawn={(page: HTMLElement): void => {
        frames.push(page);
      }}
    >
      {element}
    </FirstFrame>,
  );

  return frames[0]!;
};
