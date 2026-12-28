import ConfirmModal from "Common/UI/Components/Modal/ConfirmModal";
import Modal from "Common/UI/Components/Modal/Modal";
import ShownOnceSecretModal from "Common/UI/Components/ShownOnceSecret/ShownOnceSecretModal";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import Toast from "Common/UI/Utils/Toast";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import React, {
  FunctionComponent,
  MutableRefObject,
  ReactElement,
  useEffect,
  useRef,
  useState,
} from "react";

/*
 * What a Send a webhook step signs its webhooks with (#18751): the receiver
 * checks with it that a webhook came from OneUptime. The server answers it
 * once, the first time somebody who may change the playbook opens it - for a
 * new step, right after it is saved. From then on it answers its last four
 * characters, and this offers a new secret.
 */

export const SIGNING_SECRET: string = translationKey("Signing Secret");
export const COPY_SIGNING_SECRET: string = translationKey(
  "Copy the Signing Secret",
);
export const COPY_SIGNING_SECRET_DESCRIPTION: string = translationKey(
  "Every webhook of this step is signed with this secret, in its X-OneUptime-Signature header. It is shown only once.",
);
export const SIGNING_SECRET_ENDS_IN: string = translationKey(
  "This step's webhooks are signed with the secret that ends in {{hint}}. If you lost it or others know it, rotate it and give the receiver the new one.",
);
export const SIGNING_SECRET_NOT_READABLE: string = translationKey(
  "This step's signing secret can't be read any more, so its webhooks are not sent. Rotate it, and give the new secret to the receiver.",
);
export const SIGNING_SECRET_NOT_OPENED: string = translationKey(
  "Could Not Open the Signing Secret",
);
export const ROTATE_SECRET: string = translationKey("Rotate Secret");
export const SECRET_ROTATED: string = translationKey("Secret rotated");

// A step's secret, as the server answers it.
export interface WebhookSecret {
  // The secret itself, the one time it is answered.
  secret: string;
  // Its last four characters. Empty when the server can't read it any more.
  secretHint: string;
}

export function getWebhookSecretPath(playbookId: ObjectID): string {
  return `/security-playbook/${playbookId.toString()}/webhook-secret`;
}

export function getRenewWebhookSecretPath(playbookId: ObjectID): string {
  return `/security-playbook/${playbookId.toString()}/renew-webhook-secret`;
}

async function askForSecret(
  path: string,
  stepId: string,
): Promise<WebhookSecret> {
  const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
    await API.post<JSONObject>({
      url: URL.fromURL(APP_API_URL).addRoute(path),
      headers: ModelAPI.getCommonHeaders(),
      data: { stepId },
    });

  if (response instanceof HTTPErrorResponse) {
    throw response;
  }

  const answer: JSONObject = (response.data || {}) as JSONObject;

  return {
    secret: typeof answer["secret"] === "string" ? answer["secret"] : "",
    secretHint:
      typeof answer["secretHint"] === "string" ? answer["secretHint"] : "",
  };
}

export interface ComponentProps {
  playbookId: ObjectID;
  // The step, by its own id in the saved playbook.
  stepId: string;
  onClose: () => void;
}

const SecurityPlaybookWebhookSecret: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [answer, setAnswer] = useState<WebhookSecret | null>(null);
  const [error, setError] = useState<string>("");
  const [isRotating, setIsRotating] = useState<boolean>(false);
  // Asked once, however often the effect runs: only the first answer has the secret.
  const isAsked: MutableRefObject<boolean> = useRef<boolean>(false);

  const open: () => Promise<void> = async (): Promise<void> => {
    setError("");

    try {
      setAnswer(
        await askForSecret(
          getWebhookSecretPath(props.playbookId),
          props.stepId,
        ),
      );
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    }
  };

  const rotate: () => Promise<void> = async (): Promise<void> => {
    setIsRotating(true);
    setError("");

    try {
      setAnswer(
        await askForSecret(
          getRenewWebhookSecretPath(props.playbookId),
          props.stepId,
        ),
      );
      Toast.success(translator.translateText(SECRET_ROTATED) || SECRET_ROTATED);
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    }

    setIsRotating(false);
  };

  useEffect(() => {
    if (!isAsked.current) {
      isAsked.current = true;
      void open();
    }
  }, []);

  if (answer?.secret) {
    return (
      <ShownOnceSecretModal
        title={COPY_SIGNING_SECRET}
        description={COPY_SIGNING_SECRET_DESCRIPTION}
        secret={answer.secret}
        doneButtonText="Done"
        onDone={props.onClose}
      />
    );
  }

  if (answer) {
    return (
      <ConfirmModal
        title={SIGNING_SECRET}
        description={
          answer.secretHint
            ? translator.translateTemplate(SIGNING_SECRET_ENDS_IN, {
                hint: answer.secretHint,
              })
            : SIGNING_SECRET_NOT_READABLE
        }
        submitButtonText={ROTATE_SECRET}
        closeButtonText="Close"
        // Opened to look, too: a stray Enter keeps the secret the receiver has.
        isInitialFocusOnCloseButton={true}
        isLoading={isRotating}
        error={error || undefined}
        onSubmit={() => {
          void rotate();
        }}
        onClose={props.onClose}
      />
    );
  }

  if (error) {
    return (
      <ConfirmModal
        title={SIGNING_SECRET_NOT_OPENED}
        titleSaysWhatFailed={true}
        description={error}
        submitButtonText="Try Again"
        onSubmit={() => {
          void open();
        }}
        onClose={props.onClose}
      />
    );
  }

  return (
    <Modal
      title={SIGNING_SECRET}
      isBodyLoading={true}
      closeButtonText="Close"
      onClose={props.onClose}
    >
      <></>
    </Modal>
  );
};

export default SecurityPlaybookWebhookSecret;
