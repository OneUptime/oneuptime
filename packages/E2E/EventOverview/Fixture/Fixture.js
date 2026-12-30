/*
 * Offline fixture for the real event overview pages: Incident, Alert,
 * Scheduled Maintenance, Incident Episode and Alert Episode.
 *
 * Each page's Layout (ModelPage + SideMenu) and Index are the production
 * components from this branch, mounted under their real RouteMap patterns.
 * Only the data boundary (ModelAPI / AnalyticsModelAPI / API) and the
 * signed-in user are replaced.
 *
 * Every record is fabricated for a generic "Acme Commerce" workspace. The
 * clock is pinned: every date is relative to NOW = 2026-09-14T18:20:00Z and
 * the spec fixes the browser clock to the same instant.
 *
 * Scenarios are picked with query parameters (parsed once at load, so a
 * scenario change needs a fresh page.goto):
 *
 *   ?state=  resolved (default) | ongoing | created
 *            Incident #1042, Alert #311 and both episodes. "ongoing" stops
 *            them at Acknowledged, "created" before it.
 *   ?skipped= acknowledged
 *            Nobody acknowledged those four: with ?state=resolved they went
 *            from Created straight to Resolved (#22021).
 *   ?reopened= once | twice
 *            Both episodes were resolved before and OneUptime opened them
 *            again, once or twice, when their grouping rule found one more
 *            incident or alert for them (#22021).
 *   ?states= default | one | many | certificates | german
 *            The project's own states among the built-in ones (#16340).
 *            "one": Stable between Acknowledged and Resolved, for incidents
 *            and alerts, and Verifying between Ongoing and Ended. "many":
 *            Identified, Stable and "Waiting for customer confirmation"
 *            there, Closed after Resolved, and Preparing before Ongoing.
 *            "certificates": the steps of a certificate's renewal, for the
 *            records with one label alone (#13775). "german": a German
 *            team's own, whose words are long (#22021).
 *   ?ai=     report (default) | none | queued | running | failed
 *            | failed-viewer | retrying | pending | legacy | waiting
 *            | waiting-viewer
 *            What POST /ai-investigation/{incident,alert} returns for
 *            Incident #1042 and Alert #311. Other incidents/alerts have no run.
 *            "failed" is a run that did not finish, answered for someone who
 *            may change the record, so the card offers Try again (issue
 *            #6438, POST /ai-investigation/try-again): the record's next read
 *            answers the new run, queued. "failed-viewer" is the same run for
 *            someone who may not. "retrying" is a run between attempts (issue
 *            #6437): its first ran out of time with the AI provider, and it
 *            tries again 2 minutes from NOW.
 *            "legacy" is a completed report from an API replica that predates
 *            structured evidence: no `evidence` or `references` keys.
 *            "waiting" is an investigation rule's wait (issue #5074): no run
 *            yet, and OneUptime AI investigates 8 minutes from NOW if the
 *            record is still open (a 10-minute wait). It is answered for
 *            someone who may change the record, so the card offers
 *            Investigate now; "waiting-viewer" for someone who may not.
 *            Investigate now (POST /ai-investigation/investigate-now) starts
 *            it: the record's next read answers a queued run.
 *   ?wait=   default | tomorrow | ended (with ?ai=waiting or waiting-viewer)
 *            When the wait ends: 8 minutes from NOW (default), 23 hours from
 *            NOW - tomorrow, a day's wait (1440 minutes) - or half a minute
 *            ago, before the rule-wait job has taken the record.
 *   ?tldr=   default | long
 *            "long" gives Incident #1042 a TL;DR at the server's
 *            320-character cap (InvestigationTldr.MAX_TLDR_CHARS), long
 *            enough to wrap and clamp in the event header.
 *   ?title=  default | long | sentence
 *            "long" gives Alert #311 a 67-character title, wider than the
 *            room its header leaves beside the actions from 1280px, so the
 *            title row has to give way somewhere. "sentence" gives each
 *            event under test - Incident #1042, Alert #311, Scheduled
 *            Maintenance #58 and both episodes - a title a sentence long,
 *            about 140 characters, wider than the page's heading at 1280px
 *            and three lines of it on a phone.
 *   ?numbers= default | prefixed | custom | bare | none
 *            How the events under test are numbered (the Numbering page,
 *            #4863). By default as a project without prefixes numbers
 *            them: #1042, #311, #58, #12, #7. "prefixed": as a new project
 *            numbers them, INC-1042, ALT-311, SM-58, IE-12, AE-7. "custom":
 *            with long prefixes the project chose, CHECKOUT-INC-1042,
 *            PAYMENTS-ALT-311, DB-MAINTENANCE-58, CHECKOUT-EP-12,
 *            PAYMENTS-EP-7. "bare": numbered before numbers carried their
 *            prefix, the number with no number-with-prefix beside it (shown
 *            #1042). "none": no number at all.
 *   ?dir=    auto: <html> takes its language's reading direction as the
 *            Dashboard sets it (Common/UI/Utils/PageLanguage), right to
 *            left for Arabic and Persian. Left out, every language is laid
 *            out left to right, as the header specs measure it.
 *   ?verdict= none (default) | confirmed | rejected
 *            A responder's verdict already saved on the completed runs of
 *            Incident #1042 and Alert #311, as if rated before the page
 *            loaded.
 *   ?sm=     scheduled (default, starts in 2h) | ongoing | ended | overdue
 *            | overrun
 *            Scheduled Maintenance #58. "overdue" is still Scheduled 20
 *            minutes after its start; "overrun" is still Ongoing 30 minutes
 *            after its end.
 *   ?fail=   comma separated: evidence, verdict, create-fix-task,
 *            investigation, investigate-now, investigation-try-again (Try
 *            again on a run that did not finish is refused: OneUptime AI is
 *            switched off), conversation, conversation-send, resend,
 *            channel-links, channel-members (the channel card's read),
 *            channel-add (its Join channel and Add people), pass-on-read
 *            (whether the viewer is paged, for Escalate), pass-on
 *            (escalating it), owner-add (every owner a header's Add owners
 *            list adds is refused, as the server refuses a second row for
 *            an owner: "This user is already an owner of this incident."),
 *            role-assign (the commander given from the header's Assign is
 *            refused), role-reassign (a role handed on - the header's
 *            commander, the roles card's Reassign - is refused, as the
 *            server refuses someone whose Edit Incident Member does not
 *            reach the incident: ROLE_REASSIGN_REFUSAL), page-now (Page
 *            now on a page OneUptime AI holds is
 *            refused, as the server refuses someone who may not page
 *            on-call policies: "You need permission to page on-call
 *            policies to page now."), dry-run (Dry run on a cloud fix,
 *            ?cloudfix=, is refused: the account's agent is offline),
 *            dismiss (Dismiss fix, ?fixes=, is refused: the viewer may not
 *            start runbook executions), round-try-again (Try again on a
 *            round of a fix that stopped, ?fixes=unfinished, is refused:
 *            the project reached its daily AI limit). The matching API call throws HTTPErrorResponse. "conversation" is
 *            the read of the AI card's thread and "conversation-send" a
 *            question sent to it. "resend" also marks the subscriber
 *            notifications of Incident #1042 and Scheduled Maintenance #58 as
 *            Failed, so the details cards offer a retry that is refused.
 *            "who-was-told" refuses the Who Was Told card's read (GET
 *            /who-was-told/<incident|alert>/<id>, see "Who was told").
 *            "execute-policy" fails the first run of Database on-call that
 *            Execute On-Call Policy starts, as a server failure nothing
 *            explained, with its reference; the next one starts (see
 *            "Execute On-Call Policy from a feed").
 *   ?resources= default | many | none
 *            What Incident #1042 is attached to, for its Affected Resources
 *            card. "many" adds more monitors and services, two hosts, a
 *            Kubernetes cluster and an SLO: five categories, one of them
 *            behind a Show more. "none" leaves Incident #1042 and Scheduled
 *            Maintenance #58 with nothing attached, for the empty state.
 *   ?thread= empty (default) | answered | working | approval | linking
 *            | error | crowded
 *            What the conversation that closes the OneUptime AI card of
 *            Incident #1042 and Alert #311 holds: nobody has asked,
 *            two answered questions (one of them the viewer's, with a table,
 *            an executed action and a source), an answer being written with
 *            its live steps, an action waiting for approval, an action
 *            linking the record to host checkout-api-7f9c waiting for
 *            approval (its card names the host, #5293), a failed and a
 *            stopped answer, or twelve messages from six people (long enough
 *            to open folded). Sending, approving and stopping are modelled:
 *            see "The investigation card's conversation" below.
 *   ?linked= none (default) | alerts | more | followup | cloud
 *            What the AI investigations read about the infrastructure their
 *            incident or alert is linked to, as the run's activity records
 *            it (LinkedInfrastructureContext). "alerts": Incident #1042's
 *            investigation read 2 open or recent alerts on its five linked
 *            resources, and Alert #311's found none on its host. "more":
 *            more alerts matched than the 10 it lists. "followup": alert
 *            #318 opened on #1042's host after its first analysis, so the
 *            run on the card is the follow-up check (IncidentFollowUpCheck)
 *            - its activity starts with why, its report leads with
 *            "Checked again", and the feed holds both reports. "cloud":
 *            #1042 is linked to an App Platforms environment, a cloud
 *            resource and its service, and its investigation read 2 alerts
 *            on them: the environment is named as one (#5519's follow-ups).
 *   ?calls=  none (default) | zoom | teams | reading | stuck | transcript
 *            | not-enough | accepted | dismissed | failed | skipped | two
 *            | waiting | fetch-stopped | summary | teams-recorded
 *            | teams-not-recorded
 *            Incident #1042's video calls (issue #4875). "zoom": a Zoom
 *            meeting a workspace rule started, no transcript yet; "teams": a
 *            Microsoft Teams meeting not on a calendar (only Add transcript:
 *            Microsoft lets no app read it); "teams-recorded": one OneUptime
 *            put on its organizer's calendar to record it, waiting for its
 *            transcript (Get from Microsoft Teams); "teams-not-recorded":
 *            one that could not be put on a calendar, stopped from the
 *            start with why. The rest are the Zoom meeting with its
 *            transcript: OneUptime AI reading it, stuck reading it, done with
 *            a suggested root cause (transcript), done with "not enough was
 *            said" (not-enough), its suggestion used (accepted) or dismissed,
 *            a reading that failed, or one skipped because AI is off. "two":
 *            the Zoom meeting with a suggestion, and an earlier Teams one.
 *   ?transcriptFetch= found (default) | not-ready | permission
 *            | not-transcribed
 *            What Get from Zoom (POST .../transcript/from-provider) answers.
 *   ?private= 1 makes Incident #1042 and Incident Episode #12 private. A
 *            private incident or episode takes no public notes: the
 *            incident's state change dialogs fold a private note and ask
 *            nothing about subscribers, and both feeds' Add Public Note is
 *            locked with why.
 *   ?owners= default | none | many
 *            Who owns Incident #1042, Alert #311 and both episodes. By
 *            default the Checkout SRE team and Sam Rivera own #1042 and
 *            episode #12, and the Payments team owns #311 and episode #7.
 *            "none": nobody owns any of them. "many": #1042 is owned by
 *            three teams and three people, more than its header names.
 *   ?commander= none: nobody holds Incident Commander on Incident #1042
 *            or Incident Episode #12 (Maya Chen does by default).
 *   ?what=   default | empty | long | monitor
 *            What Incident #1042 says happened. "empty": no description and
 *            no root cause. "long": a description and a root cause in
 *            markdown, each longer than the What happened card shows before
 *            Show more, whatever the state. "monitor": the root cause the
 *            monitor wrote when it declared the incident, as the server
 *            writes it (MonitorCriteriaEvaluator), whatever the state.
 *   ?evaluation= default | many | long | off | offline | logs | none
 *            What the monitor's evaluation said when it opened Incident
 *            #1042 and Alert #311 (Incident.evaluationDetails,
 *            Alert.evaluationDetails), under the What happened card's root
 *            cause. By default an API check: two filters that both matched,
 *            the JSON path and a redacted excerpt. "many": a criteria of
 *            Any with four filters, one that did not match, a JavaScript
 *            expression's values and a header's. "long": long values - a URL,
 *            a JSON path, an excerpt, a sentence. "off": a monitor that keeps
 *            no response content. "offline": a Website check that could not
 *            connect - Is Online False, and the probe's account of why.
 *            "logs": a Logs monitor's criteria, whose filter only the
 *            evaluation's sentence describes (#1042 only).
 *            "none": no details, as an incident from before they were kept.
 *   ?lang=   one of the Dashboard's languages (de, fr, ja, ...): the page
 *            reads that language's words, fetched from the Dashboard's own
 *            locale files (server.js serves them).
 *   ?theme=  dark adds html.dark (handled by server.js).
 *   ?security= declared | naming | both
 *            What Security Events says about Incident #1042 on its Security
 *            card (POST /security-case/incident-security): the security
 *            case that declared it, the open cases naming a host and the
 *            cluster it affects, or both. Left out, Security Events has
 *            nothing to say about any incident here, and no card is drawn.
 *   ?channels= the record's own Slack / Microsoft Teams / Mattermost channels,
 *            as GET /workspace-channel-link answers them (the header's Open in
 *            Slack / Open in Microsoft Teams / Open in Mattermost): a comma
 *            list of slack (one Slack channel), slack2 (a second one), teams
 *            (one Teams channel), mattermost (one Mattermost channel). None by
 *            default: no button, and no channel card.
 *   ?members= who is in those Slack and Mattermost channels, as
 *            GET /workspace-channel-members answers it for the channel card:
 *            some (default: Sam, Jordan and Priya, who is in Slack only;
 *            the viewer is not in it), in (the viewer is), empty (everybody
 *            left: only the OneUptime app), many (fourteen people), archived,
 *            unreachable (the app was removed from the private channel),
 *            not-connected, unavailable, not-found (OneUptime cannot find the
 *            viewer's Slack account), readonly (the viewer may not edit the
 *            record) and readonly-public (nor is the channel private).
 *            POST .../add adds people: Alex Kim is nobody Slack knows (not
 *            found), and a team adds its people.
 *   ?teamsPrivate=1 the Teams channel is private.
 *   ?paged=  the kinds of record an on-call policy is paging the viewer
 *            about, as GET /on-call-page/pass-on answers it (the header's
 *            Escalate): a comma list of incident, alert, incident-episode
 *            and alert-episode. Nobody is paged by default: no button.
 *   ?passOn= what escalating the page would do, and did (POST
 *            /on-call-page/pass-on): next (default; level 2 of 3, named
 *            Platform leads, is paged at once), unnamed (the same, but the
 *            level still has the name its place gave it, Level 2), others
 *            (Bob Smith is still paged on the level, and Platform leads is
 *            next at 18:40), restart (the last level: the policy starts
 *            again from its first, First responders), stopped (nobody is
 *            left to page), acknowledged (Sam Rivera acknowledged it
 *            meanwhile: the POST refuses, and incident #1042 is
 *            Acknowledged from then on) or two (two policies page the
 *            viewer about it), levels (three levels after the viewer's to
 *            pick from - Platform leads, DBA leads and Level 4 of 4 - and the
 *            POST pages the one its escalateTo names) or levels-gone (the
 *            same, but DBA leads was deleted meanwhile: a POST that picks a
 *            later level is refused, LevelNotAvailable, and the page then
 *            offers Platform leads and Level 4 of 4). Once escalated, the
 *            record no longer pages the viewer.
 *   ?hold=   1: OneUptime AI holds the on-call pages of Incident #1042 and
 *            Alert #311 while it works (OnCallPolicyAiHold): an on-call rule
 *            set to After OneUptime AI tries holds each record's policy run
 *            for 30 minutes, the most a rule may, from when the record was
 *            declared. The run waits, marked Holding, and pages at 18:31
 *            (#1042) or 18:36 (#311) unless OneUptime AI resolves the record
 *            first, so the AI card says OneUptime AI is on it, with Page
 *            now. Someone acknowledging a record ends its hold, so it reads
 *            as it would with ?state=created. Absent, every run paged
 *            straight away and the card draws no notice. Page now (POST
 *            /ai-first-responder/page-now) starts the record's held runs at
 *            once, as AiFirstResponder.pageNow does: the card's next read
 *            finds nothing held.
 *   ?unknown= the people Slack does not know, as POST .../add answers them
 *            (not found): a comma list of maya, sam, jordan, alex. Alex by
 *            default.
 *   ?role=   owner (default) | alert-member | member | owner-people | viewer
 *            | loading | runbook-blocked
 *            Who is signed in. "owner" is a master admin who is also the
 *            Project Owner, so every permission gate is open. "alert-member"
 *            is not a master admin and holds only Alert Member: it may
 *            acknowledge and resolve alerts but not create an incident, so
 *            gated actions show disabled with the reason. "member" is not a
 *            master admin and holds only Project Member: it works incidents
 *            and alerts but may not change the project's AI settings.
 *            "owner-people" holds only Create Incident Owner User: it may
 *            add people as an incident's owners but not teams, and give no
 *            role, so the Add owners list locks its teams with why.
 *            "viewer" holds only Viewer: it may read the record and its
 *            on-call runs but change nothing, so a page OneUptime AI holds
 *            (?hold=1) is said to it with Page now locked, saying why.
 *            "loading" is the moment before the permission snapshot arrives
 *            (no permissions yet), when gated actions are hidden rather
 *            than refused. "runbook-blocked" is Maya as a Project Member
 *            (through Incident Response) whose team Checkout SRE blocks
 *            Create Runbook Execution: she reads fixes and may not approve
 *            or dismiss them - the reader the AI card's fix buttons are
 *            hidden from, with a line saying who may act.
 *            "role-editor" (#10191's customer) may give an incident's and
 *            an episode's roles and hand them on (Create and Edit Incident
 *            Member, Create and Edit Incident Episode Role Member) but
 *            take nobody off one: Remove is locked, Reassign and the
 *            header's commander are offered. "role-giver" may give roles
 *            and take them off (Create and Delete) but not hand them on:
 *            Reassign is locked with why, and the header's commander is
 *            plain text.
 *   ?ai=     ... also off-switch | off-project | off-rules | off-severity:
 *            OneUptime AI did not investigate Incident #1042 or Alert #311
 *            because something was off for them, as the server records it
 *            (InvestigationEligibility): automatic investigation was off
 *            when they were created, Enable AI was, they matched none of
 *            the AI rules that investigate, or their severity was below the
 *            minimum. With fixing off too, their AI card is one line
 *            (AiOffSummary). ?decided=now: the reason is today's settings,
 *            not one recorded at creation.
 *   ?fixing= what auto-remediation recorded for #1042 and #311
 *            (AutoRemediationDecision): with an off ?ai=, by default the
 *            reason that goes with it - off-switch and off-severity: fixing
 *            was off; off-project: Enable AI was; off-rules: no AI rule
 *            matched. Or off | ai-off | no-rule | rules-investigate (the one
 *            rule that matched, "Checkout investigations", only
 *            investigates) | acted (OneUptime AI started a fix on
 *            prod-eu-west-1: the cards stay whole) | nothing-linked
 *            (linked to no cluster and no resource with an AI agent, and
 *            no monitor either - an incident Ask AI declared, #5293) |
 *            nothing-linked-monitor (the same, with its monitor named so
 *            the card links it) | cluster-fixes-off | cluster-agent-not-
 *            connected (Fixes on for staging-us-east-1, whose Kubernetes AI
 *            agent never connected) | none (nothing recorded, as for a
 *            record from before decisions were).
 *   ?switches= on: the project's "Investigate new ..." and "Fix new ...
 *            automatically" switches are on now (and Enable AI). By
 *            default they are off - and with ?ai=off-project so is Enable
 *            AI.
 *   ?cloudfix= would-run | refused | failed | running | none: OneUptime AI
 *            proposes a fix for Incident #1042 that changes the AWS
 *            account "prod" - scale the checkout-api ECS service out to 8
 *            tasks - waiting for approval, with the latest dry run of the
 *            change (CloudChangeDryRun): it would run (the call it would
 *            make and its undo), the agent would refuse it (the service
 *            lacks the required tag), the dry run could not answer (the
 *            agent did not pick it up), it is being checked, or none yet.
 *            Dry run / Dry run again posts /auto-remediation/dry-run: the
 *            change is being checked at once and would run a second later,
 *            which the card reads on its next poll. ?fail=dry-run refuses
 *            the click.
 *   ?trackrecord= worked | mixed | failed: with ?cloudfix=, the change
 *            says how the same change went the last times OneUptime AI made
 *            it on the account (RemediationTrackRecordReader): it worked all
 *            3 times, for prior incidents #1017, #1029 and #1036; it worked
 *            2 of the 3 times; or it did not work the 2 times it ran.
 *   ?ruledout= on: Incident #1042's report has a Ruled out section between
 *            its evidence and its next steps - the database, a traffic spike
 *            and the cloud underneath, each with why, cited - as the
 *            investigation persona asks for one.
 *   ?impact= on: Incident #1042's report has an Impact section right after
 *            its Summary - the users (failed checkout requests, counted from
 *            its traces), the services and the SLO it burns, each with how
 *            it was worked out, cited - as the investigation persona asks
 *            for one (#5519's follow-ups).
 *   ?codefix= act | no-repository | writing | opened: what came of the fix
 *            in the code the completed investigations of #1042 and #311
 *            recommend, as FixFromIncidentTaskTrigger.getSuggestionForSubject
 *            answers POST /ai-investigation/code-fix-suggestion on the AI
 *            card's Remediation step (block 43). act: a person may open it,
 *            and OneUptime AI did not on its own because "Fix new incidents
 *            automatically" was off (with ?switches=on, because it opens one
 *            on its own only when an investigation finishes); no-repository:
 *            no code repository is
 *            connected; writing: OneUptime AI is writing the pull request;
 *            opened: it opened one. Absent, there is nothing to say. Open
 *            fix pull request (POST /ai-investigation/create-fix-task)
 *            starts one, which every later read answers as being written.
 *   ?fixes=  many: Incident #1042's Remediation step holds three fixes of
 *            different kinds, as a busy incident's does: a kubectl fix on
 *            prod-eu-west-1 waiting for approval (a safe and a riskier
 *            change), a fix OneUptime AI made through the project's MCP
 *            servers on its own (one change done, one that failed), and a
 *            runbook someone approved, verified fixed. Approve & Run (POST
 *            /auto-remediation/approve) runs the kubectl fix at once and
 *            Dismiss (POST /auto-remediation/dismiss) dismisses it;
 *            ?fail=approve refuses the approval, as the server does when
 *            the cluster's fixes were turned off after it was proposed.
 *            runbook: the rule "Checkout fixes" proposed the runbook
 *            "Restart checkout-api pods", waiting for approval, with how it
 *            went the last times OneUptime AI ran it here (it worked for
 *            #1036 and #1017, not for #1029), and Maya Chen approved the
 *            kubectl fix on prod-eu-west-1 from its Slack message
 *            (approvedFrom), verified fixed. Dismiss fix dismisses the
 *            runbook; ?fail=dismiss refuses it, as the server refuses
 *            someone who may not start runbook executions.
 *            unfinished: OneUptime AI's round on prod-eu-west-1 stopped
 *            before it found a fix - the AI provider did not answer within
 *            120 seconds, three times - after two kubectl checks. Its
 *            round (POST /auto-remediation/round) offers Try again while
 *            the incident is open (?state=ongoing or created); Try again
 *            (POST /auto-remediation/round-try-again) starts it again with
 *            a new run, queued, and ?fail=round-try-again refuses it.
 *            no-fix: the round found no safe fix and said why - the fixes
 *            it ruled out, with their commands and why not - beside the
 *            commands it checked with (one refused by kubectl) and four
 *            queries of the project's telemetry.
 *            mcp-no-fix (#6526): OneUptime AI's fix through the project's
 *            MCP servers found no safe fix and said why - the scale-out it
 *            ruled out - beside what it read on the AWS server (two tools
 *            that answered, one the server throttled) and two queries of
 *            the project's telemetry.
 *   ?approvals= on | first | mine: with ?fixes=many, the project asks two
 *            people to approve a riskier fix (requireTwoApprovalsForRiskier
 *            Fixes, #6148's follow-ups), and the kubectl fix holds one (its
 *            scale is RiskyWrite). on: nobody has approved it yet, and
 *            Maya's Approve records the first approval and runs nothing;
 *            first: Jordan Patel approved it first, from its Slack message,
 *            and Maya's Approve & Run runs it; mine: Maya approved it
 *            first, so it waits for someone else's, and a press of hers
 *            again is refused with the server's words
 *            (RemediationApproval.approve).
 *   Try again (POST /auto-remediation/try-again) decides again for an open
 *            record, as AutoRemediationRuleEngineService.tryAgain does:
 *            the record's decision is written afresh - OneUptime AI started
 *            a fix on prod-eu-west-1 - so the step reads it at once.
 *            ?fail=try-again refuses it with the server's words for a
 *            record OneUptime AI has just checked.
 *
 * Every read and write is recorded on window.__eventOverviewFixture:
 *   getItemRequests, listRequests, countRequests, apiRequests, updates,
 *   creates, deletes, and unhandled — anything the fixture does not model
 *   (a model table, an analytics query or an API URL). A spec can assert
 *   `unhandled` is empty for the pages it covers.
 */
import React from "react";
import { createRoot } from "react-dom/client";
import ToastRegion from "Common/UI/Components/Toast/ToastRegion";
import {
  BrowserRouter,
  Route,
  Routes,
  useLocation,
  useNavigate,
  useParams,
} from "react-router-dom";
import i18next from "i18next";
import { initReactI18next } from "react-i18next";
import IncidentViewLayout from "../../../App/FeatureSet/Dashboard/src/Pages/Incidents/View/Layout";
import IncidentView from "../../../App/FeatureSet/Dashboard/src/Pages/Incidents/View/Index";
import AlertViewLayout from "../../../App/FeatureSet/Dashboard/src/Pages/Alerts/View/Layout";
import AlertView from "../../../App/FeatureSet/Dashboard/src/Pages/Alerts/View/Index";
import ScheduledMaintenanceViewLayout from "../../../App/FeatureSet/Dashboard/src/Pages/ScheduledMaintenanceEvents/View/Layout";
import ScheduledMaintenanceView from "../../../App/FeatureSet/Dashboard/src/Pages/ScheduledMaintenanceEvents/View/Index";
import IncidentEpisodeViewLayout from "../../../App/FeatureSet/Dashboard/src/Pages/Incidents/EpisodeView/Layout";
import IncidentEpisodeView from "../../../App/FeatureSet/Dashboard/src/Pages/Incidents/EpisodeView/Index";
import AlertEpisodeViewLayout from "../../../App/FeatureSet/Dashboard/src/Pages/Alerts/EpisodeView/Layout";
import AlertEpisodeView from "../../../App/FeatureSet/Dashboard/src/Pages/Alerts/EpisodeView/Index";
import RouteMap from "../../../App/FeatureSet/Dashboard/src/Utils/RouteMap";
import WorkspaceChannelLinkUtil from "Common/Types/Workspace/WorkspaceChannelLink";
import WorkspaceType from "Common/Types/Workspace/WorkspaceType";
import { FIX_DISMISS_REFUSED_MESSAGE } from "Common/Types/Runbook/RunbookRunPermissions";
import PageMap from "../../../App/FeatureSet/Dashboard/src/Utils/PageMap";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import AIRun from "Common/Models/DatabaseModels/AIRun";
import AIRunEvent from "Common/Models/DatabaseModels/AIRunEvent";
import Alert from "Common/Models/DatabaseModels/Alert";
import AlertCustomField from "Common/Models/DatabaseModels/AlertCustomField";
import AlertEpisode from "Common/Models/DatabaseModels/AlertEpisode";
import AlertEpisodeFeed, {
  AlertEpisodeFeedEventType,
} from "Common/Models/DatabaseModels/AlertEpisodeFeed";
import AlertEpisodeMember from "Common/Models/DatabaseModels/AlertEpisodeMember";
import AlertEpisodeStateTimeline from "Common/Models/DatabaseModels/AlertEpisodeStateTimeline";
import AlertFeed, {
  AlertFeedEventType,
} from "Common/Models/DatabaseModels/AlertFeed";
import AlertGroupingRule from "Common/Models/DatabaseModels/AlertGroupingRule";
import AlertMeasurement from "Common/Models/DatabaseModels/AlertMeasurement";
import AlertMeasurementValue from "Common/Models/DatabaseModels/AlertMeasurementValue";
import AlertNoteTemplate from "Common/Models/DatabaseModels/AlertNoteTemplate";
import AlertSeverity from "Common/Models/DatabaseModels/AlertSeverity";
import AlertState from "Common/Models/DatabaseModels/AlertState";
import AlertStateTimeline from "Common/Models/DatabaseModels/AlertStateTimeline";
import AutoRemediationDecision from "Common/Models/DatabaseModels/AutoRemediationDecision";
import AutoRemediationSuggestion from "Common/Models/DatabaseModels/AutoRemediationSuggestion";
import { ALREADY_APPROVED_FIRST_MESSAGE } from "Common/Types/AutoRemediation/RemediationApprovals";
import {
  REMEDIATION_ROUND_TRY_AGAIN_REFUSALS,
  RemediationRoundTryAgainRefusal,
} from "Common/Types/AutoRemediation/RemediationRound";
import AlertVideoCall from "Common/Models/DatabaseModels/AlertVideoCall";
import IncidentVideoCall from "Common/Models/DatabaseModels/IncidentVideoCall";
import DataAlert from "Common/Models/DatabaseModels/DataAlert";
import DataAsset from "Common/Models/DatabaseModels/DataAsset";
import DataAssetUsage from "Common/Models/DatabaseModels/DataAssetUsage";
import ChangeEvent from "Common/Models/AnalyticsModels/ChangeEvent";
import { DataAssetAccessKind } from "Common/Types/DataObservability/DataAssetUsage";
import Incident from "Common/Models/DatabaseModels/Incident";
import IncidentCustomField from "Common/Models/DatabaseModels/IncidentCustomField";
import IncidentEpisode from "Common/Models/DatabaseModels/IncidentEpisode";
import IncidentEpisodeFeed, {
  IncidentEpisodeFeedEventType,
} from "Common/Models/DatabaseModels/IncidentEpisodeFeed";
import IncidentEpisodeMember from "Common/Models/DatabaseModels/IncidentEpisodeMember";
import IncidentEpisodeRoleMember from "Common/Models/DatabaseModels/IncidentEpisodeRoleMember";
import IncidentEpisodeStateTimeline from "Common/Models/DatabaseModels/IncidentEpisodeStateTimeline";
import IncidentFeed, {
  IncidentFeedEventType,
} from "Common/Models/DatabaseModels/IncidentFeed";
import IncidentGroupingRule from "Common/Models/DatabaseModels/IncidentGroupingRule";
import IncidentMember from "Common/Models/DatabaseModels/IncidentMember";
import IncidentOwnerTeam from "Common/Models/DatabaseModels/IncidentOwnerTeam";
import IncidentOwnerUser from "Common/Models/DatabaseModels/IncidentOwnerUser";
import AlertOwnerTeam from "Common/Models/DatabaseModels/AlertOwnerTeam";
import AlertOwnerUser from "Common/Models/DatabaseModels/AlertOwnerUser";
import IncidentEpisodeOwnerTeam from "Common/Models/DatabaseModels/IncidentEpisodeOwnerTeam";
import IncidentEpisodeOwnerUser from "Common/Models/DatabaseModels/IncidentEpisodeOwnerUser";
import AlertEpisodeOwnerTeam from "Common/Models/DatabaseModels/AlertEpisodeOwnerTeam";
import AlertEpisodeOwnerUser from "Common/Models/DatabaseModels/AlertEpisodeOwnerUser";
import ScheduledMaintenanceOwnerTeam from "Common/Models/DatabaseModels/ScheduledMaintenanceOwnerTeam";
import ScheduledMaintenanceOwnerUser from "Common/Models/DatabaseModels/ScheduledMaintenanceOwnerUser";
import IncidentMeasurement from "Common/Models/DatabaseModels/IncidentMeasurement";
import IncidentMeasurementValue from "Common/Models/DatabaseModels/IncidentMeasurementValue";
import IncidentNoteTemplate from "Common/Models/DatabaseModels/IncidentNoteTemplate";
import IncidentRole from "Common/Models/DatabaseModels/IncidentRole";
import IncidentSeverity from "Common/Models/DatabaseModels/IncidentSeverity";
import IncidentState from "Common/Models/DatabaseModels/IncidentState";
import IncidentStateTimeline from "Common/Models/DatabaseModels/IncidentStateTimeline";
import Host from "Common/Models/DatabaseModels/Host";
import KubernetesCluster from "Common/Models/DatabaseModels/KubernetesCluster";
import Label from "Common/Models/DatabaseModels/Label";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import MonitorStatus from "Common/Models/DatabaseModels/MonitorStatus";
import OnCallDutyPolicy from "Common/Models/DatabaseModels/OnCallDutyPolicy";
import OnCallDutyPolicyExecutionLog from "Common/Models/DatabaseModels/OnCallDutyPolicyExecutionLog";
import Probe from "Common/Models/DatabaseModels/Probe";
import Project from "Common/Models/DatabaseModels/Project";
import RunbookExecution from "Common/Models/DatabaseModels/RunbookExecution";
import ScheduledMaintenance from "Common/Models/DatabaseModels/ScheduledMaintenance";
import ScheduledMaintenanceCustomField from "Common/Models/DatabaseModels/ScheduledMaintenanceCustomField";
import ScheduledMaintenanceFeed, {
  ScheduledMaintenanceFeedEventType,
} from "Common/Models/DatabaseModels/ScheduledMaintenanceFeed";
import ScheduledMaintenanceMeasurement from "Common/Models/DatabaseModels/ScheduledMaintenanceMeasurement";
import ScheduledMaintenanceMeasurementValue from "Common/Models/DatabaseModels/ScheduledMaintenanceMeasurementValue";
import ScheduledMaintenanceNoteTemplate from "Common/Models/DatabaseModels/ScheduledMaintenanceNoteTemplate";
import ScheduledMaintenanceState from "Common/Models/DatabaseModels/ScheduledMaintenanceState";
import ScheduledMaintenanceStateTimeline from "Common/Models/DatabaseModels/ScheduledMaintenanceStateTimeline";
import Service from "Common/Models/DatabaseModels/Service";
import ServiceLevelObjective from "Common/Models/DatabaseModels/ServiceLevelObjective";
import StatusPage from "Common/Models/DatabaseModels/StatusPage";
import Team from "Common/Models/DatabaseModels/Team";
import TeamMember from "Common/Models/DatabaseModels/TeamMember";
import User from "Common/Models/DatabaseModels/User";
import AIChatMessageRole from "Common/Types/AI/AIChatMessageRole";
import AIChatMessageStatus from "Common/Types/AI/AIChatMessageStatus";
import AIRunCodeFixRecommendation from "Common/Types/AI/AIRunCodeFixRecommendation";
import AIRunEventType from "Common/Types/AI/AIRunEventType";
import AIRunStatus from "Common/Types/AI/AIRunStatus";
import {
  AIChatCitationTargetType,
  AIChatToolActionStatus,
  AIChatWidgetType,
} from "Common/Types/AI/AIChatTypes";
import {
  AI_ACTION_LINES,
  AI_ACTION_TITLES,
  aiActionList,
  aiActionResourceByName,
  aiActionSentence,
  describeAIActionWords,
} from "Common/Types/AI/AIActionWords";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import Includes from "Common/Types/BaseDatabase/Includes";
import NotEqual from "Common/Types/BaseDatabase/NotEqual";
import Search from "Common/Types/BaseDatabase/Search";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import Color from "Common/Types/Color";
import RecordActorType from "Common/Types/Database/RecordActor";
import Email from "Common/Types/Email";
import EventInterval from "Common/Types/Events/EventInterval";
import Recurring from "Common/Types/Events/Recurring";
import { getUnexplainedServerErrorMessage } from "Common/Types/Exception/UnexplainedError";
import MeasurementAnchorKind from "Common/Types/Measurement/MeasurementAnchorKind";
import MonitorType from "Common/Types/Monitor/MonitorType";
import Name from "Common/Types/Name";
import ObjectID from "Common/Types/ObjectID";
import OnCallDutyPolicyStatus from "Common/Types/OnCallDutyPolicy/OnCallDutyPolicyStatus";
import { getOnCallPolicyRunWaitingMessage } from "Common/Types/OnCallDutyPolicy/OnCallDutyPolicyRunWait";
import OnCallDutyExecutionLogTimelineStatus from "Common/Types/OnCallDutyPolicy/OnCalDutyExecutionLogTimelineStatus";
import {
  ON_CALL_PAGE_SENT_STATUS_MESSAGE,
  OnCallPageChannel,
} from "Common/Types/OnCallDutyPolicy/OnCallPageChannel";
import { NOBODY_ON_CALL_IN_SCHEDULE_TIMELINE_MESSAGE } from "Common/Types/OnCallDutyPolicy/OnCallPageLine";
import { OnCallTestPageRecordKind } from "Common/Types/OnCallDutyPolicy/OnCallTestPage";
import {
  buildWhoWasTold,
  WhoWasToldLogKind,
} from "Common/Types/Notification/WhoWasTold";
import CallStatus from "Common/Types/Call/CallStatus";
import PushStatus from "Common/Types/PushNotification/PushStatus";
import SmsStatus from "Common/Types/SmsStatus";
import MailStatus from "Common/Types/Mail/MailStatus";
import WorkspaceNotificationStatus from "Common/Types/Workspace/WorkspaceNotificationStatus";
import {
  AiHoldHandOffReason,
  OnCallPolicyAiHoldOutcome,
} from "Common/Types/OnCallDutyPolicy/OnCallPolicyAiHold";
import Permission from "Common/Types/Permission";
import HeldPermissionsUtil from "Common/Types/HeldPermissions";
import PositiveNumber from "Common/Types/PositiveNumber";
import StatusPageSubscriberNotificationStatus from "Common/Types/StatusPage/StatusPageSubscriberNotificationStatus";
import { APP_API_URL } from "Common/UI/Config";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import { FormType } from "Common/UI/Components/Forms/ModelForm";
import AnalyticsModelAPI from "Common/UI/Utils/AnalyticsModelAPI/AnalyticsModelAPI";
import API from "Common/UI/Utils/API/API";
import Navigation from "Common/UI/Utils/Navigation";
import ProjectUtil from "Common/UI/Utils/Project";
import MeasurementEvaluator from "Common/Utils/Measurement/MeasurementEvaluator";
import {
  describeInvestigationImpactNumbers,
  InvestigationImpactCounted,
  investigationImpactNumbersToJSON,
} from "Common/Utils/AI/InvestigationImpactNumbers";
import TranscriptText from "Common/Utils/VideoCall/TranscriptText";
import CallSummaryFeedMarkdown from "Common/Utils/VideoCall/CallSummaryFeedMarkdown";
import UserUtil from "Common/UI/Utils/User";
import PermissionUtil from "Common/UI/Utils/Permission";
import { setPageLanguage } from "Common/UI/Utils/PageLanguage";
import { followLanguageForDates } from "Common/UI/Utils/DateDisplayLanguage";
import { setCodeApartInSentence } from "Common/Types/CodeInSentence";
import {
  CODE_READS_AS_WRITTEN_POST_PROCESSOR,
  codeReadsAsWrittenPostProcessor,
  leaveIsolatesOutOfCopiedText,
  setCodeApartWith,
} from "Common/UI/Utils/CodeReadsAsWritten";
import { answerRecordAccess } from "../../SuiteHelpers/RecordAccessAnswers";

/*
 * ---------------------------------------------------------------------------
 * Scenario switches
 * ---------------------------------------------------------------------------
 */
const params = new URLSearchParams(window.location.search);
// Every language the Dashboard has besides English (Dashboard/src/Locales).
const LANGUAGES = [
  "ar",
  "da",
  "de",
  "es",
  "fa",
  "fr",
  "hi",
  "it",
  "ja",
  "ko",
  "nl",
  "no",
  "pt",
  "ru",
  "sv",
  "zh-CN",
  "zh-TW",
];
const language = LANGUAGES.includes(params.get("lang"))
  ? params.get("lang")
  : "en";
const stateMode = ["ongoing", "created"].includes(params.get("state"))
  ? params.get("state")
  : "resolved";
// ?states=: states of the project's own among the built-in ones (#16340, #13775).
const ownStatesMode = ["one", "many", "certificates", "german"].includes(
  params.get("states"),
)
  ? params.get("states")
  : "default";
// ?labels=certificate: the records under test have the label those states are for.
const isCertificateRecord = params.get("labels") === "certificate";
const aiMode = params.get("ai") || "report";
/*
 * ?ai=waiting / waiting-viewer: an investigation rule makes OneUptime AI wait
 * before it investigates Incident #1042 and Alert #311 (issue #5074). The
 * records someone started with Investigate now, by id: they read as queued.
 */
const isWaitingMode = aiMode === "waiting" || aiMode === "waiting-viewer";
const waitEndMode = ["tomorrow", "ended"].includes(params.get("wait"))
  ? params.get("wait")
  : "default";
// When the wait ends, in minutes from NOW, and how long the rule waits.
const WAIT_ENDS_IN_MINUTES = { default: 8, tomorrow: 23 * 60, ended: -0.5 }[
  waitEndMode
];
const WAIT_MINUTES = waitEndMode === "tomorrow" ? 1440 : 10;
const startedNow = new Set();
/*
 * A run that did not finish (issue #6438): "failed" is answered for someone
 * who may change the record, so the card offers Try again; "failed-viewer"
 * for someone who may not.
 */
const isFailedMode = aiMode === "failed" || aiMode === "failed-viewer";
/*
 * Records whose investigation someone started again with Try again, by id,
 * and the new run's id: their next read answers the new run, queued.
 */
const triedAgain = new Map();
// When the run waiting between attempts (?ai=retrying) tries again.
const RETRY_IN_MINUTES = 2;
const tldrMode = params.get("tldr") === "long" ? "long" : "default";
const titleMode = ["long", "sentence"].includes(params.get("title"))
  ? params.get("title")
  : "default";
const isSentenceTitle = titleMode === "sentence";
/*
 * ?numbers=: the number each event under test carries, as the server
 * stores it - the number, and the number with the prefix it was given.
 */
const numbersMode = ["prefixed", "custom", "bare", "none"].includes(
  params.get("numbers"),
)
  ? params.get("numbers")
  : "default";
const NUMBER_PREFIXES = {
  prefixed: {
    incident: "INC-",
    alert: "ALT-",
    scheduledMaintenance: "SM-",
    incidentEpisode: "IE-",
    alertEpisode: "AE-",
  },
  custom: {
    incident: "CHECKOUT-INC-",
    alert: "PAYMENTS-ALT-",
    scheduledMaintenance: "DB-MAINTENANCE-",
    incidentEpisode: "CHECKOUT-EP-",
    alertEpisode: "PAYMENTS-EP-",
  },
};
function numberedAs(kind, number) {
  if (numbersMode === "none") {
    return { number: null, numberWithPrefix: null };
  }
  if (numbersMode === "bare") {
    return { number, numberWithPrefix: null };
  }
  const prefix = NUMBER_PREFIXES[numbersMode]?.[kind] || "#";
  return { number, numberWithPrefix: `${prefix}${number}` };
}
/*
 * ?stall=nologs|nomatch: Incident #1042's and Alert #311's investigations
 * could not tell the cause for lack of logs, as the engine records it
 * (Utils/AI/InvestigationLogStall): an inconclusive report and, before
 * RunCompleted, an InvestigationStalled event - nologs: no log reached
 * OneUptime, and it never searched them; nomatch: logs did, and its three
 * log searches found no line about the record.
 */
const STALL_MODES = ["nologs", "nomatch"];
const stallMode = STALL_MODES.includes(params.get("stall"))
  ? params.get("stall")
  : null;
/*
 * ?paged=: whether somebody was paged about incident #1042 and alert #311
 * (First Paged At), and the project's "Time to acknowledge after paging"
 * measurement. Absent: neither, as before. `paged`: each was paged a minute
 * after it began, and its header says under Acknowledged how long after the
 * page that was. `never`: the measurement exists, and nobody was paged about
 * either.
 */
const pagedMode = ["paged", "never"].includes(params.get("paged"))
  ? params.get("paged")
  : "none";
const presetVerdict =
  params.get("verdict") === "confirmed"
    ? "Confirmed"
    : params.get("verdict") === "rejected"
      ? "Rejected"
      : null;
const smMode = params.get("sm") || "scheduled";
/*
 * ?publish=: when scheduled maintenance #58 is published on its status pages
 * (Publish on Status Page At, #5249). Absent: right away, as every event
 * before it. `later`: kept to the team until 19:30 today, before its 20:20
 * start - its subscribers' 'scheduled' notification waits for that time.
 * `past`: it had a publish time, 12:00 today, which has come.
 */
const publishMode = ["later", "past"].includes(params.get("publish"))
  ? params.get("publish")
  : "now";
const failures = new Set(
  (params.get("fail") || "").split(",").filter((value) => value.length > 0),
);
const roleMode = [
  "alert-member",
  "member",
  "owner-people",
  "viewer",
  "loading",
  "view-only-owner",
  "editor-owner",
  "runbook-blocked",
  "role-editor",
  "role-giver",
].includes(params.get("role"))
  ? params.get("role")
  : "owner";
// ?security=: what Incident #1042's Security card is told.
const securityMode = ["declared", "naming", "both"].includes(
  params.get("security"),
)
  ? params.get("security")
  : "";
/*
 * ?data=table: alert #311 was raised by a data monitor, on a table, while
 * alert #310 was open on the table it is built from - so #311 is #310's
 * consequence (see "Data alerts" below). Left out, no alert here was raised
 * by a data monitor.
 */
const dataMode = params.get("data") === "table" ? "table" : "";
/*
 * ?data=table&check=column: #311 came from a check on one column of its
 * table, payments.ledger_entries.provider_reference, which the arrow from
 * payments.provider_callbacks says callback_reference feeds.
 */
const dataCheckColumn =
  dataMode === "table" && params.get("check") === "column"
    ? "provider_reference"
    : null;
/*
 * ?data=table&cause=pipeline: on #311's page, its cause is on the pipeline
 * that moves payments.provider_callbacks into payments.ledger_entries,
 * drawn on that arrow, its name longer than the arrow's label holds.
 * &run=failed: that pipeline's latest run failed - FAIL, as OpenLineage
 * names the run state (isFailedLineageRunState).
 */
const dataCausePipeline =
  dataMode === "table" && params.get("cause") === "pipeline"
    ? {
        dataPipelineId: uuid("8e000000", 1),
        name: "payments_callbacks_hourly_sync",
        lastRunState: params.get("run") === "failed" ? "FAIL" : "COMPLETE",
      }
    : null;
/*
 * ?ai=off-*: not investigated because something was off for the record;
 * ?fixing=: what auto-remediation recorded beside it; ?switches=: the
 * project's switches as they are now (see the parameters above).
 */
const AI_OFF_CODES = {
  "off-switch": "automatic_investigation_disabled",
  "off-project": "ai_disabled",
  "off-rules": "no_investigation_rule_matched",
  "off-severity": "severity_below_threshold",
};
const isAiOffMode = Object.prototype.hasOwnProperty.call(AI_OFF_CODES, aiMode);
const decidedMode = params.get("decided") === "now" ? "now" : "recorded";
const FIXING_MODES = [
  "off",
  "ai-off",
  "no-rule",
  "rules-investigate",
  "acted",
  "nothing-linked",
  "nothing-linked-monitor",
  "cluster-fixes-off",
  "cluster-agent-not-connected",
  "none",
];
const DEFAULT_FIXING_MODES = {
  "off-switch": "off",
  "off-project": "ai-off",
  "off-rules": "no-rule",
  "off-severity": "off",
};
const fixingMode = FIXING_MODES.includes(params.get("fixing"))
  ? params.get("fixing")
  : isAiOffMode
    ? DEFAULT_FIXING_MODES[aiMode]
    : "none";
const switchesMode = params.get("switches") === "on" ? "on" : "off";
// ?cloudfix=: a fix for Incident #1042 that changes an AWS account, and its dry run.
const CLOUD_FIX_MODES = ["would-run", "refused", "failed", "running", "none"];
const cloudFixMode = CLOUD_FIX_MODES.includes(params.get("cloudfix"))
  ? params.get("cloudfix")
  : "";
// ?trackrecord=: how the cloud fix's change went before.
const TRACK_RECORD_MODES = ["worked", "mixed", "failed"];
const trackRecordMode = TRACK_RECORD_MODES.includes(params.get("trackrecord"))
  ? params.get("trackrecord")
  : "";
// ?ruledout=on: Incident #1042's report says what it ruled out.
const ruledOutMode = params.get("ruledout") === "on";
// ?impact=on: Incident #1042's report says first who and what it hurts.
const impactMode = params.get("impact") === "on";
// ?codefix=: what came of the fix in the code the investigations recommend.
const CODE_FIX_MODES = ["act", "no-repository", "writing", "opened"];
const codeFixMode = CODE_FIX_MODES.includes(params.get("codefix"))
  ? params.get("codefix")
  : "";
/*
 * ?fixes=: more fixes on Incident #1042's Remediation step - of every kind
 * (many), the three rounds of a fix that ran, did not work and was rolled
 * back (rolled-back, issue #5598), a runbook that waits with its track
 * record beside a fix approved in Slack (runbook, #5519's follow-ups), or
 * one round of an AI fix that stopped before it found one (unfinished) or
 * found no safe fix and said why (no-fix, issues #6436 and #6487), or a fix
 * through MCP servers that found none and lists what it read on them
 * (mcp-no-fix, #6526).
 */
const FIXES_MODES = [
  "many",
  "rolled-back",
  "runbook",
  "unfinished",
  "no-fix",
  "mcp-no-fix",
];
const fixesMode = FIXES_MODES.includes(params.get("fixes"))
  ? params.get("fixes")
  : "";
/*
 * ?approvals=: the project asks two people to approve a riskier fix, and
 * how far ?fixes=many's kubectl fix has come: nobody has approved it (on),
 * someone else approved it first (first), or the reader did (mine).
 */
const APPROVALS_MODES = ["on", "first", "mine"];
const approvalsMode = APPROVALS_MODES.includes(params.get("approvals"))
  ? params.get("approvals")
  : "";
// Enable AI is off now only for off-project while the switches stay off.
const isProjectAiOff = aiMode === "off-project" && switchesMode !== "on";
const resourcesMode = ["many", "none"].includes(params.get("resources"))
  ? params.get("resources")
  : "default";
/*
 * Which Kubernetes clusters the investigation payload's clusterAccess lists
 * (what OneUptime AI can reach with kubectl now): none (the default, and
 * what a signal with no cluster gets), one it can reach, one it cannot, or
 * both.
 */
const clustersMode = ["reachable", "unreachable", "mixed"].includes(
  params.get("clusters"),
)
  ? params.get("clusters")
  : "none";
/*
 * What the investigation card's shared conversation holds for incident #1042
 * and alert #311 (see "The investigation card's conversation" below): nobody
 * has asked anything (the default), two answered questions, an answer being
 * written, an action waiting for approval, an action linking the record to
 * the host it is about waiting for approval, a failed and a stopped answer,
 * or a long thread six people asked in.
 */
const THREAD_MODES = [
  "answered",
  "working",
  "approval",
  "linking",
  "error",
  "crowded",
];
const threadMode = THREAD_MODES.includes(params.get("thread"))
  ? params.get("thread")
  : "empty";
/*
 * The record's own chat channels (?channels=), each link built by the real
 * WorkspaceChannelLink rules from ids of the shapes Slack and Teams give and
 * the names of the shape Mattermost gives.
 */
const channelModes = new Set(
  (params.get("channels") || "").split(",").filter((value) => value.length > 0),
);
const MEMBERS_MODES = [
  "some",
  "in",
  "empty",
  "many",
  "archived",
  "unreachable",
  "not-connected",
  "unavailable",
  "not-found",
  "readonly",
  "readonly-public",
];
const membersMode = MEMBERS_MODES.includes(params.get("members"))
  ? params.get("members")
  : "some";
const isTeamsChannelPrivate = params.get("teamsPrivate") === "1";
/*
 * ?paged= / ?passOn=: whether an on-call policy is paging the viewer about
 * the record, for the header's Escalate, and what escalating does.
 */
const pagedKinds = new Set(
  (params.get("paged") || "").split(",").filter((value) => value.length > 0),
);
const PASS_ON_MODES = [
  "next",
  "unnamed",
  "others",
  "restart",
  "stopped",
  "acknowledged",
  "two",
  "levels",
  "levels-gone",
  "levels-two",
];
const passOnMode = PASS_ON_MODES.includes(params.get("passOn"))
  ? params.get("passOn")
  : "next";
const unknownToSlack = new Set(
  (params.get("unknown") ?? "alex")
    .split(",")
    .filter((value) => value.length > 0),
);
/*
 * ?hold=1: OneUptime AI holds the on-call pages of incident #1042 and alert
 * #311 while it works (see "On-call runs" below). Absent: it holds none.
 */
const isAiHoldMode = params.get("hold") === "1";
/*
 * ?feed=oncall-run: incident #1042's on-call run in full, as the run writes
 * its feed entries now (OnCallFeedText) - five on-call entries within a
 * minute, which the feed folds into the newest of them: among them a page
 * going out by SMS, push notification and email, and the email that could
 * not be sent a second later (#13776).
 * ?feed=links-and-quotes: a private note on incident #1042 saved from a
 * Slack message, with the quote and the file the message carried, a
 * callout, links to another incident and to the docs, and the note's
 * attachment (see "Links and quotes in a note" below).
 * ?feed=owners-told: two notifications to incident #1042's owners, as the
 * server writes their entries (owner_words.rs) - one that did not reach
 * each of them, and one that reached nobody (#21996).
 */
const FEED_MODES = ["oncall-run", "links-and-quotes", "owners-told"];
const feedMode = FEED_MODES.includes(params.get("feed"))
  ? params.get("feed")
  : "default";
/*
 * ?linked=: what the investigations read about the infrastructure their
 * incident or alert is linked to (see "Linked infrastructure" below).
 */
const LINKED_MODES = ["alerts", "more", "followup", "cloud"];
const linkedMode = LINKED_MODES.includes(params.get("linked"))
  ? params.get("linked")
  : "none";
/*
 * ?private=1: incident #1042 and incident episode #12 are private - hidden
 * from every status page, and taking no public notes.
 */
const isPrivateMode = params.get("private") === "1";
/*
 * ?owners=: who owns incident #1042, alert #311 and both episodes (see the
 * "Owners" section below).
 */
const OWNERS_MODES = ["none", "many"];
const ownersMode = OWNERS_MODES.includes(params.get("owners"))
  ? params.get("owners")
  : "default";
// ?commander=none: nobody holds Incident Commander on #1042 or episode #12.
const commanderMode = params.get("commander") === "none" ? "none" : "default";
// ?evaluation=: what the monitor's evaluation said (see the header).
const EVALUATION_MODES = ["many", "long", "off", "offline", "logs", "none"];
const evaluationMode = EVALUATION_MODES.includes(params.get("evaluation"))
  ? params.get("evaluation")
  : "default";
// ?what=: what incident #1042 says happened, for the What happened card.
const WHAT_MODES = ["empty", "long", "monitor"];
const whatMode = WHAT_MODES.includes(params.get("what"))
  ? params.get("what")
  : "default";
const CALL_MODES = [
  "zoom",
  "teams",
  "reading",
  "stuck",
  "transcript",
  "not-enough",
  "accepted",
  "dismissed",
  "failed",
  "skipped",
  "two",
  // Record and transcribe incident calls: OneUptime gets the transcript by itself.
  "waiting",
  "fetch-stopped",
  "summary",
  // The same for Microsoft Teams: on its organizer's calendar, or not.
  "teams-recorded",
  "teams-not-recorded",
];
const callsMode = CALL_MODES.includes(params.get("calls"))
  ? params.get("calls")
  : "none";
const TRANSCRIPT_FETCH_MODES = ["not-ready", "permission", "not-transcribed"];
const transcriptFetchMode = TRANSCRIPT_FETCH_MODES.includes(
  params.get("transcriptFetch"),
)
  ? params.get("transcriptFetch")
  : "found";
const isResolved = stateMode === "resolved";
// ?skipped=acknowledged: resolved, and never acknowledged.
const isAcknowledged =
  stateMode !== "created" && params.get("skipped") !== "acknowledged";
// ?reopened=: how many times both episodes were opened again.
const reopenCount = { once: 1, twice: 2 }[params.get("reopened")] || 0;
// Both a current report and a legacy one post the AI root-cause feed item.
const hasReport = aiMode === "report" || aiMode === "legacy";

/*
 * ---------------------------------------------------------------------------
 * Clock and ids
 * ---------------------------------------------------------------------------
 */
const NOW = new Date("2026-09-14T18:20:00.000Z");
const MINUTE = 60 * 1000;
const HOUR = 60 * MINUTE;
const DAY = 24 * HOUR;

/*
 * A time on the fixture's "today" (2026-09-14, UTC): at("18:01"),
 * at("18:01:20") or at("18:01", 20).
 */
function at(time, extraSeconds) {
  const [hours, minutes, seconds] = time.split(":").map(Number);
  return new Date(
    Date.UTC(2026, 8, 14, hours, minutes, (seconds || 0) + (extraSeconds || 0)),
  );
}

function ago(milliseconds) {
  return new Date(NOW.getTime() - milliseconds);
}

function uuid(prefix, number) {
  return `${prefix}-0000-4000-8000-${String(number).padStart(12, "0")}`;
}

const PROJECT_ID = "10000000-0000-4000-8000-000000000001";
const ID = {
  incident: (number) => uuid("20000000", number),
  incidentState: (number) => uuid("21000000", number),
  incidentSeverity: (number) => uuid("22000000", number),
  alert: (number) => uuid("30000000", number),
  alertState: (number) => uuid("31000000", number),
  alertSeverity: (number) => uuid("32000000", number),
  scheduledMaintenance: (number) => uuid("40000000", number),
  scheduledMaintenanceState: (number) => uuid("41000000", number),
  incidentEpisode: (number) => uuid("50000000", number),
  alertEpisode: (number) => uuid("60000000", number),
  monitor: (number) => uuid("70000000", number),
  onCallPolicy: (number) => uuid("71000000", number),
  label: (number) => uuid("72000000", number),
  probe: (number) => uuid("73000000", number),
  statusPage: (number) => uuid("74000000", number),
  service: (number) => uuid("75000000", number),
  role: (number) => uuid("76000000", number),
  aiRun: (number) => uuid("77000000", number),
  groupingRule: (number) => uuid("78000000", number),
  user: (number) => uuid("80000000", number),
  team: (number) => uuid("81000000", number),
  task: (number) => uuid("82000000", number),
  host: (number) => uuid("84000000", number),
  kubernetesCluster: (number) => uuid("85000000", number),
  slo: (number) => uuid("86000000", number),
  cluster: (number) => uuid("83000000", number),
  measurement: (number) => uuid("87000000", number),
  dataAsset: (number) => uuid("8b000000", number),
};
let rowCounter = 0;
function rowId() {
  rowCounter += 1;
  return uuid("90000000", rowCounter);
}

const projectObjectId = new ObjectID(PROJECT_ID);
const dashboard = `/dashboard/${PROJECT_ID}`;

/*
 * ---------------------------------------------------------------------------
 * Recorder
 * ---------------------------------------------------------------------------
 */
const fixture = {
  now: NOW.toISOString(),
  scenario: {
    state: stateMode,
    states: ownStatesMode,
    ai: aiMode,
    tldr: tldrMode,
    title: titleMode,
    numbers: numbersMode,
    verdict: presetVerdict,
    sm: smMode,
    publish: publishMode,
    fail: Array.from(failures),
    role: roleMode,
    data: dataMode,
    resources: resourcesMode,
    clusters: clustersMode,
    thread: threadMode,
    members: membersMode,
    linked: linkedMode,
    private: isPrivateMode,
    owners: ownersMode,
    commander: commanderMode,
    what: whatMode,
    lang: language,
    decided: decidedMode,
    fixing: fixingMode,
    switches: switchesMode,
    cloudfix: cloudFixMode,
    codefix: codeFixMode,
    fixes: fixesMode,
    impact: impactMode,
    hold: isAiHoldMode,
  },
  // What the channel card asked to add: { channelId, userIds, teamIds }.
  channelAdds: [],
  getItemRequests: [],
  listRequests: [],
  countRequests: [],
  apiRequests: [],
  updates: [],
  creates: [],
  deletes: [],
  unhandled: [],
};
window.__eventOverviewFixture = fixture;

function serialize(value) {
  return JSON.parse(JSON.stringify(value === undefined ? null : value));
}

function ok(data) {
  return new HTTPResponse(200, serialize(data), {});
}

function fail(statusCode, message) {
  return new HTTPErrorResponse(statusCode, { message }, {});
}

function make(modelType, record) {
  return Object.assign(new modelType(), record);
}

/*
 * ---------------------------------------------------------------------------
 * In-memory tables, keyed by model table name. Records are plain objects
 * whose relation values are already model instances; every read hands out a
 * fresh model instance.
 * ---------------------------------------------------------------------------
 */
const tables = new Map();

function table(modelType) {
  const tableName = new modelType().tableName;
  if (!tables.has(tableName)) {
    tables.set(tableName, { modelType, records: [] });
  }
  return tables.get(tableName).records;
}

function insert(modelType, record) {
  const full = { _id: rowId(), projectId: projectObjectId, ...record };
  table(modelType).push(full);
  return make(modelType, full);
}

function comparable(value) {
  if (value === null || value === undefined) {
    return value;
  }
  if (value instanceof Date) {
    return value.getTime();
  }
  if (typeof value === "object" && value.constructor !== Object) {
    return value.toString();
  }
  return value;
}

function matches(record, query) {
  for (const [key, condition] of Object.entries(query || {})) {
    if (condition === undefined || key === "projectId") {
      continue;
    }
    const actual = record[key];
    if (condition instanceof Includes) {
      if (!condition.values.map(String).includes(String(comparable(actual)))) {
        return false;
      }
      continue;
    }
    if (condition instanceof Search) {
      if (
        !String(actual ?? "")
          .toLowerCase()
          .includes(String(condition.value).toLowerCase())
      ) {
        return false;
      }
      continue;
    }
    if (condition instanceof NotEqual) {
      if (String(comparable(actual)) === String(comparable(condition.value))) {
        return false;
      }
      continue;
    }
    /*
     * A search through a relation - the people picker's
     * { user: { name: Search } } - looks inside the related record.
     */
    if (
      condition &&
      typeof condition === "object" &&
      condition.constructor === Object &&
      actual &&
      typeof actual === "object" &&
      Object.values(condition).some((value) => {
        return value instanceof Search;
      })
    ) {
      if (!matches(actual, condition)) {
        return false;
      }
      continue;
    }
    if (
      condition === null ||
      typeof condition !== "object" ||
      condition instanceof ObjectID
    ) {
      if (String(comparable(actual)) !== String(comparable(condition))) {
        return false;
      }
    }
    // Other operators and nested relation filters are not modelled: match.
  }
  return true;
}

function sortRecords(records, sort) {
  const entries = Object.entries(sort || {});
  if (entries.length === 0) {
    return records;
  }
  return [...records].sort((left, right) => {
    for (const [key, order] of entries) {
      const a = comparable(left[key]);
      const b = comparable(right[key]);
      if (a === b) {
        continue;
      }
      const direction = order === SortOrder.Descending ? -1 : 1;
      if (a === undefined || a === null) {
        return direction;
      }
      if (b === undefined || b === null) {
        return -direction;
      }
      return a > b ? direction : -direction;
    }
    return 0;
  });
}

/*
 * ---------------------------------------------------------------------------
 * Shared catalogue: people, labels, monitors, services, policies, states
 * ---------------------------------------------------------------------------
 */
function person(number, name, email) {
  return make(User, {
    _id: ID.user(number),
    name: new Name(name),
    email: new Email(email),
  });
}

const people = {
  maya: person(1, "Maya Chen", "maya.chen@acme-commerce.example"),
  sam: person(2, "Sam Rivera", "sam.rivera@acme-commerce.example"),
  jordan: person(3, "Jordan Patel", "jordan.patel@acme-commerce.example"),
  alex: person(4, "Alex Kim", "alex.kim@acme-commerce.example"),
};

/*
 * The project the dashboard has selected, and its row: the folded AI card
 * reads its "Investigate new ..." and "Fix new ... automatically" switches
 * as they are now (useAiLaneSwitchStates), and every AI action reads Enable
 * AI off the selected project (useAiOffered).
 */
const PROJECT_AI_SWITCHES = {
  enableAi: !isProjectAiOff,
  enableAutomaticIncidentInvestigation: switchesMode === "on",
  enableAutomaticIncidentRemediation: switchesMode === "on",
  enableAutomaticAlertInvestigation: switchesMode === "on",
  enableAutomaticAlertRemediation: switchesMode === "on",
};
const project = make(Project, {
  _id: PROJECT_ID,
  name: "Acme Commerce",
  enableAi: PROJECT_AI_SWITCHES.enableAi,
});
table(Project).push({
  _id: PROJECT_ID,
  name: "Acme Commerce",
  ...PROJECT_AI_SWITCHES,
  // ?approvals=: two people approve a riskier fix (useTwoApprovalsRule).
  requireTwoApprovalsForRiskierFixes: Boolean(approvalsMode),
});

const team = insert(Team, {
  _id: ID.team(1),
  name: "Checkout SRE",
  description: "Owns checkout-api, cart and the orders database.",
});
for (const member of Object.values(people)) {
  insert(TeamMember, {
    teamId: team.id,
    team,
    userId: member.id,
    user: member,
    hasAcceptedInvitation: true,
  });
}

function label(number, name, color) {
  return insert(Label, {
    _id: ID.label(number),
    name,
    color: new Color(color),
    isArchived: false,
  });
}

const labels = {
  checkout: label(1, "team:checkout", "#4f46e5"),
  production: label(2, "env:production", "#059669"),
  payments: label(3, "team:payments", "#0891b2"),
  platform: label(4, "team:platform", "#7c3aed"),
  // The label the steps of a certificate's renewal are for (?states=certificates).
  ...(ownStatesMode === "certificates"
    ? { certificate: label(5, "certificate", "#0d9488") }
    : {}),
};

// The labels of a record under test: its own, and the certificate's (?labels=).
function labelsUnderTest(...own) {
  return isCertificateRecord && labels.certificate
    ? [labels.certificate, ...own]
    : own;
}

const monitorStatus = {
  operational: insert(MonitorStatus, {
    _id: uuid("83000000", 1),
    name: "Operational",
    color: new Color("#10b981"),
  }),
  degraded: insert(MonitorStatus, {
    _id: uuid("83000000", 2),
    name: "Degraded",
    color: new Color("#f59e0b"),
  }),
};

function monitor(number, name, monitorType, status) {
  return insert(Monitor, {
    _id: ID.monitor(number),
    name,
    monitorType,
    currentMonitorStatus: status,
    currentMonitorStatusId: status.id,
  });
}

const monitors = {
  checkoutLatency: monitor(
    1,
    "Checkout API p95 latency",
    MonitorType.API,
    isResolved ? monitorStatus.operational : monitorStatus.degraded,
  ),
  ordersPool: monitor(
    2,
    "Orders DB connection pool",
    MonitorType.Metrics,
    isResolved ? monitorStatus.operational : monitorStatus.degraded,
  ),
  webhookErrors: monitor(
    3,
    "Payment webhook error rate",
    MonitorType.Metrics,
    isResolved ? monitorStatus.operational : monitorStatus.degraded,
  ),
  ordersPrimary: monitor(
    4,
    "orders-db primary (Postgres)",
    MonitorType.Port,
    monitorStatus.operational,
  ),
};

function service(number, name, color) {
  return insert(Service, {
    _id: ID.service(number),
    name,
    serviceColor: new Color(color),
  });
}

const services = {
  checkout: service(1, "checkout-api", "#6366f1"),
  orders: service(2, "orders-db", "#0ea5e9"),
  payments: service(3, "payments-webhooks", "#14b8a6"),
};

/*
 * What Incident #1042 is attached to (?resources=). The default is its two
 * monitors and two services. "many" gives the Affected Resources card five
 * categories, six monitors among them (so two wait behind Show more) and a
 * name too long for the sidebar; its extra records exist only then.
 */
function incidentResources() {
  if (resourcesMode === "none") {
    return { monitors: [], services: [] };
  }

  if (resourcesMode !== "many") {
    return {
      monitors: [monitors.checkoutLatency, monitors.ordersPool],
      services: [services.checkout, services.orders],
    };
  }

  return {
    monitors: [
      monitors.checkoutLatency,
      monitors.ordersPool,
      monitor(
        5,
        "Checkout web journey (synthetic) from eu-west-1 and us-east-1",
        MonitorType.SyntheticMonitor,
        monitorStatus.operational,
      ),
      monitor(
        6,
        "Payments API uptime",
        MonitorType.API,
        monitorStatus.operational,
      ),
      monitor(
        7,
        "Cart API p99 latency",
        MonitorType.API,
        monitorStatus.operational,
      ),
      monitor(
        8,
        "CDN edge eu-west",
        MonitorType.Website,
        monitorStatus.operational,
      ),
    ],
    hosts: [
      insert(Host, { _id: ID.host(1), name: "checkout-api-7f9c" }),
      insert(Host, { _id: ID.host(2), name: "orders-db-primary" }),
    ],
    kubernetesClusters: [
      insert(KubernetesCluster, {
        _id: ID.kubernetesCluster(1),
        name: "prod-eks-eu-west-1",
      }),
    ],
    services: [services.checkout, services.orders, services.payments],
    serviceLevelObjectives: [
      insert(ServiceLevelObjective, {
        _id: ID.slo(1),
        name: "Checkout availability 99.9%",
      }),
    ],
  };
}

/*
 * The project's on-call policies. Execute On-Call Policy in a feed's Actions
 * (#13651) offers the three that are not archived; the 2025 one is, so it is
 * not offered.
 */
const policies = {
  checkout: insert(OnCallDutyPolicy, {
    _id: ID.onCallPolicy(1),
    name: "Checkout primary on-call",
    isArchived: false,
  }),
  payments: insert(OnCallDutyPolicy, {
    _id: ID.onCallPolicy(2),
    name: "Payments on-call",
    isArchived: false,
  }),
  database: insert(OnCallDutyPolicy, {
    _id: ID.onCallPolicy(3),
    name: "Database on-call",
    isArchived: false,
  }),
  archived: insert(OnCallDutyPolicy, {
    _id: ID.onCallPolicy(4),
    name: "Checkout on-call (2025)",
    isArchived: true,
  }),
};

const probe = insert(Probe, {
  _id: ID.probe(1),
  name: "eu-west-1 probe",
});

const statusPages = {
  public: insert(StatusPage, {
    _id: ID.statusPage(1),
    name: "Acme Commerce Status",
  }),
  internal: insert(StatusPage, {
    _id: ID.statusPage(2),
    name: "Acme Internal Status",
  }),
};

/*
 * A project's own states (?states=), each after the built-in state it is
 * placed under in the project's list. Their ids start after the built-in
 * ones', and every state's order is its place in the list, as the server
 * keeps it. The steps of a certificate's renewal (certificates) are for the
 * records with the label "certificate" alone; every other state is for all.
 */
const OWN_EVENT_STATES = {
  default: [],
  one: [{ after: "acknowledged", name: "Stable", color: "#14b8a6" }],
  many: [
    { after: "acknowledged", name: "Identified", color: "#f97316" },
    { after: "acknowledged", name: "Stable", color: "#14b8a6" },
    {
      after: "acknowledged",
      name: "Waiting for customer confirmation",
      color: "#6366f1",
    },
    { after: "resolved", name: "Closed", color: "#4b5563" },
  ],
  certificates: [
    {
      after: "acknowledged",
      name: "CSR sent to customer",
      color: "#8b5cf6",
      onlyForLabels: [labels.certificate],
    },
    {
      after: "acknowledged",
      name: "Certificate received",
      color: "#3b82f6",
      onlyForLabels: [labels.certificate],
    },
    {
      after: "acknowledged",
      name: "Certificate deployed",
      color: "#14b8a6",
      onlyForLabels: [labels.certificate],
    },
  ],
  german: [
    { after: "acknowledged", name: "Ursache eingegrenzt", color: "#f97316" },
    {
      after: "acknowledged",
      name: "Wiederherstellungsüberprüfung",
      color: "#14b8a6",
    },
    {
      after: "acknowledged",
      name: "Kundenbestätigung ausstehend",
      color: "#6366f1",
    },
  ],
}[ownStatesMode];

const OWN_MAINTENANCE_STATES = {
  default: [],
  one: [{ after: "ongoing", name: "Verifying", color: "#14b8a6" }],
  many: [
    { after: "scheduled", name: "Preparing", color: "#f97316" },
    { after: "ongoing", name: "Verifying", color: "#14b8a6" },
  ],
  // An event's states are for every event.
  certificates: [],
  german: [
    {
      after: "ongoing",
      name: "Wiederherstellungsüberprüfung",
      color: "#14b8a6",
    },
  ],
}[ownStatesMode];

function insertStates(modelType, prefixId, builtInStates, ownStates) {
  const states = {};
  let order = 0;
  const add = (key, id, fields) => {
    order += 1;
    states[key] = insert(modelType, {
      ...fields,
      _id: prefixId(id),
      color: new Color(fields.color),
      order: order,
    });
  };
  Object.entries(builtInStates).forEach(([key, fields], index) => {
    add(key, index + 1, fields);
    ownStates.forEach(({ after, ...own }, ownIndex) => {
      if (after === key) {
        add(own.name, Object.keys(builtInStates).length + ownIndex + 1, own);
      }
    });
  });
  return states;
}

function eventStates(modelType, prefixId) {
  return insertStates(
    modelType,
    prefixId,
    {
      created: { name: "Created", color: "#ef4444", isCreatedState: true },
      acknowledged: {
        name: "Acknowledged",
        color: "#f59e0b",
        isAcknowledgedState: true,
      },
      resolved: { name: "Resolved", color: "#10b981", isResolvedState: true },
    },
    OWN_EVENT_STATES,
  );
}

const incidentStates = eventStates(IncidentState, ID.incidentState);
const alertStates = eventStates(AlertState, ID.alertState);

const incidentSeverities = {
  sev1: insert(IncidentSeverity, {
    _id: ID.incidentSeverity(1),
    name: "SEV-1",
    color: new Color("#dc2626"),
    order: 1,
  }),
  sev2: insert(IncidentSeverity, {
    _id: ID.incidentSeverity(2),
    name: "SEV-2",
    color: new Color("#ea580c"),
    order: 2,
  }),
  sev3: insert(IncidentSeverity, {
    _id: ID.incidentSeverity(3),
    name: "SEV-3",
    color: new Color("#ca8a04"),
    order: 3,
  }),
};

const alertSeverities = {
  critical: insert(AlertSeverity, {
    _id: ID.alertSeverity(1),
    name: "Critical",
    color: new Color("#dc2626"),
    order: 1,
  }),
  high: insert(AlertSeverity, {
    _id: ID.alertSeverity(2),
    name: "High",
    color: new Color("#ea580c"),
    order: 2,
  }),
  low: insert(AlertSeverity, {
    _id: ID.alertSeverity(3),
    name: "Low",
    color: new Color("#ca8a04"),
    order: 3,
  }),
};

/*
 * A new project starts with Incident Commander alone; this workspace has
 * added two roles of its own, so the role cards show more than one role.
 */
const roles = {
  commander: insert(IncidentRole, {
    _id: ID.role(1),
    name: "Incident Commander",
    color: new Color("#4f46e5"),
    isPrimaryRole: true,
    canAssignMultipleUsers: false,
  }),
  communications: insert(IncidentRole, {
    _id: ID.role(2),
    name: "Communications Lead",
    color: new Color("#0891b2"),
    isPrimaryRole: false,
    canAssignMultipleUsers: false,
  }),
  scribe: insert(IncidentRole, {
    _id: ID.role(3),
    name: "Scribe",
    color: new Color("#64748b"),
    isPrimaryRole: false,
    canAssignMultipleUsers: true,
  }),
};

/*
 * Tables the pages read that are intentionally empty in this workspace (no
 * custom fields, note templates, runbook runs, remediation suggestions or
 * remediation decisions). Registering them marks them as modelled, so they
 * never show up in `unhandled`.
 *
 * The incident and alert Remediation card reads the rule engine's decisions
 * (what auto-remediation did, or why it did nothing) beside the suggestions.
 * With neither, the API answers two empty lists and the card stays hidden,
 * as for an incident or alert from before the rule engine recorded them.
 *
 * The incident and alert pages also list the record's video calls; no call
 * has been started for any of them here.
 *
 * The alert page reads what a data monitor's alert is about, and the alerts
 * downstream it caused (Components/DataObservability/DataAlertLineage): its
 * data alert by { alertId }, and the data alerts naming it by
 * { causeAlertId }. No alert here was raised by a data monitor (but with
 * ?data=table: see "Data alerts" below), so the API answers two empty lists
 * and neither the Data nor the Downstream Impact card is drawn, as on any
 * other alert's page.
 */
for (const modelType of [
  IncidentCustomField,
  AlertCustomField,
  ScheduledMaintenanceCustomField,
  IncidentNoteTemplate,
  AlertNoteTemplate,
  ScheduledMaintenanceNoteTemplate,
  RunbookExecution,
  AutoRemediationSuggestion,
  AutoRemediationDecision,
  IncidentVideoCall,
  AlertVideoCall,
  DataAlert,
]) {
  table(modelType);
}

function incidentLink(number) {
  return `${dashboard}/incidents/${ID.incident(number)}`;
}

function alertLink(number) {
  return `${dashboard}/alerts/${ID.alert(number)}`;
}

function monitorLink(record) {
  return `${dashboard}/monitors/${record._id}`;
}

/*
 * ---------------------------------------------------------------------------
 * Incidents
 * ---------------------------------------------------------------------------
 */
const INCIDENT_EPISODE_NUMBER = 12;
const ALERT_EPISODE_NUMBER = 7;
/*
 * The episodes incident #1038 and alert #305 joined after #12 and #7. A
 * record can be in several episodes, and its own incidentEpisodeId /
 * alertEpisodeId names only the latest (IncidentEpisodeMemberService keeps
 * it so), so these two point at the later ones. Episodes #12 and #7 still
 * list them: an episode's members are its membership rows. Only the link and
 * the membership row are modelled, not the later episodes themselves.
 */
const LATER_INCIDENT_EPISODE_NUMBER = 13;
const LATER_ALERT_EPISODE_NUMBER = 8;

// ?fail=resend: why the first delivery failed, and why the retry is refused.
const RESEND_FAILURE_STATUS_MESSAGE =
  "The email provider rejected the batch: 421 too many connections. Retry sends it only to the subscribers who were not sent it yet.";
const RESEND_FAILURE_MESSAGE =
  "Notifications cannot be resent while the email provider is rate limiting this project.";

// ?fail=publish: Publish Now's write of #58's publish time is refused.
const PUBLISH_FAILURE_MESSAGE =
  "This maintenance event could not be updated. Please try again.";

function stateChangeFeed(kind, number, state, when, byUser) {
  const emoji = state.isResolvedState ? "✅" : "🟡";
  const noun = kind === "incident" ? "Incident" : "Alert";
  const link = kind === "incident" ? incidentLink(number) : alertLink(number);
  return {
    feedInfoInMarkdown: `${emoji} Changed **[${noun} #${number}](${link}) State** to **${state.name}**`,
    displayColor: state.color,
    postedAt: when,
    createdAt: when,
    user: byUser,
  };
}

/*
 * Adds an incident, its state timeline and a baseline feed. `ackAt` and
 * `resolvedAt` are optional; the current state follows the last one given.
 */
/*
 * Who or what made a row of a state timeline, as the server keeps it
 * (Common/Types/Database/RecordActor): the person, or OneUptime itself.
 */
function madeBy(user) {
  return {
    createdByUser: user,
    createdByUserId: user?.id,
    createdByActorType: user ? RecordActorType.User : RecordActorType.System,
  };
}

function defineIncident(spec) {
  const incidentId = new ObjectID(ID.incident(spec.number));
  const currentState = spec.resolvedAt
    ? incidentStates.resolved
    : spec.ackAt
      ? incidentStates.acknowledged
      : incidentStates.created;

  // ?numbers= numbers the incident under test; every other one is #N.
  const numbering = spec.numbering || {
    number: spec.number,
    numberWithPrefix: `#${spec.number}`,
  };
  const record = {
    _id: ID.incident(spec.number),
    title: spec.title,
    description: spec.description,
    incidentNumber: numbering.number,
    incidentNumberWithPrefix: numbering.numberWithPrefix,
    declaredAt: spec.createdAt,
    createdAt: spec.createdAt,
    impactStartedAt: spec.impactStartedAt || spec.createdAt,
    ...(spec.firstPagedAt ? { firstPagedAt: spec.firstPagedAt } : {}),
    incidentSeverity: spec.severity,
    incidentSeverityId: spec.severity.id,
    currentIncidentState: currentState,
    currentIncidentStateId: currentState.id,
    labels: spec.labels || [labels.checkout, labels.production],
    monitors: spec.monitors || [],
    services: spec.services || [],
    // Only ?resources=many attaches these, so every other record keeps its shape.
    ...(spec.hosts ? { hosts: spec.hosts } : {}),
    ...(spec.kubernetesClusters
      ? { kubernetesClusters: spec.kubernetesClusters }
      : {}),
    ...(spec.serviceLevelObjectives
      ? { serviceLevelObjectives: spec.serviceLevelObjectives }
      : {}),
    onCallDutyPolicies: spec.onCallDutyPolicies || [policies.checkout],
    ...(spec.changeMonitorStatusTo
      ? {
          changeMonitorStatusTo: spec.changeMonitorStatusTo,
          changeMonitorStatusToId: spec.changeMonitorStatusTo.id,
        }
      : {}),
    createdByProbe: spec.createdByUser ? undefined : probe,
    createdByProbeId: spec.createdByUser ? undefined : probe.id,
    createdByUser: spec.createdByUser,
    createdByUserId: spec.createdByUser?.id,
    isCreatedAutomatically: !spec.createdByUser,
    subscriberNotificationStatusOnIncidentCreated: spec.notificationFailed
      ? StatusPageSubscriberNotificationStatus.Failed
      : StatusPageSubscriberNotificationStatus.Success,
    subscriberNotificationStatusMessage: spec.notificationFailed
      ? RESEND_FAILURE_STATUS_MESSAGE
      : "Notified 1,284 status page subscribers.",
    // ?private=1 makes #1042 private, which also hides it from status pages.
    isPrivate: isPrivateMode && spec.number === 1042,
    isVisibleOnStatusPage: !(isPrivateMode && spec.number === 1042),
    rootCause: spec.rootCause,
    ...(spec.evaluationDetails
      ? { evaluationDetails: spec.evaluationDetails }
      : {}),
    remediationNotes: spec.remediationNotes,
    incidentEpisode: spec.episode,
    incidentEpisodeId: spec.episode?.id,
    customFields: {},
  };
  table(Incident).push(record);

  const timeline = [
    [incidentStates.created, spec.createdAt, undefined],
    [incidentStates.acknowledged, spec.ackAt, spec.ackBy],
    [incidentStates.resolved, spec.resolvedAt, spec.resolvedBy],
  ].filter(([, when]) => Boolean(when));
  timeline.forEach(([state, when, byUser], index) => {
    const next = timeline[index + 1];
    insert(IncidentStateTimeline, {
      incidentId,
      incidentStateId: state.id,
      incidentState: state,
      startsAt: when,
      endsAt: next ? next[1] : undefined,
      createdAt: when,
      ...madeBy(byUser),
    });
  });

  let created = `#### 🚨 Incident #${spec.number} Created:\n\n**${spec.title}**:\n\n${spec.description}\n\n🔴 **Incident State**: Created \n\n⚠️ **Severity**: ${spec.severity.name} \n\n`;
  if ((spec.monitors || []).length > 0) {
    created += "🌎 **Resources Affected**:\n";
    for (const item of spec.monitors) {
      created += `- [${item.name}](${monitorLink(item)})\n`;
    }
    created += "\n\n";
  }
  insert(IncidentFeed, {
    incidentId,
    incidentFeedEventType: IncidentFeedEventType.IncidentCreated,
    feedInfoInMarkdown: created,
    displayColor: new Color("#ef4444"),
    postedAt: spec.createdAt,
    createdAt: spec.createdAt,
  });
  if (spec.ackAt) {
    insert(IncidentFeed, {
      incidentId,
      incidentFeedEventType: IncidentFeedEventType.IncidentStateChanged,
      ...stateChangeFeed(
        "incident",
        spec.number,
        incidentStates.acknowledged,
        spec.ackAt,
        spec.ackBy,
      ),
    });
  }
  if (spec.resolvedAt) {
    insert(IncidentFeed, {
      incidentId,
      incidentFeedEventType: IncidentFeedEventType.IncidentStateChanged,
      ...stateChangeFeed(
        "incident",
        spec.number,
        incidentStates.resolved,
        spec.resolvedAt,
        spec.resolvedBy,
      ),
    });
  }
  return { id: incidentId, record };
}

const incidentEpisodeRecord = make(IncidentEpisode, {
  _id: ID.incidentEpisode(INCIDENT_EPISODE_NUMBER),
  title: "Checkout degradation — Sep 14",
});
const laterIncidentEpisodeRecord = make(IncidentEpisode, {
  _id: ID.incidentEpisode(LATER_INCIDENT_EPISODE_NUMBER),
  title: "Cart service errors — Sep 14",
});

const PRIOR_INCIDENT_ROOT_CAUSE =
  "The orders database connection pool was exhausted, so checkout requests queued for a connection.";

// Linked prior incidents (#1017, #1029, #1036): resolved, same project.
defineIncident({
  number: 1017,
  title: "Checkout API p95 latency above 2s",
  description:
    "p95 latency for POST /api/checkout stayed above 2s for 5 consecutive checks.",
  severity: incidentSeverities.sev2,
  createdAt: new Date("2026-08-03T14:22:00.000Z"),
  ackAt: new Date("2026-08-03T14:26:00.000Z"),
  ackBy: people.sam,
  resolvedAt: new Date("2026-08-03T15:00:00.000Z"),
  resolvedBy: people.maya,
  monitors: [monitors.checkoutLatency],
  services: [services.checkout],
  rootCause: `${PRIOR_INCIDENT_ROOT_CAUSE} A batch export held 30 of 40 connections.`,
});
defineIncident({
  number: 1029,
  title: "Checkout requests timing out on orders-db",
  description:
    "Checkout returned 504 for 4% of requests while waiting on orders-db.",
  severity: incidentSeverities.sev2,
  createdAt: new Date("2026-08-21T19:05:00.000Z"),
  ackAt: new Date("2026-08-21T19:09:00.000Z"),
  ackBy: people.alex,
  resolvedAt: new Date("2026-08-21T19:56:00.000Z"),
  resolvedBy: people.alex,
  monitors: [monitors.checkoutLatency, monitors.ordersPool],
  services: [services.checkout, services.orders],
  rootCause: `${PRIOR_INCIDENT_ROOT_CAUSE} A migration left long-running transactions open.`,
});
defineIncident({
  number: 1036,
  title: "Checkout API p95 latency above 2s",
  description:
    "p95 latency for POST /api/checkout stayed above 2s for 3 consecutive checks.",
  severity: incidentSeverities.sev3,
  createdAt: new Date("2026-09-02T17:48:00.000Z"),
  ackAt: new Date("2026-09-02T17:50:00.000Z"),
  ackBy: people.sam,
  resolvedAt: new Date("2026-09-02T18:12:00.000Z"),
  resolvedBy: people.sam,
  monitors: [monitors.checkoutLatency],
  services: [services.checkout],
  rootCause: `${PRIOR_INCIDENT_ROOT_CAUSE} Pool size had been left at 15 after a load test.`,
});

// Incident episode #12 members.
defineIncident({
  number: 1038,
  title: "Cart service 5xx rate above 2%",
  description: "cart-api returned 5xx for 2.6% of requests over 5 minutes.",
  severity: incidentSeverities.sev3,
  createdAt: at("17:56"),
  ackAt: at("18:03"),
  ackBy: people.sam,
  resolvedAt: at("18:10"),
  resolvedBy: people.sam,
  services: [services.checkout],
  // Also in episode #13, which it joined later: see LATER_INCIDENT_EPISODE_NUMBER.
  episode: laterIncidentEpisodeRecord,
});
defineIncident({
  number: 1040,
  title: "Orders DB connection pool saturated",
  description:
    "db.client.connections.usage for checkout-api reached its configured maximum of 10.",
  severity: incidentSeverities.sev2,
  createdAt: at("17:58"),
  ackAt: at("18:04"),
  ackBy: people.sam,
  resolvedAt: isResolved ? at("18:12") : undefined,
  resolvedBy: people.maya,
  monitors: [monitors.ordersPool],
  services: [services.orders],
  episode: incidentEpisodeRecord,
});
defineIncident({
  number: 1041,
  title: "Checkout synthetic check failing in eu-west-1",
  description:
    "The synthetic checkout journey timed out at the payment step from the eu-west-1 probe.",
  severity: incidentSeverities.sev2,
  createdAt: at("18:00"),
  ackAt: at("18:04"),
  ackBy: people.jordan,
  resolvedAt: isResolved ? at("18:13") : undefined,
  resolvedBy: people.jordan,
  services: [services.checkout],
  episode: incidentEpisodeRecord,
});

/*
 * ---------------------------------------------------------------------------
 * Evaluation details (?evaluation=)
 * ---------------------------------------------------------------------------
 * What MonitorEvaluationDetailsBuilder stores on an incident or alert a
 * monitor opened, already redacted, as its jsonb column reads back: the
 * evaluation time as ISO text.
 */
const MASKED = "[REDACTED]";

function incidentEvaluationDetails() {
  if (evaluationMode === "none") {
    return undefined;
  }

  const base = {
    version: 1,
    monitorType: "API",
    evaluatedAt: at("18:01").toISOString(),
    probeName: "eu-west-1 probe",
    criteriaId: "criteria-checkout-slow",
    criteriaName: "Checkout is slow",
    filterCondition: "All",
    request: {
      method: "POST",
      url: `https://api.acme-commerce.example/api/checkout/health?region=eu&api_key=${MASKED}`,
    },
    response: { statusCode: 200, responseTimeInMs: 2412, isOnline: true },
  };

  const slow = {
    checkOn: "Response Time (in ms)",
    filterType: "Greater Than",
    value: 2000,
    met: true,
    message:
      "All values of Response Time (in ms) over the last 5 minutes ranged from 2,180 ms to 2,412 ms across all 3 readings, above the 2000 threshold.",
    actual: "2412 ms",
    actualNumber: 2412,
    actualUnit: "ms",
    windowMinutes: 5,
    windowType: "All Values",
  };

  const degraded = {
    checkOn: "Response Body",
    filterType: "Contains",
    value: "degraded",
    met: true,
    message: "Response body contains degraded.",
    field: "dependencies[0].status",
    excerpt: {
      before: `{"service":"checkout-api","owner":"${MASKED}","dependencies":[{"name":"orders-db","status":"`,
      match: "degraded",
      after: `","pool":{"inUse":10,"max":10,"waiting":37}},{"name":"payments","status":"ok"}],"session":${MASKED}}`,
      isCutAtStart: false,
      isCutAtEnd: true,
    },
  };

  /*
   * The check could not connect: the most common reason a monitor opens an
   * incident. Is Online False matched, and the probe said why.
   */
  if (evaluationMode === "offline") {
    return {
      version: 1,
      monitorType: "Website",
      evaluatedAt: at("18:01").toISOString(),
      probeName: "eu-west-1 probe",
      criteriaId: "criteria-checkout-offline",
      criteriaName: "Checkout is offline",
      filterCondition: "Any",
      request: { url: "https://shop.acme-commerce.example/checkout" },
      response: {
        responseTimeInMs: 10004,
        isOnline: false,
        isTimeout: true,
        failureCause:
          "Request timed out after 10 seconds: no response from shop.acme-commerce.example:443.",
      },
      filters: [
        {
          checkOn: "Is Online",
          filterType: "False",
          met: true,
          message: "Monitor reported offline status at 14/09/2026 18:01:04.",
          actual: "false",
        },
        {
          checkOn: "Response Status Code",
          filterType: "Greater Than",
          value: 499,
          met: false,
          message:
            "Response Status Code was not reported, so the condition could not be checked.",
        },
      ],
    };
  }

  /*
   * A Logs monitor: no request, no response, and nothing the section reads
   * from a body - the filter's own sentence says what it found.
   */
  if (evaluationMode === "logs") {
    return {
      version: 1,
      monitorType: "Logs",
      evaluatedAt: at("18:01").toISOString(),
      criteriaId: "criteria-checkout-errors",
      criteriaName: "Checkout logs errors",
      filterCondition: "All",
      filters: [
        {
          checkOn: "Log Count",
          filterType: "Greater Than",
          value: 100,
          met: true,
          message:
            "Log Count was 412 in the last 5 minutes, above the 100 threshold.",
        },
      ],
    };
  }

  if (evaluationMode === "off") {
    return {
      ...base,
      areResponseExcerptsOff: true,
      filters: [
        slow,
        {
          checkOn: "Response Body",
          filterType: "Contains",
          value: "degraded",
          met: true,
          message: "Response body contains degraded.",
          excerptOmission: "response-excerpts-off",
        },
      ],
    };
  }

  if (evaluationMode === "many") {
    return {
      ...base,
      criteriaName: "Checkout is degraded",
      filterCondition: "Any",
      filters: [
        {
          checkOn: "Response Status Code",
          filterType: "Greater Than",
          value: 499,
          met: false,
          message:
            "Response Status Code was 200 (expected to be greater than 499).",
        },
        slow,
        {
          checkOn: "JavaScript Expression",
          filterType: "Evaluates To True",
          value:
            "{{responseBody.dependencies[0].pool.inUse}} >= {{responseBody.dependencies[0].pool.max}} && '{{responseHeaders.set-cookie}}' !== ''",
          met: true,
          message:
            "JavaScript Expression - {{responseBody.dependencies[0].pool.inUse}} >= {{responseBody.dependencies[0].pool.max}} && '{{responseHeaders.set-cookie}}' !== '' - evaluated to true. Values: responseBody.dependencies[0].pool.inUse = 10, responseBody.dependencies[0].pool.max = 10, responseHeaders.set-cookie = [REDACTED].",
          actual: "true",
          fieldValues: [
            { path: "responseBody.dependencies[0].pool.inUse", value: "10" },
            { path: "responseBody.dependencies[0].pool.max", value: "10" },
            {
              path: "responseHeaders.set-cookie",
              value: MASKED,
              isRedacted: true,
            },
            {
              path: "responseBody.dependencies[0].pool.queue",
              isMissing: true,
            },
          ],
        },
        {
          checkOn: "Response Header Value",
          filterType: "Contains",
          value: "miss",
          met: true,
          message: "A response header has the value miss.",
          field: "x-cache",
          actual: "MISS",
        },
      ],
    };
  }

  if (evaluationMode === "long") {
    return {
      ...base,
      criteriaName:
        "Checkout health endpoint reports a degraded dependency for the EU storefront during evening peak",
      stepNumber: 2,
      stepCount: 3,
      request: {
        method: "POST",
        url: `https://api.acme-commerce.example/api/v2/storefronts/eu-central/checkout/health/dependencies/orders-database-primary-replica-set?region=eu-central-1&include=pool,replication,locks,slow-queries&api_key=${MASKED}&trace=${"a1b2c3".repeat(8)}`,
      },
      response: {
        statusCode: 200,
        responseTimeInMs: 2412,
        isOnline: true,
        failureCause:
          "The response arrived after 2,412 ms; the first byte took 2,390 ms while orders-db waited for a free connection in its pool.",
      },
      filters: [
        {
          ...degraded,
          field:
            'storefronts["eu-central"].checkout.dependencies[0].replicaSet.members[2].health.connectionPool.status',
          excerpt: {
            before: `"members":[{"host":"orders-db-0.eu-central.internal","role":"primary"},{"host":"orders-db-1.eu-central.internal","role":"replica","health":{"connectionPool":{"inUse":40,"max":40,"status":"`,
            match: "degraded",
            after: `","waiting":137,"oldestWaitMs":2390,"token":${MASKED},"note":"pool exhausted since 17:52 after release 2026.09.14-2 started with DB_POOL_MAX=10"}}}]`,
            isCutAtStart: true,
            isCutAtEnd: true,
          },
          message: "Response body contains degraded.",
        },
        slow,
      ],
    };
  }

  return { ...base, filters: [slow, degraded] };
}

function alertEvaluationDetails() {
  if (evaluationMode === "none") {
    return undefined;
  }

  return {
    version: 1,
    monitorType: "API",
    evaluatedAt: at("18:06").toISOString(),
    probeName: "eu-west-1 probe",
    criteriaId: "criteria-webhook-errors",
    criteriaName: "Webhook returns server errors",
    filterCondition: "All",
    request: {
      method: "POST",
      url: "https://payments.acme-commerce.example/webhooks/provider/health",
    },
    response: { statusCode: 502, responseTimeInMs: 318, isOnline: true },
    ...(evaluationMode === "off" ? { areResponseExcerptsOff: true } : {}),
    filters: [
      {
        checkOn: "Response Status Code",
        filterType: "Greater Than",
        value: 499,
        met: true,
        message: "Response Status Code was 502, above the 499 threshold.",
        actual: "502",
      },
      evaluationMode === "off"
        ? {
            checkOn: "Response Body",
            filterType: "Contains",
            value: "ledger-api",
            met: true,
            message: "Response body contains ledger-api.",
            excerptOmission: "response-excerpts-off",
          }
        : {
            checkOn: "Response Body",
            filterType: "Contains",
            value: "ledger-api",
            met: true,
            message: "Response body contains ledger-api.",
            field: "error.upstream",
            excerpt: {
              before: '{"error":{"code":502,"upstream":"',
              match: "ledger-api",
              after: '","detail":"upstream timed out after 1000 ms"}}',
              isCutAtStart: false,
              isCutAtEnd: false,
            },
          },
    ],
  };
}

// The incident under test.
const INCIDENT_NUMBER = 1042;
/*
 * ?what=: the description and root cause the What happened card shows.
 * By default the description the monitor's template wrote, and a root cause
 * once the incident is resolved.
 */
const MAIN_INCIDENT_DESCRIPTION =
  whatMode === "empty"
    ? undefined
    : whatMode === "long"
      ? "The API monitor for POST /api/checkout reported p95 latency of 2.4s for 3 consecutive checks from the eu-west-1 probe, and the synthetic checkout journey began timing out a minute later.\n\nWhat customers saw:\n\n- Checkout spun for up to 30 seconds before the payment step loaded.\n- About 4% of orders were abandoned at the payment step between 17:58 and 18:12.\n- Order confirmation emails were delayed by up to 6 minutes.\n\nSupport received 41 tickets about slow checkout in the same window, most of them from the EU storefront."
      : "The API monitor for POST /api/checkout reported p95 latency of 2.4s for 3 consecutive checks from the eu-west-1 probe.";
/*
 * The root cause the monitor wrote when it declared #1042, as
 * MonitorCriteriaEvaluator writes one for an API monitor's criteria: its
 * name, each filter's sentence, the request and what came back.
 */
const MONITOR_WRITTEN_ROOT_CAUSE = [
  "**Created because the following criteria was met**:",
  "",
  "**Criteria Name**: Checkout is slow",
  "",
  "**Filter Conditions Met**: All filters met.",
  "- All values of Response Time (in ms) over the last 5 minutes ranged from 2,180 ms to 2,412 ms across all 3 readings, above the 2000 threshold.",
  "- Response body contains degraded.",
  "",
  "**Request Details**",
  "- Destination: https://api.acme-commerce.example/api/checkout/health?region=eu&api_key=[REDACTED]",
  "- Request Method: POST",
  "",
  "**Response Snapshot**",
  "- Response Status Code: 200",
  "- Response Time: 2412 ms",
].join("\n");
const MAIN_INCIDENT_ROOT_CAUSE =
  whatMode === "empty"
    ? undefined
    : whatMode === "monitor"
      ? MONITOR_WRITTEN_ROOT_CAUSE
      : whatMode === "long"
        ? "Release 2026.09.14-2 of checkout-api started at 17:52 with `DB_POOL_MAX=10` instead of 40: the value came from a staging override that the release pipeline copied into the production manifest.\n\nUnder the evening load, checkout requests queued for a connection to orders-db and p95 latency passed 2s. The same pool exhaustion caused #1017, #1029 and #1036.\n\nContributing factors:\n\n1. The release check compares image tags, not environment values.\n2. The pool size alert fires only at 100% use, after requests already wait.\n3. Rolling back took 12 minutes because the previous image had been pruned."
        : isResolved
          ? "checkout-api 2026.09.14-2 started with DB_POOL_MAX=10 (was 40). Rolled back at 18:10."
          : undefined;
const mainIncident = defineIncident({
  number: INCIDENT_NUMBER,
  numbering: numberedAs("incident", INCIDENT_NUMBER),
  title: isSentenceTitle
    ? "Checkout API p95 latency above 2s for EU customers after release 2026.09.14-2 started with a smaller database connection pool"
    : "Checkout API p95 latency above 2s",
  description: MAIN_INCIDENT_DESCRIPTION,
  changeMonitorStatusTo: monitorStatus.degraded,
  labels: labelsUnderTest(labels.checkout, labels.production),
  severity: incidentSeverities.sev2,
  createdAt: at("18:01"),
  impactStartedAt: at("17:58"),
  firstPagedAt: pagedMode === "paged" ? at("18:02") : undefined,
  ackAt: isAcknowledged ? at("18:04") : undefined,
  ackBy: people.sam,
  resolvedAt: isResolved ? at("18:12") : undefined,
  resolvedBy: people.maya,
  ...incidentResources(),
  episode: incidentEpisodeRecord,
  notificationFailed: failures.has("resend"),
  rootCause: MAIN_INCIDENT_ROOT_CAUSE,
  evaluationDetails: incidentEvaluationDetails(),
});
/*
 * The feed's entries say what the server writes into a feed: a run's start
 * as rust/crates/ou-domain-incidents/src/paging_feed/run_text.rs writes it,
 * a note as rust/crates/ou-model-hooks/src/note_entries.rs does. The docs'
 * quickstart shows this feed (App/FeatureSet/Docs/Screens).
 */
const checkoutPolicy = `[${policies.checkout.name}](${dashboard}/on-call-duty/policies/${policies.checkout._id})`;
insert(IncidentFeed, {
  incidentId: mainIncident.id,
  incidentFeedEventType: IncidentFeedEventType.OnCallPolicy,
  feedInfoInMarkdown: `On-call policy **${checkoutPolicy}** started paging.`,
  displayColor: new Color("#6366f1"),
  postedAt: at("18:01", 10),
  createdAt: at("18:01", 10),
});
if (feedMode === "oncall-run") {
  const sam = `[${people.sam.name.toString()}](${dashboard}/users/${people.sam._id})`;
  const runStep = (seconds, markdown, color) => {
    insert(IncidentFeed, {
      incidentId: mainIncident.id,
      incidentFeedEventType: IncidentFeedEventType.OnCallPolicy,
      feedInfoInMarkdown: markdown,
      displayColor: new Color(color),
      postedAt: at("18:01", seconds),
      createdAt: at("18:01", seconds),
    });
  };
  /*
   * A level as the Escalate dialog names it - "First responders (Level 1
   * of 3)" - with the schedule in the same brackets.
   *
   * The page's entry is written as its notifications are handed to their
   * senders, before any provider answers: it says the page is under way.
   * The email that could not be sent is the entry after it, a second later
   * - not the feed taking back a page it said had reached Sam (#13776).
   */
  runStep(
    25,
    `On-call policy **${checkoutPolicy}** is paging **${sam}** via SMS, push notification and email at **First responders** (Level 1 of 3, schedule **EU days**).`,
    "#22c55e",
  );
  runStep(
    26,
    `On-call policy **${checkoutPolicy}** could not page **${sam}** via email at **First responders** (Level 1 of 3, schedule **EU days**).`,
    "#ef4444",
  );
  runStep(
    35,
    `On-call policy **${checkoutPolicy}** paged nobody at **Platform leads** (Level 2 of 3): nobody was on call in schedule **EU nights**.`,
    "#f59e0b",
  );
  runStep(
    50,
    `**${sam}** acknowledged the page from on-call policy **${checkoutPolicy}** at **First responders** (Level 1 of 3, schedule **EU days**) via SMS.`,
    "#22c55e",
  );
}
if (feedMode === "owners-told") {
  const ownersTold = (time, color, headline, details) => {
    insert(IncidentFeed, {
      incidentId: mainIncident.id,
      incidentFeedEventType: IncidentFeedEventType.OwnerNotificationSent,
      feedInfoInMarkdown: headline,
      moreInformationInMarkdown: details,
      displayColor: new Color(color),
      postedAt: at(time),
      createdAt: at(time),
    });
  };
  ownersTold(
    "18:02",
    "#ffbf53",
    "Owners were notified that this incident was created.",
    `- ${people.maya.name.toString()}\n\nNot notified again, as the on-call page reached them: ${people.sam.name.toString()}.\n\nNot notified, as this notification is off in their settings: ${people.alex.name.toString()}, ${people.jordan.name.toString()}.\n`,
  );
  ownersTold(
    "18:06",
    "#3b82f6",
    "No owners were notified that this incident is now **Acknowledged**, as this notification is off in their settings.",
    `Not notified, as this notification is off in their settings: ${people.alex.name.toString()}, ${people.jordan.name.toString()}, ${people.maya.name.toString()}, ${people.sam.name.toString()}.\n`,
  );
}
insert(IncidentFeed, {
  incidentId: mainIncident.id,
  incidentFeedEventType: IncidentFeedEventType.IncidentMemberAdded,
  // Maya declared it and took the role herself (IncidentRoleFeedText).
  feedInfoInMarkdown: `👤 Took the **${roles.commander.name}** role on [Incident #${INCIDENT_NUMBER}](${incidentLink(INCIDENT_NUMBER)}).`,
  displayColor: new Color("#6366f1"),
  postedAt: at("18:05"),
  createdAt: at("18:05"),
  user: people.maya,
});
insert(IncidentFeed, {
  incidentId: mainIncident.id,
  incidentFeedEventType: IncidentFeedEventType.PrivateNote,
  feedInfoInMarkdown: [
    `📄 posted **private note** for this [Incident #${INCIDENT_NUMBER}](${incidentLink(INCIDENT_NUMBER)}):`,
    "",
    "Rolling checkout-api back to 2026.09.14-1 to restore `DB_POOL_MAX=40`. Watching p95 on the checkout dashboard.",
  ].join("\n"),
  displayColor: new Color("#64748b"),
  postedAt: at("18:09"),
  createdAt: at("18:09"),
  user: people.maya,
});
/*
 * Links and quotes in a note (?feed=links-and-quotes): a private note saved
 * from a Slack message, written as IncidentInternalNoteService writes its
 * feed entry. The quote and the "📎" file link are what ChatMessageMarkdown
 * makes of the message; the attachment link is FileAttachmentMarkdownUtil's
 * (the download route, project id first). The spec opens each link and
 * reads how the quote and the callout are drawn.
 */
const SLACK_FILE_URL =
  "https://acme.slack.com/files/U0123ABCD/F0123ABCD/image.png";
const NOTE_ATTACHMENT_PATH = `/api/incident-internal-note/attachment/${PROJECT_ID}/${uuid("91000000", 1)}/${uuid("92000000", 1)}`;
if (feedMode === "links-and-quotes") {
  insert(IncidentFeed, {
    incidentId: mainIncident.id,
    incidentFeedEventType: IncidentFeedEventType.PrivateNote,
    feedInfoInMarkdown: [
      `📄 posted **private note** for this [Incident #${INCIDENT_NUMBER}](${incidentLink(INCIDENT_NUMBER)}):`,
      "",
      "> They said the payment provider is degraded in eu-west.",
      "",
      `📎 [image.png](${SLACK_FILE_URL})`,
      "",
      "> [!WARNING]",
      "> **Do not restart the primary.** Fail over to the replica first.",
      "",
      `Same as [Incident #1036](${window.location.origin}${incidentLink(1036)}); see the [failover runbook](/docs/incidents/notes-owners-and-feed).`,
      "",
      "**Attachments:**",
      `- [runbook.pdf](${NOTE_ATTACHMENT_PATH})`,
    ].join("\n"),
    displayColor: new Color("#64748b"),
    postedAt: at("18:12"),
    createdAt: at("18:12"),
    user: people.sam,
  });
}
// ?commander=none: nobody holds Incident Commander on #1042.
if (commanderMode !== "none") {
  insert(IncidentMember, {
    incidentId: mainIncident.id,
    userId: people.maya.id,
    user: people.maya,
    incidentRoleId: roles.commander.id,
    incidentRole: roles.commander,
    createdAt: at("18:05"),
  });
}
insert(IncidentMember, {
  incidentId: mainIncident.id,
  userId: people.jordan.id,
  user: people.jordan,
  incidentRoleId: roles.communications.id,
  incidentRole: roles.communications,
  createdAt: at("18:06"),
});

/*
 * ---------------------------------------------------------------------------
 * Alerts
 * ---------------------------------------------------------------------------
 */
const alertEpisodeRecord = make(AlertEpisode, {
  _id: ID.alertEpisode(ALERT_EPISODE_NUMBER),
  title: "Payment webhook failures — Sep 14",
});
const laterAlertEpisodeRecord = make(AlertEpisode, {
  _id: ID.alertEpisode(LATER_ALERT_EPISODE_NUMBER),
  title: "Payment latency — Sep 14",
});

function defineAlert(spec) {
  const alertId = new ObjectID(ID.alert(spec.number));
  const currentState = spec.resolvedAt
    ? alertStates.resolved
    : spec.ackAt
      ? alertStates.acknowledged
      : alertStates.created;
  // ?numbers= numbers the alert under test; every other one is #N.
  const numbering = spec.numbering || {
    number: spec.number,
    numberWithPrefix: `#${spec.number}`,
  };
  const record = {
    _id: ID.alert(spec.number),
    title: spec.title,
    description: spec.description,
    alertNumber: numbering.number,
    alertNumberWithPrefix: numbering.numberWithPrefix,
    createdAt: spec.createdAt,
    ...(spec.firstPagedAt ? { firstPagedAt: spec.firstPagedAt } : {}),
    alertSeverity: spec.severity,
    alertSeverityId: spec.severity.id,
    currentAlertState: currentState,
    currentAlertStateId: currentState.id,
    monitor: spec.monitor,
    monitorId: spec.monitor?.id,
    services: spec.services || [],
    labels: spec.labels || [labels.payments, labels.production],
    onCallDutyPolicies: [policies.payments],
    createdByProbe: probe,
    createdByProbeId: probe.id,
    isCreatedAutomatically: true,
    isPrivate: false,
    alertEpisode: spec.episode,
    alertEpisodeId: spec.episode?.id,
    rootCause: spec.rootCause,
    ...(spec.evaluationDetails
      ? { evaluationDetails: spec.evaluationDetails }
      : {}),
    customFields: {},
  };
  table(Alert).push(record);

  const timeline = [
    [alertStates.created, spec.createdAt, undefined],
    [alertStates.acknowledged, spec.ackAt, spec.ackBy],
    [alertStates.resolved, spec.resolvedAt, spec.resolvedBy],
  ].filter(([, when]) => Boolean(when));
  timeline.forEach(([state, when, byUser], index) => {
    const next = timeline[index + 1];
    insert(AlertStateTimeline, {
      alertId,
      alertStateId: state.id,
      alertState: state,
      startsAt: when,
      endsAt: next ? next[1] : undefined,
      createdAt: when,
      ...madeBy(byUser),
    });
  });

  insert(AlertFeed, {
    alertId,
    alertFeedEventType: AlertFeedEventType.AlertCreated,
    feedInfoInMarkdown: `#### 🔔 Alert #${spec.number} Created:\n\n**${spec.title}**:\n\n${spec.description}\n\n🔴 **Alert State**: Created \n\n⚠️ **Severity**: ${spec.severity.name} \n\n${spec.monitor ? `🌎 **Monitor**: [${spec.monitor.name}](${monitorLink(spec.monitor)})\n\n` : ""}`,
    displayColor: new Color("#ef4444"),
    postedAt: spec.createdAt,
    createdAt: spec.createdAt,
  });
  if (spec.episode) {
    insert(AlertFeed, {
      alertId,
      alertFeedEventType: AlertFeedEventType.AddedToEpisode,
      feedInfoInMarkdown: `🧩 Added to [Episode #${ALERT_EPISODE_NUMBER}](${dashboard}/alerts/episodes/${ID.alertEpisode(ALERT_EPISODE_NUMBER)}) by grouping rule **Payments webhook alerts**.`,
      displayColor: new Color("#6366f1"),
      postedAt: new Date(spec.createdAt.getTime() + 5000),
      createdAt: new Date(spec.createdAt.getTime() + 5000),
    });
  }
  if (spec.ackAt) {
    insert(AlertFeed, {
      alertId,
      alertFeedEventType: AlertFeedEventType.AlertStateChanged,
      ...stateChangeFeed(
        "alert",
        spec.number,
        alertStates.acknowledged,
        spec.ackAt,
        spec.ackBy,
      ),
    });
  }
  if (spec.resolvedAt) {
    insert(AlertFeed, {
      alertId,
      alertFeedEventType: AlertFeedEventType.AlertStateChanged,
      ...stateChangeFeed(
        "alert",
        spec.number,
        alertStates.resolved,
        spec.resolvedAt,
        spec.resolvedBy,
      ),
    });
  }
  return { id: alertId, record };
}

defineAlert({
  number: 298,
  title: "Payment webhook 5xx rate above 5%",
  description:
    "payments-webhooks returned 5xx for 6.1% of provider callbacks over 5 minutes.",
  severity: alertSeverities.high,
  createdAt: new Date("2026-08-29T11:14:00.000Z"),
  ackAt: new Date("2026-08-29T11:17:00.000Z"),
  ackBy: people.alex,
  resolvedAt: new Date("2026-08-29T11:41:00.000Z"),
  resolvedBy: people.alex,
  monitor: monitors.webhookErrors,
  services: [services.payments],
  rootCause: "ledger-api connection timeout was lowered to 1s.",
});

const ALERT_MEMBERS = [
  [305, "Payment webhook latency above 3s", alertSeverities.low, "17:40"],
  [307, "Payment webhook 5xx rate above 2%", alertSeverities.low, "17:52"],
  [
    309,
    "Refund callback queue backlog above 500",
    alertSeverities.low,
    "18:01",
  ],
  [
    310,
    "Payment provider callback retries above 50/min",
    alertSeverities.high,
    "18:03",
  ],
];
for (const [number, title, severity, createdAt] of ALERT_MEMBERS) {
  defineAlert({
    number,
    title,
    description: `${title} on payments-webhooks.`,
    severity,
    createdAt: at(createdAt),
    ackAt: at("18:08"),
    ackBy: people.alex,
    resolvedAt: isResolved ? at("18:15") : undefined,
    resolvedBy: people.alex,
    monitor: monitors.webhookErrors,
    services: [services.payments],
    // #305 is also in episode #8, which it joined later: see LATER_ALERT_EPISODE_NUMBER.
    episode: number === 305 ? laterAlertEpisodeRecord : alertEpisodeRecord,
  });
}

const ALERT_NUMBER = 311;
const ALERT_TITLE =
  titleMode === "long"
    ? "Payment webhook 5xx rate above 5% on the eu-west-1 checkout cluster"
    : isSentenceTitle
      ? "Payment webhook 5xx rate above 5% for card payments from the EU storefront while the payment provider retried its callbacks"
      : "Payment webhook 5xx rate above 5%";
const mainAlert = defineAlert({
  number: ALERT_NUMBER,
  numbering: numberedAs("alert", ALERT_NUMBER),
  title: ALERT_TITLE,
  description:
    "payments-webhooks returned 5xx for 7.8% of payment provider callbacks over the last 5 minutes.",
  labels: labelsUnderTest(labels.payments, labels.production),
  severity: alertSeverities.high,
  createdAt: at("18:06"),
  firstPagedAt: pagedMode === "paged" ? at("18:07") : undefined,
  ackAt: isAcknowledged ? at("18:08") : undefined,
  ackBy: people.alex,
  resolvedAt: isResolved ? at("18:15") : undefined,
  resolvedBy: people.alex,
  monitor: monitors.webhookErrors,
  services: [services.payments],
  episode: alertEpisodeRecord,
  evaluationDetails: alertEvaluationDetails(),
});

/*
 * ---------------------------------------------------------------------------
 * Data alerts (?data=table)
 * ---------------------------------------------------------------------------
 * What a data monitor's alert is about, and the alert it is a consequence
 * of, as Server/Utils/DataObservability/DataAlertCause records them, with
 * the relations the server's read joins in. Alert #310 is about the table
 * payments.provider_callbacks; #311, raised three minutes later on
 * payments.ledger_entries, which is built from it, is #310's consequence.
 * Two services write ledger_entries - payments-webhooks, 37 of its writes
 * failed - and payments-webhooks was deployed eight minutes before #311.
 *
 * ?fail=data-alert refuses the alert page's two data alert reads;
 * ?fail=data-writers fails the read of who writes #311's table (a server
 * error); and ?fail=data-changes refuses the read of the writers' changes
 * (ChangeEvent, kept in ClickHouse), as the server refuses it to a team
 * given Read Data Asset alone.
 */
const DATA_CAUSE_ALERT_NUMBER = 310;
const DATA_ALERT_REFUSAL = "You do not have permission to read data alerts.";

/*
 * A data alert's lineage, as DataAlertLineageReader answers it: with
 * ?data=table, #311's table payments.ledger_entries drawn with the table it
 * is built from, payments.provider_callbacks, the way up to its cause #310
 * picked out; on #310's page, the way down to #311. Both tables have their
 * alert open. Any other alert has nothing to draw. With &check=column,
 * #311's drawing comes with the columns its arrow carries and the column
 * its check reads, as for a check on one column. With &cause=pipeline,
 * #311's cause is the pipeline drawn on its arrow, not the table it comes
 * from: the arrow names it and says Cause.
 */
function dataAlertLineage(url) {
  const isCause = url.includes(`/alerts/${ID.alert(DATA_CAUSE_ALERT_NUMBER)}/`);
  const isConsequence = url.includes(`/alerts/${ID.alert(ALERT_NUMBER)}/`);

  if (dataMode !== "table" || (!isCause && !isConsequence)) {
    return {
      lineage: null,
      hasCause: false,
      isCauseDrawn: false,
      consequenceCount: 0,
      drawnConsequenceCount: 0,
      column: null,
    };
  }

  const column = isConsequence ? dataCheckColumn : null;
  const causePipeline = isConsequence ? dataCausePipeline : null;
  // Whether the page's alert is open, said with the drawing: its own table counts it then.
  const pageAlert = table(Alert).find((item) => {
    return (
      String(item._id) ===
      ID.alert(isCause ? DATA_CAUSE_ALERT_NUMBER : ALERT_NUMBER)
    );
  });
  const isAlertOpen =
    Boolean(pageAlert) &&
    String(pageAlert.currentAlertStateId) !== String(alertStates.resolved.id);

  const callbacks = `table:${ID.dataAsset(1)}`;
  const ledger = `table:${ID.dataAsset(2)}`;
  const feeds = `Feeds:${callbacks}>${ledger}`;
  const tableNode = (number, name, side, depth) => {
    return {
      id: `table:${ID.dataAsset(number)}`,
      kind: "Table",
      side,
      depth,
      name,
      dataAssetId: ID.dataAsset(number),
      database: "Payments warehouse",
      assetKind: "Table",
      freshness: "Fresh",
      lateBySeconds: 0,
      isDropped: false,
      openAlertCount: 1,
      hiddenUpstreamCount: 0,
      hiddenDownstreamCount: 0,
    };
  };

  return {
    lineage: {
      focusNodeId: isCause ? callbacks : ledger,
      depth: 3,
      nodes: isCause
        ? [
            tableNode(1, "payments.provider_callbacks", "Focus", 0),
            tableNode(2, "payments.ledger_entries", "Downstream", 1),
          ]
        : [
            tableNode(2, "payments.ledger_entries", "Focus", 0),
            tableNode(1, "payments.provider_callbacks", "Upstream", -1),
          ],
      edges: [
        {
          id: feeds,
          source: callbacks,
          target: ledger,
          kind: "Feeds",
          seenIn: ["Pipeline"],
          pipelines: causePipeline ? [causePipeline] : [],
          lastSeenAt: at("18:05").toISOString(),
          ...(column
            ? {
                columnMappings: [
                  {
                    upstreamColumn: "amount",
                    downstreamColumn: "amount_minor",
                  },
                  {
                    upstreamColumn: "callback_reference",
                    downstreamColumn: "provider_reference",
                  },
                ],
              }
            : {}),
        },
      ],
      hiddenDashboardCount: 0,
      isTruncated: false,
      highlight: {
        nodeIds: isCause ? [callbacks, ledger] : [ledger, callbacks],
        edgeIds: [feeds],
        causeNodeIds: isCause || causePipeline ? [] : [callbacks],
        consequenceNodeIds: isCause ? [ledger] : [],
        dataPipelineIds: causePipeline ? [causePipeline.dataPipelineId] : [],
        causeDataPipelineIds: causePipeline
          ? [causePipeline.dataPipelineId]
          : [],
      },
    },
    hasCause: !isCause,
    isCauseDrawn: !isCause,
    consequenceCount: isCause ? 1 : 0,
    drawnConsequenceCount: isCause ? 1 : 0,
    column,
    isAlertOpen,
  };
}
const DATA_WRITERS_FAILURE =
  "Who writes this table could not be read. Please try again.";
const DATA_CHANGES_REFUSAL =
  "You do not have permission to read change events.";
// The writers' changes, an analytics table: AnalyticsModelAPI answers them.
const dataChangeEvents = [];

// An alert as a data alert's read joins it in.
function dataAlertRelation(number) {
  const record = table(Alert).find((item) => {
    return String(item._id) === ID.alert(number);
  });
  return make(Alert, {
    _id: record._id,
    title: record.title,
    alertNumberWithPrefix: record.alertNumberWithPrefix,
    createdAt: record.createdAt,
  });
}

if (dataMode === "table") {
  const providerCallbacksId = new ObjectID(ID.dataAsset(1));
  const ledgerEntriesId = new ObjectID(ID.dataAsset(2));
  insert(DataAlert, {
    alertId: new ObjectID(ID.alert(DATA_CAUSE_ALERT_NUMBER)),
    alert: dataAlertRelation(DATA_CAUSE_ALERT_NUMBER),
    dataAssetId: providerCallbacksId,
    dataAsset: make(DataAsset, {
      _id: ID.dataAsset(1),
      assetKey: "payments.provider_callbacks",
      dataStoreName: "Payments warehouse",
    }),
    createdAt: at("18:03"),
  });
  insert(DataAlert, {
    alertId: new ObjectID(ID.alert(ALERT_NUMBER)),
    alert: dataAlertRelation(ALERT_NUMBER),
    causeAlertId: new ObjectID(ID.alert(DATA_CAUSE_ALERT_NUMBER)),
    causeAlert: dataAlertRelation(DATA_CAUSE_ALERT_NUMBER),
    dataAssetId: ledgerEntriesId,
    dataAsset: make(DataAsset, {
      _id: ID.dataAsset(2),
      assetKey: "payments.ledger_entries",
      dataStoreName: "Payments warehouse",
    }),
    createdAt: at("18:06"),
  });
  insert(DataAssetUsage, {
    dataAssetId: ledgerEntriesId,
    accessKind: DataAssetAccessKind.Write,
    serviceId: services.payments.id,
    serviceName: "payments-webhooks",
    callCount: 4120,
    errorCount: 37,
    lastSeenAt: at("18:05"),
  });
  insert(DataAssetUsage, {
    dataAssetId: ledgerEntriesId,
    accessKind: DataAssetAccessKind.Write,
    serviceId: services.checkout.id,
    serviceName: "checkout-api",
    callCount: 860,
    errorCount: 0,
    lastSeenAt: at("17:50"),
  });
  dataChangeEvents.push({
    _id: new ObjectID(rowId()),
    projectId: projectObjectId,
    time: at("17:58"),
    title: "Deployed payments-webhooks v2.14.0",
    eventType: "Deployment",
    primaryEntityId: services.payments.id,
  });
}

/*
 * ---------------------------------------------------------------------------
 * On-call runs, and the pages OneUptime AI holds (?hold=)
 * ---------------------------------------------------------------------------
 * Each record's on-call policy run (OnCallDutyPolicyExecutionLog). The AI
 * card of an incident or alert reads them for a page OneUptime AI holds
 * while it works (AiHoldNotice): the record's runs that wait, marked
 * Holding, the first to page first. By default every run paged straight
 * away. With ?hold=1 an on-call rule set to After OneUptime AI tries holds
 * the runs of incident #1042 and alert #311 for 30 minutes, the most a rule
 * may (AI_HOLD_TIME_MAX_IN_MINUTES), from when each was declared: they page
 * at 18:31 and 18:36 unless OneUptime AI resolves the record first.
 * Incident #1029's run was held once, until Alex Kim acknowledged the
 * incident: a hold that ended is not told.
 */
const AI_HOLD_MINUTES = 30;

// A run that paged straight away: done once someone acknowledged.
function pagedRun(createdAt) {
  return {
    createdAt,
    status: isAcknowledged
      ? OnCallDutyPolicyStatus.Completed
      : OnCallDutyPolicyStatus.Executing,
  };
}

/*
 * A run OneUptime AI holds: waiting, marked Holding, with the hold's end and
 * its waiting message (OnCallRulePagingHold).
 */
function heldRun(createdAt) {
  const pagingStartsAt = new Date(
    createdAt.getTime() + AI_HOLD_MINUTES * MINUTE,
  );
  return {
    createdAt,
    status: OnCallDutyPolicyStatus.Waiting,
    statusMessage: getOnCallPolicyRunWaitingMessage({
      pagingStartsAt,
      now: createdAt,
      isWaitingForWorkingHours: false,
      isWaitingForOneUptimeAI: true,
    }),
    pagingStartsAt,
    aiHoldOutcome: OnCallPolicyAiHoldOutcome.Holding,
  };
}

const mainIncidentRun = insert(OnCallDutyPolicyExecutionLog, {
  onCallDutyPolicyId: policies.checkout.id,
  onCallDutyPolicy: policies.checkout,
  triggeredByIncidentId: mainIncident.id,
  ...(isAiHoldMode ? heldRun(at("18:01")) : pagedRun(at("18:01"))),
});
const mainAlertRun = insert(OnCallDutyPolicyExecutionLog, {
  onCallDutyPolicyId: policies.payments.id,
  onCallDutyPolicy: policies.payments,
  triggeredByAlertId: mainAlert.id,
  ...(isAiHoldMode ? heldRun(at("18:06")) : pagedRun(at("18:06"))),
});
insert(OnCallDutyPolicyExecutionLog, {
  onCallDutyPolicyId: policies.checkout.id,
  onCallDutyPolicy: policies.checkout,
  triggeredByIncidentId: new ObjectID(ID.incident(1029)),
  createdAt: new Date("2026-08-21T19:05:00.000Z"),
  status: OnCallDutyPolicyStatus.Completed,
  pagingStartsAt: new Date("2026-08-21T19:35:00.000Z"),
  aiHoldOutcome: OnCallPolicyAiHoldOutcome.HandledByPerson,
});

/*
 * Page now (POST /ai-first-responder/page-now), as AiFirstResponder.pageNow
 * does it: the record's held runs start at once, their hold ended by Page
 * now and saying who pressed it, so the AI card's next read finds nothing
 * held. It names one of incidentId or alertId, of a record in this project.
 * ?fail=page-now refuses it.
 */
const PAGE_NOW_REFUSAL =
  "You need permission to page on-call policies to page now.";

function pageHeldRunsNow(body) {
  const incidentId = typeof body.incidentId === "string" ? body.incidentId : "";
  const alertId = typeof body.alertId === "string" ? body.alertId : "";

  if (Boolean(incidentId) === Boolean(alertId)) {
    throw fail(400, "Send one of incidentId or alertId.");
  }

  const recordId = incidentId || alertId;
  const isKnownRecord = table(incidentId ? Incident : Alert).some((record) => {
    return String(record._id) === recordId;
  });

  if (!isKnownRecord) {
    throw fail(
      400,
      `${incidentId ? "Incident" : "Alert"} not found (or you do not have access to it).`,
    );
  }

  const key = incidentId ? "triggeredByIncidentId" : "triggeredByAlertId";
  const heldRuns = table(OnCallDutyPolicyExecutionLog).filter((run) => {
    return (
      String(run[key]) === recordId &&
      run.status === OnCallDutyPolicyStatus.Waiting &&
      run.aiHoldOutcome === OnCallPolicyAiHoldOutcome.Holding
    );
  });

  for (const run of heldRuns) {
    run.status = OnCallDutyPolicyStatus.Started;
    run.pagingStartedEarlyReason = AiHoldHandOffReason.pageNow({
      userName: people.maya.name.toString(),
    });
    run.aiHoldOutcome = OnCallPolicyAiHoldOutcome.PageNowPressed;
  }

  return heldRuns.length;
}

/*
 * ---------------------------------------------------------------------------
 * Who was told (GET /who-was-told/<incident|alert>/<id>, #7075)
 * ---------------------------------------------------------------------------
 * Who OneUptime told about an incident or an alert, by what, and what
 * failed, for the overview's Who Was Told card - as WhoWasToldService reads
 * it: the record's on-call runs (above), their steps and the record's
 * notification logs, handed to the real buildWhoWasTold. Maya Chen may read
 * every row of them, so nothing is counted as hidden.
 *
 * Incident #1042, as its run tells it (?feed=oncall-run): Checkout primary
 * on-call paged Sam Rivera at First responders (Level 1, schedule EU days)
 * at 18:01:25, by SMS (delivered) and push - and with ?feed=oncall-run by
 * email too, which could not be sent, so his page's step keeps SMS and
 * push alone (notificationChannels, #13776) - and he acknowledged the page
 * when he acknowledged the incident, at 18:04 (?state=created: not yet);
 * Platform leads (Level 2) paged nobody at 18:01:35: nobody was on call in
 * schedule EU nights. The new incident was posted to #checkout-incidents in
 * Slack at 18:01:10, and its status pages' subscribers were told as the
 * incident keeps it: 1,284 of them (?fail=resend: the email provider
 * rejected the batch).
 * Alert #311: Payments on-call paged Alex Kim at Payments primary (Level 1)
 * at 18:06:20, by push and a phone call, and he acknowledged it at 18:08.
 *
 * A run OneUptime AI holds (?hold=1) has paged nobody yet, so it has no
 * steps and the card says why under Not paged; so does incident #1029's,
 * whose hold Alex Kim ended by acknowledging the incident. Every other
 * record answers its runs, if any, and nothing else; one that is no
 * record of the project is not found, as the server says it.
 * ?fail=who-was-told refuses the read.
 */
const WHO_WAS_TOLD_REFUSAL = "The notification logs could not be read.";
const WHO_WAS_TOLD_SUBSCRIBERS_NOTIFIED = 1284;

function whoWasToldTime(time, extraSeconds) {
  return at(time, extraSeconds).toISOString();
}

// What each run that paged did: its steps, and who acknowledged it.
const WHO_WAS_TOLD_PAGES = new Map([
  [
    String(mainIncidentRun._id),
    {
      acknowledgedAt: isAcknowledged ? whoWasToldTime("18:04") : undefined,
      acknowledgedByName: people.sam.name.toString(),
      steps: [
        {
          id: uuid("7a000000", 1),
          userId: people.sam.id.toString(),
          userName: people.sam.name.toString(),
          status: isAcknowledged
            ? OnCallDutyExecutionLogTimelineStatus.SuccessfullyAcknowledged
            : OnCallDutyExecutionLogTimelineStatus.NotificationSent,
          statusMessage: ON_CALL_PAGE_SENT_STATUS_MESSAGE,
          createdAt: whoWasToldTime("18:01", 25),
          ...(isAcknowledged
            ? { isAcknowledged: true, acknowledgedAt: whoWasToldTime("18:04") }
            : {}),
          levelOrder: 1,
          levelName: "First responders",
          scheduleName: "EU days",
          channels: [OnCallPageChannel.SMS, OnCallPageChannel.Push],
        },
        {
          id: uuid("7a000000", 2),
          status: OnCallDutyExecutionLogTimelineStatus.Skipped,
          statusMessage: NOBODY_ON_CALL_IN_SCHEDULE_TIMELINE_MESSAGE,
          createdAt: whoWasToldTime("18:01", 35),
          levelOrder: 2,
          levelName: "Platform leads",
          scheduleName: "EU nights",
          channels: [],
        },
      ],
    },
  ],
  [
    String(mainAlertRun._id),
    {
      acknowledgedAt: isAcknowledged ? whoWasToldTime("18:08") : undefined,
      acknowledgedByName: people.alex.name.toString(),
      steps: [
        {
          id: uuid("7a000000", 3),
          userId: people.alex.id.toString(),
          userName: people.alex.name.toString(),
          status: isAcknowledged
            ? OnCallDutyExecutionLogTimelineStatus.SuccessfullyAcknowledged
            : OnCallDutyExecutionLogTimelineStatus.NotificationSent,
          statusMessage: ON_CALL_PAGE_SENT_STATUS_MESSAGE,
          createdAt: whoWasToldTime("18:06", 20),
          ...(isAcknowledged
            ? { isAcknowledged: true, acknowledgedAt: whoWasToldTime("18:08") }
            : {}),
          levelOrder: 1,
          levelName: "Payments primary",
          channels: [OnCallPageChannel.Push, OnCallPageChannel.Call],
        },
      ],
    },
  ],
]);

// The notifications each record sent, as its logs keep them.
const WHO_WAS_TOLD_LOGS = new Map([
  [
    String(mainIncident.id),
    [
      {
        id: uuid("7b000000", 1),
        kind: WhoWasToldLogKind.Workspace,
        status: WorkspaceNotificationStatus.Success,
        createdAt: whoWasToldTime("18:01", 10),
        isOnCallPage: false,
        workspaceType: WorkspaceType.Slack,
        channelId: "C0ACME0100",
        channelName: "#checkout-incidents",
      },
      {
        id: uuid("7b000000", 2),
        kind: WhoWasToldLogKind.SMS,
        status: SmsStatus.Delivered,
        createdAt: whoWasToldTime("18:01", 25),
        userId: people.sam.id.toString(),
        userName: people.sam.name.toString(),
        isOnCallPage: true,
      },
      {
        id: uuid("7b000000", 3),
        kind: WhoWasToldLogKind.Push,
        status: PushStatus.Success,
        createdAt: whoWasToldTime("18:01", 25),
        userId: people.sam.id.toString(),
        userName: people.sam.name.toString(),
        isOnCallPage: true,
      },
      // The email the run's feed says could not be sent (?feed=oncall-run).
      ...(feedMode === "oncall-run"
        ? [
            {
              id: uuid("7b000000", 6),
              kind: WhoWasToldLogKind.Email,
              status: MailStatus.Error,
              createdAt: whoWasToldTime("18:01", 26),
              userId: people.sam.id.toString(),
              userName: people.sam.name.toString(),
              isOnCallPage: true,
            },
          ]
        : []),
    ],
  ],
  [
    String(mainAlert.id),
    [
      {
        id: uuid("7b000000", 4),
        kind: WhoWasToldLogKind.Push,
        status: PushStatus.Success,
        createdAt: whoWasToldTime("18:06", 20),
        userId: people.alex.id.toString(),
        userName: people.alex.name.toString(),
        isOnCallPage: true,
      },
      {
        id: uuid("7b000000", 5),
        kind: WhoWasToldLogKind.Call,
        status: CallStatus.Success,
        createdAt: whoWasToldTime("18:06", 20),
        userId: people.alex.id.toString(),
        userName: people.alex.name.toString(),
        isOnCallPage: true,
      },
    ],
  ],
]);

/*
 * The answer, or the server's error: answered, not thrown, as API.get
 * answers an error response.
 */
function whoWasTold(url) {
  if (failures.has("who-was-told")) {
    return fail(500, WHO_WAS_TOLD_REFUSAL);
  }

  const [kind, recordId] = url
    .split("/who-was-told/")[1]
    .split("?")[0]
    .split("/");
  const isAlert = kind === "alert";
  const record = table(isAlert ? Alert : Incident).find((row) => {
    return String(row._id) === recordId;
  });

  if (!record) {
    return fail(404, isAlert ? "Alert not found." : "Incident not found.");
  }

  const runColumn = isAlert ? "triggeredByAlertId" : "triggeredByIncidentId";
  const runs = table(OnCallDutyPolicyExecutionLog)
    .filter((run) => {
      return String(run[runColumn]) === recordId;
    })
    .map((run) => {
      const paged = WHO_WAS_TOLD_PAGES.get(String(run._id));
      // A held run has paged nobody yet: it is told by its own line.
      const hasPaged = Boolean(paged) && !run.aiHoldOutcome;
      return {
        run: {
          id: String(run._id),
          policyId: String(run.onCallDutyPolicyId),
          policyName: run.onCallDutyPolicy.name,
          isDirectPage: false,
          status: run.status,
          statusMessage: run.statusMessage || "",
          startedAt: run.createdAt.toISOString(),
          ...(hasPaged && paged.acknowledgedAt
            ? {
                acknowledgedAt: paged.acknowledgedAt,
                acknowledgedByName: paged.acknowledgedByName,
              }
            : {}),
        },
        steps: hasPaged
          ? paged.steps.map((step) => {
              return { ...step, runId: String(run._id) };
            })
          : [],
      };
    });
  const hasPagedAnybody = runs.some((read) => {
    return read.steps.length > 0;
  });
  // A held page has told nobody, by any channel, yet.
  const logs = hasPagedAnybody ? WHO_WAS_TOLD_LOGS.get(recordId) || [] : [];

  return ok(
    buildWhoWasTold({
      recordKind: isAlert
        ? OnCallTestPageRecordKind.Alert
        : OnCallTestPageRecordKind.Incident,
      recordId,
      checkedAt: NOW.toISOString(),
      runs: runs.map((read) => {
        return read.run;
      }),
      steps: runs.flatMap((read) => {
        return read.steps;
      }),
      logs,
      // An incident's status page subscribers, as the incident keeps them.
      subscribers: isAlert
        ? undefined
        : {
            status: record.subscriberNotificationStatusOnIncidentCreated,
            statusMessage: record.subscriberNotificationStatusMessage,
            sentCount:
              record.subscriberNotificationStatusOnIncidentCreated ===
              StatusPageSubscriberNotificationStatus.Success
                ? WHO_WAS_TOLD_SUBSCRIBERS_NOTIFIED
                : 0,
            failedCount: 0,
            areCountsReadable: true,
          },
      hiddenNotificationCount: 0,
      hiddenRunCount: 0,
      isTruncated: false,
    }),
  );
}

/*
 * ---------------------------------------------------------------------------
 * Scheduled maintenance #58
 * ---------------------------------------------------------------------------
 */
const smStates = insertStates(
  ScheduledMaintenanceState,
  ID.scheduledMaintenanceState,
  {
    scheduled: { name: "Scheduled", color: "#6366f1", isScheduledState: true },
    ongoing: { name: "Ongoing", color: "#f59e0b", isOngoingState: true },
    ended: { name: "Ended", color: "#4b5563", isEndedState: true },
    completed: { name: "Completed", color: "#10b981", isResolvedState: true },
  },
  OWN_MAINTENANCE_STATES,
);

const SM_NUMBER = 58;
const smId = new ObjectID(ID.scheduledMaintenance(SM_NUMBER));
const smWindow = {
  scheduled: { startsAt: ago(-2 * HOUR), endsAt: ago(-3 * HOUR) },
  ongoing: { startsAt: at("18:05"), endsAt: at("19:05") },
  ended: { startsAt: at("16:00"), endsAt: at("17:00") },
  // The worker never moved it to Ongoing: 20 minutes past its start.
  overdue: { startsAt: at("18:00"), endsAt: at("19:00") },
  // Started on time, still Ongoing 30 minutes past its planned end.
  overrun: { startsAt: at("16:50"), endsAt: at("17:50") },
}[smMode] || { startsAt: ago(-2 * HOUR), endsAt: ago(-3 * HOUR) };
const smCreatedAt = new Date("2026-09-10T09:00:00.000Z");
const smHasStarted = ["ongoing", "ended", "overrun"].includes(smMode);
const smCurrentState =
  smMode === "ongoing" || smMode === "overrun"
    ? smStates.ongoing
    : smMode === "ended"
      ? smStates.ended
      : smStates.scheduled;

function recurring(intervalType, count) {
  const value = new Recurring();
  value.intervalType = intervalType;
  value.intervalCount = new PositiveNumber(count);
  return value;
}

const smNumbering = numberedAs("scheduledMaintenance", SM_NUMBER);
table(ScheduledMaintenance).push({
  _id: smId.toString(),
  projectId: projectObjectId,
  title: isSentenceTitle
    ? "Primary database failover drill for the orders database in eu-west-1, moving every checkout connection to its standby and back"
    : "Primary database failover drill",
  description:
    "Planned failover of the orders database primary to its standby in eu-west-1b. Checkout may be read-only for up to 5 minutes while connections move.",
  scheduledMaintenanceNumber: smNumbering.number,
  scheduledMaintenanceNumberWithPrefix: smNumbering.numberWithPrefix,
  startsAt: smWindow.startsAt,
  endsAt: smWindow.endsAt,
  createdAt: smCreatedAt,
  createdByUser: people.jordan,
  createdByUserId: people.jordan.id,
  currentScheduledMaintenanceState: smCurrentState,
  currentScheduledMaintenanceStateId: smCurrentState.id,
  statusPages: [statusPages.public, statusPages.internal],
  monitors:
    resourcesMode === "none"
      ? []
      : [monitors.ordersPrimary, monitors.checkoutLatency],
  services:
    resourcesMode === "none" ? [] : [services.orders, services.checkout],
  labels: [labels.platform, labels.production],
  /*
   * Kept to the team until its publish time, its subscribers have not been
   * told yet: the 'scheduled' notification waits, Pending, for that time.
   */
  subscriberNotificationStatusOnEventScheduled:
    publishMode === "later"
      ? StatusPageSubscriberNotificationStatus.Pending
      : failures.has("resend")
        ? StatusPageSubscriberNotificationStatus.Failed
        : StatusPageSubscriberNotificationStatus.Success,
  subscriberNotificationStatusMessage:
    publishMode === "later"
      ? undefined
      : failures.has("resend")
        ? RESEND_FAILURE_STATUS_MESSAGE
        : "Notified 1,284 status page subscribers.",
  publishOnStatusPageAt:
    publishMode === "later"
      ? at("19:30")
      : publishMode === "past"
        ? at("12:00")
        : undefined,
  shouldStatusPageSubscribersBeNotifiedOnEventCreated: true,
  shouldStatusPageSubscribersBeNotifiedWhenEventChangedToOngoing: true,
  shouldStatusPageSubscribersBeNotifiedWhenEventChangedToEnded: true,
  sendSubscriberNotificationsOnBeforeTheEvent: [
    recurring(EventInterval.Day, 1),
    recurring(EventInterval.Hour, 1),
  ],
  nextSubscriberNotificationBeforeTheEventAt:
    smMode === "scheduled"
      ? new Date(smWindow.startsAt.getTime() - HOUR)
      : undefined,
  isVisibleOnStatusPage: true,
  customFields: {},
});

const smTimeline = [[smStates.scheduled, smCreatedAt, people.jordan]];
if (smHasStarted) {
  smTimeline.push([smStates.ongoing, smWindow.startsAt, people.jordan]);
}
if (smMode === "ended") {
  smTimeline.push([
    smStates.ended,
    new Date(smWindow.endsAt.getTime() + 2 * MINUTE),
    people.jordan,
  ]);
}
smTimeline.forEach(([state, when, byUser], index) => {
  const next = smTimeline[index + 1];
  insert(ScheduledMaintenanceStateTimeline, {
    scheduledMaintenanceId: smId,
    scheduledMaintenanceStateId: state.id,
    scheduledMaintenanceState: state,
    startsAt: when,
    endsAt: next ? next[1] : undefined,
    createdAt: when,
    ...madeBy(byUser),
  });
});

const smFeed = [
  [
    ScheduledMaintenanceFeedEventType.ScheduledMaintenanceCreated,
    `#### 🕒 Scheduled Maintenance #${SM_NUMBER} Created:\n\n**Primary database failover drill**:\n\nPlanned failover of the orders database primary to its standby in eu-west-1b.`,
    "#6366f1",
    smCreatedAt,
    people.jordan,
  ],
  [
    ScheduledMaintenanceFeedEventType.PublicNote,
    "📄 **Public note**: Checkout may be read-only for up to 5 minutes while connections move to the new primary. No action is needed from customers.",
    "#0ea5e9",
    new Date(smCreatedAt.getTime() + 5 * MINUTE),
    people.jordan,
  ],
  [
    ScheduledMaintenanceFeedEventType.SubscriberNotificationSent,
    "📧 **Subscribers notified**: 1,284 status page subscribers were told about this event.",
    "#64748b",
    new Date(smCreatedAt.getTime() + 6 * MINUTE),
    undefined,
  ],
].filter((item) => {
  // Not published yet: nobody has been told about it.
  return (
    publishMode !== "later" ||
    item[0] !== ScheduledMaintenanceFeedEventType.SubscriberNotificationSent
  );
});
if (smHasStarted) {
  smFeed.push([
    ScheduledMaintenanceFeedEventType.ScheduledMaintenanceStateChanged,
    `🟡 Changed **Scheduled Maintenance #${SM_NUMBER} State** to **Ongoing**`,
    "#f59e0b",
    smWindow.startsAt,
    people.jordan,
  ]);
  smFeed.push([
    ScheduledMaintenanceFeedEventType.PublicNote,
    "📄 **Public note**: Failover started. Writes are paused while orders-db-standby is promoted.",
    "#0ea5e9",
    new Date(smWindow.startsAt.getTime() + 2 * MINUTE),
    people.jordan,
  ]);
}
if (smMode === "ended") {
  smFeed.push([
    ScheduledMaintenanceFeedEventType.ScheduledMaintenanceStateChanged,
    `⚪ Changed **Scheduled Maintenance #${SM_NUMBER} State** to **Ended**`,
    "#4b5563",
    new Date(smWindow.endsAt.getTime() + 2 * MINUTE),
    people.jordan,
  ]);
}
for (const [eventType, markdown, color, when, byUser] of smFeed) {
  insert(ScheduledMaintenanceFeed, {
    scheduledMaintenanceId: smId,
    scheduledMaintenanceFeedEventType: eventType,
    feedInfoInMarkdown: markdown,
    displayColor: new Color(color),
    postedAt: when,
    createdAt: when,
    user: byUser,
  });
}

/*
 * ---------------------------------------------------------------------------
 * Incident episode #12
 * ---------------------------------------------------------------------------
 */
const incidentEpisodeId = new ObjectID(
  ID.incidentEpisode(INCIDENT_EPISODE_NUMBER),
);
const incidentGroupingRule = insert(IncidentGroupingRule, {
  _id: ID.groupingRule(1),
  name: "Checkout incidents within 30 minutes",
});
const incidentEpisodeState = isResolved
  ? incidentStates.resolved
  : isAcknowledged
    ? incidentStates.acknowledged
    : incidentStates.created;
const incidentEpisodeNumbering = numberedAs(
  "incidentEpisode",
  INCIDENT_EPISODE_NUMBER,
);
table(IncidentEpisode).push({
  _id: incidentEpisodeId.toString(),
  projectId: projectObjectId,
  title: isSentenceTitle
    ? "Checkout degradation — Sep 14: four checkout incidents opened within 30 minutes of each other across the EU and US storefronts"
    : "Checkout degradation — Sep 14",
  description:
    "Grouped automatically: four checkout incidents opened within 30 minutes of each other.",
  episodeNumber: incidentEpisodeNumbering.number,
  episodeNumberWithPrefix: incidentEpisodeNumbering.numberWithPrefix,
  currentIncidentState: incidentEpisodeState,
  currentIncidentStateId: incidentEpisodeState.id,
  incidentSeverity: incidentSeverities.sev2,
  incidentSeverityId: incidentSeverities.sev2.id,
  incidentCount: 4,
  lastIncidentAddedAt: at("18:01"),
  declaredAt: at("17:56"),
  createdAt: at("17:56"),
  resolvedAt: isResolved ? at("18:14") : undefined,
  allIncidentsResolvedAt: isResolved ? at("18:13") : undefined,
  incidentGroupingRule,
  incidentGroupingRuleId: incidentGroupingRule.id,
  isManuallyCreated: false,
  onCallDutyPolicies: [policies.checkout],
  labels: labelsUnderTest(labels.checkout, labels.production),
  assignedToUser: people.maya,
  assignedToUserId: people.maya.id,
  isVisibleOnStatusPage: !isPrivateMode,
  isPrivate: isPrivateMode,
});
for (const [number, addedAt] of [
  [1038, "17:56"],
  [1040, "17:58"],
  [1041, "18:00"],
  [1042, "18:01"],
]) {
  insert(IncidentEpisodeMember, {
    incidentEpisodeId,
    incidentId: new ObjectID(ID.incident(number)),
    incident: make(
      Incident,
      table(Incident).find((record) => {
        return record.incidentNumber === number;
      }),
    ),
    addedAt: at(addedAt),
    addedBy: "rule",
    matchedRule: incidentGroupingRule,
  });
}
insert(IncidentEpisodeMember, {
  incidentEpisodeId: new ObjectID(
    ID.incidentEpisode(LATER_INCIDENT_EPISODE_NUMBER),
  ),
  incidentId: new ObjectID(ID.incident(1038)),
  incident: make(
    Incident,
    table(Incident).find((record) => {
      return record.incidentNumber === 1038;
    }),
  ),
  addedAt: at("18:09"),
  addedBy: "manual",
});
const incidentEpisodeTimeline = [
  [incidentStates.created, at("17:56"), undefined],
  // Resolved before, and opened again when #1040 and then #1042 joined it.
  ...[
    [incidentStates.acknowledged, at("17:57"), people.sam],
    [incidentStates.resolved, at("17:57", 40), people.sam],
    [incidentStates.created, at("17:58"), undefined],
    [incidentStates.resolved, at("18:00"), people.sam],
    [incidentStates.created, at("18:01"), undefined],
  ].slice(0, [0, 3, 5][reopenCount]),
];
if (isAcknowledged) {
  incidentEpisodeTimeline.push([
    incidentStates.acknowledged,
    at("18:04"),
    people.sam,
  ]);
}
if (isResolved) {
  incidentEpisodeTimeline.push([
    incidentStates.resolved,
    at("18:14"),
    people.maya,
  ]);
}
incidentEpisodeTimeline.forEach(([state, when, byUser], index) => {
  const next = incidentEpisodeTimeline[index + 1];
  insert(IncidentEpisodeStateTimeline, {
    incidentEpisodeId,
    incidentStateId: state.id,
    incidentState: state,
    startsAt: when,
    endsAt: next ? next[1] : undefined,
    createdAt: when,
    ...madeBy(byUser),
  });
});
const incidentEpisodeFeed = [
  [
    IncidentEpisodeFeedEventType.EpisodeCreated,
    `#### Episode #${INCIDENT_EPISODE_NUMBER} Created\n\n**Checkout degradation — Sep 14**\n\nGrouped by rule **${incidentGroupingRule.name}**.`,
    "#ef4444",
    at("17:56"),
  ],
  [
    IncidentEpisodeFeedEventType.OnCallPolicy,
    `On-call policy **${checkoutPolicy}** started paging.`,
    "#6366f1",
    at("17:56", 20),
  ],
  [
    IncidentEpisodeFeedEventType.IncidentAdded,
    `➕ [Incident #1038](${incidentLink(1038)}) **Cart service 5xx rate above 2%** was added to this episode.`,
    "#64748b",
    at("17:56", 5),
  ],
  [
    IncidentEpisodeFeedEventType.IncidentAdded,
    `➕ [Incident #1040](${incidentLink(1040)}) **Orders DB connection pool saturated** was added to this episode.`,
    "#64748b",
    at("17:58", 5),
  ],
  [
    IncidentEpisodeFeedEventType.IncidentAdded,
    `➕ [Incident #1041](${incidentLink(1041)}) **Checkout synthetic check failing in eu-west-1** was added to this episode.`,
    "#64748b",
    at("18:00", 5),
  ],
  [
    IncidentEpisodeFeedEventType.IncidentAdded,
    `➕ [Incident #1042](${incidentLink(1042)}) **Checkout API p95 latency above 2s** was added to this episode.`,
    "#64748b",
    at("18:01", 5),
  ],
];
if (isAcknowledged) {
  incidentEpisodeFeed.push([
    IncidentEpisodeFeedEventType.EpisodeStateChanged,
    "🟡 Changed **Episode #12 State** to **Acknowledged**",
    "#f59e0b",
    at("18:04"),
  ]);
}
if (isResolved) {
  incidentEpisodeFeed.push([
    IncidentEpisodeFeedEventType.EpisodeStateChanged,
    "✅ Changed **Episode #12 State** to **Resolved**",
    "#10b981",
    at("18:14"),
  ]);
}
for (const [eventType, markdown, color, when] of incidentEpisodeFeed) {
  insert(IncidentEpisodeFeed, {
    incidentEpisodeId,
    incidentEpisodeFeedEventType: eventType,
    feedInfoInMarkdown: markdown,
    displayColor: new Color(color),
    postedAt: when,
    createdAt: when,
  });
}
/*
 * ?commander=none: nobody holds Incident Commander on episode #12 either -
 * an episode nobody holds a role on, whose role list is read and empty.
 */
table(IncidentEpisodeRoleMember);
if (commanderMode !== "none") {
  insert(IncidentEpisodeRoleMember, {
    incidentEpisodeId,
    userId: people.maya.id,
    user: people.maya,
    incidentRoleId: roles.commander.id,
    incidentRole: roles.commander,
    createdAt: at("18:05"),
  });
}

/*
 * ---------------------------------------------------------------------------
 * Alert episode #7
 * ---------------------------------------------------------------------------
 */
const alertEpisodeId = new ObjectID(ID.alertEpisode(ALERT_EPISODE_NUMBER));
const alertGroupingRule = insert(AlertGroupingRule, {
  _id: ID.groupingRule(2),
  name: "Payments webhook alerts",
});
const alertEpisodeState = isResolved
  ? alertStates.resolved
  : isAcknowledged
    ? alertStates.acknowledged
    : alertStates.created;
const alertEpisodeNumbering = numberedAs("alertEpisode", ALERT_EPISODE_NUMBER);
table(AlertEpisode).push({
  _id: alertEpisodeId.toString(),
  projectId: projectObjectId,
  title: isSentenceTitle
    ? "Payment webhook failures — Sep 14: five payment webhook alerts from the same monitor group while the provider retried its callbacks"
    : "Payment webhook failures — Sep 14",
  description:
    "Grouped automatically: payment webhook alerts from the same monitor group.",
  episodeNumber: alertEpisodeNumbering.number,
  episodeNumberWithPrefix: alertEpisodeNumbering.numberWithPrefix,
  currentAlertState: alertEpisodeState,
  currentAlertStateId: alertEpisodeState.id,
  alertSeverity: alertSeverities.high,
  alertSeverityId: alertSeverities.high.id,
  alertCount: 5,
  lastAlertAddedAt: at("18:06"),
  reopenCount,
  createdAt: at("17:40"),
  resolvedAt: isResolved ? at("18:16") : undefined,
  allAlertsResolvedAt: isResolved ? at("18:15") : undefined,
  alertGroupingRule,
  alertGroupingRuleId: alertGroupingRule.id,
  isManuallyCreated: false,
  onCallDutyPolicies: [policies.payments],
  labels: labelsUnderTest(labels.payments, labels.production),
  assignedToUser: people.alex,
  assignedToUserId: people.alex.id,
  isPrivate: false,
});
for (const [number, addedAt] of [
  [305, "17:40"],
  [307, "17:52"],
  [309, "18:01"],
  [310, "18:03"],
  [311, "18:06"],
]) {
  insert(AlertEpisodeMember, {
    alertEpisodeId,
    alertId: new ObjectID(ID.alert(number)),
    alert: make(
      Alert,
      table(Alert).find((record) => {
        return record.alertNumber === number;
      }),
    ),
    addedAt: at(addedAt),
    addedBy: "rule",
    matchedRule: alertGroupingRule,
  });
}
insert(AlertEpisodeMember, {
  alertEpisodeId: new ObjectID(ID.alertEpisode(LATER_ALERT_EPISODE_NUMBER)),
  alertId: new ObjectID(ID.alert(305)),
  alert: make(
    Alert,
    table(Alert).find((record) => {
      return record.alertNumber === 305;
    }),
  ),
  addedAt: at("18:07"),
  addedBy: "manual",
});
const alertEpisodeTimeline = [
  [alertStates.created, at("17:40"), undefined],
  // Resolved before, and opened again when #307 and then #309 joined it.
  ...[
    [alertStates.acknowledged, at("17:43"), people.jordan],
    [alertStates.resolved, at("17:49"), people.jordan],
    [alertStates.created, at("17:52"), undefined],
    [alertStates.resolved, at("17:53"), people.jordan],
    [alertStates.created, at("17:54"), undefined],
  ].slice(0, [0, 3, 5][reopenCount]),
];
if (isAcknowledged) {
  alertEpisodeTimeline.push([
    alertStates.acknowledged,
    at("17:55"),
    people.alex,
  ]);
}
if (isResolved) {
  alertEpisodeTimeline.push([alertStates.resolved, at("18:16"), people.alex]);
}
alertEpisodeTimeline.forEach(([state, when, byUser], index) => {
  const next = alertEpisodeTimeline[index + 1];
  insert(AlertEpisodeStateTimeline, {
    alertEpisodeId,
    alertStateId: state.id,
    alertState: state,
    startsAt: when,
    endsAt: next ? next[1] : undefined,
    createdAt: when,
    ...madeBy(byUser),
  });
});
const alertEpisodeFeed = [
  [
    AlertEpisodeFeedEventType.EpisodeCreated,
    `#### Episode #${ALERT_EPISODE_NUMBER} Created\n\n**Payment webhook failures — Sep 14**\n\nGrouped by rule **${alertGroupingRule.name}**.`,
    "#ef4444",
    at("17:40"),
  ],
  ...[
    [305, "Payment webhook latency above 3s", "17:40"],
    [307, "Payment webhook 5xx rate above 2%", "17:52"],
    [309, "Refund callback queue backlog above 500", "18:01"],
    [310, "Payment provider callback retries above 50/min", "18:03"],
    [ALERT_NUMBER, ALERT_TITLE, "18:06"],
  ].map(([number, title, when]) => {
    return [
      AlertEpisodeFeedEventType.AlertAdded,
      `➕ [Alert #${number}](${alertLink(number)}) **${title}** was added to this episode.`,
      "#64748b",
      at(`${when}:05`),
    ];
  }),
];
if (isAcknowledged) {
  alertEpisodeFeed.push([
    AlertEpisodeFeedEventType.EpisodeStateChanged,
    `🟡 Changed **Episode #${ALERT_EPISODE_NUMBER} State** to **Acknowledged**`,
    "#f59e0b",
    at("17:55"),
  ]);
}
if (isResolved) {
  alertEpisodeFeed.push([
    AlertEpisodeFeedEventType.EpisodeStateChanged,
    `✅ Changed **Episode #${ALERT_EPISODE_NUMBER} State** to **Resolved**`,
    "#10b981",
    at("18:16"),
  ]);
}
for (const [eventType, markdown, color, when] of alertEpisodeFeed) {
  insert(AlertEpisodeFeed, {
    alertEpisodeId,
    alertEpisodeFeedEventType: eventType,
    feedInfoInMarkdown: markdown,
    displayColor: new Color(color),
    postedAt: when,
    createdAt: when,
  });
}

/*
 * ---------------------------------------------------------------------------
 * Owners (?owners=)
 * ---------------------------------------------------------------------------
 * The owner teams and owner people of incident #1042, alert #311, both
 * episodes and scheduled maintenance #58, which their headers name among
 * their facts (teams first). Every owner table is modelled, so a record
 * nobody owns reads two empty lists.
 */
for (const modelType of [
  IncidentOwnerTeam,
  IncidentOwnerUser,
  AlertOwnerTeam,
  AlertOwnerUser,
  IncidentEpisodeOwnerTeam,
  IncidentEpisodeOwnerUser,
  AlertEpisodeOwnerTeam,
  AlertEpisodeOwnerUser,
  ScheduledMaintenanceOwnerTeam,
  ScheduledMaintenanceOwnerUser,
]) {
  table(modelType);
}

/*
 * What the server says when it refuses an owner (?fail=owner-add): a second
 * row for an owner it has already, per owner table.
 */
const OWNER_ADD_REFUSALS = {
  [tableName(IncidentOwnerUser)]:
    "This user is already an owner of this incident.",
  [tableName(IncidentOwnerTeam)]:
    "This team is already an owner of this incident.",
  [tableName(AlertOwnerUser)]: "This user is already an owner of this alert.",
  [tableName(AlertOwnerTeam)]: "This team is already an owner of this alert.",
  [tableName(IncidentEpisodeOwnerUser)]:
    "This user is already an owner of this incident episode.",
  [tableName(IncidentEpisodeOwnerTeam)]:
    "This team is already an owner of this incident episode.",
  [tableName(AlertEpisodeOwnerUser)]:
    "This user is already an owner of this alert episode.",
  [tableName(AlertEpisodeOwnerTeam)]:
    "This team is already an owner of this alert episode.",
  [tableName(ScheduledMaintenanceOwnerUser)]:
    "This user is already an owner of this maintenance event.",
  [tableName(ScheduledMaintenanceOwnerTeam)]:
    "This team is already an owner of this maintenance event.",
};

// What the server says when it refuses a role (?fail=role-assign).
const ROLE_ASSIGN_REFUSAL = "This user already has this role.";

/*
 * What the server says when it refuses a role handed on (?fail=
 * role-reassign): the reader's Edit Incident Member is limited to labels
 * this incident does not have, which the page's permission snapshot cannot
 * tell (#10191).
 */
const ROLE_REASSIGN_REFUSAL =
  "You do not have permission to update this Incident Member.";

const ownerTeams = {
  checkout: team,
  payments: insert(Team, {
    _id: ID.team(2),
    name: "Payments",
    description: "Owns payments-webhooks and the ledger.",
  }),
  platform: insert(Team, {
    _id: ID.team(3),
    name: "Platform",
    description: "Owns the clusters and the deploy pipeline.",
  }),
  database: insert(Team, {
    _id: ID.team(4),
    name: "Database Reliability",
    description: "Owns orders-db and its replicas.",
  }),
};

function ownTeams(modelType, field, recordId, teamsToAdd, firstAt) {
  teamsToAdd.forEach((ownerTeam, index) => {
    insert(modelType, {
      [field]: recordId,
      teamId: ownerTeam.id,
      team: ownerTeam,
      createdAt: new Date(firstAt.getTime() + index * 1000),
    });
  });
}

function ownUsers(modelType, field, recordId, usersToAdd, firstAt) {
  usersToAdd.forEach((ownerUser, index) => {
    insert(modelType, {
      [field]: recordId,
      userId: ownerUser.id,
      user: ownerUser,
      createdAt: new Date(firstAt.getTime() + index * 1000),
    });
  });
}

if (ownersMode === "default") {
  ownTeams(
    IncidentOwnerTeam,
    "incidentId",
    mainIncident.id,
    [ownerTeams.checkout],
    at("18:01", 5),
  );
  ownUsers(
    IncidentOwnerUser,
    "incidentId",
    mainIncident.id,
    [people.sam],
    at("18:01", 6),
  );
  ownTeams(
    AlertOwnerTeam,
    "alertId",
    mainAlert.id,
    [ownerTeams.payments],
    at("18:06", 5),
  );
  ownTeams(
    IncidentEpisodeOwnerTeam,
    "incidentEpisodeId",
    incidentEpisodeId,
    [ownerTeams.checkout],
    at("17:56", 5),
  );
  ownUsers(
    IncidentEpisodeOwnerUser,
    "incidentEpisodeId",
    incidentEpisodeId,
    [people.sam],
    at("17:56", 6),
  );
  ownTeams(
    AlertEpisodeOwnerTeam,
    "alertEpisodeId",
    alertEpisodeId,
    [ownerTeams.payments],
    at("17:40", 5),
  );
  ownTeams(
    ScheduledMaintenanceOwnerTeam,
    "scheduledMaintenanceId",
    smId,
    [ownerTeams.database],
    at("17:00", 5),
  );
  ownUsers(
    ScheduledMaintenanceOwnerUser,
    "scheduledMaintenanceId",
    smId,
    [people.jordan],
    at("17:00", 6),
  );
}

if (ownersMode === "many") {
  /*
   * Listed oldest first, people before teams, so the header's order -
   * teams first, each by name - is its own and not the reads'.
   */
  ownUsers(
    IncidentOwnerUser,
    "incidentId",
    mainIncident.id,
    [people.sam, people.jordan, people.alex],
    at("18:01", 5),
  );
  ownTeams(
    IncidentOwnerTeam,
    "incidentId",
    mainIncident.id,
    [ownerTeams.platform, ownerTeams.database, ownerTeams.checkout],
    at("18:01", 15),
  );
  ownTeams(
    AlertOwnerTeam,
    "alertId",
    mainAlert.id,
    [ownerTeams.payments],
    at("18:06", 5),
  );
  ownTeams(
    IncidentEpisodeOwnerTeam,
    "incidentEpisodeId",
    incidentEpisodeId,
    [ownerTeams.checkout],
    at("17:56", 5),
  );
  ownTeams(
    AlertEpisodeOwnerTeam,
    "alertEpisodeId",
    alertEpisodeId,
    [ownerTeams.payments],
    at("17:40", 5),
  );
  ownTeams(
    ScheduledMaintenanceOwnerTeam,
    "scheduledMaintenanceId",
    smId,
    [ownerTeams.database],
    at("17:00", 5),
  );
}

/*
 * ---------------------------------------------------------------------------
 * Measurements
 * ---------------------------------------------------------------------------
 * The project's incident, alert and maintenance measurements, and each
 * event's value of each one, worked out the way the workers do: the real
 * MeasurementEvaluator over the event's own fixture timeline. A state
 * changed from a hero works them out again (applyStateChange), as the
 * server's timeline hook does, so the page's refresh reads the new values.
 *
 * ?measurements= picks the definitions:
 *   - default: what the cards show on a typical day, plus one measurement
 *     kept off event pages and one switched off, which the cards must not
 *     ask for;
 *   - none: no measurements at all (the cards draw nothing);
 *   - states: the default ones plus one whose end is before its start
 *     (Invalid) and one created a moment ago, which the background job has
 *     not worked out for any event yet (not worked out yet).
 */
const MEASUREMENT_MODES = ["none", "states"];
const measurementsMode = MEASUREMENT_MODES.includes(params.get("measurements"))
  ? params.get("measurements")
  : "default";

/*
 * A state the project added between Acknowledged and Resolved. Only a
 * measurement points at it: it is not one of the incident states, so the
 * hero's step rail and every state list stay as they are, and no fixture
 * incident ever enters it.
 */
const mitigatedState = make(IncidentState, {
  _id: ID.incidentState(9),
  name: "Mitigated",
  color: new Color("#0ea5e9"),
  order: 2.5,
});

function measurementDefinition(modelType, number, fields) {
  return {
    _id: ID.measurement(number),
    projectId: projectObjectId,
    key: fields.name.toLowerCase().replace(/[^a-z0-9]+/g, "-"),
    metricName: `oneuptime.measurement.${number}`,
    unit: "seconds",
    aggregationType: "Avg",
    startStateOccurrence: "First",
    endStateOccurrence: "First",
    isEnabled: true,
    createdAt: new Date("2026-08-01T09:00:00.000Z"),
    ...fields,
  };
}

const incidentMeasurementDefinitions = [
  measurementDefinition(IncidentMeasurement, 1, {
    name: "Time to acknowledge",
    order: 1,
    startAnchorType: "Declared At",
    endAnchorType: "State Role Entered",
    endIncidentStateRole: "Acknowledged",
    showOnIncidentView: true,
  }),
  measurementDefinition(IncidentMeasurement, 2, {
    name: "Time to mitigate",
    order: 2,
    startAnchorType: "Declared At",
    endAnchorType: "State Entered",
    endIncidentState: mitigatedState,
    endIncidentStateId: mitigatedState.id,
    showOnIncidentView: true,
  }),
  measurementDefinition(IncidentMeasurement, 3, {
    name: "Time to resolve",
    order: 3,
    startAnchorType: "Declared At",
    endAnchorType: "State Role Entered",
    endIncidentStateRole: "Resolved",
    showOnIncidentView: true,
  }),
  measurementDefinition(IncidentMeasurement, 4, {
    name: "Time to postmortem",
    order: 4,
    startAnchorType: "State Role Entered",
    startIncidentStateRole: "Resolved",
    endAnchorType: "Postmortem Posted At",
    showOnIncidentView: true,
  }),
  // Charted, but kept off the incident page.
  measurementDefinition(IncidentMeasurement, 5, {
    name: "Time to page",
    order: 5,
    startAnchorType: "Declared At",
    endAnchorType: "State Role Entered",
    endIncidentStateRole: "Acknowledged",
    showOnIncidentView: false,
  }),
  // Switched off.
  measurementDefinition(IncidentMeasurement, 6, {
    name: "Time to detect",
    order: 6,
    startAnchorType: "Impact Started At",
    endAnchorType: "Declared At",
    isEnabled: false,
    showOnIncidentView: true,
  }),
];

// ?paged=: counted from the first page, next to Time to acknowledge.
if (pagedMode !== "none") {
  incidentMeasurementDefinitions.push(
    measurementDefinition(IncidentMeasurement, 9, {
      name: "Time to acknowledge after paging",
      order: 1.5,
      startAnchorType: "First Paged At",
      endAnchorType: "State Role Entered",
      endIncidentStateRole: "Acknowledged",
      showOnIncidentView: true,
    }),
  );
}

if (measurementsMode === "states") {
  incidentMeasurementDefinitions.push(
    // Impact recorded at 17:58, before the 18:01 declaration: Invalid.
    measurementDefinition(IncidentMeasurement, 7, {
      name: "Time to impact",
      order: 7,
      startAnchorType: "Declared At",
      endAnchorType: "Impact Started At",
      showOnIncidentView: true,
    }),
    // Created a moment ago: no event has a value for it yet.
    measurementDefinition(IncidentMeasurement, 8, {
      name: "Time to close",
      order: 8,
      startAnchorType: "Declared At",
      endAnchorType: "State Role Entered",
      endIncidentStateRole: "Resolved",
      endStateOccurrence: "Last",
      createdAt: NOW,
      showOnIncidentView: true,
    }),
  );
}

const alertMeasurementDefinitions = [
  measurementDefinition(AlertMeasurement, 11, {
    name: "Time to acknowledge",
    order: 1,
    startAnchorType: "Created At",
    endAnchorType: "State Role Entered",
    endAlertStateRole: "Acknowledged",
    showOnAlertView: true,
  }),
  // ?paged=: counted from the first page, next to Time to acknowledge.
  ...(pagedMode === "none"
    ? []
    : [
        measurementDefinition(AlertMeasurement, 13, {
          name: "Time to acknowledge after paging",
          order: 1.5,
          startAnchorType: "First Paged At",
          endAnchorType: "State Role Entered",
          endAlertStateRole: "Acknowledged",
          showOnAlertView: true,
        }),
      ]),
  measurementDefinition(AlertMeasurement, 12, {
    name: "Time to resolve",
    order: 2,
    startAnchorType: "Created At",
    endAnchorType: "State Role Entered",
    endAlertStateRole: "Resolved",
    unit: "minutes",
    showOnAlertView: true,
  }),
];

const scheduledMaintenanceMeasurementDefinitions = [
  measurementDefinition(ScheduledMaintenanceMeasurement, 21, {
    name: "Start delay",
    order: 1,
    startAnchorType: "Scheduled Starts At",
    endAnchorType: "State Role Entered",
    endScheduledMaintenanceStateRole: "Ongoing",
    showOnScheduledMaintenanceView: true,
  }),
  measurementDefinition(ScheduledMaintenanceMeasurement, 22, {
    name: "Overrun",
    order: 2,
    startAnchorType: "Scheduled Ends At",
    endAnchorType: "State Role Entered",
    endScheduledMaintenanceStateRole: "Ended",
    showOnScheduledMaintenanceView: true,
  }),
  measurementDefinition(ScheduledMaintenanceMeasurement, 23, {
    name: "Maintenance duration",
    order: 3,
    startAnchorType: "State Role Entered",
    startScheduledMaintenanceStateRole: "Ongoing",
    endAnchorType: "State Role Entered",
    endScheduledMaintenanceStateRole: "Ended",
    showOnScheduledMaintenanceView: true,
  }),
];

/*
 * Where each kind of event keeps its measurements, and what its anchors
 * read from: the record's own times, and the roles its states play.
 */
const MEASUREMENT_DOMAINS = [
  {
    parent: Incident,
    parentKey: "incidentId",
    timeline: IncidentStateTimeline,
    stateKey: "incidentStateId",
    stateRelation: "incidentState",
    definition: IncidentMeasurement,
    value: IncidentMeasurementValue,
    measurementKey: "incidentMeasurementId",
    stateColumnPrefix: "Incident",
    definitions: incidentMeasurementDefinitions,
    timestamps: (record) => {
      return {
        "Declared At": record.declaredAt,
        "Created At": record.createdAt,
        "Timeline Start": record.declaredAt || record.createdAt,
        "Impact Started At": record.impactStartedAt,
        "Postmortem Posted At": record.postmortemPostedAt,
        "First Paged At": record.firstPagedAt,
      };
    },
    /*
     * Recorded after the fact, or once somebody is paged: still to come
     * once the incident is resolved, as the server leaves them.
     */
    laterTimestamps: [
      "Impact Started At",
      "Postmortem Posted At",
      "First Paged At",
    ],
    roles: (state) => {
      return [
        state?.isCreatedState ? "Created" : null,
        state?.isAcknowledgedState ? "Acknowledged" : null,
        state?.isResolvedState ? "Resolved" : null,
      ].filter(Boolean);
    },
  },
  {
    parent: Alert,
    parentKey: "alertId",
    timeline: AlertStateTimeline,
    stateKey: "alertStateId",
    stateRelation: "alertState",
    definition: AlertMeasurement,
    value: AlertMeasurementValue,
    measurementKey: "alertMeasurementId",
    stateColumnPrefix: "Alert",
    definitions: alertMeasurementDefinitions,
    timestamps: (record) => {
      return {
        "Created At": record.createdAt,
        "Timeline Start": record.createdAt,
        "Impact Started At": record.impactStartedAt,
        "First Paged At": record.firstPagedAt,
      };
    },
    laterTimestamps: ["Impact Started At", "First Paged At"],
    roles: (state) => {
      return [
        state?.isCreatedState ? "Created" : null,
        state?.isAcknowledgedState ? "Acknowledged" : null,
        state?.isResolvedState ? "Resolved" : null,
      ].filter(Boolean);
    },
  },
  {
    parent: ScheduledMaintenance,
    parentKey: "scheduledMaintenanceId",
    timeline: ScheduledMaintenanceStateTimeline,
    stateKey: "scheduledMaintenanceStateId",
    stateRelation: "scheduledMaintenanceState",
    definition: ScheduledMaintenanceMeasurement,
    value: ScheduledMaintenanceMeasurementValue,
    measurementKey: "scheduledMaintenanceMeasurementId",
    stateColumnPrefix: "ScheduledMaintenance",
    definitions: scheduledMaintenanceMeasurementDefinitions,
    timestamps: (record) => {
      return {
        "Scheduled Starts At": record.startsAt,
        "Scheduled Ends At": record.endsAt,
        "Created At": record.createdAt,
        "Timeline Start": record.createdAt,
      };
    },
    laterTimestamps: [],
    roles: (state) => {
      return [
        state?.isScheduledState ? "Scheduled" : null,
        state?.isOngoingState ? "Ongoing" : null,
        state?.isEndedState ? "Ended" : null,
        state?.isResolvedState ? "Resolved" : null,
      ].filter(Boolean);
    },
  },
];

// The anchor one end of a definition is, as the server's toAnchor builds it.
function measurementAnchor(domain, record, definition, end) {
  const anchorType = definition[`${end}AnchorType`];
  const role = definition[`${end}${domain.stateColumnPrefix}StateRole`];
  const state = definition[`${end}${domain.stateColumnPrefix}State`];
  const occurrence = definition[`${end}StateOccurrence`] || "First";

  if (anchorType === MeasurementAnchorKind.StateEntered) {
    return {
      kind: MeasurementAnchorKind.StateEntered,
      label: state?.name || "The chosen state",
      stateId: state?._id?.toString(),
      stateOrder: state?.order,
      occurrence,
      isDanglingStateReference: !state,
    };
  }

  if (anchorType === MeasurementAnchorKind.StateRoleEntered) {
    return {
      kind: MeasurementAnchorKind.StateRoleEntered,
      label: `The ${String(role || "").toLowerCase()} state`,
      stateRole: role,
      occurrence,
    };
  }

  return {
    kind: MeasurementAnchorKind.Timestamp,
    label: anchorType,
    timestamp: domain.timestamps(record)[anchorType],
    canResolveAfterTerminalState: domain.laterTimestamps.includes(anchorType),
  };
}

let measurementValueCounter = 0;

/*
 * When a work-out happened, on the server's clock: a moment later each
 * time, as the server's own clock moves on while the page's is pinned, so a
 * page can tell the values worked out after a state change from the ones it
 * had (haveEventMeasurementsCaughtUp).
 */
let measurementComputeCounter = 0;

function measurementComputedAt() {
  measurementComputeCounter += 1;
  return new Date(NOW.getTime() + measurementComputeCounter);
}

// The ones no event has a value for yet: just created.
function isWorkedOutYet(definition) {
  return definition.name !== "Time to close";
}

/*
 * Works every measurement of one event out again from its timeline, and
 * replaces its stored values, as IncidentMeasurementValueService and its
 * twins do.
 */
function recomputeMeasurements(domain, parentId) {
  const record = table(domain.parent).find((item) => {
    return String(item._id) === String(parentId);
  });
  const definitions = table(domain.definition).filter(isWorkedOutYet);

  if (!record || definitions.length === 0) {
    return;
  }

  const computedAt = measurementComputedAt();

  const timeline = table(domain.timeline)
    .filter((entry) => {
      return String(entry[domain.parentKey]) === String(parentId);
    })
    .map((entry) => {
      const state = entry[domain.stateRelation];
      return {
        id: String(entry._id),
        stateId: String(entry[domain.stateKey]),
        stateName: state?.name,
        stateOrder: state?.order,
        stateRoles: domain.roles(state),
        startsAt: entry.startsAt,
      };
    });

  const evaluations = MeasurementEvaluator.evaluate({
    definitions: definitions.map((definition) => {
      return {
        id: String(definition._id),
        name: definition.name,
        start: measurementAnchor(domain, record, definition, "start"),
        end: measurementAnchor(domain, record, definition, "end"),
      };
    }),
    timeline,
  });

  const values = table(domain.value);

  for (const evaluation of evaluations) {
    const existing = values.findIndex((value) => {
      return (
        String(value[domain.parentKey]) === String(parentId) &&
        String(value[domain.measurementKey]) === evaluation.measurementId
      );
    });

    measurementValueCounter += 1;

    const value = {
      _id: uuid("91000000", measurementValueCounter),
      projectId: projectObjectId,
      [domain.parentKey]: new ObjectID(String(parentId)),
      [domain.measurementKey]: new ObjectID(evaluation.measurementId),
      status: evaluation.status,
      statusMessage: evaluation.statusMessage,
      startedAt: evaluation.startedAt
        ? new Date(evaluation.startedAt)
        : undefined,
      endedAt: evaluation.endedAt ? new Date(evaluation.endedAt) : undefined,
      valueInSeconds: evaluation.valueInSeconds,
      computedAt,
    };

    if (existing >= 0) {
      values.splice(existing, 1, value);
    } else {
      values.push(value);
    }
  }
}

// The state timeline model a state change was written to: which domain.
function recomputeMeasurementsAfterStateChange(timelineModelName, parentId) {
  const domain = MEASUREMENT_DOMAINS.find((item) => {
    return tableName(item.timeline) === timelineModelName;
  });

  if (domain) {
    recomputeMeasurements(domain, parentId);
  }
}

for (const domain of MEASUREMENT_DOMAINS) {
  // Registered even when empty: the pages read them, and that is modelled.
  table(domain.definition);
  table(domain.value);

  if (measurementsMode === "none") {
    continue;
  }

  for (const definition of domain.definitions) {
    table(domain.definition).push(definition);
  }

  for (const record of table(domain.parent)) {
    recomputeMeasurements(domain, record._id);
  }
}

/*
 * ---------------------------------------------------------------------------
 * AI investigations
 * ---------------------------------------------------------------------------
 */
const MODEL_NAME = "claude-sonnet-4-5";

function iso(date) {
  return date.toISOString();
}

// One point per minute from `start` to `end`, shaped by `valueAt(date)`.
function series(name, start, end, valueAt) {
  const points = [];
  for (let time = start.getTime(); time < end.getTime(); time += MINUTE) {
    const date = new Date(time);
    points.push({ x: iso(date), y: valueAt(date) });
  }
  return { name, points };
}

function wobble(date, amplitude) {
  const minute = Math.floor(date.getTime() / MINUTE);
  return Math.round(Math.sin(minute / 2.3) * amplitude);
}

const incidentWindow = { start: at("17:00"), end: at("18:20") };

const INCIDENT_CITATIONS = [
  {
    toolName: "search_incidents",
    queryArguments: {
      searchText: "checkout latency",
      createdWithinHours: 2160,
      limit: 10,
    },
    label: 'Incident search "checkout latency" (3 found)',
    rowCount: 3,
    durationInMs: 412,
    target: { type: AIChatCitationTargetType.Incidents },
    isPinnedToInvestigationTime: false,
    widget: {
      type: AIChatWidgetType.IncidentList,
      title: 'Incident search "checkout latency"',
      data: {
        items: [1036, 1029, 1017].map((number) => {
          const record = table(Incident).find((item) => {
            return item.incidentNumber === number;
          });
          return {
            id: record._id,
            incidentNumber: number,
            title: record.title,
            state: record.currentIncidentState.name,
            severity: record.incidentSeverity.name,
            createdAt: iso(record.createdAt),
            rootCause: record.rootCause,
          };
        }),
      },
    },
  },
  {
    toolName: "query_metrics",
    queryArguments: {
      metricName: "http.server.request.duration",
      aggregationType: "P95",
      startTime: iso(incidentWindow.start),
      endTime: iso(incidentWindow.end),
      entityId: ID.service(1),
    },
    label: `P95(http.server.request.duration), ${iso(incidentWindow.start)} – ${iso(incidentWindow.end)}`,
    rowCount: 80,
    durationInMs: 1180,
    target: { type: AIChatCitationTargetType.Metrics },
    isPinnedToInvestigationTime: true,
    widget: {
      type: AIChatWidgetType.TimeSeriesChart,
      title: "p95 request duration — checkout-api",
      description: "P95(http.server.request.duration), 1 minute buckets",
      data: {
        xIsTime: true,
        unit: "ms",
        valueLabel: "p95",
        series: [
          series(
            "checkout-api",
            incidentWindow.start,
            incidentWindow.end,
            (date) => {
              if (date >= at("17:59") && date < at("18:11")) {
                return 2350 + wobble(date, 90);
              }
              if (date >= at("17:55") && date < at("17:59")) {
                return 900 + wobble(date, 120);
              }
              return 310 + wobble(date, 25);
            },
          ),
        ],
      },
    },
  },
  {
    toolName: "search_logs",
    queryArguments: {
      startTime: "2026-09-14T17:45:00.000Z",
      endTime: "2026-09-14T18:15:00.000Z",
      bodySearchText: "pool",
      serviceId: ID.service(1),
      limit: 50,
    },
    label:
      "Logs 2026-09-14T17:45:00.000Z – 2026-09-14T18:15:00.000Z (50 shown)",
    rowCount: 50,
    durationInMs: 864,
    target: { type: AIChatCitationTargetType.Logs },
    isPinnedToInvestigationTime: true,
    isTruncated: true,
    widget: {
      type: AIChatWidgetType.Table,
      title: 'Logs matching "pool" — checkout-api',
      data: {
        columns: [
          { key: "time", title: "Time", type: "date" },
          { key: "severity", title: "Severity" },
          { key: "body", title: "Message" },
          { key: "traceId", title: "Trace" },
        ],
        rows: [
          [
            "17:52:04",
            "INFO",
            "checkout-api 2026.09.14-2 starting: db pool configured max=10 idle=2 (was max=40)",
            "",
          ],
          [
            "17:58:12",
            "WARN",
            "db pool at capacity: 10/10 connections in use, 14 waiting",
            "",
          ],
          [
            "17:59:40",
            "ERROR",
            "timeout acquiring connection from pool after 2000ms (POST /api/checkout)",
            "5c1e0b7a9d2f4e6b8a3c1d5e7f9b2a4c",
          ],
          [
            "18:03:18",
            "ERROR",
            "timeout acquiring connection from pool after 2000ms (POST /api/checkout)",
            "7d2f1c3b5a6e4f8091a2b3c4d5e6f708",
          ],
          [
            "18:10:02",
            "INFO",
            "checkout-api 2026.09.14-1 starting: db pool configured max=40 idle=5",
            "",
          ],
        ].map(([time, severity, body, traceId]) => {
          return { time: iso(at(time)), severity, body, traceId };
        }),
      },
    },
  },
  {
    toolName: "lookup_context",
    queryArguments: { type: "service", nameSearch: "checkout" },
    label: "Telemetry services (1 found)",
    rowCount: 1,
    durationInMs: 96,
    canLoadRows: false,
  },
  {
    toolName: "recent_changes",
    queryArguments: {
      startTime: "2026-09-13T18:02:00.000Z",
      endTime: "2026-09-14T18:02:00.000Z",
      limitPerSource: 20,
    },
    label:
      "Changes 2026-09-13T18:02:00.000Z → 2026-09-14T18:02:00.000Z (3 events)",
    rowCount: 3,
    durationInMs: 522,
    isPinnedToInvestigationTime: true,
    text: [
      "at                        change                     detail",
      "2026-09-14T17:58:30.000Z  monitor status change      Orders DB connection pool: Operational → Degraded",
      "2026-09-14T18:01:00.000Z  monitor status change      Checkout API p95 latency: Operational → Degraded",
      "2026-09-10T09:00:00.000Z  scheduled_maintenance      #58 Primary database failover drill (scheduled)",
    ].join("\n"),
  },
  {
    toolName: "query_metrics",
    queryArguments: {
      metricName: "db.client.connections.usage",
      aggregationType: "Max",
      startTime: iso(incidentWindow.start),
      endTime: iso(incidentWindow.end),
      entityId: ID.service(1),
    },
    label: `Max(db.client.connections.usage), ${iso(incidentWindow.start)} – ${iso(incidentWindow.end)}`,
    rowCount: 80,
    durationInMs: 1034,
    target: { type: AIChatCitationTargetType.Metrics },
    isPinnedToInvestigationTime: true,
    widget: {
      type: AIChatWidgetType.TimeSeriesChart,
      title: "Connections in use — checkout-api → orders-db",
      description: "Max(db.client.connections.usage), 1 minute buckets",
      data: {
        xIsTime: true,
        unit: "connections",
        valueLabel: "max",
        series: [
          series(
            "checkout-api",
            incidentWindow.start,
            incidentWindow.end,
            (date) => {
              if (date >= at("17:58") && date < at("18:11")) {
                return 10;
              }
              if (date >= at("17:52") && date < at("17:58")) {
                return 8 + Math.abs(wobble(date, 1));
              }
              return 14 + wobble(date, 3);
            },
          ),
        ],
      },
    },
  },
  {
    toolName: "get_trace",
    queryArguments: { traceId: "5c1e0b7a9d2f4e6b8a3c1d5e7f9b2a4c" },
    label: "Trace 5c1e0b7a9d2f4e6b8a3c1d5e7f9b2a4c (38 spans)",
    rowCount: 38,
    durationInMs: 640,
    target: {
      type: AIChatCitationTargetType.TraceView,
      params: { traceId: "5c1e0b7a9d2f4e6b8a3c1d5e7f9b2a4c" },
    },
    isPinnedToInvestigationTime: true,
    widget: {
      type: AIChatWidgetType.TraceWaterfall,
      title: "Trace 5c1e0b7a…2a4c — POST /api/checkout",
      data: {
        totalDurationMs: 2310,
        spans: [
          [
            "a1",
            undefined,
            "POST /api/checkout",
            0,
            2310,
            true,
            "checkout-api",
          ],
          ["a2", "a1", "load cart", 12, 48, false, "checkout-api"],
          ["a3", "a1", "pg.pool.connect", 64, 1940, true, "checkout-api"],
          ["a4", "a1", "INSERT orders", 2008, 96, false, "orders-db"],
          ["a5", "a1", "reserve inventory", 2110, 120, false, "checkout-api"],
          [
            "a6",
            "a1",
            "publish order.created",
            2236,
            58,
            false,
            "checkout-api",
          ],
        ].map(
          ([
            spanId,
            parentSpanId,
            name,
            startOffsetMs,
            durationMs,
            isError,
            serviceName,
          ]) => {
            return {
              spanId,
              parentSpanId,
              name,
              startOffsetMs,
              durationMs,
              isError,
              serviceName,
            };
          },
        ),
      },
    },
  },
  {
    toolName: "top_exceptions",
    queryArguments: {
      lastSeenWithinHours: 1,
      includeResolved: false,
      limit: 10,
    },
    label: "Top exceptions, last 1h (0 found)",
    rowCount: 0,
    durationInMs: 288,
    target: { type: AIChatCitationTargetType.Exceptions },
    isPinnedToInvestigationTime: false,
    /*
     * An empty re-run has no widget; the server's own explanation comes back
     * as text and is shown next to "No rows returned.".
     */
    text: "No unresolved exception groups were seen in the last 1 hour for checkout-api or orders-db.",
  },
  {
    toolName: "query_monitors",
    queryArguments: { problemsOnly: true, limit: 20 },
    label: "Monitors with problems (2 found)",
    rowCount: 2,
    durationInMs: 350,
    target: { type: AIChatCitationTargetType.Monitors },
    isPinnedToInvestigationTime: false,
    widget: {
      type: AIChatWidgetType.Table,
      title: "Monitors with problems",
      data: {
        columns: [
          { key: "name", title: "Monitor" },
          { key: "type", title: "Type" },
          { key: "currentStatus", title: "Status" },
        ],
        rows: [
          {
            name: "Checkout API p95 latency",
            type: "API",
            currentStatus: "Degraded",
          },
          {
            name: "Orders DB connection pool",
            type: "Metrics",
            currentStatus: "Degraded",
          },
        ],
      },
    },
  },
  {
    toolName: "get_incident_timeline",
    queryArguments: { incidentId: ID.incident(INCIDENT_NUMBER), limit: 50 },
    label: `Incident #${INCIDENT_NUMBER} timeline (1 entry)`,
    rowCount: 1,
    durationInMs: 204,
    target: {
      type: AIChatCitationTargetType.IncidentView,
      params: { incidentId: ID.incident(INCIDENT_NUMBER) },
    },
    isPinnedToInvestigationTime: false,
    widget: {
      type: AIChatWidgetType.Table,
      title: `Incident #${INCIDENT_NUMBER} timeline`,
      data: {
        columns: [
          { key: "at", title: "At", type: "date" },
          { key: "state", title: "State" },
          { key: "by", title: "By" },
        ],
        rows: [
          { at: iso(at("18:01")), state: "Created", by: "eu-west-1 probe" },
        ],
      },
    },
  },
];

const INCIDENT_ANALYSIS = [
  `**Summary** — Checkout API p95 latency passed 2s at 18:01 UTC because checkout-api restarted at 17:52 with its orders-db connection pool capped at 10 connections instead of 40, so requests queued for a connection [C2][C3][C6]. This is the same pool exhaustion recorded on prior incidents #1017, #1029 and #1036 [C1].`,
  // ?impact=on: who and what it hurts, first, as the persona asks.
  ...(impactMode
    ? [
        [
          "**Impact**",
          "- **Users:** about 1,240 of 9,800 checkout requests took over 2 s or failed between 17:58 and 18:11 UTC - root spans of checkout-api, counted with query_traces; requests, not users [C7].",
          "- **Services:** checkout-api, and the storefront, which calls it for every checkout; orders-db waited on the pool, not on its own load [C6][C9].",
          "- **SLOs:** Checkout latency is At Risk - 99.62% of requests under 2 s against its 99.9% target over a rolling 30 days, 41% of its error budget left, burning it at 6.2x [C2].",
        ].join("\n"),
      ]
    : []),
  `**Most likely root cause** — Release 2026.09.14-2 of checkout-api started at 17:52:04 with \`db pool configured max=10\` (previously max=40) [C3]. Under normal evening load the pool sat at its 10-connection ceiling from 17:58 [C6], checkout requests waited up to 2s for a connection and p95 latency rose from about 310 ms to 2.35 s [C2]. The slowest sampled trace spent 1.94 s of 2.31 s in \`pg.pool.connect\` [C7]. No new exception groups appeared in the last hour, so this is capacity, not a code fault [C8]. Incidents #1017, #1029 and #1036 were resolved with the same root cause [C1].`,
  [
    "**Evidence**",
    "- p95 of `http.server.request.duration` for checkout-api rose from ~310 ms to 2.35 s between 17:55 and 17:59 UTC [C2]",
    "- `db.client.connections.usage` stayed pinned at 10 from 17:58 to 18:11 UTC [C6]",
    '- checkout-api logged "timeout acquiring connection from pool after 2000ms" repeatedly after the 17:52 restart [C3]',
    "- Trace 5c1e0b7a… spent 1.94 s waiting in `pg.pool.connect` [C7]",
    "- Two monitors were degraded at investigation time: Checkout API p95 latency and Orders DB connection pool [C9]",
  ].join("\n"),
  // ?ruledout=on: the other causes it checked, as the persona asks.
  ...(ruledOutMode
    ? [
        [
          "**Ruled out**",
          "- **The orders database itself:** its CPU stayed under 30% and no query slowed while the pool was full [C6].",
          "- **A traffic spike:** checkout requests per minute were flat against the same hour last week [C2].",
          "- **The cloud underneath:** AWS Health lists no event for us-east-1 in the hour [C5].",
        ].join("\n"),
      ]
    : []),
  [
    "**Suggested next steps**",
    "1. Roll checkout-api back to 2026.09.14-1, or redeploy with `DB_POOL_MAX=40`, and confirm p95 returns below 500 ms.",
    "2. Add a release check that fails when `DB_POOL_MAX` is lower than the production baseline.",
    "3. Link this incident to #1017, #1029 and #1036 and alert on `db.client.connections.usage` above 90% of the pool size.",
  ].join("\n"),
].join("\n\n");

const INCIDENT_TLDR =
  "checkout-api restarted at 17:52 with its database pool cut from 40 to 10 connections, so checkout requests queued and p95 latency passed 2s — the same pool exhaustion as #1017, #1029 and #1036.";

// ?tldr=long: exactly the server's 320-character cap.
const INCIDENT_LONG_TLDR =
  "checkout-api release 2026.09.14-2 restarted at 17:52:04 with DB_POOL_MAX=10 instead of 40, so requests waited up to 2s in pg.pool.connect for an orders-db connection and p95 latency rose from ~310 ms to 2.35 s (db.client.connections.usage pinned at 10/10). Rolling back to 2026.09.14-1 cleared it, as in #1017 and #1029.";

const alertWindow = { start: at("17:30"), end: at("18:10") };

const ALERT_CITATIONS = [
  {
    toolName: "query_alerts",
    queryArguments: { state: "resolved", createdWithinHours: 720, limit: 20 },
    label: "Resolved alerts, last 720h (1 found)",
    rowCount: 1,
    durationInMs: 318,
    target: { type: AIChatCitationTargetType.Alerts },
    isPinnedToInvestigationTime: false,
    widget: {
      type: AIChatWidgetType.AlertList,
      title: "Resolved alerts, last 720h",
      data: {
        items: [
          {
            id: ID.alert(298),
            alertNumber: 298,
            title: "Payment webhook 5xx rate above 5%",
            state: "Resolved",
            severity: "High",
            monitor: "Payment webhook error rate",
            createdAt: "2026-08-29T11:14:00.000Z",
          },
        ],
      },
    },
  },
  {
    toolName: "query_metrics",
    queryArguments: {
      metricName: "payments.webhook.error_ratio",
      aggregationType: "Avg",
      startTime: iso(alertWindow.start),
      endTime: iso(alertWindow.end),
      entityId: ID.service(3),
    },
    label: `Avg(payments.webhook.error_ratio), ${iso(alertWindow.start)} – ${iso(alertWindow.end)}`,
    rowCount: 40,
    durationInMs: 910,
    target: { type: AIChatCitationTargetType.Metrics },
    isPinnedToInvestigationTime: true,
    widget: {
      type: AIChatWidgetType.TimeSeriesChart,
      title: "Webhook 5xx ratio — payments-webhooks",
      data: {
        xIsTime: true,
        unit: "%",
        valueLabel: "avg",
        series: [
          series(
            "payments-webhooks",
            alertWindow.start,
            alertWindow.end,
            (date) => {
              if (date >= at("17:36")) {
                return (
                  Math.min(
                    8,
                    1 + (date.getTime() - at("17:36").getTime()) / (4 * MINUTE),
                  ) + wobble(date, 0.4)
                );
              }
              return 0.3;
            },
          ),
        ],
      },
    },
  },
  {
    toolName: "search_logs",
    queryArguments: {
      startTime: "2026-09-14T17:30:00.000Z",
      endTime: "2026-09-14T18:06:00.000Z",
      bodySearchText: "ledger",
      serviceId: ID.service(3),
      limit: 50,
    },
    label:
      "Logs 2026-09-14T17:30:00.000Z – 2026-09-14T18:06:00.000Z (50 shown)",
    rowCount: 50,
    durationInMs: 702,
    target: { type: AIChatCitationTargetType.Logs },
    isPinnedToInvestigationTime: true,
    isTruncated: true,
    widget: {
      type: AIChatWidgetType.Table,
      title: 'Logs matching "ledger" — payments-webhooks',
      data: {
        columns: [
          { key: "time", title: "Time", type: "date" },
          { key: "severity", title: "Severity" },
          { key: "body", title: "Message" },
        ],
        rows: [
          [
            "17:35:10",
            "INFO",
            "ledger client reloaded config: connectTimeout=1000ms (was 5000ms)",
          ],
          [
            "17:37:44",
            "ERROR",
            "ledger write timed out after 1000ms; responding 502 to provider callback",
          ],
          [
            "17:52:03",
            "ERROR",
            "ledger write timed out after 1000ms; responding 502 to provider callback",
          ],
        ].map(([time, severity, body]) => {
          return { time: iso(at(time)), severity, body };
        }),
      },
    },
  },
  {
    toolName: "lookup_context",
    queryArguments: { type: "service", nameSearch: "payments" },
    label: "Telemetry services (1 found)",
    rowCount: 1,
    durationInMs: 88,
    canLoadRows: false,
  },
  {
    toolName: "recent_changes",
    queryArguments: {
      startTime: "2026-09-13T18:07:00.000Z",
      endTime: "2026-09-14T18:07:00.000Z",
      limitPerSource: 20,
    },
    label:
      "Changes 2026-09-13T18:07:00.000Z → 2026-09-14T18:07:00.000Z (2 events)",
    rowCount: 2,
    durationInMs: 470,
    isPinnedToInvestigationTime: true,
    text: [
      "at                        change                     detail",
      "2026-09-14T17:40:12.000Z  monitor status change      Payment webhook error rate: Operational → Degraded",
      "2026-09-10T09:00:00.000Z  scheduled_maintenance      #58 Primary database failover drill (scheduled)",
    ].join("\n"),
  },
  {
    toolName: "query_traces",
    queryArguments: {
      groupBy: "name",
      metric: "errorRate",
      serviceId: ID.service(3),
      startTime: iso(alertWindow.start),
      endTime: iso(alertWindow.end),
    },
    label: `Trace analytics by name (errorRate), ${iso(alertWindow.start)} – ${iso(alertWindow.end)}`,
    rowCount: 6,
    durationInMs: 1210,
    target: { type: AIChatCitationTargetType.Traces },
    isPinnedToInvestigationTime: true,
    widget: {
      type: AIChatWidgetType.Table,
      title: "Error rate by span name — payments-webhooks",
      data: {
        columns: [
          { key: "name", title: "Span" },
          { key: "errorRate", title: "Error rate", type: "number" },
          { key: "count", title: "Spans", type: "number" },
        ],
        rows: [
          { name: "ledger.write", errorRate: 7.9, count: 4120 },
          { name: "POST /webhooks/payments", errorRate: 7.8, count: 4133 },
          { name: "verify signature", errorRate: 0, count: 4133 },
        ],
      },
    },
  },
  {
    toolName: "get_trace",
    queryArguments: { traceId: "9e4d2c1b0a8f7e6d5c4b3a2918273645" },
    label: "Trace 9e4d2c1b0a8f7e6d5c4b3a2918273645 (14 spans)",
    rowCount: 14,
    durationInMs: 402,
    target: {
      type: AIChatCitationTargetType.TraceView,
      params: { traceId: "9e4d2c1b0a8f7e6d5c4b3a2918273645" },
    },
    isPinnedToInvestigationTime: true,
    widget: {
      type: AIChatWidgetType.TraceWaterfall,
      title: "Trace 9e4d2c1b…3645 — POST /webhooks/payments",
      data: {
        totalDurationMs: 1042,
        spans: [
          {
            spanId: "b1",
            name: "POST /webhooks/payments",
            startOffsetMs: 0,
            durationMs: 1042,
            isError: true,
            serviceName: "payments-webhooks",
          },
          {
            spanId: "b2",
            parentSpanId: "b1",
            name: "verify signature",
            startOffsetMs: 4,
            durationMs: 11,
            isError: false,
            serviceName: "payments-webhooks",
          },
          {
            spanId: "b3",
            parentSpanId: "b1",
            name: "ledger.write",
            startOffsetMs: 20,
            durationMs: 1001,
            isError: true,
            serviceName: "payments-webhooks",
          },
        ],
      },
    },
  },
  {
    toolName: "top_exceptions",
    queryArguments: {
      lastSeenWithinHours: 1,
      includeResolved: false,
      limit: 10,
    },
    label: "Top exceptions, last 1h (2 found)",
    rowCount: 2,
    durationInMs: 250,
    target: { type: AIChatCitationTargetType.Exceptions },
    isPinnedToInvestigationTime: false,
    widget: {
      type: AIChatWidgetType.ExceptionList,
      title: "Top exceptions, last 1h",
      data: {
        items: [
          {
            type: "LedgerTimeoutError",
            message: "ledger write timed out after 1000ms",
            occurrences: 318,
            lastSeenAt: iso(at("18:05:40")),
            isResolved: false,
          },
          {
            type: "UpstreamResponseError",
            message: "responding 502 to payment provider callback",
            occurrences: 311,
            lastSeenAt: iso(at("18:05:41")),
            isResolved: false,
          },
        ],
      },
    },
  },
  {
    toolName: "query_monitors",
    queryArguments: { monitorId: ID.monitor(3) },
    label: "Monitor Payment webhook error rate + status timeline",
    rowCount: 4,
    durationInMs: 330,
    target: {
      type: AIChatCitationTargetType.MonitorView,
      params: { monitorId: ID.monitor(3) },
    },
    isPinnedToInvestigationTime: false,
    widget: {
      type: AIChatWidgetType.Table,
      title: "Payment webhook error rate — status timeline",
      data: {
        columns: [
          { key: "at", title: "At", type: "date" },
          { key: "status", title: "Status" },
        ],
        rows: [
          { at: iso(at("17:40:12")), status: "Degraded" },
          { at: "2026-08-29T11:41:00.000Z", status: "Operational" },
        ],
      },
    },
  },
  {
    toolName: "get_alert_timeline",
    queryArguments: { alertId: ID.alert(ALERT_NUMBER), limit: 50 },
    label: `Alert #${ALERT_NUMBER} timeline (1 entry)`,
    rowCount: 1,
    durationInMs: 190,
    target: {
      type: AIChatCitationTargetType.AlertView,
      params: { alertId: ID.alert(ALERT_NUMBER) },
    },
    isPinnedToInvestigationTime: false,
    widget: {
      type: AIChatWidgetType.Table,
      title: `Alert #${ALERT_NUMBER} timeline`,
      data: {
        columns: [
          { key: "at", title: "At", type: "date" },
          { key: "state", title: "State" },
        ],
        rows: [{ at: iso(at("18:06")), state: "Created" }],
      },
    },
  },
];

const ALERT_ANALYSIS = [
  "**Summary** — payments-webhooks started answering payment provider callbacks with 502 at 17:37 UTC because its ledger client reloaded with a 1s connect timeout (was 5s) and ledger writes slower than that now fail [C2][C3]. Alert #298 on Aug 29 had the same cause [C1].",
  "**Most likely root cause** — At 17:35:10 the ledger client in payments-webhooks reloaded `connectTimeout=1000ms` [C3]. `ledger.write` spans now fail at a 7.9% rate [C6] and a sampled failing callback spent 1,001 ms in `ledger.write` before returning 502 [C7]. The webhook 5xx ratio climbed from 0.3% to 7.8% [C2]. `LedgerTimeoutError` is the top exception group of the last hour, with 318 occurrences [C8].",
  [
    "**Evidence**",
    "- `payments.webhook.error_ratio` rose from 0.3% to 7.8% after 17:36 UTC [C2]",
    '- "ledger client reloaded config: connectTimeout=1000ms (was 5000ms)" at 17:35:10 [C3]',
    "- `ledger.write` error rate 7.9% across 4,120 spans [C6]",
    "- Monitor Payment webhook error rate went Degraded at 17:40 [C9]",
  ].join("\n"),
  [
    "**Suggested next steps**",
    "1. Restore the ledger client `connectTimeout` to 5000 ms and confirm the 5xx ratio drops below 1%.",
    "2. Ask the payment provider to replay callbacks that received 502 since 17:37 UTC.",
    "3. Compare with the remediation notes on #298 and add a config check for the ledger timeout.",
  ].join("\n"),
].join("\n\n");

const ALERT_TLDR =
  "A 17:35 config reload cut the ledger client timeout from 5s to 1s, so slow ledger writes fail and payment webhooks return 502 — the same cause as alert #298.";

/*
 * The report as AIInvestigationEngine.buildBrandedMarkdown writes it. `lead`
 * is the runner's own line under the heading (a follow-up check's why).
 */
function brandedMarkdown(analysis, citations, toolCallCount, lead) {
  let markdown = `## \u{1F9E0} AI — Automated Root Cause Analysis\n\n${
    lead ? `${lead}\n\n` : ""
  }${analysis}`;
  if (citations.length > 0) {
    markdown += "\n\n**Evidence checked**";
    for (const citation of citations.slice(0, 15)) {
      markdown += `\n- **[${citation.id}]** ${citation.label} — ${citation.rowCount} row(s)`;
    }
  }
  markdown += `\n\n---\n*Investigated automatically by OneUptime AI — read-only, ${toolCallCount} quer${
    toolCallCount === 1 ? "y" : "ies"
  } run across your own telemetry${MODEL_NAME ? ` using ${MODEL_NAME}` : ""}. This is an AI-generated first pass; verify before acting.*`;
  return markdown;
}

/*
 * ?stall=: what an investigation the logs could not help read - the record's
 * traces and metrics, and (nomatch) three log searches that came back empty
 * - and the report it wrote: no cause found.
 */
function stallCitations(window) {
  const traces = {
    toolName: "query_traces",
    queryArguments: {
      startTime: iso(window.start),
      endTime: iso(window.end),
      statusCode: "Error",
    },
    label: `Error traces ${iso(window.start)} – ${iso(window.end)} (12 shown)`,
    rowCount: 12,
    durationInMs: 640,
    target: { type: AIChatCitationTargetType.Traces },
  };
  const metrics = {
    toolName: "query_metrics",
    queryArguments: {
      metricName: "http.server.request.duration",
      aggregationType: "P95",
      startTime: iso(window.start),
      endTime: iso(window.end),
    },
    label: "P95(http.server.request.duration)",
    rowCount: 30,
    durationInMs: 380,
    target: { type: AIChatCitationTargetType.Metrics },
  };

  if (stallMode !== "nomatch") {
    return [traces, metrics];
  }

  const logs = (bodySearchText) => {
    return {
      toolName: "search_logs",
      queryArguments: {
        startTime: iso(window.start),
        endTime: iso(window.end),
        severityTexts: ["Error", "Fatal"],
        ...(bodySearchText ? { bodySearchText } : {}),
      },
      label: `Logs ${iso(window.start)} – ${iso(window.end)} (0 shown)`,
      rowCount: 0,
      durationInMs: 210,
      target: { type: AIChatCitationTargetType.Logs },
    };
  };

  return [
    traces,
    logs(undefined),
    logs("checkout"),
    {
      toolName: "log_histogram",
      queryArguments: {
        startTime: iso(window.start),
        endTime: iso(window.end),
      },
      label: `Log volume by severity, ${iso(window.start)} – ${iso(window.end)}`,
      rowCount: 0,
      durationInMs: 180,
      target: { type: AIChatCitationTargetType.Logs },
    },
    metrics,
  ];
}

const STALL_ANALYSIS = [
  "**Summary** — Checkout requests failed with 502s from 17:58 UTC [C1].",
  "**Most likely root cause** — Could not determine. The error traces show the payment call failing, but nothing in the telemetry says why [C1].",
  stallMode === "nomatch"
    ? "**What I checked** — The checkout traces and latency around 17:58, and the logs of that hour, which had no lines about the failing calls [C2][C3][C4]."
    : "**What I checked** — The checkout traces and latency around 17:58. No logs were available to read.",
].join("\n\n");

const STALL_TLDR =
  "OneUptime AI could not tell why checkout requests failed: the traces show the payment call failing, and nothing says why.";

/*
 * The InvestigationStalled event's summary, as the engine writes it
 * (describeInvestigationLogStall, investigationLogStallToJSON).
 */
function stallSummary(investigation) {
  const searches = investigation.citations.filter((citation) => {
    return (
      citation.toolName === "search_logs" ||
      citation.toolName === "log_histogram"
    );
  }).length;
  const windowStart = new Date(
    investigation.createdAt.getTime() - 60 * 60 * 1000,
  );

  return {
    message:
      stallMode === "nologs"
        ? `No logs reached OneUptime from the hour before this ${investigation.subjectType} started, so OneUptime AI had none to read.`
        : `OneUptime AI searched the logs ${searches} times and found nothing about this ${investigation.subjectType}.`,
    logStall: {
      reason: stallMode === "nologs" ? "NoLogs" : "NoMatchingLogs",
      logSearchCount: searches,
      windowStart: iso(windowStart),
      windowEnd: iso(investigation.completedAt),
    },
  };
}

/*
 * ?impact=on: the numbers Incident #1042's run recorded with its report's
 * Impact section, as the engine records the block it takes off the
 * answer (Utils/AI/InvestigationImpactNumbers): an InvestigationImpact
 * event, which the folded Investigation step draws under the summary -
 * requests, not users, the two services and one of the two SLOs that
 * count checkout.
 */
function impactSummary() {
  const numbers = {
    users: { count: 1240, counted: InvestigationImpactCounted.Requests },
    services: { count: 2 },
    slos: { affected: 1, total: 2 },
  };

  return {
    message: describeInvestigationImpactNumbers(numbers),
    impactNumbers: investigationImpactNumbersToJSON(numbers),
  };
}

function defineInvestigation(spec) {
  if (stallMode) {
    spec = {
      ...spec,
      citations: stallCitations(spec.window),
      analysis: STALL_ANALYSIS,
      tldr: STALL_TLDR,
      references: [],
    };
  }
  const citations = spec.citations.map((citation, index) => {
    return { ...citation, id: `C${index + 1}` };
  });
  return {
    ...spec,
    citations,
    markdown: brandedMarkdown(
      spec.analysis,
      citations,
      citations.length,
      spec.lead,
    ),
    verdict: presetVerdict,
    verdictAt: presetVerdict ? at("18:10") : null,
  };
}

/*
 * ?fixing=: what auto-remediation recorded for Incident #1042 and Alert #311,
 * as AutoRemediationDecisionRecorder writes it - one Evaluated record each,
 * the entries naming each fix path's reason. The Remediation card draws
 * them, and tells the AI card whether fixing did anything.
 */
function remediationDecisionEntries() {
  if (fixingMode === "off") {
    return [{ lane: "Project", reason: "RemediationOff" }];
  }
  if (fixingMode === "ai-off") {
    return [{ lane: "Project", reason: "EnableAiOff" }];
  }
  if (fixingMode === "no-rule") {
    return [{ lane: "Rule", reason: "NotMatchedByAnyRule", rulesChecked: 2 }];
  }
  if (fixingMode === "rules-investigate") {
    return [
      {
        lane: "Rule",
        reason: "MatchedRulesDoNotFix",
        ruleId: uuid("79000000", 1),
        ruleName: "Checkout investigations",
        rulesChecked: 1,
      },
    ];
  }
  if (fixingMode === "acted") {
    return [
      {
        lane: "KubernetesCluster",
        reason: "ClusterRoundStarted",
        kubernetesClusterId: ID.kubernetesCluster(1),
        kubernetesClusterName: "prod-eu-west-1",
        remediationMode: "ApprovalRequired",
      },
      { lane: "Resource", reason: "ResourceSkippedForClusterRound" },
    ];
  }
  /*
   * Linked to cluster prod-eu-west-1, whose Fixes are off: OneUptime AI only
   * investigates there. While the record is open, turning them on makes it
   * try again (AutoRemediationRuleEngineService.onFixesTurnedOn).
   */
  if (fixingMode === "cluster-fixes-off") {
    return [
      {
        lane: "KubernetesCluster",
        reason: "ClusterFixesOff",
        kubernetesClusterId: ID.kubernetesCluster(1),
        kubernetesClusterName: "prod-eu-west-1",
      },
    ];
  }
  /*
   * Linked to cluster staging-us-east-1, whose Fixes are on but whose
   * Kubernetes AI agent never connected: OneUptime AI could not apply a
   * fix there. While the record is open, the agent connecting makes it
   * decide again (AutoRemediationRuleEngineService.onAgentConnected), and
   * the line says so under what to do.
   */
  if (fixingMode === "cluster-agent-not-connected") {
    return [
      {
        lane: "KubernetesCluster",
        reason: "ClusterNotReady",
        kubernetesClusterId: ID.kubernetesCluster(2),
        kubernetesClusterName: "staging-us-east-1",
        remediationMode: "RequireApproval",
        gaps: [
          {
            code: "ai_agent_not_connected",
            title: "The Kubernetes AI agent is not connected",
            description:
              "OneUptime AI runs kubectl on this cluster through the Kubernetes AI agent, and no agent has connected for this cluster yet.",
            nextStep:
              "Install the Kubernetes AI agent: helm upgrade --install kubernetes-agent oneuptime/kubernetes-agent --set aiAgent.enabled=true",
          },
        ],
      },
    ];
  }
  /*
   * Linked to nothing a fix acts on (#5293): no cluster, no resource with
   * an AI agent. The engine names the signal's monitors on both entries,
   * so the card can link them; one Ask AI declared has none.
   */
  if (
    fixingMode === "nothing-linked" ||
    fixingMode === "nothing-linked-monitor"
  ) {
    const named =
      fixingMode === "nothing-linked-monitor"
        ? [
            {
              id: monitors.checkoutLatency.id.toString(),
              name: monitors.checkoutLatency.name,
            },
          ]
        : [];
    return [
      {
        lane: "KubernetesCluster",
        reason: "ClusterNoneLinked",
        monitors: named,
      },
      { lane: "Resource", reason: "ResourceNoneLinked", monitors: named },
    ];
  }
  return [];
}

if (fixingMode !== "none") {
  insert(AutoRemediationDecision, {
    incidentId: new ObjectID(ID.incident(INCIDENT_NUMBER)),
    stage: "Evaluated",
    entries: remediationDecisionEntries(),
    createdAt: at("18:01", 21),
  });
  insert(AutoRemediationDecision, {
    alertId: new ObjectID(ID.alert(ALERT_NUMBER)),
    stage: "Evaluated",
    entries: remediationDecisionEntries(),
    createdAt: at("18:06", 16),
  });
}

/*
 * ---------------------------------------------------------------------------
 * A cloud fix and its dry run (?cloudfix=): OneUptime AI proposes, for
 * approval, scaling the checkout-api ECS service of the AWS account "prod"
 * out from 4 tasks to 8 - one command of a resource round's plan, as
 * RemediationExecutionRunner settles it - and OneUptime dry-ran the change
 * first (CloudChangeDryRun). The dry runs below say what the server keeps
 * of the Cloud AI agent's answer (readCloudDryRunOutcome): its own words,
 * after the verdict, the replaced-value line and the lead sentence.
 * ---------------------------------------------------------------------------
 */
const CLOUD_FIX_SUGGESTION_ID = uuid("93000000", 1);
const CLOUD_FIX_SERVICE =
  "arn:aws:ecs:us-east-1:123456789012:service/prod/checkout-api";
const CLOUD_FIX_COMMAND = `cloud scale-out ${CLOUD_FIX_SERVICE} --count 8`;

function cloudFixDryRun(mode, checkedAt) {
  if (mode === "would-run") {
    return {
      status: "WouldRun",
      checkedAt: checkedAt.toISOString(),
      summary: `It would make ecs:UpdateService with desiredCount, and nothing else.\nTo undo it: cloud scale-in ${CLOUD_FIX_SERVICE} --count 4`,
      replaced: { count: "4" },
      runnerJobId: uuid("94000000", 1),
    };
  }
  if (mode === "refused") {
    return {
      status: "WouldBeRefused",
      checkedAt: checkedAt.toISOString(),
      summary: `The agent only changes resources that carry the tag oneuptime-ai=allow (ONEUPTIME_AI_CLOUD_REQUIRED_TAG), and the ECS service ${CLOUD_FIX_SERVICE} does not. Add the tag to the resource to let OneUptime AI change it.`,
      runnerJobId: uuid("94000000", 1),
    };
  }
  if (mode === "failed") {
    return {
      status: "Failed",
      checkedAt: checkedAt.toISOString(),
      summary:
        "The Cloud AI agent did not pick up the command in time (within 60 seconds) — it may be offline, restarting or busy with other work. Nothing was run on the account.",
      runnerJobId: uuid("94000000", 1),
    };
  }
  if (mode === "running") {
    return { status: "Running", checkedAt: checkedAt.toISOString() };
  }
  return undefined;
}

/*
 * ?trackrecord=: how the same change went the last times OneUptime AI made
 * it on the account, as RemediationTrackRecordReader writes it on the
 * proposed change - the newest runs first, for the prior incidents.
 */
// One earlier run of a change or a runbook, for a prior incident.
function trackRecordRun(number, daysAgo, outcome) {
  return {
    subjectKind: "incident",
    subjectId: ID.incident(number),
    subjectNumber: `#${number}`,
    ranAt: new Date(
      NOW.getTime() - daysAgo * 24 * 60 * 60 * 1000,
    ).toISOString(),
    outcome,
  };
}

function cloudFixTrackRecord(mode) {
  const run = trackRecordRun;

  if (mode === "worked") {
    return {
      workedCount: 3,
      didNotWorkCount: 0,
      runs: [
        run(1036, 6, "Worked"),
        run(1029, 19, "Worked"),
        run(1017, 41, "Worked"),
      ],
    };
  }
  if (mode === "mixed") {
    return {
      workedCount: 2,
      didNotWorkCount: 1,
      runs: [
        run(1036, 6, "Worked"),
        run(1029, 19, "DidNotWork"),
        run(1017, 41, "Worked"),
      ],
    };
  }
  if (mode === "failed") {
    return {
      workedCount: 0,
      didNotWorkCount: 2,
      runs: [run(1036, 6, "DidNotWork"), run(1029, 19, "DidNotWork")],
    };
  }
  return undefined;
}

function cloudFixCommandPlan(dryRun) {
  const trackRecord = cloudFixTrackRecord(trackRecordMode);

  return {
    commands: [
      {
        sequence: 1,
        stepType: "ResourceCommand",
        runnerId: uuid("95000000", 1),
        runnerNameSnapshot: "Cloud AI agent",
        resourceType: "AwsAccount",
        resourceId: uuid("96000000", 1),
        resourceNameSnapshot: "prod",
        resourceCommandTier: "SafeWrite",
        command: CLOUD_FIX_COMMAND,
        timeoutInMs: 60000,
        rationale:
          "checkout-api's 4 tasks have run at 100% CPU since 17:52, and checkout requests queue behind them.",
        expectedEffect:
          "Twice the tasks take the queue: p95 latency falls back under 500 ms within 5 minutes.",
        policyVerdict: "RequiresApproval",
        ...(dryRun ? { dryRun } : {}),
        ...(trackRecord ? { trackRecord } : {}),
      },
    ],
  };
}

if (cloudFixMode) {
  insert(AutoRemediationSuggestion, {
    _id: CLOUD_FIX_SUGGESTION_ID,
    incidentId: new ObjectID(ID.incident(INCIDENT_NUMBER)),
    status: "Suggested",
    suggestionType: "CommandPlan",
    ruleNameSnapshot: 'AI remediation for AWS account "prod"',
    resourceType: "AwsAccount",
    resourceId: new ObjectID(uuid("96000000", 1)),
    commandPlan: cloudFixCommandPlan(
      cloudFixDryRun(
        cloudFixMode,
        cloudFixMode === "running" ? ago(20 * 1000) : ago(2 * 60 * 1000),
      ),
    ),
    createdAt: at("18:03", 12),
  });
}

/*
 * ---------------------------------------------------------------------------
 * A busy incident's fixes (?fixes=many), on the AI card's Remediation step:
 * each kind of fix OneUptime AI proposes or makes, in the states that put
 * the most on the step - the dense block the step draws as lines.
 * ---------------------------------------------------------------------------
 */
const KUBECTL_FIX_SUGGESTION_ID = uuid("93000000", 2);
const MCP_FIX_SUGGESTION_ID = uuid("93000000", 3);
const RUNBOOK_FIX_SUGGESTION_ID = uuid("93000000", 4);

function kubectlFixCommand(sequence, tier, command, words) {
  return {
    sequence,
    stepType: "Kubectl",
    runnerId: uuid("95000000", 2),
    runnerNameSnapshot: "kubernetes-agent/prod-eu-west-1",
    kubernetesClusterId: ID.kubernetesCluster(1),
    kubernetesClusterNameSnapshot: "prod-eu-west-1",
    kubectlTier: tier,
    command,
    timeoutInMs: 60000,
    policyVerdict: "RequiresApproval",
    ...words,
  };
}

function kubectlFixPlan(hasRun) {
  // Run the moment it is approved, as the approved-plan executor does.
  const ranAt = new Date().toISOString();
  const execution = (output) => {
    return hasRun
      ? {
          execution: {
            status: "Succeeded",
            exitCode: 0,
            output,
            startedAt: ranAt,
            completedAt: ranAt,
          },
        }
      : {};
  };
  return {
    commands: [
      kubectlFixCommand(
        1,
        "SafeWrite",
        "kubectl rollout restart deployment/checkout-api -n checkout",
        {
          rationale:
            "The 17:52 release left checkout-api's pods with a pool of 10 connections; new pods read DB_POOL_MAX=40 again.",
          expectedEffect:
            "Fresh pods open up to 40 connections and the queue drains within 2 minutes.",
          rollbackCommand:
            "kubectl rollout undo deployment/checkout-api -n checkout",
          ...execution("deployment.apps/checkout-api restarted"),
        },
      ),
      kubectlFixCommand(
        2,
        "RiskyWrite",
        "kubectl scale deployment/checkout-api --replicas=8 -n checkout",
        {
          rationale:
            "Until the new pods are ready, twice the replicas share the queued checkout requests.",
          expectedEffect: "p95 latency falls back under 500 ms.",
          rollbackCommand:
            "kubectl scale deployment/checkout-api --replicas=4 -n checkout",
          ...execution("deployment.apps/checkout-api scaled"),
        },
      ),
    ],
    ...(hasRun
      ? {
          executionStatus: "Completed",
          executionStartedAt: ranAt,
          executionCompletedAt: ranAt,
        }
      : {}),
  };
}

if (fixesMode === "many") {
  insert(AutoRemediationSuggestion, {
    _id: KUBECTL_FIX_SUGGESTION_ID,
    incidentId: new ObjectID(ID.incident(INCIDENT_NUMBER)),
    status: "Suggested",
    suggestionType: "CommandPlan",
    ruleNameSnapshot: 'AI remediation for cluster "prod-eu-west-1"',
    kubernetesClusterId: new ObjectID(ID.kubernetesCluster(1)),
    rationaleMarkdown:
      "The pool exhaustion follows the 17:52 restart. Restarting the deployment brings the configured pool back.",
    commandPlan: kubectlFixPlan(false),
    createdAt: at("18:04", 10),
    // ?approvals=first|mine: who approved it first, where and when.
    ...(approvalsMode === "first" || approvalsMode === "mine"
      ? firstApproval(
          approvalsMode === "first" ? people.jordan : people.maya,
          approvalsMode === "first" ? "Slack" : "Dashboard",
          at("18:06", 20),
        )
      : {}),
  });
  insert(AutoRemediationSuggestion, {
    _id: MCP_FIX_SUGGESTION_ID,
    incidentId: new ObjectID(ID.incident(INCIDENT_NUMBER)),
    status: "AutoExecuted",
    suggestionType: "McpToolCalls",
    ruleNameSnapshot: "Checkout fixes",
    mcpToolCallPlan: {
      calls: [
        {
          sequence: 1,
          serverId: uuid("97000000", 1),
          serverNameSnapshot: "Feature flags",
          toolName: "set_flag",
          arguments: { flag: "checkout-db-pool-v2", enabled: false },
          status: "Succeeded",
          wasMadeWithoutAsking: true,
          resultText: "checkout-db-pool-v2 is off in every environment.",
          startedAt: at("18:03", 40).toISOString(),
          completedAt: at("18:03", 41).toISOString(),
        },
        {
          sequence: 2,
          serverId: uuid("97000000", 2),
          serverNameSnapshot: "Status page",
          toolName: "post_update",
          arguments: { component: "Checkout", status: "degraded" },
          status: "Failed",
          wasMadeWithoutAsking: true,
          errorMessage: "The server did not answer within 30 seconds.",
          startedAt: at("18:03", 41).toISOString(),
          completedAt: at("18:04", 11).toISOString(),
        },
      ],
    },
    createdAt: at("18:03", 30),
  });
  insert(AutoRemediationSuggestion, {
    _id: RUNBOOK_FIX_SUGGESTION_ID,
    incidentId: new ObjectID(ID.incident(INCIDENT_NUMBER)),
    status: "Approved",
    suggestionType: "Runbook",
    ruleNameSnapshot: "Checkout fixes",
    runbookNameSnapshot: "Restart checkout-api pods",
    runbookId: new ObjectID(uuid("98000000", 1)),
    runbookExecutionId: new ObjectID(uuid("98100000", 1)),
    verificationStatus: "Verified",
    verificationNote:
      "p95 latency was back under 500 ms 4 minutes after the run.",
    createdAt: at("18:02", 50),
  });
}

/*
 * ---------------------------------------------------------------------------
 * A fix that ran, did not work and was rolled back (?fixes=rolled-back), the
 * Remediation step of issue #5598: a kubectl fix OneUptime AI ran on its own
 * on prod-eu-west-1 - raising checkout-api's memory request, which its Helm
 * release puts back on the next upgrade - after which p95 latency did not
 * recover, so the change was undone; the runbooks it looked through, none
 * of which applies; and a second round, which found no safe fix.
 * ---------------------------------------------------------------------------
 */
const ROLLED_BACK_FIX_SUGGESTION_ID = uuid("93000000", 5);
const NO_RUNBOOK_SUGGESTION_ID = uuid("93000000", 6);
const SECOND_ROUND_SUGGESTION_ID = uuid("93000000", 7);

if (fixesMode === "rolled-back") {
  insert(AutoRemediationSuggestion, {
    _id: ROLLED_BACK_FIX_SUGGESTION_ID,
    incidentId: new ObjectID(ID.incident(INCIDENT_NUMBER)),
    status: "AutoExecuted",
    suggestionType: "CommandPlan",
    ruleNameSnapshot: 'AI remediation for cluster "prod-eu-west-1"',
    kubernetesClusterId: new ObjectID(ID.kubernetesCluster(1)),
    rationaleMarkdown:
      "checkout-api's HPA is pinned at its 3-replica ceiling: each pod uses about **515Mi** against a **512Mi** memory request, so the memory-as-%-of-request metric reads ~99% against an 80% target and can never scale down. Raising the request to 1Gi brings the metric to ~50%.",
    commandPlan: {
      commands: [
        {
          ...kubectlFixCommand(
            1,
            "RiskyWrite",
            "kubectl set resources deployment/checkout-api -n checkout -c checkout-api --requests=memory=1Gi",
            {
              rationale:
                "Each pod's memory (~515Mi) exceeds its 512Mi request, so the HPA reads ~99% and stays at 3 replicas.",
              expectedEffect:
                "The deployment rolls out with a 1Gi memory request, and the HPA's metric falls from ~99% to ~50%.",
              rollbackCommand:
                "kubectl rollout undo deployment/checkout-api -n checkout",
            },
          ),
          wasAutoExecuted: true,
          gitOps: {
            controller: "Helm",
            ownerKind: "release",
            ownerName: "checkout",
            ownerNamespace: "checkout",
            evidence: "annotation meta.helm.sh/release-name",
            objectKind: "Deployment",
            objectName: "checkout-api",
            objectNamespace: "checkout",
            putsBack: true,
            reconcilesOnItsOwn: false,
            summary:
              "Helm release \"checkout\" (namespace checkout) declares deployment/checkout-api, and this change edits a container's resources: the release's next helm upgrade puts it back. Treat it as a stopgap - the lasting fix is the same change in the release's chart values.",
          },
          execution: {
            status: "Succeeded",
            exitCode: 0,
            output:
              "deployment.apps/checkout-api resource requirements updated",
            startedAt: at("18:04", 18).toISOString(),
            completedAt: at("18:04", 21).toISOString(),
          },
          rollbackExecution: {
            status: "Succeeded",
            exitCode: 0,
            output: "deployment.apps/checkout-api rolled back",
            startedAt: at("18:14", 25).toISOString(),
            completedAt: at("18:14", 27).toISOString(),
          },
        },
      ],
      executionStatus: "Completed",
      executionStartedAt: at("18:04", 18).toISOString(),
      executionCompletedAt: at("18:04", 21).toISOString(),
      rollbackStatus: "Completed",
    },
    verificationStatus: "Failed",
    verificationNote:
      "The AI command remediation completed but the service did not recover within the verification window — escalation continues as normal. Rollback completed: 1 command(s) undone.",
    verificationWindowMinutes: 10,
    verificationCompletedAt: at("18:14", 21),
    createdAt: at("18:04", 10),
  });
  insert(AutoRemediationSuggestion, {
    _id: NO_RUNBOOK_SUGGESTION_ID,
    incidentId: new ObjectID(ID.incident(INCIDENT_NUMBER)),
    status: "NoneApplicable",
    suggestionType: "Runbook",
    ruleNameSnapshot: "All incidents",
    rationaleMarkdown:
      "None of this project's 4 runbooks changes checkout-api's resources or restarts it, so none applies to this incident.",
    createdAt: at("18:04", 30),
  });
  insert(AutoRemediationSuggestion, {
    _id: SECOND_ROUND_SUGGESTION_ID,
    incidentId: new ObjectID(ID.incident(INCIDENT_NUMBER)),
    status: "NoneApplicable",
    suggestionType: "CommandPlan",
    ruleNameSnapshot: 'AI remediation for cluster "prod-eu-west-1" (round 2)',
    kubernetesClusterId: new ObjectID(ID.kubernetesCluster(1)),
    rationaleMarkdown:
      "Raising the memory request again would repeat the change that was just rolled back, and nothing else on the cluster explains the latency, so OneUptime AI proposes no change.",
    createdAt: at("18:15", 2),
  });
}

/*
 * ---------------------------------------------------------------------------
 * A round that stopped, and a round that found no safe fix (?fixes=
 * unfinished | no-fix, issues #6436 and #6487). The Remediation step reads
 * the round of each fix with a run (POST /auto-remediation/round) and says
 * what it did, as RemediationRound.readForViewer answers it.
 *
 * unfinished: OneUptime AI's round on prod-eu-west-1 gave up after three
 * attempts - the AI provider did not answer within 120 seconds, each time
 * - after it had checked the HPA and the pods with two kubectl commands.
 * The plan runner's sweep settled it, in the words it has for a command
 * round. It changed nothing, so whoever may change the incident may try it
 * again while the incident is open (?state=ongoing or created): Try again
 * (POST /auto-remediation/round-try-again) starts it again with a new run,
 * queued, as RemediationRound.tryAgain does, and ?fail=round-try-again
 * refuses it with the server's words for a project at its daily AI limit.
 *
 * no-fix: the round finished without a fix and said why (explain_no_fix):
 * the fixes it ruled out, with the commands each would run and why not,
 * beside the commands it checked with - three ran, and one kubectl refused
 * - and four queries of the project's telemetry.
 * ---------------------------------------------------------------------------
 */
const UNFINISHED_ROUND_SUGGESTION_ID = uuid("93000000", 10);
const NO_FIX_ROUND_SUGGESTION_ID = uuid("93000000", 11);
const MCP_NO_FIX_ROUND_SUGGESTION_ID = uuid("93000000", 12);
const UNFINISHED_ROUND_RUN_ID = ID.aiRun(11);
const NO_FIX_ROUND_RUN_ID = ID.aiRun(12);
const MCP_NO_FIX_ROUND_RUN_ID = ID.aiRun(14);
// The run Try again starts.
const TRIED_AGAIN_ROUND_RUN_ID = ID.aiRun(13);
const ROUND_PROVIDER_TIMEOUT_ERROR =
  "OpenAI API request failed: the LLM provider did not respond within 120 seconds.";

if (fixesMode === "unfinished") {
  insert(AutoRemediationSuggestion, {
    _id: UNFINISHED_ROUND_SUGGESTION_ID,
    incidentId: new ObjectID(ID.incident(INCIDENT_NUMBER)),
    status: "NoneApplicable",
    suggestionType: "CommandPlan",
    ruleNameSnapshot: 'AI remediation for cluster "prod-eu-west-1"',
    kubernetesClusterId: new ObjectID(ID.kubernetesCluster(1)),
    aiRunId: new ObjectID(UNFINISHED_ROUND_RUN_ID),
    rationaleMarkdown:
      "The AI fix did not finish — the planning run failed. Nothing was run or proposed.",
    createdAt: at("18:04", 10),
  });
}

if (fixesMode === "no-fix") {
  insert(AutoRemediationSuggestion, {
    _id: NO_FIX_ROUND_SUGGESTION_ID,
    incidentId: new ObjectID(ID.incident(INCIDENT_NUMBER)),
    status: "NoneApplicable",
    suggestionType: "CommandPlan",
    ruleNameSnapshot: 'AI remediation for cluster "prod-eu-west-1"',
    kubernetesClusterId: new ObjectID(ID.kubernetesCluster(1)),
    aiRunId: new ObjectID(NO_FIX_ROUND_RUN_ID),
    rationaleMarkdown:
      "checkout-api's pods are healthy and the HPA has room to scale. The latency began with the 17:52 rollout, and rolling it back is not safe, so OneUptime AI proposes no change.",
    createdAt: at("18:04", 10),
  });
}

/*
 * mcp-no-fix (#6526): with no AI rule set up, OneUptime AI worked on the
 * incident through the project's MCP servers and found no safe fix. Its
 * plan holds no change: the scale-out it considered is one it ruled out.
 */
if (fixesMode === "mcp-no-fix") {
  insert(AutoRemediationSuggestion, {
    _id: MCP_NO_FIX_ROUND_SUGGESTION_ID,
    incidentId: new ObjectID(ID.incident(INCIDENT_NUMBER)),
    status: "NoneApplicable",
    suggestionType: "McpToolCalls",
    ruleNameSnapshot: "OneUptime AI",
    aiRunId: new ObjectID(MCP_NO_FIX_ROUND_RUN_ID),
    mcpToolCallPlan: { calls: [] },
    rationaleMarkdown:
      "checkout-api already runs the 8 tasks its service allows, and every task is healthy, so scaling out is not possible and would not help. OneUptime AI proposes no change.",
    createdAt: at("18:04", 10),
  });
}

/*
 * ---------------------------------------------------------------------------
 * A runbook that waits, and a fix approved in Slack (?fixes=runbook,
 * #5519's follow-ups). The rule "Checkout fixes" proposed the runbook
 * "Restart checkout-api pods" at 18:03, with how it went the last times
 * OneUptime AI ran it here, as RemediationTrackRecordReader
 * .readRunbookTrackRecords keeps it on the proposal: it worked for #1036
 * and #1017 and did not for #1029. OneUptime AI also proposed a kubectl fix
 * on prod-eu-west-1, which Maya Chen approved from its Slack message - the
 * server keeps where (approvedFrom) - and which was verified fixed; the
 * runbook still waits.
 * ---------------------------------------------------------------------------
 */
const RUNBOOK_PROPOSAL_SUGGESTION_ID = uuid("93000000", 8);
const SLACK_APPROVED_FIX_SUGGESTION_ID = uuid("93000000", 9);

if (fixesMode === "runbook") {
  insert(AutoRemediationSuggestion, {
    _id: RUNBOOK_PROPOSAL_SUGGESTION_ID,
    incidentId: new ObjectID(ID.incident(INCIDENT_NUMBER)),
    status: "Suggested",
    suggestionType: "Runbook",
    ruleNameSnapshot: "Checkout fixes",
    runbookNameSnapshot: "Restart checkout-api pods",
    runbookId: new ObjectID(uuid("98000000", 1)),
    runbookTrackRecord: {
      workedCount: 2,
      didNotWorkCount: 1,
      runs: [
        trackRecordRun(1036, 6, "Worked"),
        trackRecordRun(1029, 19, "DidNotWork"),
        trackRecordRun(1017, 41, "Worked"),
      ],
    },
    createdAt: at("18:03", 30),
  });
  insert(AutoRemediationSuggestion, {
    _id: SLACK_APPROVED_FIX_SUGGESTION_ID,
    incidentId: new ObjectID(ID.incident(INCIDENT_NUMBER)),
    status: "Approved",
    suggestionType: "CommandPlan",
    ruleNameSnapshot: 'AI remediation for cluster "prod-eu-west-1"',
    kubernetesClusterId: new ObjectID(ID.kubernetesCluster(1)),
    rationaleMarkdown:
      "The pool exhaustion follows the 17:52 restart. Restarting the deployment brings the configured pool back.",
    commandPlan: kubectlFixPlan(true),
    approvedAt: at("18:05", 10),
    approvedByUser: people.maya,
    approvedFrom: "Slack",
    verificationStatus: "Verified",
    verificationNote:
      "p95 latency was back under 500 ms 3 minutes after the run.",
    createdAt: at("18:04", 10),
  });
}

/*
 * The first of two approvals, as the server records it
 * (AutoRemediationSuggestionService.attemptFirstApproval): who, from where
 * and when.
 */
function firstApproval(user, from, when) {
  return {
    firstApprovedByUser: user,
    firstApprovedByUserId: user.id,
    firstApprovedFrom: from,
    firstApprovedAt: when,
  };
}

/*
 * A fix's round (POST /auto-remediation/round, ?fixes=unfinished | no-fix),
 * as RemediationRound.readForViewer answers it: the run, how its attempts
 * started and ended - never a tool or its arguments - the commands it
 * checked with, how many other checks it made, why it found no fix, what
 * it changed, and whether the reader may try it again: only a round that
 * stopped without its answer and changed nothing, on an open incident.
 */
const ROUND_APPLIED_NOTHING = {
  commandCount: 0,
  changeCount: 0,
  isRunbookStarted: false,
};

function roundRunJson(data) {
  const run = make(AIRun, {
    _id: data.runId,
    status: data.status,
    createdAt: data.createdAt,
    ...(data.startedAt ? { startedAt: data.startedAt } : {}),
    ...(data.completedAt ? { completedAt: data.completedAt } : {}),
    ...(data.errorMessage ? { errorMessage: data.errorMessage } : {}),
  });
  return BaseModel.toJSONArray([run], AIRun)[0];
}

function roundEventsJson(runId, entries) {
  return BaseModel.toJSONArray(
    entries.map((entry, index) => {
      return make(AIRunEvent, {
        _id: uuid(
          runId === UNFINISHED_ROUND_RUN_ID ? "8c000000" : "8d000000",
          index + 1,
        ),
        sequence: index + 1,
        eventType: entry.eventType,
        createdAt: entry.at,
        resultSummary: entry.resultSummary || {},
      });
    }),
    AIRunEvent,
  );
}

/*
 * The unfinished round's three attempts, as AIRunRetryPolicy records them:
 * each start, and each end - the provider did not answer within 120
 * seconds - the last one ending the run.
 */
function unfinishedRoundEvents() {
  const attempts = [
    { startedAt: at("18:04", 12), endedAt: at("18:06", 20) },
    { startedAt: at("18:06", 50), endedAt: at("18:08", 52) },
    { startedAt: at("18:09", 22), endedAt: at("18:11", 24) },
  ];
  const entries = [];
  attempts.forEach((attempt, index) => {
    const isLast = index === attempts.length - 1;
    entries.push({
      eventType: AIRunEventType.RunStarted,
      at: attempt.startedAt,
    });
    entries.push({
      eventType: isLast
        ? AIRunEventType.RunFailed
        : AIRunEventType.AttemptEnded,
      at: attempt.endedAt,
      resultSummary: {
        attemptEnd: {
          outcome: isLast ? "GaveUp" : "WillRetry",
          failureKind: "ProviderTimeout",
          attempt: index + 1,
          maxAttempts: attempts.length,
          timeoutInSeconds: 120,
          ...(isLast
            ? {}
            : { nextAttemptAt: iso(attempts[index + 1].startedAt) }),
        },
        errorMessage: ROUND_PROVIDER_TIMEOUT_ERROR,
      },
    });
  });
  return roundEventsJson(UNFINISHED_ROUND_RUN_ID, entries);
}

function roundCheck(command, why, status, when, error) {
  return { command, why, status, at: iso(when), error: error || "" };
}

/*
 * A read of one of the project's MCP servers, as the round lists it
 * (#6526): its server and tool, never what it was called with.
 */
function roundMcpCheck(server, tool, why, status, when, error) {
  return {
    command: "",
    mcpTool: { server, tool },
    why,
    status,
    at: iso(when),
    error: error || "",
  };
}

function remediationRound(suggestionId) {
  const record = table(AutoRemediationSuggestion).find((row) => {
    return String(row._id) === String(suggestionId);
  });
  if (!record || !record.aiRunId) {
    throw fail(
      400,
      "Auto-remediation suggestion not found (or you do not have access to it).",
    );
  }
  const runId = String(record.aiRunId);

  // The round Try again started: queued, with nothing done yet.
  if (runId === TRIED_AGAIN_ROUND_RUN_ID) {
    return {
      run: roundRunJson({ runId, status: AIRunStatus.Queued, createdAt: NOW }),
      events: [],
      checks: [],
      otherCheckCount: 0,
      explanation: null,
      appliedSteps: ROUND_APPLIED_NOTHING,
      mayTryAgain: false,
    };
  }

  if (runId === UNFINISHED_ROUND_RUN_ID) {
    return {
      run: roundRunJson({
        runId,
        status: AIRunStatus.Error,
        createdAt: at("18:04", 10),
        startedAt: at("18:04", 12),
        completedAt: at("18:11", 24),
        errorMessage: ROUND_PROVIDER_TIMEOUT_ERROR,
      }),
      events: unfinishedRoundEvents(),
      checks: [
        roundCheck(
          "kubectl get hpa checkout-api -n checkout",
          "See whether the HPA is pinned at its ceiling.",
          "ran",
          at("18:05", 2),
        ),
        roundCheck(
          "kubectl top pods -n checkout -l app=checkout-api",
          "Compare each pod's memory with its request.",
          "ran",
          at("18:05", 40),
        ),
      ],
      otherCheckCount: 0,
      explanation: null,
      appliedSteps: ROUND_APPLIED_NOTHING,
      // It changed nothing: the incident's state is all that is left.
      mayTryAgain: !isResolved,
    };
  }

  // A fix through MCP servers that found no safe fix (#6526).
  if (runId === MCP_NO_FIX_ROUND_RUN_ID) {
    return {
      run: roundRunJson({
        runId,
        status: AIRunStatus.Completed,
        createdAt: at("18:04", 10),
        startedAt: at("18:04", 12),
        completedAt: at("18:06", 5),
      }),
      events: roundEventsJson(runId, [
        { eventType: AIRunEventType.RunStarted, at: at("18:04", 12) },
        { eventType: AIRunEventType.RunCompleted, at: at("18:06", 5) },
      ]),
      checks: [
        roundMcpCheck(
          "AWS",
          "ecs_describe_services",
          "See how many tasks checkout-api runs, and its most.",
          "ran",
          at("18:04", 38),
        ),
        roundMcpCheck(
          "AWS",
          "cloudwatch_get_metric_data",
          "Compare the tasks' CPU and memory with their limits.",
          "ran",
          at("18:05", 2),
        ),
        roundMcpCheck(
          "AWS",
          "logs_filter_log_events",
          "Look for the timeouts in the service's logs.",
          "failed",
          at("18:05", 25),
          "ThrottlingException: Rate exceeded",
        ),
      ],
      otherCheckCount: 2,
      explanation: {
        reason:
          "checkout-api already runs the 8 tasks its service allows, and every task is healthy, so scaling out is not possible and would not help.",
        ruledOutFixes: [
          {
            fix: "Scale the ECS service checkout-api out to 12 tasks",
            commands: [],
            whyNot:
              "Not allowed: the service's auto scaling caps it at 8 tasks, and raising the cap is a change for a person to make.",
          },
        ],
      },
      appliedSteps: ROUND_APPLIED_NOTHING,
      mayTryAgain: false,
    };
  }

  return {
    run: roundRunJson({
      runId,
      status: AIRunStatus.Completed,
      createdAt: at("18:04", 10),
      startedAt: at("18:04", 12),
      completedAt: at("18:06", 30),
    }),
    events: roundEventsJson(runId, [
      { eventType: AIRunEventType.RunStarted, at: at("18:04", 12) },
      { eventType: AIRunEventType.RunCompleted, at: at("18:06", 30) },
    ]),
    checks: [
      roundCheck(
        "kubectl get hpa checkout-api -n checkout",
        "See whether the HPA has room to scale.",
        "ran",
        at("18:04", 40),
      ),
      roundCheck(
        "kubectl top pods -n checkout -l app=checkout-api",
        "Compare each pod's CPU and memory with its limits.",
        "ran",
        at("18:05", 1),
      ),
      roundCheck(
        "kubectl rollout history deployment/checkout-api -n checkout",
        "Find what changed before the latency rose.",
        "ran",
        at("18:05", 20),
      ),
      roundCheck(
        "kubectl get events -n checkout --field-selector type=Warning",
        "Look for evictions and failed probes.",
        "failed",
        at("18:05", 41),
        'Error from server (Forbidden): events is forbidden: User "system:serviceaccount:oneuptime:oneuptime-agent" cannot list resource "events" in API group "" in the namespace "checkout"',
      ),
    ],
    otherCheckCount: 4,
    explanation: {
      reason:
        "checkout-api's pods are healthy and the HPA has room to scale. The latency began with the 17:52 rollout, and rolling it back is not safe: that release also changed the database schema.",
      ruledOutFixes: [
        {
          fix: "Roll checkout-api back to the revision before the 17:52 rollout",
          commands: [
            "kubectl rollout undo deployment/checkout-api -n checkout",
          ],
          whyNot:
            "Not safe: the 17:52 release ran a database migration, and the revision before it does not read the new schema.",
        },
        {
          fix: "Restart checkout-api's pods",
          commands: [
            "kubectl rollout restart deployment/checkout-api -n checkout",
          ],
          whyNot:
            "Would not fix the cause: the pods are healthy, and new pods run the same release.",
        },
        {
          fix: "Scale checkout-api out to 6 replicas",
          commands: [
            "kubectl scale deployment/checkout-api -n checkout --replicas=6",
          ],
          whyNot:
            "Would not fix the cause: CPU and memory are well under their limits, so more replicas would not make each request faster.",
        },
      ],
    },
    appliedSteps: ROUND_APPLIED_NOTHING,
    mayTryAgain: false,
  };
}

/*
 * Try again on a round that stopped (POST /auto-remediation/round-try-
 * again), as RemediationRound.tryAgain does: the fix names a new run and is
 * being worked out again, with nothing the last run left on it. Refused in
 * the server's words: ?fail=round-try-again as for a project at its daily
 * AI limit, a resolved incident, and a round that has moved on.
 */
function tryRoundAgain(suggestionId) {
  const record = table(AutoRemediationSuggestion).find((row) => {
    return String(row._id) === String(suggestionId);
  });
  const refuse = (refusal) => {
    return fail(400, REMEDIATION_ROUND_TRY_AGAIN_REFUSALS[refusal]);
  };
  if (failures.has("round-try-again")) {
    throw refuse(RemediationRoundTryAgainRefusal.LimitReached);
  }
  if (
    !record ||
    String(record.aiRunId) !== UNFINISHED_ROUND_RUN_ID ||
    record.status !== "NoneApplicable"
  ) {
    throw refuse(RemediationRoundTryAgainRefusal.AlreadyStarted);
  }
  if (isResolved) {
    throw refuse(RemediationRoundTryAgainRefusal.IncidentResolved);
  }
  record.status = "Planning";
  record.aiRunId = new ObjectID(TRIED_AGAIN_ROUND_RUN_ID);
  delete record.rationaleMarkdown;
  return { runId: TRIED_AGAIN_ROUND_RUN_ID };
}

// Approve & Run (POST /auto-remediation/approve) on a fix that waits.
function approveFix(suggestionId) {
  const record = table(AutoRemediationSuggestion).find((row) => {
    return String(row._id) === String(suggestionId);
  });
  if (failures.has("approve")) {
    throw fail(
      400,
      'Fixes were turned off for cluster "prod-eu-west-1" after this fix was proposed. Turn them back on for the cluster to approve it.',
    );
  }
  if (!record || record.status !== "Suggested") {
    throw fail(400, "Only suggested remediations can be approved.");
  }
  /*
   * ?approvals=: the kubectl fix holds a riskier change and the project
   * asks two people to approve one, as RemediationApproval.approve
   * decides: the first approval is recorded and runs nothing, the first
   * approver's own press again is refused, and someone else's runs it.
   */
  if (approvalsMode && String(record._id) === KUBECTL_FIX_SUGGESTION_ID) {
    if (!record.firstApprovedByUserId) {
      Object.assign(
        record,
        firstApproval(people.maya, "Dashboard", new Date()),
      );
      return {
        suggestionId: String(record._id),
        status: "Suggested",
        suggestionType: "CommandPlan",
        isWaitingForSecondApproval: true,
      };
    }
    if (String(record.firstApprovedByUserId) === String(people.maya.id)) {
      throw fail(400, ALREADY_APPROVED_FIRST_MESSAGE);
    }
  }
  record.status = "Approved";
  // Who approved it and when, as the server stamps them.
  record.approvedAt = new Date();
  record.approvedByUser = people.maya;
  record.approvedFrom = "Dashboard";
  if (String(record._id) === KUBECTL_FIX_SUGGESTION_ID) {
    record.commandPlan = kubectlFixPlan(true);
  }
  return {
    suggestionId: String(record._id),
    status: "Approved",
    suggestionType: record.suggestionType,
  };
}

// Dismiss (POST /auto-remediation/dismiss) on a fix that waits.
function dismissFix(suggestionId) {
  const record = table(AutoRemediationSuggestion).find((row) => {
    return String(row._id) === String(suggestionId);
  });
  if (failures.has("dismiss")) {
    throw fail(403, FIX_DISMISS_REFUSED_MESSAGE);
  }
  if (!record || record.status !== "Suggested") {
    throw fail(400, "Only suggested remediations can be dismissed.");
  }
  record.status = "Dismissed";
  record.dismissedAt = new Date();
  record.dismissedByUser = people.maya;
}

/*
 * ---------------------------------------------------------------------------
 * The fix in the code an investigation recommends (?codefix=), on the AI
 * card's Remediation step: what came of it, in the wire form
 * investigationCodeFixSuggestionToJSON gives. A pull request someone asked
 * for with Open fix pull request is being written from then on.
 * ---------------------------------------------------------------------------
 */
const codeFixAskedFor = new Set();

function codeFixSuggestion(body) {
  const nothing = {
    offer: "None",
    fixOutcome: null,
    blocker: null,
    aiRunId: null,
    isAutomatic: false,
    automaticBlocker: null,
  };

  if (codeFixAskedFor.has(String(body.subjectId))) {
    return {
      ...nothing,
      offer: "InProgress",
      aiRunId: ID.task(1),
      isAutomatic: false,
    };
  }

  /*
   * Why OneUptime AI did not open it on its own, with the settings of now:
   * fixing off - or, once ?switches=on has it on, that it opens one on its
   * own only when an investigation finishes.
   */
  if (codeFixMode === "act") {
    return {
      ...nothing,
      offer: "Act",
      automaticBlocker: switchesMode === "on" ? "ChangedSince" : "FixOff",
    };
  }
  if (codeFixMode === "no-repository") {
    return { ...nothing, offer: "SetUp", automaticBlocker: "NoRepository" };
  }
  if (codeFixMode === "writing") {
    return {
      ...nothing,
      offer: "InProgress",
      aiRunId: ID.task(2),
      isAutomatic: true,
    };
  }
  if (codeFixMode === "opened") {
    return {
      ...nothing,
      offer: "Done",
      fixOutcome: "Fixed",
      aiRunId: ID.task(2),
      isAutomatic: true,
    };
  }
  return nothing;
}

/*
 * Try again (POST /auto-remediation/try-again): OneUptime AI decides again
 * with the settings of now. Here it starts a fix on prod-eu-west-1, written
 * down as the engine writes a new decision.
 */
function tryAgain(body) {
  const isAlert = Boolean(body.alertId);
  if (failures.has("try-again")) {
    throw fail(
      400,
      isAlert
        ? "OneUptime AI has just checked this alert. Try again in a moment."
        : "OneUptime AI has just checked this incident. Try again in a moment.",
    );
  }

  const subjectId = String(isAlert ? body.alertId : body.incidentId);
  const entries = [
    {
      lane: "KubernetesCluster",
      reason: "ClusterRoundStarted",
      kubernetesClusterId: ID.kubernetesCluster(1),
      kubernetesClusterName: "prod-eu-west-1",
      remediationMode: "ApprovalRequired",
    },
    { lane: "Resource", reason: "ResourceSkippedForClusterRound" },
  ];

  insert(AutoRemediationDecision, {
    ...(isAlert
      ? { alertId: new ObjectID(subjectId) }
      : { incidentId: new ObjectID(subjectId) }),
    stage: "Evaluated",
    entries,
    createdAt: NOW,
  });

  return { result: "Evaluated" };
}

/*
 * Dry run / Dry run again (POST /auto-remediation/dry-run): the change is
 * being checked at once, and would run a second later. Each change hands
 * out a new plan, so a read never shares one with an earlier read.
 */
function startCloudFixDryRun(suggestionId) {
  const record = table(AutoRemediationSuggestion).find((row) => {
    return String(row._id) === String(suggestionId);
  });
  if (!record || record.status !== "Suggested") {
    throw fail(
      400,
      "This fix no longer waits for approval, so there is nothing to dry-run.",
    );
  }
  record.commandPlan = cloudFixCommandPlan(cloudFixDryRun("running", NOW));
  setTimeout(() => {
    record.commandPlan = cloudFixCommandPlan(cloudFixDryRun("would-run", NOW));
  }, 1000);
}

const investigations = {
  incident: defineInvestigation({
    subjectType: "incident",
    subjectId: ID.incident(INCIDENT_NUMBER),
    runId: ID.aiRun(1),
    createdAt: at("18:01", 20),
    startedAt: at("18:01", 22),
    completedAt: at("18:03", 5),
    totalTokens: 48212,
    window: incidentWindow,
    citations: INCIDENT_CITATIONS,
    analysis: INCIDENT_ANALYSIS,
    tldr: tldrMode === "long" ? INCIDENT_LONG_TLDR : INCIDENT_TLDR,
    references: [1017, 1029, 1036].map((number) => {
      const record = table(Incident).find((item) => {
        return item.incidentNumber === number;
      });
      return {
        kind: "incident",
        number,
        id: record._id,
        displayNumber: `#${number}`,
        title: record.title,
        stateName: record.currentIncidentState.name,
        stateColor: record.currentIncidentState.color.toString(),
      };
    }),
  }),
  alert: defineInvestigation({
    subjectType: "alert",
    subjectId: ID.alert(ALERT_NUMBER),
    runId: ID.aiRun(2),
    createdAt: at("18:06", 15),
    startedAt: at("18:06", 17),
    completedAt: at("18:07", 48),
    totalTokens: 41876,
    window: alertWindow,
    citations: ALERT_CITATIONS,
    analysis: ALERT_ANALYSIS,
    tldr: ALERT_TLDR,
    references: [
      {
        kind: "alert",
        number: 298,
        id: ID.alert(298),
        displayNumber: "#298",
        title: "Payment webhook 5xx rate above 5%",
        stateName: "Resolved",
        stateColor: "#10b981",
      },
    ],
  }),
};

/*
 * The AI root-cause feed item only exists once a report was posted. With
 * ?linked=followup, #1042's first analysis was posted before its follow-up
 * check started, whatever that check is doing now.
 */
if (hasReport || linkedMode === "followup") {
  insert(IncidentFeed, {
    incidentId: mainIncident.id,
    incidentFeedEventType: IncidentFeedEventType.RootCause,
    aiRunId: new ObjectID(investigations.incident.runId),
    feedInfoInMarkdown: investigations.incident.markdown,
    displayColor: new Color("#3b82f6"),
    postedAt: investigations.incident.completedAt,
    createdAt: investigations.incident.completedAt,
  });
}
if (hasReport) {
  insert(AlertFeed, {
    alertId: mainAlert.id,
    alertFeedEventType: AlertFeedEventType.RootCause,
    aiRunId: new ObjectID(investigations.alert.runId),
    feedInfoInMarkdown: investigations.alert.markdown,
    displayColor: new Color("#3b82f6"),
    postedAt: investigations.alert.completedAt,
    createdAt: investigations.alert.completedAt,
  });
}

/*
 * ---------------------------------------------------------------------------
 * Linked infrastructure (?linked=)
 * ---------------------------------------------------------------------------
 *
 * What an investigation's starting context read about the infrastructure its
 * incident or alert is linked to, recorded in its activity as the server
 * does (LinkedInfrastructureContext.buildActivityNote): the resources, by
 * kind (LinkedAffectedResourceType) and name, and how many open or recent
 * alerts were on them. `message` is the server's English, each kind's noun
 * as the middle of its sentence says it (describeActivityResource: "host
 * checkout-api-7f9c", "Docker host checkout-api-7f9c"); the card words it
 * from the data, in the reader's language.
 */
const LINKED_KIND_NOUNS = {
  Host: "host",
  DockerHost: "Docker host",
  KubernetesCluster: "Kubernetes cluster",
  DatabaseServer: "database",
  CloudResource: "cloud resource",
  // An App Platforms environment, as buildActivityNote records it.
  CloudEnvironment: "cloud environment",
  Service: "service",
};

const INCIDENT_LINKED_RESOURCES = [
  { kind: "Host", name: "checkout-api-7f9c" },
  { kind: "DockerHost", name: "checkout-api-7f9c" },
  { kind: "KubernetesCluster", name: "prod-eks-eu-west-1" },
  { kind: "DatabaseServer", name: "orders-db-primary" },
  { kind: "Service", name: "checkout-api" },
];

const ALERT_LINKED_RESOURCES = [{ kind: "Host", name: "payments-web-2" }];

// ?linked=cloud: an App Platforms environment, a cloud resource and their service.
const INCIDENT_CLOUD_LINKED_RESOURCES = [
  { kind: "CloudEnvironment", name: "checkout-web (Production)" },
  { kind: "CloudResource", name: "checkout-api" },
  { kind: "Service", name: "checkout-api" },
];

function linkedInfrastructureNote(data) {
  const names = data.resources.slice(0, 3).map((resource) => {
    return `${LINKED_KIND_NOUNS[resource.kind]} ${resource.name}`;
  });
  const more = data.resources.length - names.length;
  const resources =
    more > 0
      ? `${names.join(", ")} and ${more} more`
      : names.length > 1
        ? `${names.slice(0, -1).join(", ")} and ${names[names.length - 1]}`
        : names.join("");

  return {
    message:
      data.alertCount === 0
        ? `No open or recent alerts on ${resources}`
        : data.hasMoreAlerts
          ? `Read the ${data.alertCount} newest open or recent alerts on ${resources}`
          : `Read ${data.alertCount} open or recent alert${
              data.alertCount === 1 ? "" : "s"
            } on ${resources}`,
    severity: "Info",
    linkedInfrastructure: {
      resources: data.resources,
      alertCount: data.alertCount,
      openAlertCount: data.openAlertCount,
      hasMoreAlerts: data.hasMoreAlerts,
      lookbackMinutes: 30,
    },
  };
}

if (linkedMode === "alerts" || linkedMode === "more") {
  const isMore = linkedMode === "more";
  investigations.incident.contextNotes = [
    linkedInfrastructureNote({
      resources: INCIDENT_LINKED_RESOURCES,
      alertCount: isMore ? 10 : 2,
      openAlertCount: isMore ? 7 : 1,
      hasMoreAlerts: isMore,
    }),
  ];
  investigations.alert.contextNotes = [
    linkedInfrastructureNote({
      resources: ALERT_LINKED_RESOURCES,
      alertCount: 0,
      openAlertCount: 0,
      hasMoreAlerts: false,
    }),
  ];
}

/*
 * ?linked=cloud: #1042 is linked to the App Platforms environment
 * checkout-web (Production), the cloud resource checkout-api and its
 * service. The run's activity records the environment by a kind of its
 * own - CloudEnvironment, not CloudResource - so it is named as one.
 */
if (linkedMode === "cloud") {
  investigations.incident.contextNotes = [
    linkedInfrastructureNote({
      resources: INCIDENT_CLOUD_LINKED_RESOURCES,
      alertCount: 2,
      openAlertCount: 1,
      hasMoreAlerts: false,
    }),
  ];
}

/*
 * ?linked=followup: alert #318 "High CPU on checkout-api-7f9c" opened on
 * #1042's host at 18:04, 3 minutes after the incident was declared and after
 * its first investigation finished, so OneUptime AI checked the incident
 * again with that alert in hand (IncidentFollowUpCheck). That run is the
 * latest, so it is the one the card shows: its activity starts with why it
 * runs, and its report leads with the line the server writes
 * (IncidentFollowUpCheck.buildReportLead).
 */
const FOLLOW_UP_ALERT_NUMBER = 318;
const FOLLOW_UP_ALERT_TITLE = "High CPU on checkout-api-7f9c";
const followUpWindow = { start: at("17:49", 5), end: at("18:04", 5) };

const FOLLOW_UP_LEAD = `**Checked again** after alert #${FOLLOW_UP_ALERT_NUMBER} opened on host checkout-api-7f9c, 3 minutes after this incident was declared: ${FOLLOW_UP_ALERT_TITLE}.`;

const FOLLOW_UP_CITATIONS = [
  {
    toolName: "query_alerts",
    queryArguments: { state: "active", createdWithinHours: 1, limit: 20 },
    label: "Active alerts, last 1h (1 found)",
    rowCount: 1,
    durationInMs: 284,
    target: { type: AIChatCitationTargetType.Alerts },
    isPinnedToInvestigationTime: false,
    widget: {
      type: AIChatWidgetType.AlertList,
      title: "Active alerts, last 1h",
      data: {
        items: [
          {
            id: ID.alert(FOLLOW_UP_ALERT_NUMBER),
            alertNumber: FOLLOW_UP_ALERT_NUMBER,
            title: FOLLOW_UP_ALERT_TITLE,
            state: "Created",
            severity: "Warning",
            monitor: "checkout-api-7f9c CPU",
            createdAt: iso(at("18:04")),
          },
        ],
      },
    },
  },
  {
    toolName: "query_containers",
    queryArguments: {
      resourceType: "DockerHost",
      resourceId: ID.host(3),
      startTime: iso(followUpWindow.start),
      endTime: iso(followUpWindow.end),
      sortBy: "cpu",
    },
    label: `Containers of Docker host checkout-api-7f9c, ${iso(followUpWindow.start)} – ${iso(followUpWindow.end)}`,
    rowCount: 4,
    durationInMs: 640,
    target: {
      type: AIChatCitationTargetType.TelemetryResourceView,
      params: { resourceType: "DockerHost", resourceId: ID.host(3) },
    },
    isPinnedToInvestigationTime: true,
    widget: {
      type: AIChatWidgetType.Table,
      title: "Containers of Docker host checkout-api-7f9c",
      description: `${iso(followUpWindow.start)} – ${iso(followUpWindow.end)}`,
      data: {
        // As ContainerTools draws it (CONTAINER_STATUS_LABELS, one decimal).
        columns: [
          { key: "container", title: "Container" },
          { key: "status", title: "Status" },
          { key: "cpuAvg", title: "CPU avg %", type: "number" },
          { key: "cpuPeak", title: "CPU peak %", type: "number" },
          { key: "memoryPeak", title: "Memory peak %", type: "number" },
          { key: "restarts", title: "Restarts", type: "number" },
          { key: "lastSeen", title: "Last seen", type: "date" },
          { key: "image", title: "Image" },
        ],
        rows: [
          {
            container: "cart-worker",
            status: "Stopped reporting",
            cpuAvg: 0.4,
            cpuPeak: 0.9,
            memoryPeak: 8.7,
            restarts: 2,
            lastSeen: iso(at("17:57")),
            image: "acme/cart-worker:2026.09.10-1",
          },
          {
            container: "checkout-api",
            status: "Reporting",
            cpuAvg: 187.4,
            cpuPeak: 196.2,
            memoryPeak: 61.3,
            restarts: 0,
            lastSeen: iso(at("18:04")),
            image: "acme/checkout-api:2026.09.14-2",
          },
          {
            container: "otel-collector",
            status: "Reporting",
            cpuAvg: 3.1,
            cpuPeak: 4.8,
            memoryPeak: 12.4,
            restarts: 0,
            lastSeen: iso(at("18:04")),
            image: "otel/opentelemetry-collector-contrib:0.111.0",
          },
          {
            container: "nginx-sidecar",
            status: "Started in this window",
            cpuAvg: 1.2,
            cpuPeak: 2,
            memoryPeak: 3.1,
            restarts: 0,
            lastSeen: iso(at("18:04")),
            image: "nginx:1.27-alpine",
          },
        ],
      },
    },
  },
  {
    toolName: "query_resource_telemetry",
    queryArguments: {
      resourceType: "Host",
      resourceId: ID.host(1),
      signal: "metrics",
      metricName: "system.cpu.utilization",
      mode: "trend",
      startTime: iso(followUpWindow.start),
      endTime: iso(followUpWindow.end),
    },
    label: `Host metrics by state, ${iso(followUpWindow.start)} – ${iso(followUpWindow.end)}`,
    rowCount: 4,
    durationInMs: 910,
    target: {
      type: AIChatCitationTargetType.TelemetryResourceView,
      params: { resourceType: "Host", resourceId: ID.host(1) },
    },
    isPinnedToInvestigationTime: true,
    widget: {
      type: AIChatWidgetType.TimeSeriesChart,
      // As query_resource_telemetry draws a split metric, one line per state.
      title: "Avg of system.cpu.utilization by state",
      description: `${iso(followUpWindow.start)} – ${iso(followUpWindow.end)}`,
      data: {
        xIsTime: true,
        series: [
          ["user", 0.21, 0.79],
          ["system", 0.06, 0.16],
          ["idle", 0.71, 0.03],
          ["wait", 0.02, 0.02],
        ].map(([name, before, after]) => {
          return series(
            name,
            followUpWindow.start,
            followUpWindow.end,
            (date) => {
              return date >= at("18:02") ? after : before;
            },
          );
        }),
      },
    },
  },
  INCIDENT_CITATIONS[2],
  INCIDENT_CITATIONS[5],
];

const FOLLOW_UP_ANALYSIS = [
  `**Summary** — Alert #${FOLLOW_UP_ALERT_NUMBER} does not change the earlier analysis: checkout-api-7f9c ran out of CPU from 18:02 because checkout requests stuck behind the 10-connection database pool kept retrying [C2][C3]. The cause is still the 17:52 release that cut the pool from 40 to 10 connections [C4].`,
  `**Most likely root cause** — Release 2026.09.14-2 of checkout-api started with its orders-db pool capped at 10 connections [C4]. Requests queued for a connection and p95 latency passed 2s at 18:01; their retries then pushed the checkout-api container to 1.9 of its 2 CPU cores from 18:02 [C2], and busy CPU (user + system) on checkout-api-7f9c reached 95% at 18:03 [C3], which opened alert #${FOLLOW_UP_ALERT_NUMBER} at 18:04 [C1]. The cart-worker container stopped reporting at 17:57, before the release's effects, and is not involved [C2].`,
  [
    "**Evidence**",
    `- Alert #${FOLLOW_UP_ALERT_NUMBER} "${FOLLOW_UP_ALERT_TITLE}" opened at 18:04, 3 minutes after this incident [C1]`,
    "- The checkout-api container used 1.9 of its 2 CPU cores from 18:02; no other container on the host was above 5% [C2]",
    "- `system.cpu.utilization` on checkout-api-7f9c: user 0.79, system 0.16, idle 0.03 from 18:02 [C3]",
    '- checkout-api logged "timeout acquiring connection from pool after 2000ms" from 17:59 [C4]',
  ].join("\n"),
  [
    "**Suggested next steps**",
    "1. Roll checkout-api back to 2026.09.14-1, or redeploy with `DB_POOL_MAX=40`; the CPU alert should resolve with the latency.",
    "2. Check why cart-worker stopped at 17:57 separately: it is not part of this incident.",
  ].join("\n"),
].join("\n\n");

const FOLLOW_UP_TLDR = `Alert #${FOLLOW_UP_ALERT_NUMBER} does not change the analysis: the host's CPU rose because requests stuck behind the 10-connection database pool kept retrying. The cause is still the 17:52 release.`;

if (linkedMode === "followup") {
  const followUp = defineInvestigation({
    subjectType: "incident",
    subjectId: ID.incident(INCIDENT_NUMBER),
    runId: ID.aiRun(3),
    createdAt: at("18:04", 2),
    startedAt: at("18:04", 5),
    completedAt: at("18:05", 50),
    totalTokens: 31544,
    window: incidentWindow,
    citations: FOLLOW_UP_CITATIONS,
    analysis: FOLLOW_UP_ANALYSIS,
    tldr: FOLLOW_UP_TLDR,
    lead: FOLLOW_UP_LEAD,
    references: [
      {
        kind: "alert",
        number: FOLLOW_UP_ALERT_NUMBER,
        id: ID.alert(FOLLOW_UP_ALERT_NUMBER),
        displayNumber: `#${FOLLOW_UP_ALERT_NUMBER}`,
        title: FOLLOW_UP_ALERT_TITLE,
        stateName: "Created",
        stateColor: "#ef4444",
      },
    ],
    contextNotes: [
      {
        message: `Checking again: alert #${FOLLOW_UP_ALERT_NUMBER} opened on host checkout-api-7f9c after the first analysis`,
        severity: "Info",
        followUpCheck: {
          alertNumber: FOLLOW_UP_ALERT_NUMBER,
          resourceKind: "Host",
          resourceName: "checkout-api-7f9c",
          minutesAfterIncident: 3,
        },
      },
      linkedInfrastructureNote({
        resources: INCIDENT_LINKED_RESOURCES,
        alertCount: 3,
        openAlertCount: 2,
        hasMoreAlerts: false,
      }),
    ],
  });

  // The follow-up's own report, once it posted one.
  if (hasReport) {
    insert(IncidentFeed, {
      incidentId: mainIncident.id,
      incidentFeedEventType: IncidentFeedEventType.RootCause,
      aiRunId: new ObjectID(followUp.runId),
      feedInfoInMarkdown: followUp.markdown,
      displayColor: new Color("#3b82f6"),
      postedAt: followUp.completedAt,
      createdAt: followUp.completedAt,
    });
  }

  investigations.incident = followUp;
}

/*
 * The run's AIRunEvents, in the order the engine writes them. `toolCount`
 * limits how many tool calls have happened; `openTool` leaves the next one
 * running; `ending` is "completed", "failed" or undefined (still going).
 */
function buildEvents(investigation, options) {
  const events = [];
  let time = investigation.startedAt.getTime();
  const push = (eventType, extra, advanceMs) => {
    events.push(
      make(AIRunEvent, {
        _id: uuid("84000000", events.length + 1),
        projectId: projectObjectId,
        aiRunId: new ObjectID(investigation.runId),
        sequence: events.length + 1,
        eventType,
        createdAt: new Date(time),
        ...extra,
      }),
    );
    time += advanceMs;
  };
  const thinking = (durationInMs) => {
    push(AIRunEventType.LlmCallStarted, {}, durationInMs);
    push(AIRunEventType.LlmCallCompleted, {}, 150);
  };

  push(AIRunEventType.RunStarted, {}, 300);
  /*
   * What the runner's starting context read (contextNotes), recorded as
   * ProgressLog events before the model starts, as the engine does.
   */
  for (const note of investigation.contextNotes || []) {
    push(AIRunEventType.ProgressLog, { resultSummary: note }, 120);
  }
  thinking(3400);
  const tools = investigation.citations.slice(0, options.toolCount);
  tools.forEach((citation, index) => {
    if (index === 5) {
      thinking(2900);
    }
    const shared = {
      toolName: citation.toolName,
      toolArguments: citation.queryArguments,
      citationId: citation.id,
    };
    push(AIRunEventType.ToolCallStarted, shared, citation.durationInMs);
    push(
      AIRunEventType.ToolCallCompleted,
      {
        ...shared,
        resultSummary: {
          rowCount: citation.rowCount,
          durationInMs: citation.durationInMs,
          isTruncated: Boolean(citation.isTruncated),
          citationLabel: citation.label,
          citationTarget: citation.target,
        },
      },
      250,
    );
  });
  if (options.openTool) {
    const next = investigation.citations[options.toolCount];
    push(
      AIRunEventType.ToolCallStarted,
      {
        toolName: next.toolName,
        toolArguments: next.queryArguments,
        citationId: next.id,
      },
      0,
    );
  }
  if (options.failedTool) {
    const next = investigation.citations[options.toolCount];
    push(
      AIRunEventType.ToolCallStarted,
      { toolName: next.toolName, toolArguments: next.queryArguments },
      2000,
    );
    push(
      AIRunEventType.ToolCallFailed,
      {
        toolName: next.toolName,
        resultSummary: {
          durationInMs: 2000,
          errorMessage: "LLM provider returned 529 Overloaded",
        },
      },
      200,
    );
  }
  if (options.ending === "completed") {
    thinking(5200);
    // Recorded before the report is posted, as the engine does.
    if (options.stall) {
      push(
        AIRunEventType.InvestigationStalled,
        { resultSummary: options.stall },
        0,
      );
    }
    // After the TL;DR, as the engine records it.
    if (options.impact) {
      push(
        AIRunEventType.InvestigationImpact,
        { resultSummary: options.impact },
        0,
      );
    }
    if (!options.skipRunCompleted) {
      push(AIRunEventType.RunCompleted, {}, 0);
    }
  }
  if (options.ending === "failed") {
    push(
      AIRunEventType.RunFailed,
      {
        resultSummary: {
          errorMessage: "LLM provider returned 529 Overloaded three times.",
        },
      },
      0,
    );
  }
  /*
   * The attempt ended without the report, and the run waits before its
   * next one (issue #6437): the model call that ran out of time, and the
   * attempt's end, as AIRunRetryPolicy records them.
   */
  if (options.ending === "retrying") {
    push(AIRunEventType.LlmCallStarted, {}, 120000);
    push(
      AIRunEventType.LlmCallFailed,
      {
        resultSummary: {
          errorMessage:
            "OpenAI API request failed: the LLM provider did not respond within 120 seconds.",
        },
      },
      0,
    );
    push(
      AIRunEventType.AttemptEnded,
      {
        resultSummary: {
          errorMessage:
            "OpenAI API request failed: the LLM provider did not respond within 120 seconds.",
          attemptEnd: {
            outcome: "WillRetry",
            failureKind: "ProviderTimeout",
            attempt: 1,
            maxAttempts: 3,
            nextAttemptAt: iso(options.retryAt),
            timeoutInSeconds: 120,
          },
        },
      },
      0,
    );
  }
  return events;
}

/*
 * The payload's clusterAccess rows, shaped like the server's
 * KubernetesClusterAiAccessStatus as every reader of the signal receives
 * it. The unreachable cluster's gaps use the server's own wording, with the
 * AI agent's install command shortened to one line.
 */
function clusterAccessRows() {
  const evaluatedAt = iso(NOW);
  const reachable = {
    clusterId: ID.cluster(1),
    clusterName: "prod-eu-west-1",
    isInvestigationReady: true,
    isRemediationReady: true,
    remediationMode: "RequireApproval",
    gaps: [],
    evaluatedAt,
  };
  const unreachable = {
    clusterId: ID.cluster(2),
    clusterName: "staging-us-east-1",
    isInvestigationReady: false,
    isRemediationReady: false,
    remediationMode: "Disabled",
    gaps: [
      {
        code: "ai_agent_not_connected",
        title: "The Kubernetes AI agent is not connected",
        description:
          "OneUptime AI runs kubectl on this cluster through the Kubernetes AI agent, and no agent has connected for this cluster yet.",
        nextStep:
          "Install the Kubernetes AI agent: helm upgrade --install kubernetes-agent oneuptime/kubernetes-agent --set aiAgent.enabled=true.",
        blocks: "both",
      },
      {
        code: "remediation_disabled",
        title: "AI fixes are turned off for this cluster",
        description:
          "OneUptime AI will diagnose but never propose or apply a fix on this cluster.",
        nextStep:
          'Set "Fixes" to "Ask for approval", "Automatic" or "Bypass approval" on the cluster\'s AI agent page.',
        blocks: "remediation",
      },
    ],
    evaluatedAt,
  };

  if (clustersMode === "reachable") {
    return [reachable];
  }

  if (clustersMode === "unreachable") {
    return [unreachable];
  }

  return clustersMode === "mixed" ? [reachable, unreachable] : [];
}

/*
 * Why a record was not investigated, as InvestigationEligibility writes it
 * for the off modes: the server's own English, for API readers. The card
 * words a reason itself from its code, whether it was recorded and its
 * facts (InvestigationNotStartedWords, #6656), so none of this English is
 * drawn.
 */
function aiOffReason(investigation) {
  const kind = investigation.subjectType;
  const isRecorded = decidedMode === "recorded";
  const code = AI_OFF_CODES[aiMode];
  /*
   * Incident #1042 is SEV-2 and Alert #311 is High; the minimum is the
   * severity above each. The server sends both names as facts beside its
   * English (InvestigationEligibility.getFacts), and the card says them.
   */
  const severityName = kind === "alert" ? "High" : "SEV-2";
  const minimumSeverityName = kind === "alert" ? "Critical" : "SEV-1";
  const words = {
    ai_disabled: {
      title: isRecorded
        ? "Project AI was turned off at creation"
        : "Project AI is currently turned off",
      description: isRecorded
        ? `AI was disabled for this project when this ${kind} was created, so its automatic investigation did not start.`
        : "AI is currently disabled for this project, so new automatic investigations cannot start.",
      nextStep: isRecorded
        ? "Review the Enable AI switch under Project Settings → AI → AI Features for new records. Existing records are not automatically retried when AI is enabled."
        : "Turn on Enable AI under Project Settings → AI → AI Features to investigate new records. Existing records are not automatically retried.",
    },
    automatic_investigation_disabled: {
      title: isRecorded
        ? `Automatic ${kind} investigation was off at creation`
        : `Automatic ${kind} investigation is currently turned off`,
      description: `Automatic investigation was not enabled for ${kind}s when this ${kind} was created. Alerts and incidents have separate investigation settings.`,
      nextStep: isRecorded
        ? `Review the Investigate new ${kind}s switch under ${kind === "alert" ? "Alerts" : "Incidents"} → AI → Settings for new ${kind}s. Turning it on later does not automatically retry this ${kind}.`
        : `Turn on Investigate new ${kind}s under ${kind === "alert" ? "Alerts" : "Incidents"} → AI → Settings for new ${kind}s. Existing records are not automatically retried.`,
    },
    no_investigation_rule_matched: {
      title: isRecorded
        ? `This ${kind} was outside the AI rules that investigate at creation`
        : `This ${kind} is currently outside the AI rules that investigate`,
      description: `When this ${kind} was created, AI rules that investigate were set up for ${kind}s, and it matched none of the 2 rules. Only the ${kind}s that match one are investigated automatically.`,
      nextStep: `Review the AI rules under ${kind === "alert" ? "Alerts" : "Incidents"} → AI → Settings → More settings. Changing them does not retry this ${kind}; to look into it anyway, ask OneUptime AI below.`,
    },
    severity_below_threshold: {
      title: isRecorded
        ? "Severity was below the minimum for AI investigation at creation"
        : "Severity is currently below the minimum for AI investigation",
      description: isRecorded
        ? `When this ${kind} was created, its ${severityName} severity did not meet the minimum severity for AI investigation (${minimumSeverityName}).`
        : `This ${kind}'s ${severityName} severity does not meet the minimum severity for AI investigation (${minimumSeverityName}).`,
      nextStep: `Review the minimum severity for AI investigation under ${kind === "alert" ? "Alerts" : "Incidents"} → AI → Settings → More settings. Changes apply to new records and do not retry this record.`,
    },
  }[code];
  return {
    code,
    ...words,
    source: isRecorded ? "recorded" : "current_configuration",
    evaluatedAt: iso(investigation.createdAt),
    ...(code === "severity_below_threshold"
      ? { facts: { severityName, minimumSeverityName } }
      : {}),
  };
}

function investigationPayload(investigation) {
  if (isAiOffMode) {
    return {
      run: null,
      notInvestigatedReason: aiOffReason(investigation),
      events: [],
      analysisMarkdown: null,
      analysisTldr: null,
      isAnalysisPending: false,
    };
  }

  if (aiMode === "none") {
    return {
      run: null,
      events: [],
      analysisMarkdown: null,
      analysisTldr: null,
      isAnalysisPending: false,
    };
  }

  /*
   * An investigation rule's wait, as AIInvestigationAPI answers it: no run,
   * no reason it was not investigated (it will be), and the wait - when it
   * ends, how long it is, and whether this reader may start it now.
   */
  if (isWaitingMode && !startedNow.has(String(investigation.subjectId))) {
    return {
      run: null,
      notInvestigatedReason: null,
      waitingInvestigation: {
        waitUntil: iso(
          new Date(NOW.getTime() + WAIT_ENDS_IN_MINUTES * 60 * 1000),
        ),
        waitMinutes: WAIT_MINUTES,
        canStartNow: aiMode === "waiting",
      },
      events: [],
      analysisMarkdown: null,
      analysisTldr: null,
      isAnalysisPending: false,
    };
  }

  // Try again starts a new run: its own id, queued now.
  const triedAgainRunId = triedAgain.get(String(investigation.subjectId));
  const run = make(AIRun, {
    _id: triedAgainRunId || investigation.runId,
    createdAt: triedAgainRunId ? NOW : investigation.createdAt,
    llmCallCount: 0,
    toolCallCount: 0,
    totalTokens: 0,
    codeFixRecommendation: AIRunCodeFixRecommendation.NotRecommended,
  });
  let events = [];
  let analysisMarkdown = null;
  let analysisTldr = null;
  let isAnalysisPending = false;
  const toolCount = investigation.citations.length;

  /*
   * A waiting record someone started with Investigate now is queued, and so
   * is the new run of one someone tried again.
   */
  if (aiMode === "queued" || isWaitingMode || triedAgainRunId) {
    run.status = AIRunStatus.Queued;
  } else if (aiMode === "retrying") {
    /*
     * Between attempts (issue #6437): its first attempt ran out of time
     * with the AI provider four minutes ago, and it tries again in two.
     */
    const startedAt = new Date(NOW.getTime() - 4 * MINUTE);
    const retryAt = new Date(NOW.getTime() + RETRY_IN_MINUTES * MINUTE);
    run.status = AIRunStatus.Queued;
    run.startedAt = startedAt;
    run.retryAt = retryAt;
    run.llmCallCount = 2;
    run.toolCallCount = 4;
    run.totalTokens = 10230;
    events = buildEvents(
      { ...investigation, startedAt },
      { toolCount: 4, ending: "retrying", retryAt },
    );
  } else if (aiMode === "running") {
    run.status = AIRunStatus.Running;
    run.startedAt = investigation.startedAt;
    run.llmCallCount = 1;
    run.toolCallCount = 3;
    run.totalTokens = 9120;
    events = buildEvents(investigation, { toolCount: 3, openTool: true });
  } else if (isFailedMode) {
    run.status = AIRunStatus.Error;
    run.startedAt = investigation.startedAt;
    run.completedAt = new Date(investigation.startedAt.getTime() + 38000);
    run.errorMessage =
      "The LLM provider returned 529 Overloaded three times; the investigation stopped after 4 of 12 planned tool calls.";
    run.llmCallCount = 2;
    run.toolCallCount = 4;
    run.totalTokens = 12840;
    events = buildEvents(investigation, {
      toolCount: 4,
      failedTool: true,
      ending: "failed",
    });
  } else {
    const isPending = aiMode === "pending";
    run.status = AIRunStatus.Completed;
    run.startedAt = investigation.startedAt;
    run.completedAt = isPending
      ? new Date(NOW.getTime() - 20000)
      : investigation.completedAt;
    run.llmCallCount = 3;
    run.toolCallCount = toolCount;
    run.totalTokens = investigation.totalTokens;
    run.codeFixRecommendation = isPending
      ? AIRunCodeFixRecommendation.Pending
      : stallMode
        ? AIRunCodeFixRecommendation.NotRecommended
        : AIRunCodeFixRecommendation.Recommended;
    run.humanVerdict = investigation.verdict || undefined;
    run.humanVerdictAt = investigation.verdictAt || undefined;
    events = buildEvents(investigation, {
      toolCount,
      ending: "completed",
      skipRunCompleted: isPending,
      stall: stallMode ? stallSummary(investigation) : null,
      // Only the run whose report has the Impact section: #1042's first.
      impact:
        impactMode && investigation.analysis === INCIDENT_ANALYSIS
          ? impactSummary()
          : null,
    });
    if (isPending) {
      isAnalysisPending = true;
    } else {
      analysisMarkdown = investigation.markdown;
      analysisTldr = investigation.tldr;
      run.analysisTldr = investigation.tldr;
    }
  }

  const runJson = BaseModel.toJSONArray([run], AIRun)[0];
  runJson.analysisTldr = analysisTldr;

  const payload = {
    run: runJson,
    /*
     * Try again (issue #6438), as AIInvestigationAPI answers it: for a run
     * that did not finish, to someone who may change the record.
     */
    mayTryAgain: aiMode === "failed" && run.status === AIRunStatus.Error,
    events: BaseModel.toJSONArray(events, AIRunEvent),
    analysisMarkdown,
    analysisTldr,
    isAnalysisPending,
  };

  if (clustersMode !== "none") {
    payload.clusterAccess = clusterAccessRows();
  }

  // An API replica that predates structured evidence omits both keys.
  if (analysisMarkdown && aiMode !== "legacy") {
    payload.evidence = investigation.citations.map((citation) => {
      return {
        citationId: citation.id,
        toolName: citation.toolName,
        label: citation.label,
        rowCount: citation.rowCount,
        durationInMs: citation.durationInMs,
        queryArguments: citation.queryArguments,
        target: citation.target,
        executedAt: iso(
          events.find((event) => {
            return (
              event.eventType === AIRunEventType.ToolCallCompleted &&
              event.citationId === citation.id
            );
          })?.createdAt || investigation.startedAt,
        ),
        canLoadRows: citation.canLoadRows !== false,
      };
    });
    payload.references = investigation.references;
  }

  return payload;
}

function investigationFor(body) {
  if (
    body.subjectType === "alert" ||
    body.alertId === ID.alert(ALERT_NUMBER) ||
    (body.subjectId === ID.alert(ALERT_NUMBER) && !body.incidentId)
  ) {
    return investigations.alert;
  }
  return investigations.incident;
}

function evidenceRows(body) {
  const investigation = investigationFor(body);
  const citation = investigation.citations.find((item) => {
    return item.id === body.citationId;
  });
  if (!citation) {
    throw fail(
      404,
      `Citation ${body.citationId || "(none)"} was not found on this investigation.`,
    );
  }
  if (citation.canLoadRows === false) {
    throw fail(
      400,
      `${citation.toolName} is not part of the read-only toolbox, so its rows cannot be loaded again.`,
    );
  }
  const response = {
    citationId: citation.id,
    toolName: citation.toolName,
    label: citation.label,
    rowCount: citation.rowCount,
    isTruncated: Boolean(citation.isTruncated),
    executedAt: NOW.toISOString(),
    isPinnedToInvestigationTime: Boolean(citation.isPinnedToInvestigationTime),
    investigatedAt: investigation.startedAt.toISOString(),
  };
  if (citation.widget) {
    response.widget = {
      id: `W${citation.id.slice(1)}`,
      citationId: citation.id,
      ...citation.widget,
    };
  }
  if (citation.text) {
    response.text = citation.text;
  }
  return response;
}

/*
 * ---------------------------------------------------------------------------
 * Identity and data-layer stubs
 * ---------------------------------------------------------------------------
 */
UserUtil.isMasterAdmin = () => roleMode === "owner";
UserUtil.getUserId = () => people.maya.id;
UserUtil.getName = () => people.maya.name;
UserUtil.getEmail = () => people.maya.email;

/*
 * ?role=view-only-owner / editor-owner: Maya's own permission rows, each
 * naming the team it is granted on, as the API's response headers leave
 * them in storage - the maintainer's case (block 33). Incident Response, a
 * team of hers that owns nothing here, may change every incident (Project
 * Member); Checkout SRE, which owns incident #1042, may only view (Viewer),
 * and with editor-owner may change incidents too (Incident Member). With
 * ?private=1 incident #1042 is private, and only Checkout SRE's permissions
 * reach it: its page locks what Checkout SRE may not do, saying why.
 */
const SNAPSHOT_ROLE_MODES = [
  "view-only-owner",
  "editor-owner",
  "runbook-blocked",
];
const isSnapshotRoleMode = SNAPSHOT_ROLE_MODES.includes(roleMode);
const INCIDENT_RESPONSE_TEAM_ID = ID.team(5);
const GLOBAL_PERMISSIONS = [
  Permission.Public,
  Permission.User,
  Permission.CurrentUser,
];
function permissionRow(permission, teamId) {
  return {
    _type: "UserPermission",
    permission,
    labelIds: [],
    isBlockPermission: false,
    ...(teamId ? { teamId: new ObjectID(teamId) } : {}),
  };
}
const snapshotRows = isSnapshotRoleMode
  ? [
      permissionRow(Permission.CurrentUser),
      permissionRow(Permission.UnAuthorizedSsoUser),
      permissionRow(Permission.ProjectUser),
      permissionRow(Permission.ProjectMember, INCIDENT_RESPONSE_TEAM_ID),
      ...(roleMode === "runbook-blocked"
        ? [
            {
              ...permissionRow(Permission.CreateRunbookExecution, ID.team(1)),
              isBlockPermission: true,
            },
          ]
        : [permissionRow(Permission.Viewer, ID.team(1))]),
      ...(roleMode === "editor-owner"
        ? [permissionRow(Permission.IncidentMember, ID.team(1))]
        : []),
    ]
  : [];
if (isSnapshotRoleMode) {
  PermissionUtil.getProjectPermissions = () => {
    return {
      _type: "UserTenantAccessPermission",
      projectId: new ObjectID(PROJECT_ID),
      permissions: snapshotRows,
    };
  };
  PermissionUtil.getGlobalPermissions = () => {
    return {
      _type: "UserGlobalAccessPermission",
      projectIds: [new ObjectID(PROJECT_ID)],
      globalPermissions: GLOBAL_PERMISSIONS,
    };
  };
}

PermissionUtil.getAllPermissions = () => {
  if (isSnapshotRoleMode) {
    return HeldPermissionsUtil.getUnblockedPermissions(
      HeldPermissionsUtil.fromRows({
        rows: snapshotRows,
        globalPermissions: GLOBAL_PERMISSIONS,
      }),
    );
  }
  if (roleMode === "alert-member") {
    return [Permission.AlertMember];
  }
  if (roleMode === "member") {
    return [Permission.ProjectMember];
  }
  if (roleMode === "owner-people") {
    return [Permission.CreateIncidentOwnerUser];
  }
  if (roleMode === "viewer") {
    return [Permission.Viewer];
  }
  // #10191's customer: gives and hands on roles, takes nobody off one.
  if (roleMode === "role-editor") {
    return [
      Permission.ReadProjectIncident,
      Permission.ReadIncidentEpisode,
      Permission.ReadIncidentMember,
      Permission.CreateIncidentMember,
      Permission.EditIncidentMember,
      Permission.ReadIncidentEpisodeRoleMember,
      Permission.CreateIncidentEpisodeRoleMember,
      Permission.EditIncidentEpisodeRoleMember,
    ];
  }
  // Gives roles and takes them off, and hands none on.
  if (roleMode === "role-giver") {
    return [
      Permission.ReadProjectIncident,
      Permission.ReadIncidentEpisode,
      Permission.ReadIncidentMember,
      Permission.CreateIncidentMember,
      Permission.DeleteIncidentMember,
      Permission.ReadIncidentEpisodeRoleMember,
      Permission.CreateIncidentEpisodeRoleMember,
      Permission.DeleteIncidentEpisodeRoleMember,
    ];
  }
  if (roleMode === "loading") {
    return [];
  }
  return [Permission.ProjectOwner];
};
ProjectUtil.getCurrentProjectId = () => new ObjectID(PROJECT_ID);
ProjectUtil.getCurrentProject = () => project;
ModelAPI.getCommonHeaders = () => ({ tenantid: PROJECT_ID });
AnalyticsModelAPI.getCommonHeaders = () => ({ tenantid: PROJECT_ID });

function tableName(modelType) {
  return new modelType().tableName;
}

function knownTable(modelType, kind, extra) {
  const name = tableName(modelType);
  if (!tables.has(name)) {
    fixture.unhandled.push({ kind, modelName: name, ...extra });
    return null;
  }
  return tables.get(name);
}

ModelAPI.getItem = async (options) => {
  const modelName = tableName(options.modelType);
  const id = options.id?.toString();
  fixture.getItemRequests.push({
    modelName,
    id,
    select: serialize(options.select),
  });
  const known = knownTable(options.modelType, "getItem", { id });
  const record = known?.records.find((item) => {
    return String(item._id) === id;
  });
  if (known && !record) {
    fixture.unhandled.push({ kind: "getItem", modelName, id, missing: true });
  }
  return record ? make(options.modelType, record) : null;
};

ModelAPI.getList = async (options) => {
  const modelName = tableName(options.modelType);
  // A call's transcript being read finishes on a later read of the calls.
  if (modelName === tableName(IncidentVideoCall)) {
    advanceCallReadings();
  }
  const skip = Number(options.skip || 0);
  const limit = Number(options.limit || 10);
  fixture.listRequests.push({
    modelName,
    query: serialize(options.query),
    select: serialize(options.select),
    sort: serialize(options.sort),
    skip,
    limit,
  });
  if (failures.has("data-alert") && modelName === tableName(DataAlert)) {
    throw fail(403, DATA_ALERT_REFUSAL);
  }
  if (failures.has("data-writers") && modelName === tableName(DataAssetUsage)) {
    throw fail(500, DATA_WRITERS_FAILURE);
  }
  const known = knownTable(options.modelType, "getList", {
    query: serialize(options.query),
  });
  const records = sortRecords(
    (known?.records || []).filter((record) => {
      return matches(record, options.query);
    }),
    options.sort,
  );
  return {
    data: records.slice(skip, skip + limit).map((record) => {
      return make(options.modelType, record);
    }),
    count: records.length,
    skip,
    limit,
  };
};

ModelAPI.count = async (options) => {
  const modelName = tableName(options.modelType);
  fixture.countRequests.push({ modelName, query: serialize(options.query) });
  const known = knownTable(options.modelType, "count", {
    query: serialize(options.query),
  });
  return (known?.records || []).filter((record) => {
    return matches(record, options.query);
  }).length;
};

ModelAPI.updateById = async (options) => {
  const modelName = tableName(options.modelType);
  const id = options.id?.toString();
  fixture.updates.push({ modelName, id, data: serialize(options.data) });
  const isNotificationResend = [
    "subscriberNotificationStatusOnIncidentCreated",
    "subscriberNotificationStatusOnEventScheduled",
  ].some((key) => {
    return Object.prototype.hasOwnProperty.call(options.data || {}, key);
  });
  if (failures.has("resend") && isNotificationResend) {
    throw fail(400, RESEND_FAILURE_MESSAGE);
  }
  if (
    failures.has("publish") &&
    Object.prototype.hasOwnProperty.call(
      options.data || {},
      "publishOnStatusPageAt",
    )
  ) {
    throw fail(500, PUBLISH_FAILURE_MESSAGE);
  }
  /*
   * A role handed on (#10191, #10195): one update of the role's row, which
   * names another person. ?fail=role-reassign refuses it, as the server
   * refuses someone whose Edit Incident Member does not reach the incident.
   */
  const isRoleRow = [
    tableName(IncidentMember),
    tableName(IncidentEpisodeRoleMember),
  ].includes(modelName);
  const handsRoleOn =
    isRoleRow &&
    Object.prototype.hasOwnProperty.call(options.data || {}, "userId");
  if (failures.has("role-reassign") && handsRoleOn) {
    throw fail(403, ROLE_REASSIGN_REFUSAL);
  }
  const record = (tables.get(modelName)?.records || []).find((item) => {
    return String(item._id) === id;
  });
  if (record) {
    Object.assign(record, options.data);
    // The row's next read names the person it gives the role to, as the server's join does.
    if (handsRoleOn) {
      const person = Object.values(people).find((candidate) => {
        return String(candidate.id) === String(record.userId);
      });
      if (person) {
        record.user = person;
      }
    }
  }
  return new HTTPResponse(200, {}, {});
};

/*
 * A state change submitted from a hero action. Stamp it the way the server
 * does (it starts now and closes the entry that was open) and move the event
 * itself to the new state, so the page's background refresh reads the result.
 */
const STATE_TIMELINE_MODELS = [
  {
    timeline: IncidentStateTimeline,
    parent: Incident,
    parentKey: "incidentId",
    stateKey: "incidentStateId",
    stateRelation: "incidentState",
    currentState: "currentIncidentState",
    states: incidentStates,
  },
  {
    timeline: AlertStateTimeline,
    parent: Alert,
    parentKey: "alertId",
    stateKey: "alertStateId",
    stateRelation: "alertState",
    currentState: "currentAlertState",
    states: alertStates,
  },
  {
    timeline: IncidentEpisodeStateTimeline,
    parent: IncidentEpisode,
    parentKey: "incidentEpisodeId",
    stateKey: "incidentStateId",
    stateRelation: "incidentState",
    currentState: "currentIncidentState",
    states: incidentStates,
  },
  {
    timeline: AlertEpisodeStateTimeline,
    parent: AlertEpisode,
    parentKey: "alertEpisodeId",
    stateKey: "alertStateId",
    stateRelation: "alertState",
    currentState: "currentAlertState",
    states: alertStates,
  },
  {
    timeline: ScheduledMaintenanceStateTimeline,
    parent: ScheduledMaintenance,
    parentKey: "scheduledMaintenanceId",
    stateKey: "scheduledMaintenanceStateId",
    stateRelation: "scheduledMaintenanceState",
    currentState: "currentScheduledMaintenanceState",
    states: smStates,
  },
];

function applyStateChange(modelName, record) {
  const model = STATE_TIMELINE_MODELS.find((item) => {
    return tableName(item.timeline) === modelName;
  });
  if (!model || !record[model.parentKey] || !record[model.stateKey]) {
    return;
  }
  const parentId = String(record[model.parentKey]);
  const state = Object.values(model.states).find((item) => {
    return String(item._id) === String(record[model.stateKey]);
  });
  if (!state) {
    return;
  }
  for (const entry of table(model.timeline)) {
    if (String(entry[model.parentKey]) === parentId && !entry.endsAt) {
      entry.endsAt = NOW;
    }
  }
  record.startsAt = record.startsAt || NOW;
  record[model.stateRelation] = state;
  Object.assign(record, madeBy(people.maya));
  const parent = table(model.parent).find((item) => {
    return String(item._id) === parentId;
  });
  if (parent) {
    parent[model.currentState] = state;
    parent[`${model.currentState}Id`] = state.id;
  }
}

/*
 * The server works an event's measurements out again once its new timeline
 * entry is saved; so does the fixture, once the record is in its table.
 */
function recomputeAfterStateChange(modelName, record) {
  const model = STATE_TIMELINE_MODELS.find((item) => {
    return tableName(item.timeline) === modelName;
  });
  if (!model || !record[model.parentKey]) {
    return;
  }
  recomputeMeasurementsAfterStateChange(
    modelName,
    String(record[model.parentKey]),
  );
}

/*
 * ---------------------------------------------------------------------------
 * Execute On-Call Policy from a feed (#13651)
 * ---------------------------------------------------------------------------
 * The dialog creates one run (OnCallDutyPolicyExecutionLog) per policy
 * picked, one after the other. Each is stored as the server stores it -
 * scheduled, started by the signed-in person - and its record's feed says
 * who started which policy, in the server's words
 * (OnCallFeedText.getRunStartedMarkdown), so the feed's next read shows
 * every run that started. ?fail=execute-policy: the first run of Database
 * on-call is answered as the server answers a failure nothing explained,
 * with the reference of its log lines (UnexplainedServerError); the next
 * one starts.
 */
const EXECUTE_POLICY_FAILURE_REFERENCE = "4f1c9a2e";
let executePolicyFailed = false;

function executePolicyFailure(run) {
  if (
    !failures.has("execute-policy") ||
    executePolicyFailed ||
    String(run.onCallDutyPolicyId) !== String(policies.database._id)
  ) {
    return null;
  }
  executePolicyFailed = true;
  return new HTTPErrorResponse(
    500,
    {
      message: getUnexplainedServerErrorMessage(
        EXECUTE_POLICY_FAILURE_REFERENCE,
      ),
      reference: EXECUTE_POLICY_FAILURE_REFERENCE,
    },
    {},
  );
}

let runsStartedFromFeeds = 0;

function startRunFromFeed(run) {
  const policy = table(OnCallDutyPolicy).find((candidate) => {
    return String(candidate._id) === String(run.onCallDutyPolicyId);
  });
  if (!policy) {
    return;
  }
  run.onCallDutyPolicy = make(OnCallDutyPolicy, policy);
  run.status = OnCallDutyPolicyStatus.Scheduled;
  run.triggeredByUser = people.maya;
  run.triggeredByUserId = people.maya.id;
  // A moment apart, as one request after another, so they read in order.
  runsStartedFromFeeds += 1;
  const startedAt = new Date(NOW.getTime() + runsStartedFromFeeds);
  const policyLink = `[${policy.name}](${dashboard}/on-call-duty/policies/${policy._id})`;
  const entry = {
    feedInfoInMarkdown: `started on-call policy **${policyLink}**${run.isObserverPage ? " as observers" : ""}.`,
    displayColor: new Color("#eab308"),
    postedAt: startedAt,
    createdAt: startedAt,
    user: people.maya,
    userId: people.maya.id,
  };
  if (run.triggeredByIncidentId) {
    insert(IncidentFeed, {
      ...entry,
      incidentId: run.triggeredByIncidentId,
      incidentFeedEventType: IncidentFeedEventType.OnCallPolicy,
    });
  } else if (run.triggeredByAlertId) {
    insert(AlertFeed, {
      ...entry,
      alertId: run.triggeredByAlertId,
      alertFeedEventType: AlertFeedEventType.OnCallPolicy,
    });
  } else if (run.triggeredByIncidentEpisodeId) {
    insert(IncidentEpisodeFeed, {
      ...entry,
      incidentEpisodeId: run.triggeredByIncidentEpisodeId,
      incidentEpisodeFeedEventType: IncidentEpisodeFeedEventType.OnCallPolicy,
    });
  } else if (run.triggeredByAlertEpisodeId) {
    insert(AlertEpisodeFeed, {
      ...entry,
      alertEpisodeId: run.triggeredByAlertEpisodeId,
      alertEpisodeFeedEventType: AlertEpisodeFeedEventType.OnCallPolicy,
    });
  }
}

/*
 * What a form picked of another table - a severity, labels - is saved by its
 * id alone, and the next read of the record names it in full, as the
 * server's join does.
 */
function joinPicked(value) {
  if (Array.isArray(value)) {
    return value.map(joinPicked);
  }
  if (!(value instanceof BaseModel)) {
    return value;
  }
  const picked = (tables.get(tableName(value.constructor))?.records || []).find(
    (item) => {
      return String(item._id) === String(value._id);
    },
  );
  return picked || value;
}

ModelAPI.createOrUpdate = async (options) => {
  const modelName = tableName(options.modelType);
  const data = BaseModel.toJSON(options.model, options.modelType);
  fixture.creates.push({
    modelName,
    formType: options.formType,
    data: serialize(data),
    miscDataProps: serialize(options.miscDataProps),
  });
  const isPolicyRun = modelName === tableName(OnCallDutyPolicyExecutionLog);
  // ?fail=execute-policy: Database on-call's first run fails on the server.
  const runFailure = isPolicyRun ? executePolicyFailure(options.model) : null;
  if (runFailure) {
    throw runFailure;
  }
  // ?fail=owner-add / role-assign: refused as the server refuses them.
  if (failures.has("owner-add") && OWNER_ADD_REFUSALS[modelName]) {
    throw fail(400, OWNER_ADD_REFUSALS[modelName]);
  }
  if (
    failures.has("role-assign") &&
    [tableName(IncidentMember), tableName(IncidentEpisodeRoleMember)].includes(
      modelName,
    )
  ) {
    throw fail(400, ROLE_ASSIGN_REFUSAL);
  }
  /*
   * An edit form's save (What happened's Edit): the record it edits takes
   * the fields the form sent, as the server's update does, instead of a
   * second row with the same id - so the page's refresh reads what was saved.
   */
  if (options.formType === FormType.Update) {
    const edited = (tables.get(modelName)?.records || []).find((item) => {
      return String(item._id) === String(options.model._id);
    });
    if (edited) {
      for (const key of Object.keys(data)) {
        if (key !== "_id" && options.model[key] !== undefined) {
          edited[key] = joinPicked(options.model[key]);
        }
      }
      return new HTTPResponse(200, {}, {});
    }
  }
  const record = { ...options.model, projectId: projectObjectId };
  if (!record._id) {
    record._id = rowId();
  }
  /*
   * A role given in a roles card (the header's Assign opens its picker)
   * names its person by id; the card's read after it names them, as the
   * server's join does.
   */
  if (record.userId && !record.user) {
    const person = Object.values(people).find((candidate) => {
      return String(candidate.id) === String(record.userId);
    });
    if (person) {
      record.user = person;
    }
  }
  // A team added as an owner from a header is named by its read, too.
  if (record.teamId && !record.team) {
    const ownerTeam = table(Team).find((candidate) => {
      return String(candidate._id) === String(record.teamId);
    });
    if (ownerTeam) {
      record.team = make(Team, ownerTeam);
    }
  }
  record.createdAt = record.createdAt || NOW;
  applyStateChange(modelName, record);
  if (isPolicyRun) {
    startRunFromFeed(record);
  }
  if (tables.has(modelName)) {
    tables.get(modelName).records.push(record);
  }
  recomputeAfterStateChange(modelName, record);
  const created = make(options.modelType, record);
  return new HTTPResponse(
    200,
    BaseModel.toJSON(created, options.modelType),
    {},
  );
};

ModelAPI.create = async (options) => {
  return ModelAPI.createOrUpdate({ ...options, formType: "Create" });
};

ModelAPI.deleteItem = async (options) => {
  const modelName = tableName(options.modelType);
  const id = options.id?.toString();
  fixture.deletes.push({ modelName, id });
  const known = tables.get(modelName);
  if (known) {
    known.records = known.records.filter((record) => {
      return String(record._id) !== id;
    });
  }
};

/*
 * No telemetry is attached to these events, so analytics reads are not
 * modelled: they answer empty and are recorded as unhandled. All but one:
 * with ?data=table, the changes of the services that write #311's table,
 * which its Data card reads around the alert.
 */
AnalyticsModelAPI.getList = async (options) => {
  const modelName = tableName(options.modelType);
  const record = {
    modelName,
    analytics: true,
    query: serialize(options.query),
    select: serialize(options.select),
    sort: serialize(options.sort),
    skip: Number(options.skip || 0),
    limit: Number(options.limit || 10),
  };
  fixture.listRequests.push(record);
  if (dataMode && modelName === tableName(ChangeEvent)) {
    if (failures.has("data-changes")) {
      throw fail(403, DATA_CHANGES_REFUSAL);
    }
    // The time window is not modelled: every change here is inside it.
    const rows = sortRecords(
      dataChangeEvents.filter((row) => {
        return matches(row, options.query);
      }),
      options.sort,
    );
    return {
      data: rows.slice(record.skip, record.skip + record.limit).map((row) => {
        return make(ChangeEvent, row);
      }),
      count: rows.length,
      skip: record.skip,
      limit: record.limit,
    };
  }
  fixture.unhandled.push({ kind: "analytics.getList", modelName });
  return { data: [], count: 0, skip: record.skip, limit: record.limit };
};

AnalyticsModelAPI.count = async (modelType, query) => {
  const modelName = tableName(modelType);
  fixture.countRequests.push({
    modelName,
    analytics: true,
    query: serialize(query),
  });
  fixture.unhandled.push({ kind: "analytics.count", modelName });
  return 0;
};

AnalyticsModelAPI.aggregate = async (options) => {
  const modelName = tableName(options.modelType);
  fixture.unhandled.push({ kind: "analytics.aggregate", modelName });
  return { data: [] };
};

/*
 * Who incident #1042's status page notifications reach
 * (POST /incident/subscriber-audience), for the Retry and Resend
 * confirmations of its 'created' notification. Its monitors reach two
 * status pages. Asked for a Retry's audience
 * (excludeStatusPagesNotifiedOnCreation), the page the failed send reached in
 * full is left out, as the server leaves it out.
 */
const SUBSCRIBER_COUNTS = {
  email: 1284,
  sms: 0,
  slack: 0,
  microsoftTeams: 0,
  webhook: 3,
};
const AUDIENCE_PAGES = [
  { statusPageId: "90000000-0000-4000-8000-000000000001", name: "Acme EU" },
  { statusPageId: "90000000-0000-4000-8000-000000000002", name: "Acme US" },
];

function subscriberAudience(body) {
  const alreadyNotified =
    body.excludeStatusPagesNotifiedOnCreation === true
      ? [AUDIENCE_PAGES[1].statusPageId]
      : [];
  return {
    hasMonitors: true,
    isScoped: false,
    isHiddenFromStatusPages: false,
    statusPages: AUDIENCE_PAGES.filter((page) => {
      return !alreadyNotified.includes(page.statusPageId);
    }).map((page) => {
      return { ...page, subscriberCounts: SUBSCRIBER_COUNTS };
    }),
    hiddenStatusPageCount: 0,
    excludedStatusPages: AUDIENCE_PAGES.filter((page) => {
      return alreadyNotified.includes(page.statusPageId);
    }).map((page) => {
      return { ...page, reason: "AlreadyNotified" };
    }),
    selectedStatusPagesNotListingMonitors: [],
  };
}

/*
 * ---------------------------------------------------------------------------
 * The investigation card's conversation
 * ---------------------------------------------------------------------------
 * The shared thread of incident #1042 and alert #311, as
 * InvestigationThreadService.getView answers it: messages oldest first with
 * who asked, and, while an answer is in flight, its run and live steps.
 * `?thread=` picks what it starts with. Maya Chen is the viewer.
 *
 * It is a small state machine, so a spec can drive the card for real:
 *  - a question that is sent appears with an answer in progress, which
 *    narrates a step on the next read and is complete on the one after;
 *  - an approval that is answered runs or skips its action and completes;
 *  - Stop turns the answer in flight into a stopped one.
 */
function threadAuthor(user) {
  return { userId: user.id.toString(), name: user.name.toString() };
}

let threadMessageCounter = 0;
function threadMessage(role, author, createdAt, extra) {
  threadMessageCounter += 1;
  return {
    _id: uuid("88000000", threadMessageCounter),
    role,
    contentInMarkdown: "",
    status: AIChatMessageStatus.Completed,
    citations: [],
    widgets: [],
    toolActions: [],
    errorMessage: null,
    aiRunId: null,
    createdAt: iso(createdAt),
    author,
    ...extra,
  };
}

function threadQuestion(user, createdAt, content) {
  return threadMessage(
    AIChatMessageRole.User,
    typeof user.userId === "string" ? user : threadAuthor(user),
    createdAt,
    { contentInMarkdown: content },
  );
}

function threadAnswer(user, createdAt, extra) {
  return threadMessage(
    AIChatMessageRole.Assistant,
    typeof user.userId === "string" ? user : threadAuthor(user),
    createdAt,
    extra,
  );
}

let threadRunCounter = 0;
function threadRunId() {
  threadRunCounter += 1;
  return uuid("89000000", threadRunCounter);
}

/*
 * The steps of an answer in flight, without tool arguments: getView never
 * selects them. `openTool` leaves the last tool call running.
 */
function threadRunEvents(runId, startedAt, options) {
  const events = [];
  let time = startedAt.getTime();
  const push = (eventType, extra, advanceMs) => {
    events.push(
      make(AIRunEvent, {
        _id: uuid("8a000000", events.length + 1),
        projectId: projectObjectId,
        aiRunId: new ObjectID(runId),
        sequence: events.length + 1,
        eventType,
        createdAt: new Date(time),
        ...extra,
      }),
    );
    time += advanceMs;
  };
  push(AIRunEventType.RunStarted, {}, 200);
  push(AIRunEventType.LlmCallStarted, {}, 2100);
  push(AIRunEventType.LlmCallCompleted, {}, 100);
  if (options.toolCount > 0) {
    push(AIRunEventType.ToolCallStarted, { toolName: "recent_changes" }, 470);
    push(
      AIRunEventType.ToolCallCompleted,
      {
        toolName: "recent_changes",
        resultSummary: { rowCount: 3, durationInMs: 470 },
      },
      120,
    );
  }
  if (options.openTool) {
    push(AIRunEventType.ToolCallStarted, { toolName: "search_logs" }, 0);
  }
  return BaseModel.toJSONArray(events, AIRunEvent);
}

const THREAD_ANSWER_TO_SENT_QUESTION =
  "checkout-api is still the only service above its latency threshold: its p95 is back under 500 ms since 18:12 and no other monitor has changed state [C1].";

/*
 * An action's card as the server stores it: its title and line as
 * sentences (Common/Types/AI/AIActionWords), which the card says in the
 * reader's language, the record by its number and the host by its name as
 * data - beside their English, which the model and the exports read.
 */
function storedActionWords(words) {
  const english = describeAIActionWords(words);

  return {
    title: english.title,
    ...(english.description ? { description: english.description } : {}),
    words,
  };
}

// Acknowledging the thread's incident or alert, named by its number.
function acknowledgeWords(kind, number) {
  return storedActionWords({
    title:
      kind === "alert"
        ? aiActionSentence(AI_ACTION_TITLES.acknowledgeAlert, {
            alert: `#${number}`,
          })
        : aiActionSentence(AI_ACTION_TITLES.acknowledgeIncident, {
            incident: `#${number}`,
          }),
    namedArguments: [`${kind}Id`],
  });
}

/*
 * What acknowledge_incident and acknowledge_alert take: the record's ID,
 * which the title names by its number (namedArguments).
 */
function acknowledgeArguments(kind, number) {
  return {
    [`${kind}Id`]: kind === "alert" ? ID.alert(number) : ID.incident(number),
  };
}

// Linking it to host checkout-api-7f9c, as its prepare names both.
function linkWords(kind, number) {
  return storedActionWords({
    title:
      kind === "alert"
        ? aiActionSentence(AI_ACTION_TITLES.linkAlert, { alert: `#${number}` })
        : aiActionSentence(AI_ACTION_TITLES.linkIncident, {
            incident: `#${number}`,
          }),
    description: [
      aiActionSentence(AI_ACTION_LINES.adds, {
        resources: aiActionList([
          aiActionResourceByName({ noun: "host", name: "checkout-api-7f9c" }),
        ]),
      }),
    ],
    namedArguments: [`${kind}Id`],
  });
}

function seedThread(kind, number) {
  const subject = `${kind} #${number}`;
  const messages = [];
  let activeRun = null;
  // What the answer says once its action ran: acknowledging, unless set.
  let approvalDoneText = null;

  const affectedCitations = [
    {
      id: "C1",
      toolName: "query_metrics",
      label: "db.client.connections.usage for orders-db, 17:30 – 18:15 UTC",
      queryArguments: { metricName: "db.client.connections.usage" },
      rowCount: 45,
      target: { type: AIChatCitationTargetType.Metrics },
    },
    {
      id: "C2",
      toolName: "search_logs",
      label: 'Logs matching "timeout acquiring connection" in cart-api',
      queryArguments: { search: "timeout acquiring connection" },
      rowCount: 0,
      target: { type: AIChatCitationTargetType.Logs },
    },
    {
      id: "C3",
      toolName: "query_monitors",
      label: "Monitors attached to checkout-api, cart-api and orders-db",
      queryArguments: { nameSearch: "checkout" },
      rowCount: 4,
    },
  ];
  const affectedExchange = () => {
    messages.push(
      threadQuestion(
        people.sam,
        ago(9 * MINUTE),
        `Is anything else affected by this ${kind}?`,
      ),
      threadAnswer(people.sam, ago(8 * MINUTE), {
        contentInMarkdown: [
          "Nothing outside checkout is degraded, but one dependency shares the cause:",
          "",
          "- **Orders DB connection pool** has sat at its 10-connection ceiling since 17:58 [C1].",
          "- **cart-api** is healthy: p95 is 180 ms and it logged no pool timeouts [C2].",
          "",
          "Both monitors on checkout-api are the only ones not Operational [C3].",
        ].join("\n"),
        citations: affectedCitations,
        aiRunId: threadRunId(),
      }),
    );
  };

  if (threadMode === "answered" || threadMode === "crowded") {
    affectedExchange();
    messages.push(
      threadQuestion(
        people.maya,
        ago(4 * MINUTE),
        `Acknowledge this ${kind} and tell me who is on call for checkout.`,
      ),
      threadAnswer(people.maya, ago(3 * MINUTE), {
        contentInMarkdown: `Done — ${subject} is acknowledged. **Jordan Patel** is on call for Checkout on-call until 20:00 UTC [C1].`,
        citations: [
          {
            id: "C1",
            toolName: "get_on_call",
            label: "Who is on call for Checkout on-call right now",
            queryArguments: { policyName: "Checkout on-call" },
            rowCount: 1,
            target: { type: AIChatCitationTargetType.OnCallPolicies },
          },
        ],
        toolActions: [
          {
            id: "call_acknowledge",
            toolName: `acknowledge_${kind}`,
            // "Acknowledge incident #1042", and its sentence.
            ...acknowledgeWords(kind, number),
            // The record by its ID, as acknowledge_<kind> takes it.
            arguments: acknowledgeArguments(kind, number),
            isMutation: true,
            requiresApproval: false,
            status: AIChatToolActionStatus.Executed,
          },
        ],
        // Rows fetched under the asker's permissions: the viewer asked.
        widgets: [
          {
            id: "W1",
            citationId: "C1",
            type: AIChatWidgetType.Table,
            title: "Checkout on-call — current shift",
            data: {
              columns: [
                { key: "who", title: "On call" },
                { key: "layer", title: "Layer" },
                { key: "until", title: "Until", type: "date" },
              ],
              rows: [
                {
                  who: "Jordan Patel",
                  layer: "Primary",
                  until: iso(at("20:00")),
                },
                {
                  who: "Alex Kim",
                  layer: "Secondary",
                  until: iso(at("20:00")),
                },
              ],
            },
          },
        ],
        aiRunId: threadRunId(),
      }),
    );
  }

  if (threadMode === "crowded") {
    // Six people have asked: the header shows four of them and "+2".
    const askers = [
      threadAuthor(people.jordan),
      threadAuthor(people.alex),
      { userId: ID.user(5), name: "Priya Nair" },
      { userId: ID.user(6), name: "Diego Santos" },
    ];
    askers.forEach((author, index) => {
      messages.push(
        threadQuestion(
          author,
          ago((150 - 30 * index) * 1000),
          [
            "Did the 17:52 release change anything besides the pool size?",
            "How many checkout requests failed while this was open?",
            `Draft a short, customer-facing status update for this ${kind}. Don't post it yet.`,
            "Is it safe to roll back to 2026.09.14-1 right now?",
          ][index],
        ),
        threadAnswer(author, ago((140 - 30 * index) * 1000), {
          contentInMarkdown: [
            "No. The release diff only touches the pool configuration: `DB_POOL_MAX` went from 40 to 10 [C1].",
            "About 2,140 checkout requests waited longer than 2 s between 17:58 and 18:11; 312 of them timed out [C1].",
            "**Investigating — Checkout delays.** Some customers saw slow or failed checkouts between 17:58 and 18:11 UTC. A configuration change has been identified and reverted, and checkout is back to normal. We are monitoring.",
            "Yes. 2026.09.14-1 ran for six days without pool exhaustion, and no migration shipped in between [C1].",
          ][index],
          citations:
            index === 2
              ? []
              : [
                  {
                    id: "C1",
                    toolName: "recent_changes",
                    label: "Changes in the 24 hours before 18:07 UTC",
                    queryArguments: { limitPerSource: 20 },
                    rowCount: 2,
                  },
                ],
          aiRunId: threadRunId(),
        }),
      );
    });
  }

  if (threadMode === "working") {
    affectedExchange();
    const runId = threadRunId();
    const answer = threadAnswer(people.sam, ago(20 * 1000), {
      status: AIChatMessageStatus.InProgress,
      aiRunId: runId,
    });
    messages.push(
      threadQuestion(
        people.sam,
        ago(22 * 1000),
        `What changed right before this ${kind} started — deploys, config, traffic, errors?`,
      ),
      answer,
    );
    activeRun = {
      aiRunId: runId,
      assistantMessageId: answer._id,
      status: AIRunStatus.Running,
      startedAt: iso(ago(20 * 1000)),
      events: threadRunEvents(runId, ago(20 * 1000), {
        toolCount: 1,
        openTool: true,
      }),
    };
  }

  if (threadMode === "approval") {
    const runId = threadRunId();
    const answer = threadAnswer(people.maya, ago(40 * 1000), {
      status: AIChatMessageStatus.WaitingForApproval,
      aiRunId: runId,
      toolActions: [
        {
          id: "call_acknowledge",
          toolName: `acknowledge_${kind}`,
          // "Acknowledge incident #1042", and its sentence.
          ...acknowledgeWords(kind, number),
          /*
           * The record by its ID, as acknowledge_<kind> takes it: the title
           * names it by its number, so the card shows no argument at all.
           */
          arguments: acknowledgeArguments(kind, number),
          isMutation: true,
          requiresApproval: true,
          status: AIChatToolActionStatus.Pending,
        },
      ],
    });
    messages.push(
      threadQuestion(people.maya, ago(45 * 1000), `Acknowledge this ${kind}.`),
      answer,
    );
    activeRun = {
      aiRunId: runId,
      assistantMessageId: answer._id,
      status: AIRunStatus.WaitingForApproval,
      startedAt: iso(ago(40 * 1000)),
      events: threadRunEvents(runId, ago(40 * 1000), { toolCount: 0 }),
    };
  }

  /*
   * Issue #5293: asked to link the record to the host it is about,
   * OneUptime AI waits for approval of add_<kind>_affected_resources. The
   * server prepared the action (prepareMutation): the record's id and the
   * host are written into its arguments, its title names the record by
   * its number - never by that id - and its description names the host,
   * so the card shows the names and leaves the list's IDs out.
   */
  if (threadMode === "linking") {
    const runId = threadRunId();
    const answer = threadAnswer(people.maya, ago(40 * 1000), {
      status: AIChatMessageStatus.WaitingForApproval,
      aiRunId: runId,
      toolActions: [
        {
          id: "call_link",
          toolName: `add_${kind}_affected_resources`,
          /*
           * "Link incident #1042 to affected resources" and 'Adds host
           * "checkout-api-7f9c".', and their sentences: the title names
           * the record, so the card leaves its ID out of the arguments.
           */
          ...linkWords(kind, number),
          arguments: {
            [`${kind}Id`]:
              kind === "incident" ? ID.incident(number) : ID.alert(number),
            affectedResources: [
              { resourceType: "Host", resourceId: ID.host(1) },
            ],
          },
          isMutation: true,
          requiresApproval: true,
          status: AIChatToolActionStatus.Pending,
        },
      ],
    });
    messages.push(
      threadQuestion(
        people.maya,
        ago(45 * 1000),
        `This ${kind} is about checkout-api-7f9c. Link it to that host.`,
      ),
      answer,
    );
    activeRun = {
      aiRunId: runId,
      assistantMessageId: answer._id,
      status: AIRunStatus.WaitingForApproval,
      startedAt: iso(ago(40 * 1000)),
      events: threadRunEvents(runId, ago(40 * 1000), { toolCount: 0 }),
    };
    approvalDoneText = `Done — ${subject} is linked to host checkout-api-7f9c.`;
  }

  if (threadMode === "error") {
    messages.push(
      threadQuestion(
        people.maya,
        ago(6 * MINUTE),
        `Draft a short, customer-facing status update for this ${kind}. Don't post it yet.`,
      ),
      threadAnswer(people.maya, ago(6 * MINUTE - 5000), {
        status: AIChatMessageStatus.Error,
        errorMessage:
          "The LLM provider returned 529 Overloaded three times. Nothing was changed.",
        aiRunId: threadRunId(),
      }),
      threadQuestion(
        people.sam,
        ago(2 * MINUTE),
        `What should I do right now to mitigate this ${kind}? Give me the next steps in order.`,
      ),
      threadAnswer(people.sam, ago(2 * MINUTE - 4000), {
        status: AIChatMessageStatus.Cancelled,
        contentInMarkdown: "Stopped before the answer was finished.",
        aiRunId: threadRunId(),
      }),
    );
  }

  return { kind, number, messages, activeRun, turn: null, approvalDoneText };
}

const threads = {
  [ID.incident(INCIDENT_NUMBER)]: seedThread("incident", INCIDENT_NUMBER),
  [ID.alert(ALERT_NUMBER)]: seedThread("alert", ALERT_NUMBER),
};

function isThreadAnswerInFlight(message) {
  return (
    message.role === AIChatMessageRole.Assistant &&
    [
      AIChatMessageStatus.InProgress,
      AIChatMessageStatus.Pending,
      AIChatMessageStatus.WaitingForApproval,
    ].includes(message.status)
  );
}

function threadView(subjectId) {
  const thread = threads[subjectId];
  const viewerUserId = people.maya.id.toString();

  // Every other incident and alert: nobody has asked anything.
  if (!thread) {
    return {
      conversationId: null,
      messages: [],
      activeRun: null,
      isBusy: false,
      viewerUserId,
    };
  }

  // The question a spec sent moves one step with every read.
  if (thread.turn) {
    thread.turn.reads += 1;
    const answer = thread.messages.find((message) => {
      return message._id === thread.turn.answerId;
    });

    if (thread.turn.reads >= 3) {
      answer.status = AIChatMessageStatus.Completed;
      answer.contentInMarkdown = THREAD_ANSWER_TO_SENT_QUESTION;
      answer.citations = [
        {
          id: "C1",
          toolName: "query_monitors",
          label: "Monitors attached to checkout-api, right now",
          queryArguments: { nameSearch: "checkout" },
          rowCount: 2,
          target: { type: AIChatCitationTargetType.Monitors },
        },
      ];
      thread.activeRun = null;
      thread.turn = null;
    } else {
      thread.activeRun = {
        aiRunId: answer.aiRunId,
        assistantMessageId: answer._id,
        status: AIRunStatus.Running,
        startedAt: iso(NOW),
        events: threadRunEvents(answer.aiRunId, NOW, {
          toolCount: 0,
          openTool: thread.turn.reads >= 2,
        }),
      };
    }
  }

  return {
    conversationId: thread.messages.length > 0 ? uuid("87000000", 1) : null,
    /*
     * Charts and tables are built from rows fetched under the asker's
     * permissions, so getView sends them only to the person who asked.
     */
    messages: thread.messages.map((message) => {
      return message.author.userId === viewerUserId
        ? message
        : { ...message, widgets: [] };
    }),
    activeRun: thread.activeRun,
    isBusy: thread.messages.some(isThreadAnswerInFlight),
    viewerUserId,
  };
}

function sendThreadMessage(body) {
  const thread = threads[body.subjectId];

  if (failures.has("conversation-send") || !thread) {
    throw fail(
      400,
      "AI is turned off for this project. Turn it on in Project Settings → AI → AI Features, then ask again.",
    );
  }

  if (thread.messages.some(isThreadAnswerInFlight)) {
    throw fail(
      400,
      "OneUptime AI is still answering the previous question. Ask again as soon as it finishes.",
    );
  }

  const runId = threadRunId();
  const question = threadQuestion(people.maya, NOW, body.content);
  const answer = threadAnswer(people.maya, NOW, {
    status: AIChatMessageStatus.InProgress,
    aiRunId: runId,
  });
  thread.messages.push(question, answer);
  thread.turn = { answerId: answer._id, reads: 0 };

  return {
    conversationId: uuid("87000000", 1),
    userMessageId: question._id,
    assistantMessageId: answer._id,
    aiRunId: runId,
  };
}

function respondToThreadApproval(body) {
  const thread = threads[body.subjectId];
  const answer = thread?.messages.find((message) => {
    return message._id === body.assistantMessageId;
  });

  if (!answer || answer.status !== AIChatMessageStatus.WaitingForApproval) {
    throw fail(400, "This answer is no longer waiting for approval.");
  }

  const decisions = Array.isArray(body.decisions) ? body.decisions : [];
  let approvedCount = 0;
  answer.toolActions = answer.toolActions.map((action) => {
    const decision = decisions.find((candidate) => {
      return candidate.toolCallId === action.id;
    });
    const approved = decision ? decision.approved === true : false;
    approvedCount += approved ? 1 : 0;
    return {
      ...action,
      status: approved
        ? AIChatToolActionStatus.Executed
        : AIChatToolActionStatus.Denied,
    };
  });
  answer.status = AIChatMessageStatus.Completed;
  answer.contentInMarkdown =
    approvedCount > 0
      ? thread.approvalDoneText ||
        `Done — ${thread.kind} #${thread.number} is acknowledged.`
      : `Okay — I left ${thread.kind} #${thread.number} as it is.`;
  thread.activeRun = null;

  return { assistantMessageId: answer._id, aiRunId: answer.aiRunId };
}

function cancelThreadRun(body) {
  const thread = threads[body.subjectId];
  const answer = thread?.messages.find(isThreadAnswerInFlight);

  if (!answer) {
    throw fail(400, "There is no answer in progress to stop.");
  }

  answer.status = AIChatMessageStatus.Cancelled;
  answer.contentInMarkdown = "Stopped before the answer was finished.";
  thread.activeRun = null;
  thread.turn = null;

  return { aiRunId: answer.aiRunId, cancelled: true };
}

const SLACK_TEAM_ID = "T0ACMECOM";
const TEAMS_TEAM_ID = "3f2a1b4c-5d6e-4f70-8a9b-0c1d2e3f4a5b";
const TEAMS_TENANT_ID = "a1b2c3d4-e5f6-4a7b-8c9d-0e1f2a3b4c5d";
const MATTERMOST_SERVER_URL = "https://chat.acme-commerce.example";
const MATTERMOST_TEAM_NAME = "acme";

function channelLinks(url) {
  const [recordType] = url.split("/workspace-channel-link/")[1].split("/");
  const name =
    {
      incident: "incident-1042-checkout-latency",
      alert: "alert-311-payment-webhook",
      "incident-episode": "episode-12-checkout",
      "alert-episode": "alert-episode-7-payments",
      "scheduled-maintenance": "maintenance-58-db-failover",
    }[recordType] || "oneuptime-updates";
  const links = [];

  if (channelModes.has("slack")) {
    links.push({
      workspaceType: WorkspaceType.Slack,
      channelName: name,
      url: WorkspaceChannelLinkUtil.getSlackChannelUrl({
        teamId: SLACK_TEAM_ID,
        channelId: "C0ACME0001",
      }),
    });
  }

  if (channelModes.has("slack2")) {
    links.push({
      workspaceType: WorkspaceType.Slack,
      channelName: "sre-war-room",
      url: WorkspaceChannelLinkUtil.getSlackChannelUrl({
        teamId: SLACK_TEAM_ID,
        channelId: "C0ACME0002",
      }),
    });
  }

  if (channelModes.has("teams")) {
    links.push({
      workspaceType: WorkspaceType.MicrosoftTeams,
      channelName: name,
      url: WorkspaceChannelLinkUtil.getMicrosoftTeamsChannelUrl({
        tenantId: TEAMS_TENANT_ID,
        teamId: TEAMS_TEAM_ID,
        channelId: "19:acme0001acme0001acme0001acme0001@thread.tacv2",
        channelName: name,
      }),
    });
  }

  if (channelModes.has("mattermost")) {
    links.push({
      workspaceType: WorkspaceType.Mattermost,
      channelName: name,
      url: WorkspaceChannelLinkUtil.getMattermostChannelUrl({
        serverUrl: MATTERMOST_SERVER_URL,
        teamName: MATTERMOST_TEAM_NAME,
        channelName: name,
      }),
    });
  }

  return links;
}

/*
 * ---------------------------------------------------------------------------
 * Who is in the record's channels (the channel card, ?members=)
 * ---------------------------------------------------------------------------
 */
function channelPerson(key, name, member) {
  return member
    ? { key, name, userId: member.id.toString(), hasProfilePicture: true }
    : { key, name };
}

const SLACK_ONLY_NAMES = [
  "Priya from Support",
  "Diego Alvarez",
  "Hannah Okafor",
  "Lena Fischer",
  "Marco Rossi",
  "Noor Haddad",
  "Oliver Grant",
  "Ravi Menon",
  "Tomás Silva",
  "Yuki Tanaka",
];

function initialChannelPeople() {
  const sam = channelPerson("U0SAM", "Sam Rivera", people.sam);
  const jordan = channelPerson("U0JORDAN", "Jordan Patel", people.jordan);
  const maya = channelPerson("U0MAYA", "Maya Chen", people.maya);
  const priya = channelPerson("U0PRIYA", SLACK_ONLY_NAMES[0]);

  switch (membersMode) {
    case "in":
      return [maya, sam, priya];
    case "empty":
    case "unreachable":
    case "not-connected":
    case "unavailable":
      return [];
    case "many":
      return [
        sam,
        jordan,
        ...SLACK_ONLY_NAMES.map((name, index) => {
          return channelPerson(`U0SLACK${index}`, name);
        }),
        channelPerson("U0ALEXK", "Alex Kim", people.alex),
      ];
    case "archived":
      return [sam, jordan];
    default:
      return [sam, jordan, priya];
  }
}

// A Mattermost id: 26 lowercase letters and digits.
const MATTERMOST_CHANNEL_ID = "c0acme0mattermost000000001";

// The people in each Slack and Mattermost channel, as the card's adds change them.
const channelPeopleById = {
  C0ACME0001: initialChannelPeople(),
  C0ACME0002: initialChannelPeople(),
  [MATTERMOST_CHANNEL_ID]: initialChannelPeople(),
};

const SLACK_CHANNEL_IDS_BY_NAME = {
  "sre-war-room": "C0ACME0002",
};

function channelStateOf() {
  return (
    {
      archived: "archived",
      unreachable: "unreachable",
      "not-connected": "not-connected",
      unavailable: "unavailable",
    }[membersMode] || "members"
  );
}

function channelMembers(url) {
  const route = url.split("/workspace-channel-members/")[1];
  const links = channelLinks(`/workspace-channel-link/${route}`);
  const state = channelStateOf();

  const channels = links.map((link) => {
    if (link.workspaceType === WorkspaceType.MicrosoftTeams) {
      return {
        channelId: "19:acme0001acme0001acme0001acme0001@thread.tacv2",
        workspaceType: WorkspaceType.MicrosoftTeams,
        name: link.channelName,
        url: link.url,
        isPrivate: isTeamsChannelPrivate,
        state: "managed-in-teams",
        people: [],
        peopleCount: 0,
        viewer: "not-found",
        teamName: "Checkout SRE",
      };
    }

    const channelId =
      link.workspaceType === WorkspaceType.Mattermost
        ? MATTERMOST_CHANNEL_ID
        : SLACK_CHANNEL_IDS_BY_NAME[link.channelName] || "C0ACME0001";
    const listed = state === "members" || state === "archived";
    const inChannel = listed ? channelPeopleById[channelId] : [];
    const viewerId = people.maya.id.toString();
    const isViewerIn = inChannel.some((person) => {
      return person.userId === viewerId;
    });

    return {
      channelId,
      workspaceType: link.workspaceType,
      name: link.channelName,
      url: link.url,
      isPrivate: listed ? membersMode !== "readonly-public" : null,
      state,
      // The viewer first, then everybody by name, as the server sorts them.
      people: inChannel
        .map((person) => {
          return person.userId === viewerId
            ? { ...person, isViewer: true }
            : person;
        })
        .sort((a, b) => {
          if (Boolean(a.isViewer) !== Boolean(b.isViewer)) {
            return a.isViewer ? -1 : 1;
          }
          return a.name.localeCompare(b.name);
        }),
      peopleCount: inChannel.length,
      viewer:
        !listed || membersMode === "not-found"
          ? "not-found"
          : isViewerIn
            ? "in"
            : "not-in",
    };
  });

  return {
    canAddPeople:
      roleMode === "owner" &&
      membersMode !== "readonly" &&
      membersMode !== "readonly-public",
    channels,
  };
}

function addToChannel(body) {
  fixture.channelAdds.push(body);

  const inChannel = channelPeopleById[body.channelId];

  if (!inChannel) {
    throw fail(404, "This channel is not one of this incident's channels.");
  }

  if (membersMode === "archived") {
    return { channelState: "archived", results: [] };
  }

  const everybody = Object.values(people);
  const userIds = [...(body.userIds || [])];

  if ((body.teamIds || []).length > 0) {
    for (const member of everybody) {
      if (!userIds.includes(member.id.toString())) {
        userIds.push(member.id.toString());
      }
    }
  }

  const results = userIds.map((userId) => {
    const member = everybody.find((candidate) => {
      return candidate.id.toString() === userId;
    });
    const name = member ? member.name.toString() : "Someone";

    // Nobody in the workspace has their email address (?unknown=, Alex by default).
    const memberKey = Object.keys(people).find((key) => {
      return people[key] === member;
    });

    if (memberKey && unknownToSlack.has(memberKey)) {
      return { userId, name, outcome: "not-found" };
    }

    if (
      inChannel.some((person) => {
        return person.userId === userId;
      })
    ) {
      return { userId, name, outcome: "already-in" };
    }

    inChannel.push(
      channelPerson(`U0${name.split(" ")[0].toUpperCase()}`, name, member),
    );
    return { userId, name, outcome: "added" };
  });

  return { results };
}

/*
 * ---------------------------------------------------------------------------
 * Incident #1042's calls and their transcripts (?calls=, ?transcriptFetch=)
 * ---------------------------------------------------------------------------
 *
 * The calls the Video Call card lists, with their transcript and what
 * OneUptime AI read in it, as IncidentVideoCall rows (issue #4875). The
 * transcript routes are modelled: Get from Zoom answers as
 * ?transcriptFetch= says, Add transcript stores what was sent, and a
 * reading that starts is Pending for one read of the calls and Ready (with
 * CALL_SUMMARY) on the next, as the page's polling would see it.
 */
const CALL_TRANSCRIPT_LINES = [
  {
    offsetInSeconds: 8,
    speaker: "Sam Rivera",
    text: "I'm on. Checkout p95 is at 2.4 seconds and climbing.",
  },
  {
    offsetInSeconds: 31,
    speaker: "Jordan Patel",
    text: "Orders DB looks healthy from its side, CPU is at 30%.",
  },
  {
    offsetInSeconds: 72,
    speaker: "Sam Rivera",
    text: "The app side is waiting on pg.pool.connect, most requests wait about two seconds.",
  },
  {
    offsetInSeconds: 160,
    speaker: "Maya Chen",
    text: "Did anything ship in the last hour?",
  },
  {
    offsetInSeconds: 175,
    speaker: "Jordan Patel",
    text: "checkout-api 2026.09.14-2 went out at 17:52.",
  },
  {
    offsetInSeconds: 243,
    speaker: "Sam Rivera",
    text: "The new release has DB_POOL_MAX=10, it was 40 before.",
  },
  {
    offsetInSeconds: 270,
    speaker: "Maya Chen",
    text: "That would explain the queueing. Can we roll back?",
  },
  {
    offsetInSeconds: 302,
    speaker: "Jordan Patel",
    text: "Maybe the cache is cold too, I'm not sure.",
  },
  {
    offsetInSeconds: 375,
    speaker: "Sam Rivera",
    text: "Rolling checkout-api back to 2026.09.14-1 now.",
  },
  {
    offsetInSeconds: 588,
    speaker: "Sam Rivera",
    text: "Rollback done, p95 is back under 300 milliseconds.",
  },
  {
    offsetInSeconds: 620,
    speaker: "Maya Chen",
    text: "So the pool size change caused it. Jordan, can you add an alert on pool usage?",
  },
  {
    offsetInSeconds: 641,
    speaker: "Jordan Patel",
    text: "Yes, I'll add the alert today.",
  },
];

function callCitation(lineNumber) {
  const line = CALL_TRANSCRIPT_LINES[lineNumber - 1];
  return {
    line: lineNumber,
    time: TranscriptText.formatOffset(line.offsetInSeconds),
    speaker: line.speaker,
    text: line.text,
  };
}

function callPoint(text, lineNumbers) {
  return { text, citations: lineNumbers.map(callCitation) };
}

// What OneUptime AI read in the fixture's transcript, as the server stores it.
const CALL_SUMMARY = {
  version: 1,
  runId: "fixture-reading-1",
  generatedAt: at("18:16").toISOString(),
  rootCause: {
    outcome: "Suggested",
    summary:
      "checkout-api 2026.09.14-2 shipped with DB_POOL_MAX=10 instead of 40, so checkout requests queued for a database connection.",
    basis: "StatedOnCall",
    citations: [callCitation(6), callCitation(11), callCitation(10)],
  },
  findings: [
    {
      ...callPoint("The orders database itself was healthy.", [2]),
      kind: "Confirmed",
    },
    {
      ...callPoint("Requests waited about two seconds in pg.pool.connect.", [
        3,
      ]),
      kind: "Confirmed",
    },
    {
      ...callPoint("A cold cache may have added to it.", [8]),
      kind: "Hypothesis",
    },
  ],
  stepsTried: [
    callPoint("Checked the orders database's own health.", [2]),
    callPoint("Rolled checkout-api back to 2026.09.14-1.", [9]),
  ],
  decisions: [callPoint("Roll checkout-api back to 2026.09.14-1.", [7, 9])],
  actions: [
    {
      ...callPoint("Add an alert on database pool usage.", [11, 12]),
      owner: "Jordan Patel",
    },
  ],
  openQuestions: [callPoint("Why the release changed DB_POOL_MAX.", [])],
  linesRead: CALL_TRANSCRIPT_LINES.length,
  partsRead: 1,
};

const NOT_ENOUGH_SUMMARY = {
  ...CALL_SUMMARY,
  rootCause: { outcome: "NotEnoughDiscussion", citations: [] },
  findings: [],
  decisions: [],
  actions: [],
  openQuestions: [callPoint("What changed in checkout-api today?", [4])],
};

const CALL_TRANSCRIPT_STORED = TranscriptText.serialize(CALL_TRANSCRIPT_LINES);
const CALL_TRANSCRIPT_INFO = TranscriptText.getInfo(CALL_TRANSCRIPT_LINES);

// The fields of a call holding the fixture's transcript.
function withTranscript(fields) {
  return {
    transcript: CALL_TRANSCRIPT_STORED,
    transcriptSource: "Provider",
    transcriptInfo: CALL_TRANSCRIPT_INFO,
    transcriptAddedAt: at("18:15"),
    transcriptAddedByUserId: people.maya.id,
    transcriptAddedByUser: people.maya,
    ...fields,
  };
}

function incidentCall(number, fields) {
  return insert(IncidentVideoCall, {
    _id: uuid("88000000", number),
    incidentId: mainIncident.id,
    createdAt: at("18:02"),
    ...fields,
  });
}

const ZOOM_CALL = {
  provider: "Zoom",
  title: `INC-${INCIDENT_NUMBER}: Checkout API p95 latency above 2s`,
  joinUrl: "https://acme.zoom.us/j/85746065432?pwd=abc",
  externalMeetingId: "85746065432",
  videoCallConnectionId: uuid("89000000", 1),
  workspaceNotificationRuleId: uuid("89100000", 1),
};

const TEAMS_CALL = {
  provider: "MicrosoftTeams",
  title: `INC-${INCIDENT_NUMBER}: Checkout API p95 latency above 2s`,
  joinUrl: "https://teams.microsoft.com/l/meetup-join/19%3ameeting_abc",
  externalMeetingId: "MSo1N2Y5ZGFjYy03MWJm",
  videoCallConnectionId: uuid("89000000", 2),
  createdByUser: people.sam,
  createdByUserId: people.sam.id,
};

if (callsMode === "zoom") {
  incidentCall(1, ZOOM_CALL);
}

if (callsMode === "teams") {
  incidentCall(1, TEAMS_CALL);
}

/*
 * Record and transcribe incident calls, for Microsoft Teams: a meeting
 * OneUptime put on its organizer's calendar, so Graph lets it read the
 * transcript - waiting for it once the call is over - and one it could not
 * put there (the connection lacks the calendar permission), which started
 * unrecorded and was stopped from the start with why.
 */
if (callsMode === "teams-recorded") {
  incidentCall(1, {
    ...TEAMS_CALL,
    externalCalendarEventId: "AAMkAGI2TG93AAA=",
    createdByUser: undefined,
    createdByUserId: undefined,
    workspaceNotificationRuleId: uuid("89100000", 2),
    transcriptFetchStatus: "Waiting",
    transcriptFetchNextAttemptAt: at("18:25"),
  });
}

if (callsMode === "teams-not-recorded") {
  incidentCall(1, {
    ...TEAMS_CALL,
    transcriptFetchStatus: "Stopped",
    transcriptFetchReason: "PermissionMissing",
    transcriptFetchCheckedAt: at("18:02"),
  });
}

if (callsMode === "reading") {
  incidentCall(1, {
    ...ZOOM_CALL,
    ...withTranscript({
      callSummary: { runId: "fixture-reading-1" },
      callSummaryStatus: "Pending",
      callSummaryUpdatedAt: ago(30 * 1000),
    }),
  });
}

if (callsMode === "stuck") {
  incidentCall(1, {
    ...ZOOM_CALL,
    ...withTranscript({
      callSummary: { runId: "fixture-reading-1" },
      callSummaryStatus: "Pending",
      callSummaryUpdatedAt: ago(40 * MINUTE),
    }),
  });
}

if (["transcript", "accepted", "dismissed", "two"].includes(callsMode)) {
  incidentCall(callsMode === "two" ? 2 : 1, {
    ...ZOOM_CALL,
    createdAt: callsMode === "two" ? at("18:06") : at("18:02"),
    ...withTranscript({
      callSummary: CALL_SUMMARY,
      callSummaryStatus: "Ready",
      callSummaryUpdatedAt: at("18:16"),
      rootCauseSuggestionStatus:
        callsMode === "accepted"
          ? "Accepted"
          : callsMode === "dismissed"
            ? "Dismissed"
            : "Suggested",
      rootCauseSuggestionReviewedAt: ["accepted", "dismissed"].includes(
        callsMode,
      )
        ? at("18:18")
        : undefined,
      rootCauseSuggestionReviewedByUser: ["accepted", "dismissed"].includes(
        callsMode,
      )
        ? people.jordan
        : undefined,
    }),
  });
}

if (callsMode === "two") {
  incidentCall(1, { ...TEAMS_CALL, createdAt: at("18:02") });
}

if (callsMode === "not-enough") {
  incidentCall(1, {
    ...ZOOM_CALL,
    ...withTranscript({
      callSummary: NOT_ENOUGH_SUMMARY,
      callSummaryStatus: "Ready",
      callSummaryUpdatedAt: at("18:16"),
    }),
  });
}

if (callsMode === "failed") {
  incidentCall(1, {
    ...ZOOM_CALL,
    ...withTranscript({
      callSummary: { runId: "fixture-reading-1" },
      callSummaryStatus: "Failed",
      callSummaryStatusMessage:
        "This project reached its daily AI token limit. OneUptime AI starts again at midnight UTC.",
      callSummaryUpdatedAt: at("18:16"),
    }),
  });
}

if (callsMode === "skipped") {
  incidentCall(1, {
    ...ZOOM_CALL,
    ...withTranscript({
      callSummaryStatus: "Skipped",
      callSummaryStatusMessage:
        "AI features are disabled for this project. Enable them in Project Settings → AI → AI Features.",
      callSummaryUpdatedAt: at("18:16"),
    }),
  });
}

/*
 * Record and transcribe incident calls: a Zoom meeting OneUptime is waiting
 * to get the transcript of once the call is over, one it stopped waiting on
 * (Zoom kept no transcript), and one whose transcript it got and OneUptime
 * AI read - with what was read posted to the incident's feed, in the words
 * the server writes it (CallSummaryFeedMarkdown).
 */
if (callsMode === "waiting") {
  incidentCall(1, {
    ...ZOOM_CALL,
    transcriptFetchStatus: "Waiting",
    transcriptFetchNextAttemptAt: at("18:25"),
  });
}

if (callsMode === "fetch-stopped") {
  incidentCall(1, {
    ...ZOOM_CALL,
    transcriptFetchStatus: "Stopped",
    transcriptFetchReason: "NotTranscribed",
    transcriptFetchCheckedAt: at("18:15"),
  });
}

if (callsMode === "summary") {
  incidentCall(1, {
    ...ZOOM_CALL,
    ...withTranscript({
      transcriptAddedByUserId: undefined,
      transcriptAddedByUser: undefined,
      callSummary: CALL_SUMMARY,
      callSummaryStatus: "Ready",
      callSummaryUpdatedAt: at("18:16"),
      rootCauseSuggestionStatus: "Suggested",
    }),
  });

  insert(IncidentFeed, {
    incidentId: mainIncident.id,
    incidentFeedEventType: IncidentFeedEventType.VideoCallSummary,
    feedInfoInMarkdown: CallSummaryFeedMarkdown.getFeedMarkdown({
      callLabel: "Zoom meeting",
      summary: CALL_SUMMARY,
      details: TranscriptText.describeInfo(CALL_TRANSCRIPT_INFO),
    }).toString(),
    displayColor: new Color("#6366f1"),
    postedAt: at("18:16"),
    createdAt: at("18:16"),
  });
}

function callRecord(callId) {
  return table(IncidentVideoCall).find((record) => {
    return String(record._id) === String(callId);
  });
}

/*
 * A reading that started finishes on the second read of the calls after
 * it: Pending once - what the page shows first - then Ready.
 */
function advanceCallReadings() {
  for (const record of table(IncidentVideoCall)) {
    if (record.callSummaryStatus !== "Pending" || !record.fixtureReadsLeft) {
      continue;
    }

    record.fixtureReadsLeft -= 1;

    if (record.fixtureReadsLeft === 0) {
      record.callSummaryStatus = "Ready";
      record.callSummary = CALL_SUMMARY;
      record.callSummaryUpdatedAt = NOW;
      record.rootCauseSuggestionStatus = "Suggested";
    }
  }
}

/*
 * The feed entry the server writes when a transcript is added
 * (IncidentCallTranscriptSave.getFeedMarkdown): opening with "added",
 * so the feed puts the person who added it first.
 */
function announceCallTranscript(record, source, info) {
  const details = TranscriptText.describeInfo(info);
  const feedInfoInMarkdown =
    source === "Provider"
      ? `📝 added the call's transcript from **${record.provider === "MicrosoftTeams" ? "Microsoft Teams" : "Zoom"}**: ${details}.`
      : `📝 added a transcript of the **${record.provider === "MicrosoftTeams" ? "Microsoft Teams meeting" : "Zoom meeting"}**: ${details}.`;

  insert(IncidentFeed, {
    incidentId: record.incidentId,
    incidentFeedEventType: IncidentFeedEventType.VideoCallTranscriptAdded,
    feedInfoInMarkdown,
    displayColor: new Color("#3b82f6"),
    postedAt: NOW,
    createdAt: NOW,
    user: people.maya,
  });
}

function startCallReading(record) {
  record.callSummary = { runId: `fixture-reading-${Date.now()}` };
  record.callSummaryStatus = "Pending";
  record.callSummaryStatusMessage = undefined;
  record.callSummaryUpdatedAt = NOW;
  record.rootCauseSuggestionStatus = undefined;
  record.rootCauseSuggestionReviewedAt = undefined;
  record.rootCauseSuggestionReviewedByUser = undefined;
  record.fixtureReadsLeft = 2;
}

// What the transcript routes answer (IncidentVideoCallAPI), or null for another URL.
function handleCallTranscriptApi(method, url, body) {
  const marker = "/incident-video-call/";
  const markerAt = url.indexOf(marker);

  if (markerAt === -1) {
    return null;
  }

  const [callId, ...rest] = url
    .slice(markerAt + marker.length)
    .split("?")[0]
    .split("/");
  const route = rest.join("/");
  const record = callRecord(callId);

  if (!record) {
    throw fail(404, "Video call not found.");
  }

  if (route === "transcript/from-provider" && method === "POST") {
    if (transcriptFetchMode === "not-ready") {
      return ok({
        added: false,
        reason: "NotReady",
        message:
          "Zoom is still preparing this meeting's transcript. It is usually ready within twice the length of the call. Try again later.",
      });
    }

    if (transcriptFetchMode === "permission") {
      return ok({
        added: false,
        reason: "PermissionMissing",
        message:
          "This connection's Zoom app cannot read transcripts. On the app's Scopes page in the Zoom App Marketplace, add cloud_recording:read:list_recording_files:admin and cloud_recording:read:meeting_transcript:admin (or recording:read:admin on an older app).",
      });
    }

    if (transcriptFetchMode === "not-transcribed") {
      return ok({
        added: false,
        reason: "NotTranscribed",
        message:
          "Zoom has no transcript of this meeting. Zoom keeps one when the meeting is recorded to the cloud with Audio transcript on, or when AI Companion's meeting summary is on. You can add the transcript yourself.",
      });
    }

    Object.assign(record, withTranscript({ transcriptAddedAt: NOW }));
    startCallReading(record);
    announceCallTranscript(record, "Provider", CALL_TRANSCRIPT_INFO);
    return ok({
      added: true,
      transcriptSource: "Provider",
      transcriptInfo: CALL_TRANSCRIPT_INFO,
      callSummaryStatus: "Pending",
    });
  }

  if (route === "transcript" && method === "POST") {
    const prepared = TranscriptText.prepare({
      text: String(body.text || ""),
      fileName: body.fileName,
    });
    Object.assign(record, {
      transcript: prepared.stored,
      transcriptSource: "Upload",
      transcriptInfo: prepared.info,
      transcriptAddedAt: NOW,
      transcriptAddedByUserId: people.maya.id,
      transcriptAddedByUser: people.maya,
    });
    startCallReading(record);
    announceCallTranscript(record, "Upload", prepared.info);
    return ok({
      transcriptSource: "Upload",
      transcriptInfo: prepared.info,
      callSummaryStatus: "Pending",
    });
  }

  if (route === "transcript" && method === "DELETE") {
    for (const key of [
      "transcript",
      "transcriptSource",
      "transcriptInfo",
      "transcriptAddedAt",
      "transcriptAddedByUserId",
      "transcriptAddedByUser",
      "callSummary",
      "callSummaryStatus",
      "callSummaryStatusMessage",
      "callSummaryUpdatedAt",
      "rootCauseSuggestionStatus",
      "rootCauseSuggestionReviewedAt",
      "rootCauseSuggestionReviewedByUser",
    ]) {
      delete record[key];
    }
    return ok({});
  }

  if (route === "call-summary" && method === "POST") {
    startCallReading(record);
    return ok({ callSummaryStatus: "Pending" });
  }

  if (route === "root-cause-suggestion" && method === "POST") {
    if (failures.has("suggestion")) {
      throw fail(
        403,
        "You do not have permission to edit this incident's root cause.",
      );
    }

    record.rootCauseSuggestionStatus = body.decision;
    record.rootCauseSuggestionReviewedAt =
      body.decision === "Suggested" ? undefined : NOW;
    record.rootCauseSuggestionReviewedByUser =
      body.decision === "Suggested" ? undefined : people.maya;

    if (body.decision === "Accepted") {
      const incident = table(Incident).find((item) => {
        return String(item._id) === String(record.incidentId);
      });
      if (incident) {
        incident.rootCause = body.rootCause;
      }
    }

    return ok({ rootCauseSuggestionStatus: body.decision });
  }

  return null;
}

/*
 * What Security Events says about an incident (?security=): for Incident
 * #1042, the case that declared it, and the open cases naming the host and
 * the cluster it affects, each with which; nothing for any other.
 */
function incidentSecurity(body) {
  const nothing = {
    declaredBy: [],
    namingItsResources: [],
    namingItsResourcesCount: 0,
  };

  if (!securityMode || body.incidentId !== ID.incident(1042)) {
    return nothing;
  }

  const declaredBy = [
    {
      id: uuid("2f000000", 12),
      number: "SEC-12",
      title: "Credential stuffing against the checkout sign-in",
      priorityName: "Critical",
      priorityColor: "#dc2626",
      statusName: "Contained",
      statusColor: "#0ea5e9",
      lastDetectedAt: ago(40 * 60 * 1000).toISOString(),
    },
  ];
  const naming = [
    {
      id: uuid("2f000000", 15),
      number: "SEC-15",
      title: "Cryptominer on checkout-api-2",
      priorityName: "High",
      priorityColor: "#f97316",
      statusName: "Investigating",
      statusColor: "#3b82f6",
      lastDetectedAt: ago(25 * 60 * 1000).toISOString(),
      resources: [
        { kind: "Host", id: uuid("2f100000", 1), name: "checkout-api-2" },
        {
          kind: "KubernetesCluster",
          id: uuid("2f100000", 2),
          name: "prod-eu-west-1",
        },
      ],
    },
    {
      id: uuid("2f000000", 16),
      number: "SEC-16",
      title: "Outbound connection to a known-bad address from checkout-api-2",
      priorityName: "Medium",
      priorityColor: "#eab308",
      statusName: "New",
      statusColor: "#ef4444",
      lastDetectedAt: ago(3 * 60 * 60 * 1000).toISOString(),
      resources: [
        { kind: "Host", id: uuid("2f100000", 1), name: "checkout-api-2" },
      ],
    },
  ];

  return {
    declaredBy: securityMode === "naming" ? [] : declaredBy,
    namingItsResources: securityMode === "declared" ? [] : naming,
    namingItsResourcesCount: securityMode === "declared" ? 0 : 3,
  };
}

async function handleApi(method, options) {
  const url = options.url.toString();
  const body = serialize(options.data) || {};
  fixture.apiRequests.push({ method, url, body });

  if (url.includes("/incident/subscriber-audience")) {
    return ok(subscriberAudience(body));
  }

  /*
   * What Maya may do on the record its pages are open on (GET
   * /<record>/record-access/:id, SuiteHelpers/RecordAccessAnswers), with
   * the grants ?role= gives her. Her teams are those her permission rows
   * name (?role=view-only-owner, editor-owner), and on a private record
   * (?private=1) only Checkout SRE's rows reach it: the team owns #1042
   * and episode #12.
   */
  if (method === "GET" && url.includes("/record-access/")) {
    const access = answerRecordAccess({
      url,
      rowsOf: (modelType) => {
        return tables.get(tableName(modelType))?.records || [];
      },
      reader: {
        isMasterAdmin: UserUtil.isMasterAdmin(),
        permissions: PermissionUtil.getAllPermissions(),
        permissionRows: snapshotRows,
        globalPermissions: GLOBAL_PERMISSIONS,
        userId: people.maya.id,
      },
      unmodelled: (modelName) => {
        fixture.unhandled.push({ kind: "record-access", modelName });
      },
    });

    if (access) {
      return ok(access);
    }
  }

  /*
   * Why a data alert happened (DataAlertExplanationCard), asked only for an
   * alert a data monitor raised: nothing found, so the card draws nothing.
   */
  if (
    method === "POST" &&
    url.includes("/data-observability/alerts/") &&
    url.endsWith("/explanation")
  ) {
    return ok({ explanation: null });
  }

  /*
   * A data alert's lineage (AlertLineageDiagram), asked only for an alert
   * a data monitor raised on a table or pipeline: see "Data alerts".
   */
  if (
    method === "POST" &&
    url.includes("/data-observability/alerts/") &&
    url.endsWith("/lineage")
  ) {
    return ok(dataAlertLineage(url));
  }

  if (
    url.includes("/ai-investigation/incident") ||
    url.includes("/ai-investigation/alert")
  ) {
    if (failures.has("investigation")) {
      throw fail(500, "The investigation service is unavailable.");
    }
    const isAlert = url.includes("/ai-investigation/alert");
    const subjectId = isAlert ? body.alertId : body.incidentId;
    const investigation = isAlert
      ? investigations.alert
      : investigations.incident;
    if (subjectId !== investigation.subjectId) {
      return ok({
        run: null,
        events: [],
        analysisMarkdown: null,
        analysisTldr: null,
        isAnalysisPending: false,
      });
    }
    return ok(investigationPayload(investigation));
  }

  /*
   * Investigate now on a waiting record (issue #5074): started, as
   * InvestigationRuleWait.startNow answers, or refused with the server's
   * words and their code beside them (#7359) - the project's daily AI
   * limit, for ?fail=investigate-now.
   */
  if (url.endsWith("/ai-investigation/investigate-now")) {
    if (failures.has("investigate-now")) {
      throw new HTTPErrorResponse(
        400,
        {
          message:
            "The project reached its daily AI limit. OneUptime AI starts again at midnight UTC. A Project Owner or someone with Manage Billing can raise or remove the limit in Project Settings → AI → AI Features → More settings.",
          refusalCode: "project_daily_limit_reached",
        },
        {},
      );
    }
    const investigation =
      body.subjectType === "alert"
        ? investigations.alert
        : investigations.incident;
    if (
      !isWaitingMode ||
      String(body.subjectId) !== String(investigation.subjectId) ||
      startedNow.has(String(investigation.subjectId))
    ) {
      throw fail(
        400,
        "OneUptime AI is no longer waiting to investigate this. Refresh to see where it stands.",
      );
    }
    startedNow.add(String(investigation.subjectId));
    return ok({ runId: investigation.runId });
  }

  /*
   * Try again on an investigation that did not finish (issue #6438): a new
   * run, queued, as InvestigationTryAgain starts one - the record's next
   * read answers it - or refused with the server's words and their code
   * beside them (#7359, Types/AI/AiRunRefusal): OneUptime AI switched off,
   * for ?fail=investigation-try-again, and a run that is not one to try
   * again (queued or running already, or someone else's to start).
   */
  if (method === "POST" && url.endsWith("/ai-investigation/try-again")) {
    if (failures.has("investigation-try-again")) {
      throw new HTTPErrorResponse(
        400,
        {
          message:
            "OneUptime AI is switched off for this project. A Project Owner or someone with Manage Billing can turn it on in Project Settings > AI > AI Features.",
          refusalCode: "ai_off",
        },
        {},
      );
    }
    const isAlert = body.subjectType === "alert";
    const investigation = isAlert
      ? investigations.alert
      : investigations.incident;
    if (
      aiMode !== "failed" ||
      String(body.subjectId) !== String(investigation.subjectId) ||
      triedAgain.has(String(investigation.subjectId))
    ) {
      throw new HTTPErrorResponse(
        400,
        {
          message: `This ${isAlert ? "alert" : "incident"}'s investigation is queued or running already.`,
          refusalCode: isAlert
            ? "alert_investigation_running"
            : "incident_investigation_running",
        },
        {},
      );
    }
    const newRunId = ID.aiRun(100 + triedAgain.size + 1);
    triedAgain.set(String(investigation.subjectId), newRunId);
    return ok({ runId: newRunId });
  }

  if (url.includes("/ai-investigation/evidence")) {
    if (failures.has("evidence")) {
      throw fail(
        400,
        "The evidence query could not be re-run: the telemetry store rejected the time range.",
      );
    }
    return ok(evidenceRows(body));
  }

  if (url.includes("/ai-investigation/verdict")) {
    if (failures.has("verdict")) {
      throw fail(403, "You do not have permission to rate this investigation.");
    }
    const investigation = investigationFor(body);
    investigation.verdict = body.verdict || null;
    investigation.verdictAt = NOW;
    return ok({
      runId: body.aiRunId || body.investigationRunId || investigation.runId,
      verdict: body.verdict,
    });
  }

  if (url.includes("/ai-investigation/create-fix-task")) {
    if (failures.has("create-fix-task")) {
      throw fail(400, "No AI agent is online for this project.");
    }
    codeFixAskedFor.add(String(body.subjectId));
    return ok({ aiRunId: ID.task(1) });
  }

  // What came of the fix in the code (?codefix=), on the Remediation step.
  if (
    method === "POST" &&
    url.endsWith("/ai-investigation/code-fix-suggestion")
  ) {
    return ok(codeFixSuggestion(body));
  }

  /*
   * The investigation card's shared conversation, which it reads on load and
   * then polls, and the three things a responder can do in it (see "The
   * investigation card's conversation" above).
   */
  if (url.endsWith("/ai-investigation/conversation")) {
    if (failures.has("conversation")) {
      throw fail(500, "The conversation service is unavailable.");
    }
    return ok(threadView(body.subjectId));
  }

  if (url.endsWith("/ai-investigation/conversation/send-message")) {
    return ok(sendThreadMessage(body));
  }

  if (url.endsWith("/ai-investigation/conversation/respond-to-approval")) {
    return ok(respondToThreadApproval(body));
  }

  if (url.endsWith("/ai-investigation/conversation/cancel-run")) {
    return ok(cancelThreadRun(body));
  }

  /*
   * GET /workspace-channel-link/<record type>/<record id>: the links behind
   * the header's Open in Slack / Open in Microsoft Teams (?channels=).
   */
  if (method === "GET" && url.includes("/workspace-channel-link/")) {
    if (failures.has("channel-links")) {
      throw fail(500, "The channel links could not be read.");
    }
    return ok({ links: channelLinks(url) });
  }

  /*
   * GET /workspace-channel-members/<record type>/<record id>: who is in the
   * record's channels (?members=); POST .../add adds people to one.
   */
  if (method === "POST" && url.includes("/workspace-channel-members/")) {
    if (failures.has("channel-add")) {
      throw fail(500, "Could not add people to the channel.");
    }
    return ok(addToChannel(body));
  }

  if (method === "GET" && url.includes("/workspace-channel-members/")) {
    if (failures.has("channel-members")) {
      throw fail(500, "Slack could not be reached.");
    }
    return ok(channelMembers(url));
  }

  /*
   * GET /on-call-page/pass-on/<record type>/<record id>: the viewer's own
   * open pages about the record (?paged=, ?passOn=); POST escalates them.
   * The route keeps the action's first name.
   */
  if (url.includes("/on-call-page/pass-on/")) {
    const [recordType, recordId] = url
      .split("/on-call-page/pass-on/")[1]
      .split("?")[0]
      .split("/");

    if (method === "GET") {
      if (failures.has("pass-on-read")) {
        throw fail(500, "Whether you are paged could not be read.");
      }
      return ok({ pages: openPassOnPages(recordType, recordId) });
    }

    if (method === "POST") {
      if (failures.has("pass-on")) {
        throw fail(500, "The page could not be escalated.");
      }
      return ok({ answers: passOnAnswers(recordType, recordId, body) });
    }
  }

  /*
   * GET /who-was-told/<incident|alert>/<record id>: who OneUptime told about
   * the record, by what, and what failed, for its Who Was Told card (see
   * "Who was told" above). ?fail=who-was-told refuses it.
   */
  if (method === "GET" && url.includes("/who-was-told/")) {
    return whoWasTold(url);
  }

  /*
   * Page now on a page OneUptime AI holds (?hold=): the record's held runs
   * page at once (see "On-call runs" above). ?fail=page-now refuses it.
   */
  if (method === "POST" && url.endsWith("/ai-first-responder/page-now")) {
    if (failures.has("page-now")) {
      throw fail(422, PAGE_NOW_REFUSAL);
    }
    return ok({ startedRuns: pageHeldRunsNow(body) });
  }

  /*
   * An incident's Security card: the case that declared it, and the open
   * cases naming what it affects (?security=). Nothing, for the rest.
   */
  if (method === "POST" && url.endsWith("/security-case/incident-security")) {
    return ok(incidentSecurity(body));
  }

  /*
   * The dashboards built on a data alert's table and the tables built from
   * it (?data=table), which its Data card lists under the table
   * (DataObservabilityApi.getTableDashboards): none are modelled.
   */
  if (
    method === "POST" &&
    url.endsWith("/data-observability/tables/dashboards")
  ) {
    return ok({ dashboards: [] });
  }

  // Try again on the Remediation step: decided again, or refused.
  if (method === "POST" && url.endsWith("/auto-remediation/try-again")) {
    return ok(tryAgain(body));
  }

  /*
   * A fix's round (?fixes=unfinished | no-fix | mcp-no-fix), and Try again
   * on one that stopped: started again, or refused.
   */
  if (method === "POST" && url.endsWith("/auto-remediation/round")) {
    return ok(remediationRound(body.suggestionId));
  }

  if (method === "POST" && url.endsWith("/auto-remediation/round-try-again")) {
    return ok(tryRoundAgain(body.suggestionId));
  }

  // Approve & Run and Dismiss on a fix that waits (?fixes=many).
  if (method === "POST" && url.endsWith("/auto-remediation/approve")) {
    return ok(approveFix(body.suggestionId));
  }

  if (method === "POST" && url.endsWith("/auto-remediation/dismiss")) {
    dismissFix(body.suggestionId);
    return ok({});
  }

  /*
   * Dry run on a cloud fix (?cloudfix=), as AutoRemediationAPI starts one;
   * ?fail=dry-run refuses it, as the server does when the account's agent
   * is offline.
   */
  if (method === "POST" && url.endsWith("/auto-remediation/dry-run")) {
    if (failures.has("dry-run")) {
      throw fail(
        400,
        "The Cloud AI agent of this AWS account is offline, so the change cannot be dry-run. Nothing was changed.",
      );
    }
    startCloudFixDryRun(body.suggestionId);
    return ok({});
  }

  /*
   * Where each step's pull request to the code stands (POST
   * /auto-remediation/declared-code-changes, DeclaredCodeChanges.list),
   * read by a step whose change the code that declares its object puts
   * back (#13281): ?fixes=rolled-back's kubectl fix, which its Helm
   * release's next upgrade undoes. Nobody asked for one and OneUptime AI
   * opened none, so there is none - the server's answer for a fix with no
   * Code task. The fix did not work and was rolled back, so the step as it
   * ran offers none either (#13481): it reads only to say one asked for
   * before the rollback.
   */
  if (
    method === "POST" &&
    url.endsWith("/auto-remediation/declared-code-changes")
  ) {
    return ok({ changes: [] });
  }

  // An incident call's transcript routes (?calls=).
  const callTranscriptAnswer = handleCallTranscriptApi(method, url, body);

  if (callTranscriptAnswer) {
    return callTranscriptAnswer;
  }

  /*
   * Who approves this kind of public note (POST <note path>/approval/policy,
   * PublicNoteApprovalRoutes), read by the feed's Add Public Note: nobody.
   * The workspace asks for no approval, as a project does until its owner
   * turns it on, so a note is published as it is posted.
   */
  if (method === "POST" && url.endsWith("/approval/policy")) {
    return ok({ isRequired: false, steps: [] });
  }

  /*
   * Whether a public note posted now is on a status page and notifies anyone
   * (POST /<event>/public-note-reach, Types/StatusPage/PublicNoteReach),
   * asked by the feed's Add Public Note: incident #1042, episode #12 and
   * maintenance event #58 are each on a status page that notifies its
   * subscribers, so a note posted now is shown there and tells them - no
   * reason.
   */
  if (method === "POST" && url.endsWith("/public-note-reach")) {
    return ok({ nothingSentReason: null });
  }

  /*
   * Whether the status pages #58 is on show maintenance events and notify
   * their subscribers (POST /scheduled-maintenance/reach,
   * Types/StatusPage/PickedStatusPagesReach), asked by its header's band
   * while it waits to be published (?publish=later): Acme Commerce Status
   * does both, so its subscribers are told it is scheduled when it is
   * published - no reason.
   */
  if (method === "POST" && url.endsWith("/scheduled-maintenance/reach")) {
    return ok({ nothingSentReason: null });
  }

  /*
   * Form submission follow-up thread on an incident, alert or scheduled
   * maintenance event (GET /api/form-follow-up/:recordType/:recordId).
   * None of this fixture's records came from a form submission, so an empty
   * answer hides FormFollowUpRecordCard cleanly.
   */
  if (method === "GET" && url.includes("/form-follow-up/")) {
    return ok({});
  }

  fixture.unhandled.push({ kind: "api", method, url });
  return ok({ data: [], count: 0 });
}

/*
 * ---------------------------------------------------------------------------
 * Escalate (?paged=, ?passOn=): the record's on-call pages to the viewer.
 * The answers have the shape OnCallPagePassOnAPI gives, times as ISO text.
 * ---------------------------------------------------------------------------
 */
const passedOnRecords = new Set();

/*
 * ?passOn=levels / levels-gone: the levels after the viewer's, as the
 * preview offers them (levelChoices), each with who it pages.
 */
const LATER_LEVELS = [
  {
    escalationRuleId: uuid("74000000", 2),
    order: 2,
    name: "Platform leads",
    paged: ["Sam Lee", "Priya Patel"],
  },
  {
    escalationRuleId: uuid("74000000", 3),
    order: 3,
    name: "DBA leads",
    paged: ["Dana Kim"],
  },
  {
    escalationRuleId: uuid("74000000", 4),
    order: 4,
    name: "Level 4",
    paged: ["Morgan Chen"],
  },
];

/*
 * ?passOn=levels-two: the second policy paging the viewer, Payments
 * escalation, has levels of its own after the viewer's - one with a name
 * as long as people give them.
 */
const PAYMENTS_POLICY = "Payments escalation";
const PAYMENTS_LATER_LEVELS = [
  {
    escalationRuleId: uuid("74100000", 2),
    order: 2,
    name: "Payments on-call",
    paged: ["Lee Wong"],
  },
  {
    escalationRuleId: uuid("74100000", 3),
    order: 3,
    name: "Payments platform engineering managers, EU and US regions",
    paged: ["Ana Lopez"],
  },
];

// levels-gone: DBA leads was deleted while the dialog asked.
let isDbaLevelGone = false;

function laterLevels(policyName) {
  if (policyName === PAYMENTS_POLICY) {
    return PAYMENTS_LATER_LEVELS;
  }

  return LATER_LEVELS.filter((level) => {
    return !(isDbaLevelGone && level.order === 3);
  });
}

function levelsResult(isPreview, policyName, pickedLevel) {
  const level = pickedLevel || laterLevels(policyName)[0];

  return {
    isPreview,
    isDirectPage: false,
    policyName,
    stillPagedNames: [],
    ruleCount: policyName === PAYMENTS_POLICY ? 3 : 4,
    outcome: "NextRulePaged",
    rule: { order: level.order, name: level.name },
    pagedNames: isPreview ? [] : level.paged,
    ...(isPreview
      ? {
          levelChoices: laterLevels(policyName).map((choice) => {
            return {
              escalationRuleId: choice.escalationRuleId,
              order: choice.order,
              name: choice.name,
            };
          }),
        }
      : {}),
  };
}

function passOnResult(isPreview, policyName) {
  if (
    passOnMode === "levels" ||
    passOnMode === "levels-gone" ||
    passOnMode === "levels-two"
  ) {
    return levelsResult(isPreview, policyName);
  }

  const base = {
    isPreview,
    isDirectPage: false,
    policyName,
    pagedNames: [],
    stillPagedNames: [],
    ruleCount: 3,
  };

  if (passOnMode === "others") {
    return {
      ...base,
      outcome: "OthersStillPaged",
      rule: { order: 1, name: "Level 1" },
      stillPagedNames: ["Bob Smith"],
      nextStepAt: new Date(NOW.getTime() + 20 * 60 * 1000).toISOString(),
      nextRule: { order: 2, name: "Platform leads" },
    };
  }

  if (passOnMode === "restart") {
    return {
      ...base,
      outcome: "PolicyStartedAgain",
      rule: { order: 1, name: "First responders" },
      pagedNames: isPreview ? [] : ["Jordan Lee"],
    };
  }

  // A level nobody named keeps the name its place gave it: "Level 2".
  if (passOnMode === "unnamed") {
    return {
      ...base,
      outcome: "NextRulePaged",
      rule: { order: 2, name: "Level 2" },
      pagedNames: isPreview ? [] : ["Sam Lee", "Priya Patel"],
    };
  }

  if (passOnMode === "stopped") {
    return { ...base, outcome: "PagingStopped" };
  }

  return {
    ...base,
    outcome: "NextRulePaged",
    rule: { order: 2, name: "Platform leads" },
    pagedNames: isPreview ? [] : ["Sam Lee", "Priya Patel"],
  };
}

function openPassOnPages(recordType, recordId) {
  if (
    !pagedKinds.has(recordType) ||
    passedOnRecords.has(`${recordType}:${recordId}`)
  ) {
    return [];
  }

  const policies =
    passOnMode === "two" || passOnMode === "levels-two"
      ? ["Checkout on-call", PAYMENTS_POLICY]
      : ["Checkout on-call"];

  return policies.map((policyName, index) => {
    return {
      executionLogId: uuid("73000000", index + 1),
      preview: passOnResult(true, policyName),
    };
  });
}

/*
 * ?passOn=acknowledged: Sam Rivera acknowledged the record while the
 * viewer's Escalate dialog asked. The POST that finds it so leaves incident
 * #1042 Acknowledged, by Sam, as the server has it by then - and the record
 * no longer pages the viewer. The page reads both again (onRecordChanged):
 * its header offers Resolve, not Acknowledge or Escalate.
 */
function acknowledgeMeanwhile(recordType, recordId) {
  passedOnRecords.add(`${recordType}:${recordId}`);

  if (recordType !== "incident" || recordId !== mainIncident.record._id) {
    return;
  }

  const acknowledged = incidentStates.acknowledged;
  const timeline = table(IncidentStateTimeline).filter((row) => {
    return String(row.incidentId) === mainIncident.record._id;
  });

  if (
    timeline.some((row) => {
      return String(row.incidentStateId) === String(acknowledged.id);
    })
  ) {
    return;
  }

  const last = timeline[timeline.length - 1];
  if (last) {
    last.endsAt = NOW;
  }

  insert(IncidentStateTimeline, {
    incidentId: mainIncident.id,
    incidentStateId: acknowledged.id,
    incidentState: acknowledged,
    startsAt: NOW,
    createdAt: NOW,
    ...madeBy(people.sam),
  });
  mainIncident.record.currentIncidentState = acknowledged;
  mainIncident.record.currentIncidentStateId = acknowledged.id;
}

function passOnAnswers(recordType, recordId, body) {
  const pages = openPassOnPages(recordType, recordId);

  if (pages.length === 0) {
    return [{ passedOn: false, refusal: "NotPaged" }];
  }

  /*
   * ?passOn=levels: the level the POST picked for the page's run, or the
   * next. levels-gone: a later level picked is no longer offered - the
   * first time - and nothing is escalated; the page is still paging.
   * levels-two: each policy's page pages the level picked for its own run.
   */
  if (
    passOnMode === "levels" ||
    passOnMode === "levels-gone" ||
    passOnMode === "levels-two"
  ) {
    const escalateTo = (body && body.escalateTo) || {};
    const pickedId = escalateTo[pages[0].executionLogId];

    if (pickedId && passOnMode === "levels-gone" && !isDbaLevelGone) {
      isDbaLevelGone = true;
      return [{ passedOn: false, refusal: "LevelNotAvailable" }];
    }

    passedOnRecords.add(`${recordType}:${recordId}`);

    return pages.map((page) => {
      const policyName = page.preview.policyName;
      const picked = laterLevels(policyName).find((level) => {
        return level.escalationRuleId === escalateTo[page.executionLogId];
      });

      return {
        passedOn: true,
        result: levelsResult(false, policyName, picked),
      };
    });
  }

  if (passOnMode === "acknowledged") {
    acknowledgeMeanwhile(recordType, recordId);

    return [
      {
        passedOn: false,
        refusal: "RecordAcknowledged",
        acknowledgedByName: people.sam.name.toString(),
      },
    ];
  }

  passedOnRecords.add(`${recordType}:${recordId}`);

  return pages.map((page) => {
    return {
      passedOn: true,
      result: passOnResult(false, page.preview.policyName),
    };
  });
}

/*
 * Lets a spec exercise the API stubs directly (for example the evidence
 * endpoint before any UI calls it):
 *   await window.__eventOverviewFixture.callApi("POST", "/ai-investigation/evidence", { ... })
 * resolves to { status, data } or { status, message } for a thrown error.
 */
fixture.callApi = async (method, route, body) => {
  try {
    const response = await handleApi(method, {
      url: `${APP_API_URL.toString()}${route}`,
      data: body || {},
    });
    return { status: response.statusCode, data: serialize(response.data) };
  } catch (error) {
    if (error instanceof HTTPErrorResponse) {
      return { status: error.statusCode, message: error.message };
    }
    throw error;
  }
};

API.get = async (options) => handleApi("GET", options);
API.post = async (options) => handleApi("POST", options);
API.put = async (options) => handleApi("PUT", options);
API.delete = async (options) => handleApi("DELETE", options);
API.fetch = async (options) => handleApi(options.method || "GET", options);

/*
 * The session refresh an attachment link asks for before its tab is pointed
 * at the file (OpenAuthenticatedUrl). BaseAPI sends it through its parent
 * class, past the stubs above, so it is answered here: the fixture's session
 * is always live. It is recorded as the request it stands for.
 */
API.refreshSession = async () => {
  fixture.apiRequests.push({
    method: "POST",
    url: "/identity/refresh-token",
    body: {},
  });
  return true;
};

/*
 * ?lang=: the Dashboard's words in another language, as it ships them: the
 * locale file is fetched (server.js serves the Dashboard's Locales folder)
 * rather than bundled. The Dashboard looks every string up by its English
 * text, so the separators i18next reads in a key (the "." and ":" of a
 * sentence) are off, as in the Dashboard's own setup.
 */
async function loadTranslation(lang) {
  if (lang === "en") {
    return {};
  }

  const response = await fetch(`/locales/${lang}.json`);

  if (!response.ok) {
    throw new Error(`The ${lang} locale could not be loaded.`);
  }

  return response.json();
}

/*
 * Dates follow the page's language, as the Dashboard's own setup has them
 * (Dashboard/src/Utils/i18n): "vor 2 Monaten" on a German page, never
 * "2 months ago" in the middle of German words. Handed the instance before
 * it starts, as the Dashboard does.
 */
followLanguageForDates(i18next);

/*
 * Code in an Arabic or Persian sentence - a file's extension, ".vtt" - is
 * drawn as it is written, as the Dashboard's own setup draws it
 * (Dashboard/src/Utils/i18n, Common/UI/Utils/CodeReadsAsWritten): set
 * apart as the sentence is handed to the page, and copied without the
 * marks that set it apart. Without it the page drew the Add transcript
 * dialog's ".vtt" as "vtt." on a Persian page, as the Dashboard never does
 * (issue #7419). The rules are handed over rather than fetched, as a page
 * that bundles them does.
 */
setCodeApartWith(setCodeApartInSentence);
leaveIsolatesOutOfCopiedText();

await i18next
  .use(initReactI18next)
  .use(codeReadsAsWrittenPostProcessor)
  .init({
    lng: language,
    fallbackLng: language,
    resources: {
      [language]: { translation: await loadTranslation(language) },
    },
    postProcess: [CODE_READS_AS_WRITTEN_POST_PROCESSOR],
    interpolation: { escapeValue: false },
    keySeparator: false,
    nsSeparator: false,
  });
if (params.get("dir") === "auto") {
  // As the Dashboard does: <html lang> and its reading direction.
  setPageLanguage(language);
} else {
  document.documentElement.lang = language;
}

/*
 * ---------------------------------------------------------------------------
 * Router
 * ---------------------------------------------------------------------------
 */
function withNavigation(Layout) {
  return function FixtureLayout() {
    Navigation.setNavigateHook(useNavigate());
    Navigation.setLocation(useLocation());
    Navigation.setParams(useParams());
    return <Layout {...pageProps(undefined)} />;
  };
}

function pageProps(pageKey) {
  return {
    pageRoute: pageKey ? RouteMap[pageKey] : undefined,
    currentProject: project,
    hasPaymentMethod: true,
  };
}

const IncidentLayout = withNavigation(IncidentViewLayout);
const AlertLayout = withNavigation(AlertViewLayout);
const ScheduledMaintenanceLayout = withNavigation(
  ScheduledMaintenanceViewLayout,
);
const IncidentEpisodeLayout = withNavigation(IncidentEpisodeViewLayout);
const AlertEpisodeLayout = withNavigation(AlertEpisodeViewLayout);

function StubPage(props) {
  Navigation.setNavigateHook(useNavigate());
  Navigation.setLocation(useLocation());
  Navigation.setParams(useParams());
  const location = useLocation();
  return (
    <main className="mx-auto max-w-3xl px-8 py-16">
      <h1 className="text-xl font-semibold text-gray-900">{props.title}</h1>
      <p
        data-testid="stub-page"
        data-page={props.pageKey}
        className="mt-2 break-all font-mono text-sm text-gray-600"
      >
        {location.pathname}
      </p>
    </main>
  );
}

const STUB_PAGES = [
  // Where a fix pull request the AI card's Remediation step started leads.
  [PageMap.CODE_TASK_VIEW, "Code Task"],
  [PageMap.CODE, "Code"],
  [PageMap.MONITOR_VIEW, "Monitor"],
  // What the Affected Resources card links to with ?resources=many.
  [PageMap.HOST_VIEW, "Host"],
  [PageMap.KUBERNETES_CLUSTER_VIEW, "Kubernetes Cluster"],
  [PageMap.SLO_VIEW, "SLO"],
  [PageMap.ON_CALL_DUTY_POLICY_VIEW, "On-Call Policy"],
  [PageMap.STATUS_PAGE_VIEW, "Status Page"],
  [PageMap.SERVICE_VIEW, "Service"],
  [PageMap.USER_VIEW, "User"],
  [PageMap.TEAM_VIEW, "Team"],
  [PageMap.INCIDENT_VIEW_ROLES, "Incident Roles"],
  // Where the header's owners lead: "+3 more", and Add when there are none.
  [PageMap.INCIDENT_VIEW_OWNERS, "Incident Owners"],
  [PageMap.ALERT_VIEW_OWNERS, "Alert Owners"],
  [PageMap.INCIDENT_EPISODE_VIEW_OWNERS, "Episode Owners"],
  [PageMap.ALERT_EPISODE_VIEW_OWNERS, "Episode Owners"],
  [PageMap.INCIDENT_VIEW_STATE_TIMELINE, "Incident State Timeline"],
  [PageMap.ALERT_VIEW_STATE_TIMELINE, "Alert State Timeline"],
  [PageMap.INCIDENT_EPISODE_VIEW_INCIDENTS, "Episode Member Incidents"],
  [PageMap.INCIDENT_EPISODE_VIEW_MEMBERS, "Episode Roles"],
  [PageMap.ALERT_EPISODE_VIEW_ALERTS, "Episode Member Alerts"],
  [PageMap.INCIDENTS, "Incidents"],
  // Where "Declare Incident" in an alert's header leads (?alertIds=<alert>).
  [PageMap.INCIDENT_CREATE, "Create Incident"],
  [PageMap.INCIDENT_EPISODES, "Incident Episodes"],
  [PageMap.ALERTS, "Alerts"],
  [PageMap.ALERT_EPISODES, "Alert Episodes"],
  [PageMap.SCHEDULED_MAINTENANCE_EVENTS, "Scheduled Maintenance"],
  [PageMap.HOME, "Home"],
  // Where the AI card's cluster access notice links.
  [PageMap.KUBERNETES_CLUSTER_VIEW_AI_AGENT, "Kubernetes AI Agent"],
  // Where the sources of an answer in the card's conversation lead.
  [PageMap.METRICS, "Metrics"],
  [PageMap.LOGS, "Logs"],
  [PageMap.MONITORS, "Monitors"],
  [PageMap.ON_CALL_DUTY_POLICIES, "On-Call Policies"],
].filter(([pageKey]) => {
  return Boolean(pageKey && RouteMap[pageKey]);
});

/*
 * Like the dashboard's App, this reads the location on every navigation, so
 * the route elements are created again and a page that stays mounted (the
 * incident view moving from #1042 to #1029 through a report link) re-renders
 * with the new id instead of keeping the element React already rendered.
 */
function FixtureApp() {
  const location = useLocation();
  Navigation.setNavigateHook(useNavigate());
  Navigation.setLocation(location);

  return (
    <>
      <header
        data-testid="fixture-header"
        className="flex flex-wrap items-center justify-between gap-3 border-b border-gray-200 bg-white px-4 py-4 sm:px-6"
      >
        <div className="flex items-center gap-5">
          <span className="text-lg font-semibold text-gray-900">OneUptime</span>
          <span className="text-sm text-gray-500">Acme Commerce</span>
        </div>
        <span data-testid="synthetic-banner" className="text-xs text-gray-500">
          Preview workspace · Synthetic data
        </span>
      </header>
      <div className="mx-auto max-w-[1440px] px-4 sm:px-8">
        <Routes>
          <Route
            path={RouteMap[PageMap.INCIDENT_VIEW].toString()}
            element={<IncidentLayout />}
          >
            <Route
              index
              element={<IncidentView {...pageProps(PageMap.INCIDENT_VIEW)} />}
            />
          </Route>
          <Route
            path={RouteMap[PageMap.ALERT_VIEW].toString()}
            element={<AlertLayout />}
          >
            <Route
              index
              element={<AlertView {...pageProps(PageMap.ALERT_VIEW)} />}
            />
          </Route>
          <Route
            path={RouteMap[PageMap.SCHEDULED_MAINTENANCE_VIEW].toString()}
            element={<ScheduledMaintenanceLayout />}
          >
            <Route
              index
              element={
                <ScheduledMaintenanceView
                  {...pageProps(PageMap.SCHEDULED_MAINTENANCE_VIEW)}
                />
              }
            />
          </Route>
          <Route
            path={RouteMap[PageMap.INCIDENT_EPISODE_VIEW].toString()}
            element={<IncidentEpisodeLayout />}
          >
            <Route
              index
              element={
                <IncidentEpisodeView
                  {...pageProps(PageMap.INCIDENT_EPISODE_VIEW)}
                />
              }
            />
          </Route>
          <Route
            path={RouteMap[PageMap.ALERT_EPISODE_VIEW].toString()}
            element={<AlertEpisodeLayout />}
          >
            <Route
              index
              element={
                <AlertEpisodeView {...pageProps(PageMap.ALERT_EPISODE_VIEW)} />
              }
            />
          </Route>
          {STUB_PAGES.map(([pageKey, title]) => {
            return (
              <Route
                key={pageKey}
                path={RouteMap[pageKey].toString()}
                element={<StubPage pageKey={pageKey} title={title} />}
              />
            );
          })}
          <Route
            path="*"
            element={<StubPage pageKey="unknown" title="Not modelled" />}
          />
        </Routes>
      </div>
      <ToastRegion />
    </>
  );
}

/*
 * Navigates as the Dashboard does (its src/Index.tsx): each navigation renders
 * at once, not in a React transition (Tests/Ops/E2EFixtureRouters).
 */
createRoot(document.getElementById("root")).render(
  <BrowserRouter useTransitions={false}>
    <FixtureApp />
  </BrowserRouter>,
);
