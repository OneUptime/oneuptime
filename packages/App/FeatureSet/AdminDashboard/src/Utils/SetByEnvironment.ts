import { translationKey, Translator } from "Common/Types/Translator";

/*
 * What environment variables of the server set. While they are set, its page
 * shows it with one sentence, which says where it is changed, and offers no
 * way to change it there; in a list, the row has a mark that says the
 * sentence. A save of it is refused with the same words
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

// The global LLM provider that OneUptime sets up as it starts.
export const LLM_PROVIDER: SetByEnvironment = {
  variable: "GLOBAL_LLM_PROVIDER_*",
  helmValue: "vllm.globalProvider, extraEnv",
};

// The name and description of a global probe that registers itself.
export const GLOBAL_PROBE: SetByEnvironment = {
  variable: "GLOBAL_PROBE_*",
  helmValue: "probes",
};

const SENTENCE: string = translationKey(
  "Set by {{variable}} in config.env ({{helmValue}} in the Helm chart's values). Change it there and restart OneUptime.",
);

const MARK: string = translationKey("Set by {{variable}}");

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

// The words of the mark of a row in a list.
export const markSetByEnvironment: (
  translator: Translator,
  by: SetByEnvironment,
) => string = (translator: Translator, by: SetByEnvironment): string => {
  return translator.translateTemplate(
    MARK,
    { variable: by.variable },
    { setsValuesApart: true },
  );
};
