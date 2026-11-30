import Route from "../../../Types/API/Route";
import React, { FunctionComponent, ReactElement } from "react";
import { Link as DomLink, useInRouterContext } from "react-router-dom";

export interface ComponentProps {
  children: ReactElement | Array<ReactElement> | string;
  className?: undefined | string;
  to?: Route;
}

const ReactDomLink: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const isInRouterContext: boolean = useInRouterContext();
  let children: ReactElement | Array<ReactElement>;

  if (typeof props.children === "string") {
    children = <span>{props.children}</span>;
  } else {
    children = props.children;
  }

  const cursorClassName: string = props.to
    ? "cursor-pointer"
    : "cursor-default";
  const target: string = props.to?.toString() || "";
  const linkClassName: string = `${cursorClassName} ${props.className || ""}`;

  if (!isInRouterContext) {
    return (
      <a href={target} className={linkClassName}>
        {children}
      </a>
    );
  }

  return (
    <DomLink to={target} className={linkClassName}>
      {children}
    </DomLink>
  );
};

export default ReactDomLink;
