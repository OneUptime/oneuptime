import { translationKey, Translator } from "Common/Types/Translator";

/*
 * What environment variables of the server set. While they are set, its page
 * shows it with one sentence, which says where it is changed, and offers no
 * way to change it there. A save of it is refused with the same words
 * (rust/crates/ou-model-hooks/src/set_by_environment.rs).
 */
export interface SetByEnvironment {
  // Its variable, or with a * all those whose names begin so.
  variable: string;
  // Where the Helm chart's values hold it.
  helmValue: string;
}

export const EMAIL_SETTINGS: SetByEnvironment = {
  variable: "GLOBAL_EMAIL_*",
  helmValue: "email",
};

export const TWILIO_ACCOUNT: SetByEnvironment = {
  variable: "GLOBAL_TWILIO_*",
  helmValue: "twilio",
};

export const CALL_VOICE: SetByEnvironment = {
  variable: "GLOBAL_TWILIO_CALL_VOICE",
  helmValue: "twilio.callVoice",
};

export const PROJECT_CALL_VOICES: SetByEnvironment = {
  variable: "GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE",
  helmValue: "twilio.letProjectsChooseCallVoice",
};

export const SMS_PROVIDER: SetByEnvironment = {
  variable: "GLOBAL_SMS_PROVIDER",
  helmValue: "smsProvider",
};

export const CALL_PROVIDER: SetByEnvironment = {
  variable: "GLOBAL_CALL_PROVIDER",
  helmValue: "callProvider",
};

const SENTENCE: string = translationKey(
  "Set by {{variable}} in config.env ({{helmValue}} in the Helm chart's values). Change it there and restart OneUptime.",
);

// The sentence, in the reader's language.
export const saySetByEnvironment: (
  translator: Translator,
  by: SetByEnvironment,
) => string = (translator: Translator, by: SetByEnvironment): string => {
  return translator.translateTemplate(
    SENTENCE,
    { variable: by.variable, helmValue: by.helmValue },
    { setsValuesApart: true },
  );
};
