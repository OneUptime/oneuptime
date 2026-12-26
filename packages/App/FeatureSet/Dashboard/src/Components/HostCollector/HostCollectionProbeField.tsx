import PageMap from "../../Utils/PageMap";
import ProbeUtil from "../../Utils/Probe";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import useRefreshProbesOnFocus from "../NetworkDevice/useRefreshProbesOnFocus";
import {
  CollectionProbeOption,
  getCollectionProbeOptions,
} from "../Probe/CollectionProbes";
import Probe from "Common/Models/DatabaseModels/Probe";
import Route from "Common/Types/API/Route";
import Dropdown, {
  DropdownOption,
  DropdownValue,
} from "Common/UI/Components/Dropdown/Dropdown";
import {
  findDropdownOption,
  getNamedDropdownOption,
  readPickedDropdownValue,
} from "Common/UI/Components/Dropdown/DropdownChoices";
import Link from "Common/UI/Components/Link/Link";
import { BILLING_ENABLED } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useId,
  useState,
} from "react";

export interface ComponentProps {
  probeId: string;
  // The probe the person picks, and the first one when the list is read.
  onPick: (probeId: string) => void;
  onError: (message: string) => void;
  // What the probe has to be able to do.
  description: string;
  dataTestId: string;
}

/*
 * The probe that reads a host without an agent. The forms that add one host,
 * add many and switch a host over share this field, so they offer the same
 * probes: the project's own and, on a self-hosted OneUptime, the instance's.
 */
const HostCollectionProbeField: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const inputId: string = useId();
  const [isLoading, setIsLoading] = useState<boolean>(true);
  // Undefined until they are read, and when they cannot be.
  const [probes, setProbes] = useState<Array<Probe> | undefined>(undefined);

  useEffect(() => {
    let isActive: boolean = true;

    ProbeUtil.getAllProbes()
      .then((allProbes: Array<Probe>) => {
        if (isActive) {
          setProbes(allProbes);
          setIsLoading(false);
        }
      })
      .catch((err: unknown) => {
        if (isActive) {
          props.onError(API.getFriendlyMessage(err));
          setIsLoading(false);
        }
      });

    return () => {
      isActive = false;
    };
  }, []);

  // Back from the "Add a probe" tab: the new probe is in the list at once.
  useRefreshProbesOnFocus(setProbes);

  const options: Array<DropdownOption> = getCollectionProbeOptions(
    probes || [],
    BILLING_ENABLED,
    translator,
  ).map((option: CollectionProbeOption): DropdownOption => {
    return getNamedDropdownOption(option.value, option.label);
  });
  const firstProbeId: string = options[0]?.value.toString() || "";
  const hasNoProbe: boolean = Boolean(probes) && options.length === 0;
  const noProbesText: string = translator.translateTemplate("No probes found");

  useEffect(() => {
    if (!props.probeId && firstProbeId) {
      props.onPick(firstProbeId);
    }
  }, [props.probeId, firstProbeId]);

  return (
    <div>
      <div className="flex items-center justify-between">
        <label
          htmlFor={inputId}
          className="block text-sm font-medium text-gray-700"
        >
          {translator.translateText("Probe")}
        </label>
        <Link
          to={RouteUtil.populateRouteParams(
            RouteMap[PageMap.MONITORS_SETTINGS_PROBES] as Route,
          )}
          openInNewTab={true}
          className="text-xs font-medium text-indigo-600 hover:underline"
        >
          {translator.translateText("Add a probe")}
        </Link>
      </div>
      <div className="mt-1">
        <Dropdown
          inputId={inputId}
          dataTestId={props.dataTestId}
          options={options}
          value={findDropdownOption(options, props.probeId)}
          isLoading={isLoading}
          disabled={isLoading}
          isClearable={false}
          placeholder={
            hasNoProbe
              ? noProbesText
              : translator.translateText("Select a probe")
          }
          isPlaceholderTranslated={true}
          noOptionsMessage={(): string => {
            return noProbesText;
          }}
          onChange={(
            next: DropdownValue | Array<DropdownValue> | null,
          ): void => {
            props.onPick(readPickedDropdownValue(next) || "");
          }}
        />
      </div>
      <p className="mt-1 text-xs text-gray-500">
        {hasNoProbe
          ? translator.translateText(
              "There is no probe to pick yet. Add a custom probe in your hosts' network first.",
            )
          : translator.translateText(props.description)}
      </p>
    </div>
  );
};

export default HostCollectionProbeField;
