import StatusPage from "Common/Models/DatabaseModels/StatusPage";
import ObjectID from "Common/Types/ObjectID";
import StatusPageVisualTheme, {
  STATUS_PAGE_VISUAL_THEME_COLUMN,
} from "Common/Types/StatusPage/StatusPageVisualTheme";
import Card from "Common/UI/Components/Card/Card";
import { useCardRuledBodyClassName } from "Common/UI/Components/Card/CardSurface";
import ChoiceRows, {
  ChoiceRowOption,
} from "Common/UI/Components/ChoiceRows/ChoiceRows";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import { ErrorInSentence } from "Common/UI/Components/ErrorMessage/ErrorSentence";
import SaveStatus from "Common/UI/Components/SaveStatus/SaveStatus";
import useSaveOnChange, {
  SaveOnChange,
} from "Common/UI/Components/SaveStatus/useSaveOnChange";
import DetailListSkeleton from "Common/UI/Components/Skeleton/DetailListSkeleton";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import PermissionGate, {
  PermissionGateResult,
} from "Common/UI/Utils/PermissionGate";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useMemo,
  useState,
} from "react";
import StatusPageVisualThemeCopy, {
  STATUS_PAGE_VISUAL_THEME_CARD_TEST_ID,
  STATUS_PAGE_VISUAL_THEME_CHOICES,
  STATUS_PAGE_VISUAL_THEME_CHOICES_TEST_ID,
  STATUS_PAGE_VISUAL_THEME_ERROR_TEST_ID,
  StatusPageVisualThemeChoice,
  getShownStatusPageVisualTheme,
  getStatusPageVisualThemeChoiceTestId,
} from "./StatusPageVisualThemeCopy";
import StatusPageVisualThemePreview from "./StatusPageVisualThemePreview";

export interface ComponentProps {
  statusPageId: ObjectID;
  onVisualThemeSaved?:
    | ((visualTheme: StatusPageVisualTheme) => void)
    | undefined;
}

interface VisualThemeSettingProps {
  statusPageId: ObjectID;
  initialVisualTheme: StatusPageVisualTheme;
  onVisualThemeSaved?:
    | ((visualTheme: StatusPageVisualTheme) => void)
    | undefined;
}

const VisualThemeSetting: FunctionComponent<VisualThemeSettingProps> = (
  props: VisualThemeSettingProps,
): ReactElement => {
  const ruledBodyClassName: string = useCardRuledBodyClassName();

  const setting: SaveOnChange<StatusPageVisualTheme> =
    useSaveOnChange<StatusPageVisualTheme>({
      initialValue: props.initialVisualTheme,
      save: async (visualTheme: StatusPageVisualTheme): Promise<void> => {
        await ModelAPI.updateById<StatusPage>({
          modelType: StatusPage,
          id: props.statusPageId,
          data: { [STATUS_PAGE_VISUAL_THEME_COLUMN]: visualTheme },
        });
        props.onVisualThemeSaved?.(visualTheme);
      },
    });

  const model: StatusPage = useMemo((): StatusPage => {
    return new StatusPage();
  }, []);

  const updateGate: PermissionGateResult = PermissionGate.checkColumnUpdate(
    model,
    STATUS_PAGE_VISUAL_THEME_COLUMN,
  );

  const options: Array<ChoiceRowOption<StatusPageVisualTheme>> =
    STATUS_PAGE_VISUAL_THEME_CHOICES.map(
      (
        choice: StatusPageVisualThemeChoice,
      ): ChoiceRowOption<StatusPageVisualTheme> => {
        return {
          value: choice.value,
          title: choice.title,
          description: choice.description,
          visual: (
            <StatusPageVisualThemePreview
              visualTheme={choice.value}
              isSelected={setting.value === choice.value}
            />
          ),
          dataTestId: getStatusPageVisualThemeChoiceTestId(choice.value),
        };
      },
    );

  return (
    <div className={ruledBodyClassName}>
      <ChoiceRows<StatusPageVisualTheme>
        value={setting.value}
        options={options}
        onPick={(visualTheme: StatusPageVisualTheme): void => {
          setting.change(visualTheme);
        }}
        lockedReason={
          updateGate.isAllowed ? undefined : updateGate.disabledReason
        }
        isLockedReasonTranslated={true}
        status={<SaveStatus state={setting.saveState} />}
        ariaLabel={StatusPageVisualThemeCopy.ariaLabel}
        dataTestId={STATUS_PAGE_VISUAL_THEME_CHOICES_TEST_ID}
      />
      {setting.error ? (
        <p
          className="border-t border-gray-200 px-5 py-3 text-sm text-red-600 md:px-6"
          role="alert"
          data-testid={STATUS_PAGE_VISUAL_THEME_ERROR_TEST_ID}
        >
          <ErrorInSentence message={setting.error} showWhereToLook={true} />
        </p>
      ) : (
        <></>
      )}
    </div>
  );
};

const StatusPageVisualThemeCard: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [loadedTheme, setLoadedTheme] = useState<StatusPageVisualTheme | null>(
    null,
  );
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<string>("");

  const fetchItem: () => Promise<void> = async (): Promise<void> => {
    setIsLoading(true);
    setError("");

    try {
      const item: StatusPage | null = await ModelAPI.getItem<StatusPage>({
        modelType: StatusPage,
        id: props.statusPageId,
        select: {
          visualTheme: true,
        },
      });

      if (item) {
        setLoadedTheme(
          getShownStatusPageVisualTheme(
            item.getColumnValue(STATUS_PAGE_VISUAL_THEME_COLUMN),
          ),
        );
      } else {
        setError(
          translator.translateText(StatusPageVisualThemeCopy.notFound) ||
            StatusPageVisualThemeCopy.notFound,
        );
      }
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    }

    setIsLoading(false);
  };

  useEffect(() => {
    void fetchItem();
  }, [props.statusPageId.toString()]);

  const getBody: () => ReactElement = (): ReactElement => {
    if (isLoading) {
      return <DetailListSkeleton fields={4} />;
    }

    if (error || !loadedTheme) {
      return (
        <ErrorMessage
          message={error}
          onRefreshClick={() => {
            void fetchItem();
          }}
        />
      );
    }

    return (
      <VisualThemeSetting
        statusPageId={props.statusPageId}
        initialVisualTheme={loadedTheme}
        onVisualThemeSaved={props.onVisualThemeSaved}
      />
    );
  };

  return (
    <Card
      title={StatusPageVisualThemeCopy.title}
      description={StatusPageVisualThemeCopy.description}
    >
      <div data-testid={STATUS_PAGE_VISUAL_THEME_CARD_TEST_ID}>{getBody()}</div>
    </Card>
  );
};

export default StatusPageVisualThemeCard;
