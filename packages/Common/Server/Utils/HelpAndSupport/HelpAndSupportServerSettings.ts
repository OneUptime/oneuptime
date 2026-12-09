import EnterpriseEdition from "../../Enterprise/EnterpriseEdition";
import {
  DEFAULT_INVITE_MESSAGE,
  DEFAULT_NO_PROJECT_MESSAGE,
  HelpAndSupportSettings,
  getInviteMessage,
  getOwnSupportEmailAddress,
} from "../../../Types/HelpAndSupport/HelpAndSupport";

/*
 * WHERE THIS SERVER SENDS ITS PEOPLE FOR HELP, ON THE SERVER (#10864-#10866).
 *
 * Customising help and support links and copy is an Enterprise Edition
 * feature (EnterpriseFeature.HelpAndSupport, ee/Server/HelpAndSupport/).
 * Core callers ask here so every touchpoint (env.js, invitation screens,
 * account emails, docs and Ask AI) reads through one facade: on the Community
 * Edition, or when an Enterprise license has lapsed, EnterpriseEdition
 * answers OneUptime's defaults.
 */
export class HelpAndSupportServerSettingsClass {
  public async getSettings(): Promise<HelpAndSupportSettings> {
    return await EnterpriseEdition.getHelpAndSupportSettings();
  }

  // Drops the enterprise module's copy (after a write elsewhere in tests).
  public forget(): void {
    EnterpriseEdition.forgetHelpAndSupportSettings();
  }

  /*
   * What the single sign-on screen says to someone who needs an invitation
   * to sign in: the server's own words, or the screen's default.
   */
  public async getInviteMessage(): Promise<string> {
    return getInviteMessage(await this.getSettings(), DEFAULT_INVITE_MESSAGE);
  }

  /*
   * The same, for someone whose account is a member of no project: the
   * server's own words, or that screen's default.
   */
  public async getNoProjectMessage(): Promise<string> {
    return getInviteMessage(
      await this.getSettings(),
      DEFAULT_NO_PROJECT_MESSAGE,
    );
  }

  /*
   * The server's own support address, which account emails name where they
   * would say "Ask your server's admin" (#10941), or null: OneUptime's
   * default, hidden, or not read yet.
   */
  public async getOwnSupportEmail(): Promise<string | null> {
    return getOwnSupportEmailAddress(await this.getSettings());
  }
}

export default new HelpAndSupportServerSettingsClass();
