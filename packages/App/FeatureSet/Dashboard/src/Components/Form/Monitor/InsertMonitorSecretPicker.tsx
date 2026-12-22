import MonitorSecret from "Common/Models/DatabaseModels/MonitorSecret";
import Route from "Common/Types/API/Route";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import MonitorSecretType, {
  MonitorSecretTypeUtil,
} from "Common/Types/Monitor/MonitorSecretType";
import ObjectID from "Common/Types/ObjectID";
import Dropdown, {
  DropdownOption,
  DropdownValue,
} from "Common/UI/Components/Dropdown/Dropdown";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import PermissionGate, {
  ModelAction,
  PermissionGateResult,
} from "Common/UI/Utils/PermissionGate";
import ProjectUtil from "Common/UI/Utils/Project";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import AppLink from "../../AppLink/AppLink";
import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";

export type MonitorSecretInsertMode = "template" | "javascript";

export interface MonitorSecretSummary {
  id: string;
  name: string;
  description?: string | undefined;
  secretType: MonitorSecretType;
}

export function formatMonitorSecretReference(data: {
  name: string;
  secretType?: MonitorSecretType | undefined;
  mode?: MonitorSecretInsertMode | undefined;
}): string {
  const mode: MonitorSecretInsertMode = data.mode || "template";

  if (mode === "javascript" && MonitorSecretTypeUtil.isTotp(data.secretType)) {
    return `await oneuptime.getTotpCode(${JSON.stringify(data.name)})`;
  }

  return `{{monitorSecrets.${data.name}}}`;
}

export interface ComponentProps {
  onInsert: (reference: string, secret: MonitorSecretSummary) => void;
  mode?: MonitorSecretInsertMode | undefined;
  // Optional pre-fetched secrets (also used by tests).
  secrets?: Array<MonitorSecretSummary> | undefined;
  dataTestId?: string | undefined;
  className?: string | undefined;
}

const InsertMonitorSecretPicker: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const readGate: PermissionGateResult = PermissionGate.check(
    new MonitorSecret(),
    ModelAction.Read,
  );
  const [loadedSecrets, setLoadedSecrets] = useState<
    Array<MonitorSecretSummary>
  >([]);
  const [isLoaded, setIsLoaded] = useState<boolean>(
    props.secrets !== undefined,
  );
  const [resetCounter, setResetCounter] = useState<number>(0);

  const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

  useEffect(() => {
    if (props.secrets !== undefined) {
      setIsLoaded(true);
      return;
    }

    if (!readGate.isAllowed || !projectId) {
      setIsLoaded(true);
      return;
    }

    let isCancelled: boolean = false;

    ModelAPI.getList<MonitorSecret>({
      modelType: MonitorSecret,
      query: {
        projectId: projectId,
      },
      select: {
        _id: true,
        name: true,
        description: true,
        secretType: true,
      },
      limit: LIMIT_PER_PROJECT,
      skip: 0,
      sort: {
        name: SortOrder.Ascending,
      },
    })
      .then((result: ListResult<MonitorSecret>): void => {
        if (isCancelled) {
          return;
        }

        const mapped: Array<MonitorSecretSummary> = result.data
          .filter((item: MonitorSecret): boolean => {
            return Boolean(item.name && item.name.trim());
          })
          .map((item: MonitorSecret): MonitorSecretSummary => {
            return {
              id: item.id?.toString() || item.name || "",
              name: item.name || "",
              description: item.description || undefined,
              secretType: item.secretType || MonitorSecretTypeUtil.DEFAULT_TYPE,
            };
          });

        setLoadedSecrets(mapped);
        setIsLoaded(true);
      })
      .catch((): void => {
        if (!isCancelled) {
          setLoadedSecrets([]);
          setIsLoaded(true);
        }
      });

    return () => {
      isCancelled = true;
    };
  }, [props.secrets, readGate.isAllowed, projectId?.toString()]);

  if (props.secrets === undefined && !readGate.isAllowed) {
    return <></>;
  }

  const secrets: Array<MonitorSecretSummary> = props.secrets ?? loadedSecrets;
  const mode: MonitorSecretInsertMode = props.mode || "template";

  const options: Array<DropdownOption> = secrets.map(
    (secret: MonitorSecretSummary): DropdownOption => {
      const ref: string = formatMonitorSecretReference({
        name: secret.name,
        secretType: secret.secretType,
        mode,
      });

      return {
        value: secret.name,
        label: MonitorSecretTypeUtil.isTotp(secret.secretType)
          ? translator.translateTemplate("{{name}} (TOTP)", {
              name: secret.name,
            })
          : secret.name,
        isUserContent: true,
        description: secret.description
          ? `${ref} — ${secret.description}`
          : ref,
      };
    },
  );

  const secretsSettingsRoute: Route | undefined = projectId
    ? RouteUtil.populateRouteParams(
        RouteMap[PageMap.MONITORS_SETTINGS_SECRETS] as Route,
      )
    : undefined;

  if (isLoaded && options.length === 0) {
    if (!secretsSettingsRoute) {
      return <></>;
    }

    return (
      <div
        className={props.className || "mt-1.5"}
        data-testid={props.dataTestId || "insert-monitor-secret-empty"}
      >
        <AppLink
          to={secretsSettingsRoute}
          className="text-xs font-medium text-indigo-600 hover:text-indigo-500 underline"
        >
          <span>{translator.translateText("Create a monitor secret")}</span>
        </AppLink>
      </div>
    );
  }

  if (!isLoaded) {
    return <></>;
  }

  return (
    <div
      className={props.className || "w-full sm:w-64"}
      data-testid={props.dataTestId || "insert-monitor-secret-picker"}
    >
      <Dropdown
        key={resetCounter}
        ariaLabel="Insert secret"
        placeholder="Insert secret"
        isClearable={false}
        options={options}
        onChange={(value: DropdownValue | Array<DropdownValue> | null) => {
          if (!value || Array.isArray(value)) {
            return;
          }

          const secret: MonitorSecretSummary | undefined = secrets.find(
            (candidate: MonitorSecretSummary): boolean => {
              return candidate.name === value.toString();
            },
          );

          if (!secret) {
            return;
          }

          const reference: string = formatMonitorSecretReference({
            name: secret.name,
            secretType: secret.secretType,
            mode,
          });

          props.onInsert(reference, secret);
          setResetCounter((count: number) => {
            return count + 1;
          });
        }}
      />
    </div>
  );
};

export default InsertMonitorSecretPicker;
