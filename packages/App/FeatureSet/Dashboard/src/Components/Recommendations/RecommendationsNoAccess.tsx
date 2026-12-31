import Monitor from "Common/Models/DatabaseModels/Monitor";
import Card from "Common/UI/Components/Card/Card";
import { buildNoAccessState } from "Common/UI/Components/ModelTable/ModelTableEmptyState";
import TableEmptyState from "Common/UI/Components/Table/TableEmptyState";
import PermissionGate, { ModelAction } from "Common/UI/Utils/PermissionGate";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";

export const RECOMMENDATIONS_NO_ACCESS_TEST_ID: string =
  "recommendations-no-access";

/*
 * Whether the person may not see monitors, and so not which recommended
 * ones there are: true with a product's role alone. False while their
 * permissions are on their way.
 */
export function mayNotSeeMonitors(): boolean {
  return Boolean(
    PermissionGate.check(new Monitor(), ModelAction.Read).disabledReason,
  );
}

export interface ComponentProps {
  // What the page is for, as its card says it to everybody else.
  description: string;
}

/*
 * A Recommendations page for them: what every list says to somebody who may
 * not read it - the permission to ask for, and whom to ask - where the
 * server's refusal of its first read used to stand in red. Connecting a
 * database ends on this page.
 */
const RecommendationsNoAccess: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  return (
    <Card title="Recommended Monitors" description={props.description}>
      <TableEmptyState
        {...buildNoAccessState({
          neededPermissions: PermissionGate.getAllowingSentence({
            permissions: PermissionGate.getReadPermissionsOfItsKind(
              new Monitor(),
            ),
          }),
          translate: (text: string): string => {
            return translator.translateText(text) || text;
          },
        })}
        isCardBody={true}
        dataTestId={RECOMMENDATIONS_NO_ACCESS_TEST_ID}
      />
    </Card>
  );
};

export default RecommendationsNoAccess;
