import { translationKey } from "../Translator";

/*
 * WHAT A CHECK SAYS OF THE LAST CHECK OF ITS CREDENTIALS (#12949).
 *
 * The server checks its own credentials with each provider once a day,
 * without sending (ServerCredentialsCheck). A channel whose provider
 * refused them then fails, and its status line says so - "Failing: Twilio
 * refused this server's credentials when they were checked on ..." -
 * rather than that nothing has gone out (ServerSetupChecklistUtil.
 * getStatusWords), with what the provider said beside it, as every failing
 * check has. Under a channel's check, a smaller line says when they were
 * last checked: taken, or why the check could not tell. Each is a key of
 * the Admin Dashboard's locales.
 */
export const SERVER_SETUP_CREDENTIALS_WORDS: {
  refused: string;
  accepted: string;
  unchecked: string;
} = {
  refused: translationKey(
    "Failing: {{sentThrough}} refused this server's credentials when they were checked on {{time}}.",
  ),
  accepted: translationKey(
    "{{sentThrough}} took this server's credentials when they were last checked, on {{time}}.",
  ),
  unchecked: translationKey(
    "OneUptime could not check this server's credentials on {{time}}: {{reason}}",
  ),
};
