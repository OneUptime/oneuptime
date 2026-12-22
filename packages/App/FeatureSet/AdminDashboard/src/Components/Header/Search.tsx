import { ADMIN_COMMAND_PALETTE_TOGGLE_EVENT } from "../CommandPalette/AdminCommandPalette";
import IconProp from "Common/Types/Icon/IconProp";
import HeaderIconDropdownButton from "Common/UI/Components/Header/HeaderIconDropdownButton";
import KeyboardKey from "Common/UI/Components/KeyboardShortcut/KeyboardKey";
import GlobalEvents from "Common/UI/Utils/GlobalEvents";
import React, { ReactElement } from "react";
import { useTranslation } from "react-i18next";

const AdminHeaderSearch: () => JSX.Element = (): ReactElement => {
  const { t } = useTranslation();
  const label: string = t("header.search", "Search");

  return (
    <HeaderIconDropdownButton
      icon={IconProp.Search}
      name={label}
      title={label}
      shortcut={[KeyboardKey.Mod, "K"]}
      showDropdown={false}
      onClick={() => {
        GlobalEvents.dispatchEvent(ADMIN_COMMAND_PALETTE_TOGGLE_EVENT);
      }}
    />
  );
};

export default AdminHeaderSearch;
