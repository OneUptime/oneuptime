// Type-only on purpose: the one place the note is loaded is the import() below.
import type { ComponentProps } from "./ServiceHoursNote";
import React, {
  FunctionComponent,
  LazyExoticComponent,
  ReactElement,
  Suspense,
  lazy,
} from "react";

/*
 * The service hours note for a page that most often has none, such as a
 * public status page: what reads hours and holidays loads only for a record
 * that has service hours (packages/Common/Scripts/first-load-budgets.js).
 * Until it arrives, its line is kept free, so that the page does not jump.
 */
const ServiceHoursNote: LazyExoticComponent<FunctionComponent<ComponentProps>> =
  lazy(() => {
    return import("./ServiceHoursNote");
  });

const LazyServiceHoursNote: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  if (!props.record?.serviceHours) {
    return <></>;
  }

  return (
    <Suspense
      fallback={
        <div
          className={`h-4 ${props.className || ""}`.trim()}
          aria-hidden="true"
        />
      }
    >
      <ServiceHoursNote {...props} />
    </Suspense>
  );
};

export default LazyServiceHoursNote;
