import { DataSecurityIssueFeedEventType } from "Common/Models/DatabaseModels/DataSecurityIssueFeed";
import IconProp from "Common/Types/Icon/IconProp";
import {
  FeedEntryKind,
  FeedTone,
  SHARED_FEED_ENTRY_KINDS,
} from "Common/UI/Components/Feed/FeedEntryKind";
import { getAiFeedKind } from "./AiFeedKind";

export type GetDataSecurityIssueFeedKindFunction = (
  eventType: string,
) => FeedEntryKind | undefined;

/*
 * How each entry on an issue's timeline looks, handed to ResourceFeed as
 * `getKind`. A status or severity change and an assignment look the way
 * they do on an incident's feed; what only an issue has - its check
 * failing for the first time, a risk accepted or running out, a re-check
 * asked for - gets an icon of its own. Status changes are drawn in the
 * colour the server chose: the new status's.
 *
 * Kept free of React so the mapping can be pinned against the enum.
 */
export const getDataSecurityIssueFeedKind: GetDataSecurityIssueFeedKindFunction =
  (eventType: string): FeedEntryKind | undefined => {
    switch (eventType) {
      case DataSecurityIssueFeedEventType.IssueOpened:
        return { icon: IconProp.ShieldExclamation, tone: FeedTone.Danger };
      case DataSecurityIssueFeedEventType.SeverityChanged:
        return SHARED_FEED_ENTRY_KINDS.SeverityChanged;
      case DataSecurityIssueFeedEventType.EvidenceChanged:
        return { icon: IconProp.DocumentMagnifyingGlass, tone: FeedTone.Info };
      case DataSecurityIssueFeedEventType.StatusChanged:
        return SHARED_FEED_ENTRY_KINDS.StateChanged;
      case DataSecurityIssueFeedEventType.Resolved:
        return { icon: IconProp.CheckCircle, tone: FeedTone.Success };
      case DataSecurityIssueFeedEventType.Reopened:
        return { icon: IconProp.Refresh, tone: FeedTone.Danger };
      case DataSecurityIssueFeedEventType.Accepted:
        return { icon: IconProp.ShieldCheck, tone: FeedTone.Warning };
      case DataSecurityIssueFeedEventType.AcceptanceExpired:
        return { icon: IconProp.Clock, tone: FeedTone.Warning };
      case DataSecurityIssueFeedEventType.AssigneeChanged:
        return { icon: IconProp.User, tone: FeedTone.People };
      case DataSecurityIssueFeedEventType.RecheckRequested:
        return { icon: IconProp.Refresh, tone: FeedTone.Info };
      // What its check needs could not be read: the issue stays as it is.
      case DataSecurityIssueFeedEventType.CouldNotBeChecked:
        return { icon: IconProp.QuestionMarkCircle, tone: FeedTone.Warning };
      // A security case opened for it.
      case DataSecurityIssueFeedEventType.SecurityCaseOpened:
        return { icon: IconProp.ShieldExclamation, tone: FeedTone.Warning };
      // An alert and an incident, each in its product's own icon.
      case DataSecurityIssueFeedEventType.AlertRaised:
        return { icon: IconProp.ExclaimationCircle, tone: FeedTone.Danger };
      // Its alert, resolved once the issue was no longer open.
      case DataSecurityIssueFeedEventType.AlertResolved:
        return { icon: IconProp.CheckCircle, tone: FeedTone.Success };
      case DataSecurityIssueFeedEventType.IncidentDeclared:
        return { icon: IconProp.Alert, tone: FeedTone.Danger };
      case DataSecurityIssueFeedEventType.OwnersNotified:
        return SHARED_FEED_ENTRY_KINDS.OwnerNotificationSent;
      // OneUptime AI's explanation, or a fix it was asked to open.
      case DataSecurityIssueFeedEventType.AiExplanation:
        return SHARED_FEED_ENTRY_KINDS.AIRootCause;
      case DataSecurityIssueFeedEventType.AiFixRequested:
        return { icon: IconProp.Bolt, tone: FeedTone.AI };
      // OneUptime AI's analysis of the issue, and its verdict (#10369).
      case DataSecurityIssueFeedEventType.AiAnalysis:
        return { icon: IconProp.Sparkles, tone: FeedTone.AI };
      /*
       * Public access blocked or sharing revoked from the issue, in the
       * colour the server chose: green when the store changed, grey when it
       * was already so.
       */
      case DataSecurityIssueFeedEventType.ResponseActionTaken:
        return { icon: IconProp.ShieldCheck, tone: FeedTone.Record };
      /*
       * What OneUptime AI proposed for the issue, and what became of it
       * (#10364) - and for its group: proposed, dismissed or expired
       * (#10741). And the notes it read for its work.
       */
      case DataSecurityIssueFeedEventType.AiProposed:
      case DataSecurityIssueFeedEventType.AiProposalApproved:
      case DataSecurityIssueFeedEventType.AiChangeMade:
      case DataSecurityIssueFeedEventType.AiProposalDismissed:
      case DataSecurityIssueFeedEventType.AiChangeUndone:
      case DataSecurityIssueFeedEventType.AiChangeFailed:
      case DataSecurityIssueFeedEventType.AiProposalExpired:
      case DataSecurityIssueFeedEventType.AiContext:
        return getAiFeedKind(eventType);
      /*
       * Contained at ingest is no fix (#10368): hidden, in a warning's
       * tone, never the green check a resolved issue gets.
       */
      case DataSecurityIssueFeedEventType.Contained:
        return { icon: IconProp.EyeSlash, tone: FeedTone.Warning };
      // The issue's fix followed to production (#10368).
      case DataSecurityIssueFeedEventType.FixShipped:
        return { icon: IconProp.RocketLaunch, tone: FeedTone.Info };
      case DataSecurityIssueFeedEventType.FixVerified:
        return { icon: IconProp.CheckCircle, tone: FeedTone.Success };
      case DataSecurityIssueFeedEventType.FixNotApplied:
        return { icon: IconProp.Clock, tone: FeedTone.Warning };
      case DataSecurityIssueFeedEventType.FixRegressed:
        return { icon: IconProp.Refresh, tone: FeedTone.Danger };
      case DataSecurityIssueFeedEventType.FixUnverifiable:
        return { icon: IconProp.QuestionMarkCircle, tone: FeedTone.Record };
      // A person's own pull request, linked as the issue's fix (#10831).
      case DataSecurityIssueFeedEventType.FixLinked:
        return { icon: IconProp.Link, tone: FeedTone.Info };
      case DataSecurityIssueFeedEventType.FixClosed:
        return { icon: IconProp.Close, tone: FeedTone.Record };
      case DataSecurityIssueFeedEventType.FixUnlinked:
        return { icon: IconProp.Link, tone: FeedTone.Record };
      default:
        return undefined;
    }
  };
