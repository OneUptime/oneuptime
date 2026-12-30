import { DropdownOption } from "../../UI/Components/Dropdown/Dropdown";
import { InlineImageDataUri } from "../../Utils/Markdown/InlineImageDataUri";
import URL from "../API/URL";
import WorkspaceType from "./WorkspaceType";

export interface WorkspaceMessageBlock {
  _type: string;
}

export interface WorkspaceMessagePayloadButton {
  _type: "WorkspaceMessagePayloadButton";
  title: string; // Button title.
  value: string; // Button value.
  actionId: string; // Button action id.
  url?: URL | undefined; // Button url.
  /*
   * The one button a message asks the reader to press: Slack draws it
   * filled ("primary"), Microsoft Teams as its positive action.
   */
  isPrimary?: boolean | undefined;
}

export interface WorkspacePayloadHeader extends WorkspaceMessageBlock {
  _type: "WorkspacePayloadHeader";
  text: string;
}

export interface WorkspaceTextAreaBlock extends WorkspaceMessageBlock {
  _type: "WorkspaceTextAreaBlock";
  label: string;
  blockId: string;
  placeholder: string;
  initialValue?: string | undefined;
  description?: string | undefined;
  optional?: boolean | undefined;
  // The most characters it takes: Slack counts them as they are typed.
  maxLength?: number | undefined;
}

export interface WorkspaceTextBoxBlock extends WorkspaceMessageBlock {
  _type: "WorkspaceTextBoxBlock";
  label: string;
  blockId: string;
  placeholder: string;
  initialValue?: string | undefined;
  description?: string | undefined;
  optional?: boolean | undefined;
}

export interface WorkspaceDateTimePickerBlock extends WorkspaceMessageBlock {
  _type: "WorkspaceDateTimePickerBlock";
  label: string;
  blockId: string;
  initialValue?: string | undefined;
  /*
   * The moment the picker opens on - a custom field's value, say. Slack
   * takes it as the seconds since 1970.
   */
  initialDateTime?: Date | undefined;
  description?: string | undefined;
  optional?: boolean | undefined;
}

/*
 * A calendar day, with no time of day: a Date custom field. Its value is the
 * day as "2026-10-15", which is also how the picker gives it back.
 */
export interface WorkspaceDatePickerBlock extends WorkspaceMessageBlock {
  _type: "WorkspaceDatePickerBlock";
  label: string;
  blockId: string;
  // "2026-10-15".
  initialDate?: string | undefined;
  placeholder?: string | undefined;
  description?: string | undefined;
  optional?: boolean | undefined;
}

/*
 * A number - a Number custom field. Slack's input takes only a number, with
 * a decimal point allowed; what is typed comes back as text.
 */
export interface WorkspaceNumberInputBlock extends WorkspaceMessageBlock {
  _type: "WorkspaceNumberInputBlock";
  label: string;
  blockId: string;
  initialValue?: string | undefined;
  placeholder?: string | undefined;
  description?: string | undefined;
  optional?: boolean | undefined;
}

export interface WorkspacePayloadImage extends WorkspaceMessageBlock {
  _type: "WorkspacePayloadImage";
  imageUrl: URL;
  altText: string;
}

/*
 * An image that carries itself - a synthetic monitor's screenshot in an
 * incident's or an alert's description - taken out of a markdown block, at
 * the place it reads, for a chat that can show it
 * (Server/Utils/Workspace/WorkspaceInlineImages).
 */
export interface WorkspacePayloadInlineImage extends WorkspaceMessageBlock {
  _type: "WorkspacePayloadInlineImage";
  // The image, as checked: what its bytes are, and its base64.
  image: InlineImageDataUri;
  // Its alt text as plain text; empty when it has none.
  altText: string;
  /*
   * Markdown to show in its place when it cannot be shown: its alt text, or
   * "[image]". Empty when its alt text already reads in the text before it.
   */
  fallbackMarkdown: string;
}

/*
 * One box to tick. `label` names the field; `optionLabel`, when given, is
 * what is written beside the box - "Status Page Subscribers" above,
 * "Notify Status Page Subscribers" beside it - and `label` is written there
 * otherwise. A Slack box that may be left unticked must be `optional`:
 * Slack refuses to submit a required one with nothing ticked.
 */
export interface WorkspaceCheckboxBlock extends WorkspaceMessageBlock {
  _type: "WorkspaceCheckboxBlock";
  label: string;
  blockId: string;
  optionLabel?: string | undefined;
  initialValue?: boolean | undefined;
  description?: string | undefined;
  optional?: boolean | undefined;
}

/*
 * The value of a Slack box's one option: what a submitted form carries,
 * among the options ticked, when the box is ticked.
 */
export const WORKSPACE_CHECKBOX_TICKED_VALUE: string = "value";

export interface WorkspaceDropdownBlock extends WorkspaceMessageBlock {
  _type: "WorkspaceDropdownBlock";
  label: string;
  blockId: string;
  options: Array<DropdownOption>;
  placeholder: string;
  initialValue?: string | undefined;
  description?: string | undefined;
  multiSelect?: boolean | undefined;
  optional?: boolean | undefined;
  /*
   * The options in groups, each under its label - "On-call schedules",
   * "People" - in place of `options`: a Slack select draws each label over
   * its options.
   */
  optionGroups?: Array<WorkspaceDropdownOptionGroup> | undefined;
  // A multi-select's picks as the form opens: values of its options.
  initialValues?: Array<string> | undefined;
  /*
   * Options the chat asks OneUptime for as the person types, never a list
   * sent with the form: Slack's external select, which posts what is typed
   * to the app's Options Load URL (SlackAffectedResources). `options` then
   * holds only the picks it opens with - the options `initialValues`, or
   * `initialValue`, name - each with the text it is shown with.
   */
  optionsLoad?: WorkspaceDropdownOptionsLoad | undefined;
}

// How a dropdown whose options load as the person types asks for them.
export interface WorkspaceDropdownOptionsLoad {
  // What must be typed before the first request: 0 asks as soon as it opens.
  minQueryLength: number;
  // The most picks a multi-select takes.
  maxSelectedItems?: number | undefined;
}

export interface WorkspaceDropdownOptionGroup {
  label: string;
  options: Array<DropdownOption>;
}

export interface WorkspaceModalBlock extends WorkspaceMessageBlock {
  _type: "WorkspaceModalBlock";
  title: string;
  actionId: string;
  actionValue: string;
  submitButtonTitle: string;
  cancelButtonTitle: string;
  blocks: Array<WorkspaceMessageBlock>;
}

export interface WorkspacePayloadMarkdown extends WorkspaceMessageBlock {
  _type: "WorkspacePayloadMarkdown";
  text: string;
  /*
   * A menu that goes with the text (WorkspacePayloadMenu): Slack draws it as
   * the section's select, Microsoft Teams as a dropdown and a button under
   * the text.
   */
  menu?: WorkspacePayloadMenu | undefined;
  /*
   * The people the text mentions on purpose, each written in it in its
   * workspace's own way (WorkspacePayloadMention.text): Microsoft Teams
   * notifies them only with a mention entity for each, and Mattermost,
   * which breaks every other "@" of a post, keeps theirs. Only OneUptime's
   * own code writes one - a person on call, on a rule that asks for it
   * (issue #7968) - never the text somebody typed.
   */
  mentions?: Array<WorkspacePayloadMention> | undefined;
}

/*
 * A person a message mentions - notifies - in one workspace, by the account
 * they connected to OneUptime there.
 */
export interface WorkspacePayloadMention {
  /*
   * How the message's text writes the mention: "<@U0123ABC>" in Slack,
   * "<at>Ana Lee</at>" in Microsoft Teams, "@ana.lee" in Mattermost.
   */
  text: string;
  /*
   * Their account: a Slack user id, a Microsoft Entra object id, a
   * Mattermost user id.
   */
  workspaceUserId: string;
  /*
   * The name the mention shows - Teams' <at> text, Mattermost's username -
   * and the one a notification log says for it.
   */
  name: string;
}

/*
 * A menu that goes with a line of Markdown: the Switch project menu of the
 * app's Home, in Slack (SlackHome) and in Microsoft Teams
 * (MicrosoftTeamsHome). Slack draws it as a static select beside the line,
 * which acts the moment one of its options is chosen. A Microsoft Teams
 * card's dropdown cannot act by itself, so Teams draws it under the line
 * with a button that sends the choice (submitTitle) - or, with one option,
 * as that one button: "Switch to Acme Staging".
 */
export interface WorkspacePayloadMenu {
  actionId: string;
  // What the menu says while nothing is chosen.
  placeholder: string;
  options: Array<WorkspacePayloadMenuOption>;
  /*
   * Names the menu, so a chat that keeps what was chosen in a menu across a
   * redraw of the view keeps it only where the same menu is drawn again.
   */
  blockId?: string | undefined;
  /*
   * The button that sends the choice, in a chat whose menus do not act by
   * themselves (Microsoft Teams): "Switch" beside the dropdown, or "Switch
   * to <the one option>" in its place.
   */
  submitTitle?: string | undefined;
  // What that button says when it is pressed with nothing chosen.
  requiredMessage?: string | undefined;
}

export interface WorkspacePayloadMenuOption {
  // Plain text, as the menu shows it: never Markdown.
  label: string;
  // Plain text: what a press names. Slack takes at most 150 characters.
  value: string;
}

/*
 * Small, muted Markdown under what a message says - when it was drawn,
 * where to see more: Slack's context block, and a subtle small text block
 * in a Microsoft Teams card. Never what the message is about: a
 * notification of the message never reads it (WorkspaceNotificationText).
 */
export interface WorkspacePayloadContext extends WorkspaceMessageBlock {
  _type: "WorkspacePayloadContext";
  text: string;
}

export interface WorkspacePayloadDivider extends WorkspaceMessageBlock {
  _type: "WorkspacePayloadDivider";
}

export interface WorkspacePayloadButtons extends WorkspaceMessageBlock {
  _type: "WorkspacePayloadButtons";
  buttons: Array<WorkspaceMessagePayloadButton>;
  /*
   * The actions fewer people need, in a menu after the buttons: Slack's
   * overflow menu (⋯), which holds at most SLACK_OVERFLOW_MENU_MAX_ITEMS,
   * and Microsoft Teams' card overflow menu (its secondary actions). Each
   * is pressed as a button with the same action id and value would be.
   */
  menuButtons?: Array<WorkspaceMessagePayloadButton> | undefined;
}

// The most items Slack's overflow menu holds.
export const SLACK_OVERFLOW_MENU_MAX_ITEMS: number = 5;

/*
 * A notification rule that posts in a payload's channel, and whether the
 * channel had refused its posts already (WorkspaceNotificationRule's
 * brokenSince, #12939).
 */
export interface WorkspacePayloadRule {
  id: string;
  isBroken: boolean;
}

export default interface WorkspaceMessagePayload {
  _type: "WorkspaceMessagePayload";
  channelNames: Array<string>; // Channel ids to send message to.
  channelIds: Array<string>; // Channel ids to send message to.
  messageBlocks: Array<WorkspaceMessageBlock>; // Message to add to blocks.
  workspaceType: WorkspaceType;
  /*
   * The Microsoft Teams team - or, for Slack installed for a whole
   * Enterprise organization, the workspace - its channel names are in.
   */
  teamId?: string | undefined;
  chatIds?: Array<string> | undefined; // Microsoft Teams chat ids (group / personal chats) to send message to.
  /*
   * What a notification, a message preview or a screen reader shows of the
   * message: one line of plain text - Slack's top-level `text`, a Microsoft
   * Teams card's `summary`. Without it Slack has nothing to show in a push
   * notification, and Teams says only that a card was sent.
   */
  text?: string | undefined;
  /*
   * Channels, by id, not to post in even when a name above resolves to one:
   * a note saved from a message is not posted back into the channel the
   * message is in, where it would only repeat it.
   */
  exceptChannelIds?: Array<string> | undefined;
  /*
   * The notification rules whose channel this is - an existing channel
   * two rules name is posted in once for both: how the post went is
   * written on them (WorkspaceBrokenState, #12939). Left out, no rule's.
   */
  notificationRules?: Array<WorkspacePayloadRule> | undefined;
  /*
   * Optional thread root message ID to post this message as a reply under
   * (Slack thread_ts, Mattermost root_id, Microsoft Teams channel messageid,
   * Matrix m.thread event_id). Left out, posts top-level.
   */
  replyToMessageId?: string | undefined;
  /*
   * Per-channel thread root message IDs keyed by resolved workspace channel
   * ID. Used when a payload addresses channels by name and each channel has
   * its own record announcement message ID.
   */
  replyToMessageIdByChannelId?: Record<string, string> | undefined;
  /*
   * Slack only: when posting a thread reply, also echo it to the channel
   * feed (chat.postMessage reply_broadcast: true).
   */
  replyBroadcast?: boolean | undefined;
}
