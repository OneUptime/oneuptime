import { USER_OVERRIDE_ROTATION_COVERS_TEXT } from "./UserOverrideForm";
import IconProp from "Common/Types/Icon/IconProp";
import Icon from "Common/UI/Components/Icon/Icon";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * "Covered by" where nobody is named: the person away is skipped, and the
 * next person in each of their rotations takes the turn. Drawn the way a
 * person is in the cell beside it (UserElement): a round mark where the
 * avatar would be - the rotation's icon - and the words where the name is.
 *
 * A name cut short still says who it is, and its email address is under it.
 * These words are all there is, so where the column is narrow they go on to
 * a second line.
 */
const UserOverrideRotationCovers: FunctionComponent = (): ReactElement => {
  const translator: Translator = useTranslator();

  return (
    <div
      data-testid="user-override-rotation-covers"
      data-table-shrinks="true"
      className="flex min-w-0 items-center"
    >
      <span className="inline-flex h-8 w-8 flex-shrink-0 items-center justify-center rounded-full bg-gray-100 text-gray-500 ring-1 ring-inset ring-gray-200">
        <Icon icon={IconProp.Refresh} className="h-4 w-4" />
      </span>
      <span className="ml-3 min-w-[7.5rem] whitespace-normal">
        {translator.translateText(USER_OVERRIDE_ROTATION_COVERS_TEXT)}
      </span>
    </div>
  );
};

export default UserOverrideRotationCovers;
