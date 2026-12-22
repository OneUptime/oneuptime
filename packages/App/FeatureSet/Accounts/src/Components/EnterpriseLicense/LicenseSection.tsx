import React, { FunctionComponent, ReactElement, ReactNode } from "react";

/*
 * One section of the Enterprise license page (Pages/EnterpriseLicense): a
 * title, what the section is for, and what it holds - drawn as the sign-in
 * pages draw their card, so it reads as one with them in both themes.
 */
export interface ComponentProps {
  title: string;
  description?: string | undefined;
  // Drawn on the right of the title, in one box on the same row.
  actions?: ReactNode | undefined;
  children: ReactNode;
  testId: string;
}

export const LICENSE_SECTION_CLASS: string =
  "bg-white rounded-xl border border-gray-200/80 shadow-sm px-4 py-5 sm:px-6 sm:py-6";

const LicenseSection: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  return (
    <section className={LICENSE_SECTION_CLASS} data-testid={props.testId}>
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="min-w-0">
          <h2 className="text-base font-semibold text-gray-900 sm:text-lg">
            {props.title}
          </h2>
          {props.description ? (
            <p className="text-sm text-gray-500">{props.description}</p>
          ) : (
            <></>
          )}
        </div>
        {props.actions ? (
          <div className="flex flex-wrap items-center gap-2">
            {props.actions}
          </div>
        ) : (
          <></>
        )}
      </div>
      <div className="mt-4">{props.children}</div>
    </section>
  );
};

export default LicenseSection;
