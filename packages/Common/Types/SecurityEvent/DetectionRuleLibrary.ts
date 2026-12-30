import { DetectionRuleDataKind } from "./DetectionRuleDataKind";

/*
 * The rule library: ready-made detection rules a project adds with one click
 * instead of writing Sigma from nothing.
 *
 * Every rule is written against the fields OneUptime stores - the typed
 * columns every source is normalized into (className, statusName,
 * principalUser, and CommandLine, which reads the command line of the
 * process an event is about, ...) or the source's own attribute keys where
 * only one product says it (Okta's `eventType`, CloudTrail's `eventName`,
 * Kubernetes audit's `objectRef.resource`) - so a rule added here matches
 * the events the project already has, with no field mapping.
 * Each one parses and compiles in the engine's own tests.
 *
 * A rule's Sigma `id` is its identity: a project's detection rule whose
 * YAML carries the same id is "this library rule, added", which is how the
 * library shows what a project already has.
 *
 * Some rules are Sigma correlations (SigmaCorrelation.ts) - a sequence, or
 * the first time a user or host shows a value - written whole in one YAML
 * with the rules they read, so adding one adds everything it needs. Their
 * YAML holds their grouping, so they set no Group By Field of their own.
 */

export enum DetectionRuleLibraryCategory {
  Identity = "Identity",
  Endpoint = "Endpoint",
  Cloud = "Cloud",
  Network = "Network",
  Web = "Web",
  Kubernetes = "Kubernetes",
  // Changes to the stores Data Security finds sensitive (DataSecuritySignal).
  DataSecurity = "Data security",
}

export const DETECTION_RULE_LIBRARY_CATEGORIES: ReadonlyArray<DetectionRuleLibraryCategory> =
  [
    DetectionRuleLibraryCategory.Identity,
    DetectionRuleLibraryCategory.Endpoint,
    DetectionRuleLibraryCategory.Cloud,
    DetectionRuleLibraryCategory.Network,
    DetectionRuleLibraryCategory.Web,
    DetectionRuleLibraryCategory.Kubernetes,
    DetectionRuleLibraryCategory.DataSecurity,
  ];

export interface DetectionRuleLibraryEntry {
  // The Sigma `id` in the YAML.
  id: string;
  title: string;
  description: string;
  category: DetectionRuleLibraryCategory;
  // The events the rule reads, said the way a person would look for them.
  dataSource: string;
  /*
   * The kind of event that is (DetectionRuleDataKind): what the Rule
   * Library checks the project sends, so it can say whether the rule has
   * anything to read.
   */
  dataKind: DetectionRuleDataKind;
  sigmaRuleYaml: string;
  evaluationIntervalInMinutes: number;
  groupByField?: string | undefined;
  distinctCountField?: string | undefined;
  matchCountThreshold: number;
}

export const DETECTION_RULE_LIBRARY: ReadonlyArray<DetectionRuleLibraryEntry> =
  [
    // Identity
    {
      id: "acf2a37e-301a-46de-87c7-d4343f3a8445",
      title: "Brute force from one IP address",
      description:
        "Ten or more failed sign-ins from the same IP address within five minutes: someone guessing passwords.",
      category: DetectionRuleLibraryCategory.Identity,
      dataSource: "Authentication events from any source",
      dataKind: DetectionRuleDataKind.SignIns,
      evaluationIntervalInMinutes: 5,
      groupByField: "principalIp",
      matchCountThreshold: 10,
      sigmaRuleYaml: `title: Brute force from one IP address
id: acf2a37e-301a-46de-87c7-d4343f3a8445
description: Many failed sign-ins from one IP address in a short time.
level: high
tags:
  - attack.credential_access
  - attack.t1110.001
detection:
  selection:
    className: Authentication
    statusName: Failure
  condition: selection
`,
    },
    {
      id: "c6b500e1-8b3c-4be3-b303-ef90a0355345",
      title: "Password spraying",
      description:
        "One IP address failing to sign in as five or more different accounts within ten minutes: one common password tried against many users.",
      category: DetectionRuleLibraryCategory.Identity,
      dataSource: "Authentication events from any source",
      dataKind: DetectionRuleDataKind.SignIns,
      evaluationIntervalInMinutes: 10,
      groupByField: "principalIp",
      distinctCountField: "principalUser",
      matchCountThreshold: 5,
      sigmaRuleYaml: `title: Password spraying
id: c6b500e1-8b3c-4be3-b303-ef90a0355345
description: One IP address failing to sign in as many different accounts.
level: high
tags:
  - attack.credential_access
  - attack.t1110.003
detection:
  selection:
    className: Authentication
    statusName: Failure
  condition: selection
`,
    },
    {
      id: "e16d3ff9-32d3-4180-b4fc-c3c2fd4ca835",
      title: "Repeated failed sign-ins for one account",
      description:
        "Fifteen or more failed sign-ins for the same account within fifteen minutes, from wherever they come: a targeted guessing attack, or a stolen password being tried.",
      category: DetectionRuleLibraryCategory.Identity,
      dataSource: "Authentication events from any source",
      dataKind: DetectionRuleDataKind.SignIns,
      evaluationIntervalInMinutes: 15,
      groupByField: "principalUser",
      matchCountThreshold: 15,
      sigmaRuleYaml: `title: Repeated failed sign-ins for one account
id: e16d3ff9-32d3-4180-b4fc-c3c2fd4ca835
description: Many failed sign-ins for one account in a short time.
level: medium
tags:
  - attack.credential_access
  - attack.t1110
detection:
  selection:
    className: Authentication
    statusName: Failure
  condition: selection
`,
    },
    {
      id: "dfcaef4f-07f2-438d-a869-4db25e1a1fc0",
      title: "MFA push fatigue",
      description:
        "Five or more Okta push challenges sent to one person within ten minutes: an attacker with the password hoping they tap Approve.",
      category: DetectionRuleLibraryCategory.Identity,
      dataSource: "Okta System Log",
      dataKind: DetectionRuleDataKind.OktaSystemLog,
      evaluationIntervalInMinutes: 10,
      groupByField: "principalUser",
      matchCountThreshold: 5,
      sigmaRuleYaml: `title: MFA push fatigue
id: dfcaef4f-07f2-438d-a869-4db25e1a1fc0
description: Many MFA push challenges sent to one person in a short time.
level: high
tags:
  - attack.credential_access
  - attack.t1621
detection:
  selection:
    eventType: system.push.send_factor_verify_push
  condition: selection
`,
    },
    {
      id: "6096316d-9af5-4ed4-9b00-5e61f9f0d3de",
      title: "MFA push rejected or reported",
      description:
        "Somebody rejected an Okta push they did not start, or reported the sign-in as suspicious: their password is likely known to someone else.",
      category: DetectionRuleLibraryCategory.Identity,
      dataSource: "Okta System Log",
      dataKind: DetectionRuleDataKind.OktaSystemLog,
      evaluationIntervalInMinutes: 5,
      groupByField: "principalUser",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: MFA push rejected or reported
id: 6096316d-9af5-4ed4-9b00-5e61f9f0d3de
description: A person rejected an MFA push or reported a sign-in as suspicious.
level: high
tags:
  - attack.credential_access
  - attack.t1621
detection:
  selection:
    eventType:
      - user.mfa.okta_verify.deny_push
      - user.account.report_suspicious_activity_by_enduser
  condition: selection
`,
    },
    {
      id: "ca851016-9804-44ae-97e5-3687241e6d41",
      title: "Account locked out",
      description: "Okta locked an account after too many failed sign-ins.",
      category: DetectionRuleLibraryCategory.Identity,
      dataSource: "Okta System Log",
      dataKind: DetectionRuleDataKind.OktaSystemLog,
      evaluationIntervalInMinutes: 5,
      groupByField: "principalUser",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Account locked out
id: ca851016-9804-44ae-97e5-3687241e6d41
description: An account was locked after too many failed sign-ins.
level: medium
tags:
  - attack.credential_access
  - attack.t1110
detection:
  selection:
    eventType: user.account.lock
  condition: selection
`,
    },
    {
      id: "254307b4-0ef4-4399-8db9-6c405b16d4bb",
      title: "Admin privileges granted",
      description:
        "An Okta user or group was given administrator privileges. Expected during onboarding; worth a second look any other time.",
      category: DetectionRuleLibraryCategory.Identity,
      dataSource: "Okta System Log",
      dataKind: DetectionRuleDataKind.OktaSystemLog,
      evaluationIntervalInMinutes: 5,
      groupByField: "targetUser",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Admin privileges granted
id: 254307b4-0ef4-4399-8db9-6c405b16d4bb
description: A user or group was given administrator privileges.
level: medium
tags:
  - attack.persistence
  - attack.privilege_escalation
  - attack.t1098
detection:
  selection:
    eventType:
      - user.account.privilege.grant
      - group.privilege.grant
  condition: selection
`,
    },
    {
      id: "da8d444e-14af-459d-9688-c7236c1e67c5",
      title: "MFA factors reset",
      description:
        "Somebody's Okta MFA factors were reset or removed. An attacker who resets them can enroll their own.",
      category: DetectionRuleLibraryCategory.Identity,
      dataSource: "Okta System Log",
      dataKind: DetectionRuleDataKind.OktaSystemLog,
      evaluationIntervalInMinutes: 5,
      groupByField: "targetUser",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: MFA factors reset
id: da8d444e-14af-459d-9688-c7236c1e67c5
description: A user's MFA factors were reset or removed.
level: medium
tags:
  - attack.credential_access
  - attack.defense_impairment
  - attack.t1556
detection:
  selection:
    eventType:
      - user.mfa.factor.reset_all
      - user.mfa.factor.deactivate
  condition: selection
`,
    },
    {
      id: "48dfd028-6a09-4efa-8a2f-8526a6cca13c",
      title: "API token created",
      description:
        "A new Okta API token was created. Tokens act with their creator's privileges and outlive a password change.",
      category: DetectionRuleLibraryCategory.Identity,
      dataSource: "Okta System Log",
      dataKind: DetectionRuleDataKind.OktaSystemLog,
      evaluationIntervalInMinutes: 5,
      groupByField: "principalUser",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: API token created
id: 48dfd028-6a09-4efa-8a2f-8526a6cca13c
description: A new API token was created.
level: low
tags:
  - attack.persistence
  - attack.t1098.001
detection:
  selection:
    eventType: system.api_token.create
  condition: selection
`,
    },
    {
      id: "84e62bfa-318e-437c-bc5e-6f0c225570dc",
      title: "Admin impersonation session started",
      description:
        "An Okta administrator started a session impersonating another user.",
      category: DetectionRuleLibraryCategory.Identity,
      dataSource: "Okta System Log",
      dataKind: DetectionRuleDataKind.OktaSystemLog,
      evaluationIntervalInMinutes: 5,
      groupByField: "principalUser",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Admin impersonation session started
id: 84e62bfa-318e-437c-bc5e-6f0c225570dc
description: An administrator started a session impersonating another user.
level: medium
tags:
  - attack.privilege_escalation
  - attack.t1078
detection:
  selection:
    eventType: user.session.impersonation.initiate
  condition: selection
`,
    },
    {
      id: "4eae9e9c-f247-4290-9d97-fb5042309b67",
      title: "Sign-in from a malicious IP address",
      description:
        "Okta ThreatInsight flagged a request from an IP address it knows to be malicious.",
      category: DetectionRuleLibraryCategory.Identity,
      dataSource: "Okta System Log",
      dataKind: DetectionRuleDataKind.OktaSystemLog,
      evaluationIntervalInMinutes: 5,
      groupByField: "principalIp",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Sign-in from a malicious IP address
id: 4eae9e9c-f247-4290-9d97-fb5042309b67
description: A request came from an IP address known to be malicious.
level: high
tags:
  - attack.initial_access
  - attack.t1078
detection:
  selection:
    eventType: security.threat.detected
  condition: selection
`,
    },
    {
      id: "d4663a7b-417b-4e52-a4a1-0cea57462f33",
      title: "New account created",
      description:
        "An account was created. Attackers add accounts to keep their access after a password reset.",
      category: DetectionRuleLibraryCategory.Identity,
      dataSource: "Account change events from any source",
      dataKind: DetectionRuleDataKind.AccountChanges,
      evaluationIntervalInMinutes: 5,
      groupByField: "targetUser",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: New account created
id: d4663a7b-417b-4e52-a4a1-0cea57462f33
description: An account was created.
level: low
tags:
  - attack.persistence
  - attack.t1136
detection:
  selection_class:
    className: Account Change
    activityName: Create
  selection_okta:
    eventType: user.lifecycle.create
  condition: 1 of selection_*
`,
    },

    {
      id: "1e112332-583d-4fd9-b688-9b5d715d5896",
      title: "Failed sign-ins, then a success from the same address",
      description:
        "Five or more failed sign-ins from one IP address, then one from it that worked, within ten minutes: a password that was guessed.",
      category: DetectionRuleLibraryCategory.Identity,
      dataSource: "Authentication events from any source",
      dataKind: DetectionRuleDataKind.SignIns,
      evaluationIntervalInMinutes: 5,
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Failed sign-ins, then a success from the same address
id: 1e112332-583d-4fd9-b688-9b5d715d5896
description: Many failed sign-ins from one IP address, then one from it that worked.
level: high
tags:
  - attack.credential_access
  - attack.t1110
  - attack.initial_access
  - attack.t1078
correlation:
  type: temporal_ordered
  rules:
    - failed_sign_ins
    - successful_sign_in
  group-by:
    - principalIp
  timespan: 10m
---
title: Five failed sign-ins
name: failed_sign_ins
correlation:
  type: event_count
  rules:
    - failed_sign_in
  group-by:
    - principalIp
  timespan: 10m
  condition:
    gte: 5
---
title: Failed sign-in
name: failed_sign_in
detection:
  selection:
    className: Authentication
    statusName: Failure
  condition: selection
---
title: Successful sign-in
name: successful_sign_in
detection:
  selection:
    className: Authentication
    statusName: Success
  condition: selection
`,
    },
    {
      id: "e65a43a0-6eb3-4441-beff-ecdfc5f0b8f4",
      title: "Sign-in from an address the account never used",
      description:
        "An account signed in from an IP address it has not signed in from in two weeks. Expected after travel or on a new network; worth a look for admins.",
      category: DetectionRuleLibraryCategory.Identity,
      dataSource: "Authentication events from any source",
      dataKind: DetectionRuleDataKind.SignIns,
      evaluationIntervalInMinutes: 15,
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Sign-in from an address the account never used
id: e65a43a0-6eb3-4441-beff-ecdfc5f0b8f4
description: The first sign-in of an account from an IP address in two weeks.
level: low
tags:
  - attack.initial_access
  - attack.t1078
correlation:
  type: new_value
  rules:
    - successful_sign_in
  group-by:
    - principalUser
  timespan: 14d
  condition:
    field: principalIp
---
title: Successful sign-in
name: successful_sign_in
detection:
  selection:
    className: Authentication
    statusName: Success
  condition: selection
`,
    },
    {
      id: "99749e02-7b91-4139-96ca-fdc1ad7a0c53",
      title: "Okta sign-in from a new country",
      description:
        "A person signed in to Okta from a country they have not signed in from in thirty days: travel, or someone else with their password.",
      category: DetectionRuleLibraryCategory.Identity,
      dataSource: "Okta System Log",
      dataKind: DetectionRuleDataKind.OktaSystemLog,
      evaluationIntervalInMinutes: 15,
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Okta sign-in from a new country
id: 99749e02-7b91-4139-96ca-fdc1ad7a0c53
description: The first Okta sign-in of a person from a country in thirty days.
level: medium
tags:
  - attack.initial_access
  - attack.t1078.004
correlation:
  type: new_value
  rules:
    - okta_sign_in
  group-by:
    - principalUser
  timespan: 30d
  condition:
    field: client.geographicalContext.country
---
title: Okta sign-in
name: okta_sign_in
detection:
  selection:
    eventType: user.session.start
    outcome.result: SUCCESS
  condition: selection
`,
    },
    {
      id: "497508d7-8051-41b8-905f-c149c008eca4",
      title: "New account given admin rights within an hour",
      description:
        "An account was created and given administrator privileges less than an hour later: how an attacker keeps the access they got.",
      category: DetectionRuleLibraryCategory.Identity,
      dataSource: "Okta System Log",
      dataKind: DetectionRuleDataKind.OktaSystemLog,
      evaluationIntervalInMinutes: 5,
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: New account given admin rights within an hour
id: 497508d7-8051-41b8-905f-c149c008eca4
description: An account was created, then given administrator privileges within an hour.
level: high
tags:
  - attack.persistence
  - attack.t1136
  - attack.privilege_escalation
  - attack.t1098
correlation:
  type: temporal_ordered
  rules:
    - account_created
    - admin_granted
  group-by:
    - targetUser
  timespan: 1h
---
title: Account created
name: account_created
detection:
  selection_class:
    className: Account Change
    activityName: Create
  selection_okta:
    eventType: user.lifecycle.create
  condition: 1 of selection_*
---
title: Admin privileges granted
name: admin_granted
detection:
  selection:
    eventType: user.account.privilege.grant
  condition: selection
`,
    },

    {
      id: "6520677f-9137-4245-a64f-de99b1de1f80",
      title: "Risky sign-in to Microsoft Entra ID",
      description:
        "Microsoft Entra ID Protection rated a sign-in high risk: a leaked password, an anonymous address or a token used where it should not be.",
      category: DetectionRuleLibraryCategory.Identity,
      dataSource: "Microsoft Entra ID sign-ins",
      dataKind: DetectionRuleDataKind.EntraId,
      evaluationIntervalInMinutes: 5,
      groupByField: "principalUser",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Risky sign-in to Microsoft Entra ID
id: 6520677f-9137-4245-a64f-de99b1de1f80
description: Microsoft Entra ID Protection rated a sign-in high risk.
level: high
tags:
  - attack.initial_access
  - attack.t1078.004
detection:
  selection_during:
    className: Authentication
    riskLevelDuringSignIn: high
  selection_aggregated:
    className: Authentication
    riskLevelAggregated: high
  condition: 1 of selection_*
`,
    },
    {
      id: "bcb2b1ec-2c44-4ca3-b7b1-6a3d8ecb2ac9",
      title: "Admin role assigned in Microsoft Entra ID",
      description:
        "Someone was made a member of a directory role. Expected when an administrator joins; worth a second look any other time.",
      category: DetectionRuleLibraryCategory.Identity,
      dataSource: "Microsoft Entra ID audit logs",
      dataKind: DetectionRuleDataKind.EntraId,
      evaluationIntervalInMinutes: 5,
      groupByField: "targetUser",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Admin role assigned in Microsoft Entra ID
id: bcb2b1ec-2c44-4ca3-b7b1-6a3d8ecb2ac9
description: A user was added to a Microsoft Entra ID directory role.
level: medium
tags:
  - attack.privilege_escalation
  - attack.persistence
  - attack.t1098.003
detection:
  selection:
    activityDisplayName:
      - Add member to role
      - Add eligible member to role
  condition: selection
`,
    },
    {
      id: "2fce0248-3fca-4bd8-90bf-e3c6517a6236",
      title: "App given consent in Microsoft Entra ID",
      description:
        "Someone consented to an application reading the organization's data. A consent phishing attack ends this way.",
      category: DetectionRuleLibraryCategory.Identity,
      dataSource: "Microsoft Entra ID audit logs",
      dataKind: DetectionRuleDataKind.EntraId,
      evaluationIntervalInMinutes: 5,
      groupByField: "principalUser",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: App given consent in Microsoft Entra ID
id: 2fce0248-3fca-4bd8-90bf-e3c6517a6236
description: A user or an administrator consented to an application.
level: medium
tags:
  - attack.credential_access
  - attack.t1528
detection:
  selection:
    activityDisplayName: Consent to application
  condition: selection
`,
    },
    {
      id: "12325932-bdc4-4ac0-b298-89bacf24e4a4",
      title: "Credentials added to an app in Microsoft Entra ID",
      description:
        "A secret or certificate was added to an application or service principal: a way to keep access that outlives a password reset.",
      category: DetectionRuleLibraryCategory.Identity,
      dataSource: "Microsoft Entra ID audit logs",
      dataKind: DetectionRuleDataKind.EntraId,
      evaluationIntervalInMinutes: 5,
      groupByField: "targetResource",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Credentials added to an app in Microsoft Entra ID
id: 12325932-bdc4-4ac0-b298-89bacf24e4a4
description: A secret or certificate was added to an application or service principal.
level: medium
tags:
  - attack.persistence
  - attack.t1098.001
detection:
  selection:
    activityDisplayName|contains:
      - Add service principal credentials
      - Certificates and secrets management
  condition: selection
`,
    },
    {
      id: "f05db5ba-80cc-4504-a44b-94052681e077",
      title: "Mail forwarding set up in Microsoft 365",
      description:
        "An inbox rule, a mailbox setting or a transport rule now sends mail on to another address: how a taken mailbox keeps leaking after its password is reset.",
      category: DetectionRuleLibraryCategory.Identity,
      dataSource: "Microsoft 365 audit log (Microsoft Entra ID connection)",
      dataKind: DetectionRuleDataKind.EntraId,
      evaluationIntervalInMinutes: 5,
      groupByField: "principalUser",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Mail forwarding set up in Microsoft 365
id: f05db5ba-80cc-4504-a44b-94052681e077
description: An inbox rule, a mailbox setting or a transport rule sends mail on to another address.
level: medium
tags:
  - attack.collection
  - attack.t1114.003
detection:
  selection:
    microsoft365.forwardsMail: 'true'
  condition: selection
`,
    },
    {
      id: "65ae2039-ead2-466f-af67-bd67bcb85a95",
      title: "Suspicious sign-in flagged by Google",
      description:
        "Google flagged a Google Workspace sign-in as suspicious, warned of a government-backed attack, or disabled an account it judged hijacked.",
      category: DetectionRuleLibraryCategory.Identity,
      dataSource: "Google Workspace sign-ins",
      dataKind: DetectionRuleDataKind.GoogleWorkspace,
      evaluationIntervalInMinutes: 5,
      groupByField: "principalUser",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Suspicious sign-in flagged by Google
id: 65ae2039-ead2-466f-af67-bd67bcb85a95
description: Google flagged a Google Workspace sign-in or account as compromised.
level: high
tags:
  - attack.initial_access
  - attack.t1078.004
detection:
  selection:
    id.applicationName: login
    event.name:
      - suspicious_login
      - suspicious_login_less_secure_app
      - suspicious_programmatic_login
      - gov_attack_warning
      - account_disabled_hijacked
      - account_disabled_password_leak
  condition: selection
`,
    },
    {
      id: "9d46ee62-1005-412e-9041-4a67045449e6",
      title: "Admin privileges granted in Google Workspace",
      description:
        "A Google Workspace user was made an administrator or given an admin role. Expected during onboarding; worth a second look any other time.",
      category: DetectionRuleLibraryCategory.Identity,
      dataSource: "Google Workspace admin activity",
      dataKind: DetectionRuleDataKind.GoogleWorkspace,
      evaluationIntervalInMinutes: 5,
      groupByField: "targetUser",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Admin privileges granted in Google Workspace
id: 9d46ee62-1005-412e-9041-4a67045449e6
description: A Google Workspace user was given administrator privileges.
level: high
tags:
  - attack.privilege_escalation
  - attack.persistence
  - attack.t1098.003
detection:
  selection:
    id.applicationName: admin
    event.name:
      - GRANT_ADMIN_PRIVILEGE
      - ASSIGN_ROLE
      - GRANT_DELEGATED_ADMIN_PRIVILEGES
  condition: selection
`,
    },
    {
      id: "117c666a-49c3-452a-b222-4ba4706e06d1",
      title: "2-Step Verification turned off in Google Workspace",
      description:
        "A Google Workspace account stopped using 2-Step Verification, by its owner or an administrator, leaving it one password away from being taken.",
      category: DetectionRuleLibraryCategory.Identity,
      dataSource: "Google Workspace account and admin activity",
      dataKind: DetectionRuleDataKind.GoogleWorkspace,
      evaluationIntervalInMinutes: 5,
      groupByField: "targetUser",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: 2-Step Verification turned off in Google Workspace
id: 117c666a-49c3-452a-b222-4ba4706e06d1
description: A Google Workspace account stopped using 2-Step Verification.
level: medium
tags:
  - attack.persistence
  - attack.t1556
detection:
  selection:
    event.name:
      - 2sv_disable
      - TURN_OFF_2_STEP_VERIFICATION
  condition: selection
`,
    },
    {
      id: "8ec42d8b-ddfc-4247-8288-1241c6b5e297",
      title: "Domain-wide delegation granted in Google Workspace",
      description:
        "An app was given domain-wide delegation: it can now act as any user in the organization, within the scopes it was granted.",
      category: DetectionRuleLibraryCategory.Identity,
      dataSource: "Google Workspace admin activity",
      dataKind: DetectionRuleDataKind.GoogleWorkspace,
      evaluationIntervalInMinutes: 5,
      groupByField: "principalUser",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Domain-wide delegation granted in Google Workspace
id: 8ec42d8b-ddfc-4247-8288-1241c6b5e297
description: An app was given domain-wide delegation in Google Workspace.
level: high
tags:
  - attack.persistence
  - attack.t1671
detection:
  selection:
    id.applicationName: admin
    event.name: AUTHORIZE_API_CLIENT_ACCESS
  condition: selection
`,
    },
    {
      id: "f55f5b08-dbc1-49aa-b58a-cffd44360774",
      title: "File made public in Google Drive",
      description:
        "A Google Drive file was opened to anyone with its link, or published to the web: whoever has the address can read it.",
      category: DetectionRuleLibraryCategory.Identity,
      dataSource: "Google Workspace Drive activity",
      dataKind: DetectionRuleDataKind.GoogleWorkspace,
      evaluationIntervalInMinutes: 5,
      groupByField: "principalUser",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: File made public in Google Drive
id: f55f5b08-dbc1-49aa-b58a-cffd44360774
description: A Google Drive file was opened to anyone with its link or published to the web.
level: low
tags:
  - attack.exfiltration
  - attack.t1567
detection:
  selection:
    id.applicationName: drive
    event.name: change_document_visibility
    parameters.visibility:
      - people_with_link
      - public_on_the_web
  condition: selection
`,
    },
    {
      id: "5968082b-ec2d-4c85-9788-d019b1cde11a",
      title: "Member added to a Windows administrators group",
      description:
        "Someone was added to Administrators, Domain Admins or another group that runs Windows machines or the domain.",
      category: DetectionRuleLibraryCategory.Identity,
      dataSource: "Windows Security log",
      dataKind: DetectionRuleDataKind.WindowsEvents,
      evaluationIntervalInMinutes: 5,
      groupByField: "targetUser",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Member added to a Windows administrators group
id: 5968082b-ec2d-4c85-9788-d019b1cde11a
description: A member was added to a privileged Windows or Active Directory group.
level: high
tags:
  - attack.persistence
  - attack.privilege_escalation
  - attack.t1098
detection:
  selection:
    EventID:
      - 4728
      - 4732
      - 4756
    TargetUserName:
      - Administrators
      - Domain Admins
      - Enterprise Admins
      - Schema Admins
      - Account Operators
      - Backup Operators
      - Server Operators
      - DnsAdmins
      - Group Policy Creator Owners
  condition: selection
`,
    },
    {
      id: "62ad4fdd-7d48-4374-97ea-da0fee709161",
      title: "Windows account locked out",
      description:
        "Windows locked an account after too many failed sign-ins: someone guessing its password, or a forgotten one still in use.",
      category: DetectionRuleLibraryCategory.Identity,
      dataSource: "Windows Security log",
      dataKind: DetectionRuleDataKind.WindowsEvents,
      evaluationIntervalInMinutes: 5,
      groupByField: "targetUser",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Windows account locked out
id: 62ad4fdd-7d48-4374-97ea-da0fee709161
description: An account was locked after too many failed sign-ins.
level: medium
tags:
  - attack.credential_access
  - attack.t1110
detection:
  selection:
    EventID: 4740
  condition: selection
`,
    },
    {
      id: "4b0f1c6b-3ac8-4963-8fa4-802cdbf2a956",
      title: "Remote Desktop sign-in from the internet",
      description:
        "Someone signed in to a Windows machine over Remote Desktop from a public address: a machine open to the internet, or a stolen password used from outside.",
      category: DetectionRuleLibraryCategory.Identity,
      dataSource: "Windows Security log",
      dataKind: DetectionRuleDataKind.WindowsEvents,
      evaluationIntervalInMinutes: 5,
      groupByField: "principalIp",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Remote Desktop sign-in from the internet
id: 4b0f1c6b-3ac8-4963-8fa4-802cdbf2a956
description: A successful Remote Desktop sign-in from a public address.
level: medium
tags:
  - attack.initial_access
  - attack.t1133
detection:
  selection:
    EventID: 4624
    LogonType: 10
  filter_private:
    principalIp|cidr:
      - 10.0.0.0/8
      - 172.16.0.0/12
      - 192.168.0.0/16
      - 100.64.0.0/10
      - 169.254.0.0/16
      - fc00::/7
      - fe80::/10
  filter_none:
    principalIp: ''
  condition: selection and not filter_private and not filter_none
`,
    },
    {
      id: "97facb6a-5281-478e-bbfc-2888c3c3a80d",
      title: "Password hashes of a Windows domain requested",
      description:
        "Somebody asked a domain controller for a copy of the directory with the password hashes of every account, as domain controllers do among themselves (DCSync).",
      category: DetectionRuleLibraryCategory.Identity,
      dataSource: "Windows Security log",
      dataKind: DetectionRuleDataKind.WindowsEvents,
      evaluationIntervalInMinutes: 1,
      groupByField: "principalUser",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Password hashes of a Windows domain requested
id: 97facb6a-5281-478e-bbfc-2888c3c3a80d
description: An account that is no domain controller asked for a copy of the directory with its password hashes.
level: critical
tags:
  - attack.credential_access
  - attack.t1003.006
detection:
  selection:
    EventID: 4662
    Properties|contains: 1131f6ad-9c07-11d1-f79f-00c04fc2dcd2
  condition: selection
`,
    },
    {
      id: "2a65699c-0048-4ce0-b4ee-17d031da125b",
      title: "Crackable Kerberos tickets requested for many services",
      description:
        "One account asked for the tickets of five or more different service accounts within ten minutes, in RC4: the password of each can be cracked from its ticket (Kerberoasting).",
      category: DetectionRuleLibraryCategory.Identity,
      dataSource: "Windows Security log",
      dataKind: DetectionRuleDataKind.WindowsEvents,
      evaluationIntervalInMinutes: 10,
      groupByField: "principalUser",
      distinctCountField: "targetUser",
      matchCountThreshold: 5,
      sigmaRuleYaml: `title: Crackable Kerberos tickets requested for many services
id: 2a65699c-0048-4ce0-b4ee-17d031da125b
description: One account asked for tickets in RC4 for many different service accounts in a short time.
level: high
tags:
  - attack.credential_access
  - attack.t1558.003
detection:
  selection:
    EventID: 4769
    TicketEncryptionType: '0x17'
  condition: selection
`,
    },
    {
      id: "93c72130-6790-4ebe-a5f3-09529006ad3b",
      title: "Group policy of a Windows domain changed",
      description:
        "Somebody created, changed, deleted or linked a group policy, which decides what runs and what is allowed on every machine it reaches.",
      category: DetectionRuleLibraryCategory.Identity,
      dataSource: "Windows Security log",
      dataKind: DetectionRuleDataKind.WindowsEvents,
      evaluationIntervalInMinutes: 5,
      groupByField: "principalUser",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Group policy of a Windows domain changed
id: 93c72130-6790-4ebe-a5f3-09529006ad3b
description: A group policy, or what one is linked to, was changed by an account that is no computer.
level: medium
tags:
  - attack.privilege_escalation
  - attack.defense_impairment
  - attack.t1484.001
detection:
  selection_event:
    EventID:
      - 5136
      - 5137
      - 5141
  selection_policy:
    ObjectClass: groupPolicyContainer
  selection_link:
    AttributeLDAPDisplayName: gPLink
  filter_computer:
    SubjectUserName|endswith: '$'
  condition: selection_event and (selection_policy or selection_link) and not filter_computer
`,
    },
    {
      id: "6fe2a30c-3dad-4eac-bb37-528209241f0a",
      title: "Windows account policy changed",
      description:
        "Somebody changed the rules for the accounts of a Windows domain or of one machine, such as how strong passwords have to be or when an account is locked.",
      category: DetectionRuleLibraryCategory.Identity,
      dataSource: "Windows Security log",
      dataKind: DetectionRuleDataKind.WindowsEvents,
      evaluationIntervalInMinutes: 5,
      groupByField: "principalUser",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Windows account policy changed
id: 6fe2a30c-3dad-4eac-bb37-528209241f0a
description: The account policy of a domain or a machine was changed by an account that is no computer.
level: medium
tags:
  - attack.privilege_escalation
  - attack.defense_impairment
  - attack.t1484
detection:
  selection:
    EventID: 4739
  filter_computer:
    SubjectUserName|endswith: '$'
  condition: selection and not filter_computer
`,
    },
    {
      id: "cd91b4ae-65af-4937-a775-77990a108c4b",
      title: "Trust of a Windows domain changed",
      description:
        "Somebody added, removed or changed a trust, which lets the accounts of another domain in.",
      category: DetectionRuleLibraryCategory.Identity,
      dataSource: "Windows Security log",
      dataKind: DetectionRuleDataKind.WindowsEvents,
      evaluationIntervalInMinutes: 5,
      groupByField: "principalUser",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Trust of a Windows domain changed
id: cd91b4ae-65af-4937-a775-77990a108c4b
description: A trust to another domain was added, removed or changed by a person.
level: high
tags:
  - attack.privilege_escalation
  - attack.defense_impairment
  - attack.t1484.002
detection:
  selection:
    EventID:
      - 4706
      - 4707
      - 4716
  filter_system:
    SubjectUserName|endswith: '$'
  filter_password_renewed:
    SubjectUserName: ANONYMOUS LOGON
  condition: selection and not filter_system and not filter_password_renewed
`,
    },
    {
      id: "c22ed24c-6b07-42c4-b6d4-99a497c3d963",
      title: "Windows auditing turned off",
      description:
        "Somebody turned off some of what a Windows machine records in its Security log: what they do next may leave no trace there.",
      category: DetectionRuleLibraryCategory.Identity,
      dataSource: "Windows Security log",
      dataKind: DetectionRuleDataKind.WindowsEvents,
      evaluationIntervalInMinutes: 5,
      groupByField: "principalHost",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Windows auditing turned off
id: c22ed24c-6b07-42c4-b6d4-99a497c3d963
description: An account that is no computer turned off the auditing of successes or failures.
level: high
tags:
  - attack.defense_impairment
  - attack.t1685
detection:
  selection:
    EventID: 4719
    AuditPolicyChanges|contains:
      - '%%8448'
      - '%%8450'
  filter_computer:
    SubjectUserName|endswith: '$'
  condition: selection and not filter_computer
`,
    },

    // Endpoint
    {
      id: "50e60fa4-eddb-4138-b68b-1f928a8f1f10",
      title: "Encoded PowerShell command",
      description:
        "PowerShell started with a base64-encoded command, a common way to hide what a script does.",
      category: DetectionRuleLibraryCategory.Endpoint,
      dataSource: "Process events from an EDR, Sysmon or Windows",
      dataKind: DetectionRuleDataKind.ProcessEvents,
      evaluationIntervalInMinutes: 5,
      groupByField: "principalHost",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Encoded PowerShell command
id: 50e60fa4-eddb-4138-b68b-1f928a8f1f10
description: PowerShell started with a base64-encoded command.
level: high
tags:
  - attack.execution
  - attack.stealth
  - attack.t1059.001
  - attack.t1027
detection:
  selection_powershell:
    CommandLine|contains:
      - powershell
      - pwsh
  selection_encoded:
    CommandLine|contains:
      - ' -enc '
      - ' -encodedcommand '
      - ' -ec '
      - ' -e JAB'
  condition: selection_powershell and selection_encoded
`,
    },
    {
      id: "0117bc13-9c29-4468-a916-af69bc488fca",
      title: "Shadow copies deleted",
      description:
        "Volume shadow copies or the backup catalog were deleted. Ransomware does this right before it encrypts, so recovery is harder.",
      category: DetectionRuleLibraryCategory.Endpoint,
      dataSource: "Process events from an EDR, Sysmon or Windows",
      dataKind: DetectionRuleDataKind.ProcessEvents,
      evaluationIntervalInMinutes: 1,
      groupByField: "principalHost",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Shadow copies deleted
id: 0117bc13-9c29-4468-a916-af69bc488fca
description: Volume shadow copies or the backup catalog were deleted.
level: critical
tags:
  - attack.impact
  - attack.t1490
detection:
  selection_vssadmin:
    CommandLine|contains|all:
      - vssadmin
      - delete
      - shadows
  selection_wmic:
    CommandLine|contains|all:
      - wmic
      - shadowcopy
      - delete
  selection_wbadmin:
    CommandLine|contains|all:
      - wbadmin
      - delete
      - catalog
  condition: 1 of selection_*
`,
    },
    {
      id: "a2999ff2-396e-449d-a3a4-484fb4c8b7b6",
      title: "Credential dumping tool",
      description:
        "A command line that reads passwords out of memory: Mimikatz commands, or a dump of the LSASS process.",
      category: DetectionRuleLibraryCategory.Endpoint,
      dataSource: "Process events from an EDR, Sysmon or Windows",
      dataKind: DetectionRuleDataKind.ProcessEvents,
      evaluationIntervalInMinutes: 1,
      groupByField: "principalHost",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Credential dumping tool
id: a2999ff2-396e-449d-a3a4-484fb4c8b7b6
description: A command line that reads credentials out of memory.
level: critical
tags:
  - attack.credential_access
  - attack.t1003.001
detection:
  selection_mimikatz:
    CommandLine|contains:
      - 'sekurlsa::'
      - 'lsadump::'
      - 'kerberos::golden'
      - mimikatz
  selection_lsass_dump:
    CommandLine|contains|all:
      - lsass
      - dump
  selection_comsvcs:
    CommandLine|contains|all:
      - comsvcs
      - MiniDump
  condition: 1 of selection_*
`,
    },
    {
      id: "08213b34-020a-4ab7-9d3b-e500079a7754",
      title: "File downloaded with certutil",
      description:
        "certutil, a Windows certificate tool, was used to download a file: a classic way to pull in a payload with a trusted binary.",
      category: DetectionRuleLibraryCategory.Endpoint,
      dataSource: "Process events from an EDR, Sysmon or Windows",
      dataKind: DetectionRuleDataKind.ProcessEvents,
      evaluationIntervalInMinutes: 5,
      groupByField: "principalHost",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: File downloaded with certutil
id: 08213b34-020a-4ab7-9d3b-e500079a7754
description: certutil was used to download a file.
level: high
tags:
  - attack.command_and_control
  - attack.t1105
detection:
  selection:
    CommandLine|contains|all:
      - certutil
      - urlcache
  condition: selection
`,
    },
    {
      id: "aee4cdc7-f786-4023-a636-135397c6ff49",
      title: "Download piped into a shell",
      description:
        "curl or wget output piped straight into sh or bash: code run from the internet without being saved or checked.",
      category: DetectionRuleLibraryCategory.Endpoint,
      dataSource: "Process events from an EDR, auditd or Falco",
      dataKind: DetectionRuleDataKind.ProcessEvents,
      evaluationIntervalInMinutes: 5,
      groupByField: "principalHost",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Download piped into a shell
id: aee4cdc7-f786-4023-a636-135397c6ff49
description: curl or wget output piped straight into a shell.
level: high
tags:
  - attack.execution
  - attack.t1059.004
  - attack.t1105
detection:
  selection_download:
    CommandLine|contains:
      - curl
      - wget
  selection_shell:
    CommandLine|contains:
      - '| sh'
      - '|sh'
      - '| bash'
      - '|bash'
  condition: selection_download and selection_shell
`,
    },
    {
      id: "deeb8c3e-02d1-465e-bc88-83b49be848b5",
      title: "Reverse shell",
      description:
        "A command line that hands a shell to a remote machine, the way an attacker takes interactive control of a host.",
      category: DetectionRuleLibraryCategory.Endpoint,
      dataSource: "Process events from an EDR, auditd or Falco",
      dataKind: DetectionRuleDataKind.ProcessEvents,
      evaluationIntervalInMinutes: 1,
      groupByField: "principalHost",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Reverse shell
id: deeb8c3e-02d1-465e-bc88-83b49be848b5
description: A command line that hands a shell to a remote machine.
level: critical
tags:
  - attack.execution
  - attack.command_and_control
  - attack.t1059.004
  - attack.t1095
detection:
  selection:
    CommandLine|contains:
      - /dev/tcp/
      - /dev/udp/
      - 'nc -e '
      - 'ncat -e '
      - 'bash -i >&'
      - 'sh -i >&'
      - 'socat exec:'
  condition: selection
`,
    },
    {
      id: "738efe94-2259-4435-b346-f52c488409a0",
      title: "Shell history cleared or disabled",
      description:
        "Shell history was cleared or turned off, so the commands that follow leave no trace.",
      category: DetectionRuleLibraryCategory.Endpoint,
      dataSource: "Process events from an EDR, auditd or Falco",
      dataKind: DetectionRuleDataKind.ProcessEvents,
      evaluationIntervalInMinutes: 5,
      groupByField: "principalHost",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Shell history cleared or disabled
id: 738efe94-2259-4435-b346-f52c488409a0
description: Shell history was cleared or turned off.
level: medium
tags:
  - attack.defense_impairment
  - attack.t1690
detection:
  selection:
    CommandLine|contains:
      - 'history -c'
      - 'unset HISTFILE'
      - 'HISTFILE=/dev/null'
      - 'HISTSIZE=0'
      - '.bash_history'
  condition: selection
`,
    },
    {
      id: "bbfee430-70b5-4d88-83aa-ef34aca8a8aa",
      title: "Password hashes read on Linux",
      description:
        "A process read /etc/shadow, where Linux keeps password hashes. Only a few system tools ever should.",
      category: DetectionRuleLibraryCategory.Endpoint,
      dataSource: "Process events from an EDR, auditd or Falco",
      dataKind: DetectionRuleDataKind.ProcessEvents,
      evaluationIntervalInMinutes: 5,
      groupByField: "principalHost",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Password hashes read on Linux
id: bbfee430-70b5-4d88-83aa-ef34aca8a8aa
description: A process read /etc/shadow.
level: high
tags:
  - attack.credential_access
  - attack.t1003.008
detection:
  selection:
    CommandLine|contains: /etc/shadow
  condition: selection
`,
    },
    {
      id: "66da2b4b-eb78-4bbf-8641-9e1bd9bf5add",
      title: "Scheduled task created",
      description:
        "A Windows scheduled task was created from the command line, a common way to make malware start again after a reboot.",
      category: DetectionRuleLibraryCategory.Endpoint,
      dataSource: "Process events from an EDR, Sysmon or Windows",
      dataKind: DetectionRuleDataKind.ProcessEvents,
      evaluationIntervalInMinutes: 5,
      groupByField: "principalHost",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Scheduled task created
id: 66da2b4b-eb78-4bbf-8641-9e1bd9bf5add
description: A scheduled task was created from the command line.
level: medium
tags:
  - attack.execution
  - attack.persistence
  - attack.t1053.005
detection:
  selection:
    CommandLine|contains|all:
      - schtasks
      - /create
  condition: selection
`,
    },
    {
      id: "bb4c1441-ead6-4741-a55d-ffed4df9cd6e",
      title: "Service installed from the command line",
      description:
        "A Windows service was created with sc.exe. Malware installs itself as a service to run with SYSTEM rights on every boot.",
      category: DetectionRuleLibraryCategory.Endpoint,
      dataSource: "Process events from an EDR, Sysmon or Windows",
      dataKind: DetectionRuleDataKind.ProcessEvents,
      evaluationIntervalInMinutes: 5,
      groupByField: "principalHost",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Service installed from the command line
id: bb4c1441-ead6-4741-a55d-ffed4df9cd6e
description: A service was created with sc.exe.
level: medium
tags:
  - attack.persistence
  - attack.privilege_escalation
  - attack.t1543.003
detection:
  selection:
    CommandLine|contains|all:
      - 'sc'
      - 'create'
      - 'binpath='
  condition: selection
`,
    },
    {
      id: "1c5de9c5-c305-422c-b485-af1dbbe9e763",
      title: "Cryptocurrency miner",
      description:
        "A process that looks like a cryptocurrency miner: someone is spending your compute on their wallet.",
      category: DetectionRuleLibraryCategory.Endpoint,
      dataSource: "Process events from any source",
      dataKind: DetectionRuleDataKind.ProcessEvents,
      evaluationIntervalInMinutes: 5,
      groupByField: "principalHost",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Cryptocurrency miner
id: 1c5de9c5-c305-422c-b485-af1dbbe9e763
description: A process that looks like a cryptocurrency miner.
level: high
tags:
  - attack.impact
  - attack.t1496
detection:
  selection:
    CommandLine|contains:
      - xmrig
      - minerd
      - cpuminer
      - 'stratum+tcp://'
      - 'stratum+ssl://'
      - '--donate-level'
  condition: selection
`,
    },
    {
      id: "fd186eb5-3937-48af-bf0e-288a8385b45b",
      title: "Antivirus protection turned off",
      description:
        "Microsoft Defender's real-time protection was turned off with PowerShell.",
      category: DetectionRuleLibraryCategory.Endpoint,
      dataSource: "Process events from an EDR, Sysmon or Windows",
      dataKind: DetectionRuleDataKind.ProcessEvents,
      evaluationIntervalInMinutes: 1,
      groupByField: "principalHost",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Antivirus protection turned off
id: fd186eb5-3937-48af-bf0e-288a8385b45b
description: Defender real-time protection was turned off with PowerShell.
level: high
tags:
  - attack.defense_impairment
  - attack.t1685
detection:
  selection_cmdlet:
    CommandLine|contains: Set-MpPreference
  selection_setting:
    CommandLine|contains:
      - DisableRealtimeMonitoring
      - DisableBehaviorMonitoring
      - DisableIOAVProtection
      - DisableScriptScanning
  condition: selection_cmdlet and selection_setting
`,
    },
    {
      id: "aab531be-d7c5-4749-8f40-eb4e22b9c21a",
      title: "Host firewall turned off",
      description:
        "The host firewall was turned off or flushed from the command line.",
      category: DetectionRuleLibraryCategory.Endpoint,
      dataSource: "Process events from any source",
      dataKind: DetectionRuleDataKind.ProcessEvents,
      evaluationIntervalInMinutes: 5,
      groupByField: "principalHost",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Host firewall turned off
id: aab531be-d7c5-4749-8f40-eb4e22b9c21a
description: The host firewall was turned off or flushed.
level: high
tags:
  - attack.defense_impairment
  - attack.t1686
detection:
  selection:
    CommandLine|contains:
      - 'advfirewall set allprofiles state off'
      - 'advfirewall set currentprofile state off'
      - 'ufw disable'
      - 'systemctl stop firewalld'
      - 'systemctl disable firewalld'
      - 'iptables -F'
  condition: selection
`,
    },
    {
      id: "0c1e122c-da8e-41a5-94c9-27de63f2a7db",
      title: "Local administrator added",
      description:
        "An account was added to the local Administrators or sudo group from the command line.",
      category: DetectionRuleLibraryCategory.Endpoint,
      dataSource: "Process events from any source",
      dataKind: DetectionRuleDataKind.ProcessEvents,
      evaluationIntervalInMinutes: 5,
      groupByField: "principalHost",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Local administrator added
id: 0c1e122c-da8e-41a5-94c9-27de63f2a7db
description: An account was added to a local administrators group.
level: high
tags:
  - attack.persistence
  - attack.privilege_escalation
  - attack.t1098
detection:
  selection_windows:
    CommandLine|contains|all:
      - localgroup
      - administrators
      - /add
  selection_linux:
    CommandLine|contains:
      - 'usermod -aG sudo'
      - 'usermod -aG wheel'
      - 'usermod -a -G sudo'
      - 'usermod -a -G wheel'
  condition: 1 of selection_*
`,
    },

    {
      id: "0b55cc2f-57df-49ed-b98b-2e6b7f976d32",
      title: "First sudo on a host by a user",
      description:
        "A user ran a command with sudo on a host where they had not used sudo in two weeks: a new admin, or someone else's account.",
      category: DetectionRuleLibraryCategory.Endpoint,
      dataSource: "sudo logs",
      dataKind: DetectionRuleDataKind.SudoLogs,
      evaluationIntervalInMinutes: 15,
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: First sudo on a host by a user
id: 0b55cc2f-57df-49ed-b98b-2e6b7f976d32
description: The first sudo command of a user on a host in two weeks.
level: medium
tags:
  - attack.privilege_escalation
  - attack.t1548.003
correlation:
  type: new_value
  rules:
    - sudo_command
  group-by:
    - principalHost
  timespan: 14d
  condition:
    field: principalUser
---
title: Command run with sudo
name: sudo_command
detection:
  selection:
    productName: sudo
    activityName: Launch
  condition: selection
`,
    },

    {
      id: "4ebb2d0b-0d0c-4942-a9b5-d5f49a8792f1",
      title: "Windows event log cleared",
      description:
        "The Security or System log of a Windows machine was cleared: the record of what happened on it is gone.",
      category: DetectionRuleLibraryCategory.Endpoint,
      dataSource: "Windows Security and System logs",
      dataKind: DetectionRuleDataKind.WindowsEvents,
      evaluationIntervalInMinutes: 1,
      groupByField: "principalHost",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Windows event log cleared
id: 4ebb2d0b-0d0c-4942-a9b5-d5f49a8792f1
description: The Security or System event log was cleared.
level: high
tags:
  - attack.stealth
  - attack.t1070.001
detection:
  selection:
    Provider_Name: Microsoft-Windows-Eventlog
    EventID:
      - 1102
      - 104
  condition: selection
`,
    },
    {
      id: "57eeee36-6dea-4aa0-b2cc-c008d1471170",
      title: "Service installed that runs a command or a script",
      description:
        "A new Windows service runs a command interpreter, PowerShell, a script host or a file from a user's AppData folder: how PsExec-style tools and much malware start on a machine.",
      category: DetectionRuleLibraryCategory.Endpoint,
      dataSource: "Windows Security and System logs",
      dataKind: DetectionRuleDataKind.WindowsEvents,
      evaluationIntervalInMinutes: 5,
      groupByField: "principalHost",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Service installed that runs a command or a script
id: 57eeee36-6dea-4aa0-b2cc-c008d1471170
description: A new Windows service runs a command interpreter, PowerShell or a script host.
level: high
tags:
  - attack.persistence
  - attack.t1543.003
  - attack.execution
  - attack.t1569.002
detection:
  selection_event:
    EventID:
      - 7045
      - 4697
  selection_command:
    CommandLine|contains:
      - '%COMSPEC%'
      - 'cmd.exe /c'
      - 'cmd /c'
      - powershell
      - pwsh
      - mshta
      - rundll32
      - regsvr32
      - AppData
  condition: selection_event and selection_command
`,
    },
    {
      id: "21d2996d-991f-4b0e-8c5e-7a702cfcdb22",
      title: "LSASS memory read by another process",
      description:
        "A process opened LSASS, where Windows keeps sign-in credentials, with the access a credential dumper needs.",
      category: DetectionRuleLibraryCategory.Endpoint,
      dataSource: "Sysmon process access events",
      dataKind: DetectionRuleDataKind.WindowsEvents,
      evaluationIntervalInMinutes: 1,
      groupByField: "principalHost",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: LSASS memory read by another process
id: 21d2996d-991f-4b0e-8c5e-7a702cfcdb22
description: A process opened LSASS with the access a credential dumper needs.
level: high
tags:
  - attack.credential_access
  - attack.t1003.001
detection:
  selection:
    Provider_Name: Microsoft-Windows-Sysmon
    EventID: 10
    TargetImage|endswith: lsass.exe
    GrantedAccess|contains:
      - '0x1010'
      - '0x1410'
      - '0x1438'
      - '0x143a'
      - '0x1fffff'
  condition: selection
`,
    },
    {
      id: "cd308b82-2c9e-4f9c-b471-64b17691c323",
      title: "Microsoft Defender found malware",
      description:
        "Microsoft Defender Antivirus found malware on a Windows machine, or found it and could not remove it.",
      category: DetectionRuleLibraryCategory.Endpoint,
      dataSource: "Microsoft Defender Antivirus log",
      dataKind: DetectionRuleDataKind.WindowsEvents,
      evaluationIntervalInMinutes: 1,
      groupByField: "principalHost",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Microsoft Defender found malware
id: cd308b82-2c9e-4f9c-b471-64b17691c323
description: Microsoft Defender Antivirus found malware, or could not remove it.
level: high
tags:
  - attack.execution
  - attack.t1204.002
detection:
  selection:
    Provider_Name: Microsoft-Windows-Windows Defender
    EventID:
      - 1006
      - 1116
      - 1008
      - 1118
      - 1119
  condition: selection
`,
    },
    {
      id: "245f9cf4-f26c-4ce0-a471-b1b386229ebe",
      title: "Microsoft Defender protection turned off",
      description:
        "Real-time protection, or scanning for viruses or spyware, was turned off in Microsoft Defender Antivirus - often the step before malware runs.",
      category: DetectionRuleLibraryCategory.Endpoint,
      dataSource: "Microsoft Defender Antivirus log",
      dataKind: DetectionRuleDataKind.WindowsEvents,
      evaluationIntervalInMinutes: 1,
      groupByField: "principalHost",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Microsoft Defender protection turned off
id: 245f9cf4-f26c-4ce0-a471-b1b386229ebe
description: Microsoft Defender Antivirus real-time protection or scanning was turned off.
level: high
tags:
  - attack.defense_impairment
  - attack.t1685
detection:
  selection:
    Provider_Name: Microsoft-Windows-Windows Defender
    EventID:
      - 5001
      - 5010
      - 5012
  condition: selection
`,
    },

    // Cloud
    {
      id: "e431079d-c7d4-4ae3-9bfc-b6407f2697b8",
      title: "CloudTrail logging stopped",
      description:
        "An AWS CloudTrail trail was stopped or deleted: the audit log of everything that happens next is gone.",
      category: DetectionRuleLibraryCategory.Cloud,
      dataSource: "AWS CloudTrail events",
      dataKind: DetectionRuleDataKind.AwsCloudTrail,
      evaluationIntervalInMinutes: 5,
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: CloudTrail logging stopped
id: e431079d-c7d4-4ae3-9bfc-b6407f2697b8
description: A CloudTrail trail was stopped or deleted.
level: high
tags:
  - attack.defense_impairment
  - attack.t1685
detection:
  selection:
    eventSource: cloudtrail.amazonaws.com
    eventName:
      - StopLogging
      - DeleteTrail
  condition: selection
`,
    },
    {
      id: "0a8c9dcc-c2b4-46a0-8b41-8ac0c8b532a1",
      title: "GuardDuty detector removed",
      description:
        "An AWS GuardDuty detector was deleted, turning off threat detection for that region.",
      category: DetectionRuleLibraryCategory.Cloud,
      dataSource: "AWS CloudTrail events",
      dataKind: DetectionRuleDataKind.AwsCloudTrail,
      evaluationIntervalInMinutes: 5,
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: GuardDuty detector removed
id: 0a8c9dcc-c2b4-46a0-8b41-8ac0c8b532a1
description: A GuardDuty detector was deleted.
level: high
tags:
  - attack.defense_impairment
  - attack.t1685
detection:
  selection:
    eventSource: guardduty.amazonaws.com
    eventName: DeleteDetector
  condition: selection
`,
    },
    {
      id: "3d89d3d5-2b7e-4650-bee7-dac72b6704c3",
      title: "AWS root account used",
      description:
        "The AWS account's root user made a request. Root should be locked away, with day-to-day work done through IAM roles.",
      category: DetectionRuleLibraryCategory.Cloud,
      dataSource: "AWS CloudTrail events",
      dataKind: DetectionRuleDataKind.AwsCloudTrail,
      evaluationIntervalInMinutes: 5,
      groupByField: "recipientAccountId",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: AWS root account used
id: 3d89d3d5-2b7e-4650-bee7-dac72b6704c3
description: The AWS root user made a request.
level: high
tags:
  - attack.privilege_escalation
  - attack.t1078.004
detection:
  selection:
    userIdentity.type: Root
  filter_service:
    eventType: AwsServiceEvent
  condition: selection and not filter_service
`,
    },
    {
      id: "388b42f9-2239-40bb-bf1a-2a476ad099c0",
      title: "Console sign-in without MFA",
      description:
        "Somebody signed in to the AWS console without multi-factor authentication.",
      category: DetectionRuleLibraryCategory.Cloud,
      dataSource: "AWS CloudTrail events",
      dataKind: DetectionRuleDataKind.AwsCloudTrail,
      evaluationIntervalInMinutes: 5,
      groupByField: "userIdentity.arn",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Console sign-in without MFA
id: 388b42f9-2239-40bb-bf1a-2a476ad099c0
description: An AWS console sign-in without multi-factor authentication.
level: medium
tags:
  - attack.initial_access
  - attack.t1078.004
detection:
  selection:
    eventName: ConsoleLogin
    additionalEventData.MFAUsed: 'No'
    responseElements.ConsoleLogin: Success
  condition: selection
`,
    },
    {
      id: "066bf906-3932-4e5d-9920-131825734ea0",
      title: "Access key created",
      description:
        "A new AWS IAM access key was created: long-lived credentials that keep working after a password reset.",
      category: DetectionRuleLibraryCategory.Cloud,
      dataSource: "AWS CloudTrail events",
      dataKind: DetectionRuleDataKind.AwsCloudTrail,
      evaluationIntervalInMinutes: 5,
      groupByField: "userIdentity.arn",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Access key created
id: 066bf906-3932-4e5d-9920-131825734ea0
description: A new IAM access key was created.
level: low
tags:
  - attack.persistence
  - attack.t1098.001
detection:
  selection:
    eventSource: iam.amazonaws.com
    eventName: CreateAccessKey
  condition: selection
`,
    },
    /*
     * OneUptime's own reads are left out (#10427): Data Security reads a
     * connected account through the connection's role, and every call AWS
     * refuses it - a role saved before Data Security needed an action, a
     * bucket that admits only a VPC endpoint - is in the account's
     * CloudTrail. The events are still kept and searchable, marked as
     * OneUptime's own (OneUptimeAwsSessions: only a call signed with a key
     * AWS handed OneUptime itself is). DETECTION_RULE_LIBRARY_UPGRADES upgrades a
     * project's copy of the rule as it was added before.
     */
    {
      id: "2917bec0-2331-4e59-bdd4-a81211529156",
      title: "Burst of access-denied API calls",
      description:
        "Twenty or more AWS API calls denied for one identity within ten minutes: someone probing what a stolen key can do. OneUptime's own reads of a connected account are left out.",
      category: DetectionRuleLibraryCategory.Cloud,
      dataSource: "AWS CloudTrail events",
      dataKind: DetectionRuleDataKind.AwsCloudTrail,
      evaluationIntervalInMinutes: 10,
      groupByField: "userIdentity.arn",
      matchCountThreshold: 20,
      sigmaRuleYaml: `title: Burst of access-denied API calls
id: 2917bec0-2331-4e59-bdd4-a81211529156
description: Many AWS API calls denied for one identity, other than OneUptime's own reads.
level: medium
tags:
  - attack.discovery
  - attack.t1580
detection:
  selection:
    errorCode:
      - AccessDenied
      - UnauthorizedOperation
      - Client.UnauthorizedOperation
  filter_oneuptime:
    oneuptime.actor: oneuptime
  condition: selection and not filter_oneuptime
`,
    },

    {
      id: "c71e033b-45d0-44cb-8835-c05cb59c9a96",
      title: "AWS activity in a region the account never used",
      description:
        "Calls in an AWS region the account had no activity in for thirty days: attackers start miners and hide resources in regions nobody watches.",
      category: DetectionRuleLibraryCategory.Cloud,
      dataSource: "AWS CloudTrail",
      dataKind: DetectionRuleDataKind.AwsCloudTrail,
      evaluationIntervalInMinutes: 15,
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: AWS activity in a region the account never used
id: c71e033b-45d0-44cb-8835-c05cb59c9a96
description: The first calls in an AWS region of an account in thirty days.
level: medium
tags:
  - attack.stealth
  - attack.t1535
correlation:
  type: new_value
  rules:
    - cloudtrail_call
  group-by:
    - targetHost
  timespan: 30d
  condition:
    field: awsRegion
---
title: CloudTrail call
name: cloudtrail_call
detection:
  selection:
    productName: AWS CloudTrail
    statusName: Success
  condition: selection
`,
    },

    {
      id: "5dcbc2ba-eb97-4180-8bf3-38012dba4d45",
      title: "Service account key created in Google Cloud",
      description:
        "A key was made for a Google Cloud service account: a credential that works from anywhere until someone deletes it.",
      category: DetectionRuleLibraryCategory.Cloud,
      dataSource: "Google Cloud audit logs",
      dataKind: DetectionRuleDataKind.GoogleCloudAuditLogs,
      evaluationIntervalInMinutes: 5,
      groupByField: "principalUser",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Service account key created in Google Cloud
id: 5dcbc2ba-eb97-4180-8bf3-38012dba4d45
description: A key was created for a Google Cloud service account.
level: medium
tags:
  - attack.persistence
  - attack.t1098.001
detection:
  selection:
    protoPayload.methodName|endswith: CreateServiceAccountKey
    statusName: Success
  condition: selection
`,
    },
    {
      id: "7949172c-ca9f-4b76-9e55-1671bbf396d0",
      title: "Google Cloud audit logs re-routed or deleted",
      description:
        "A log sink was changed or deleted, an exclusion added or a log deleted in Google Cloud: audit logs may no longer reach where they are kept.",
      category: DetectionRuleLibraryCategory.Cloud,
      dataSource: "Google Cloud audit logs",
      dataKind: DetectionRuleDataKind.GoogleCloudAuditLogs,
      evaluationIntervalInMinutes: 5,
      groupByField: "principalUser",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Google Cloud audit logs re-routed or deleted
id: 7949172c-ca9f-4b76-9e55-1671bbf396d0
description: A log sink, an exclusion or a log was changed or deleted in Google Cloud.
level: high
tags:
  - attack.defense_impairment
  - attack.t1685
detection:
  selection:
    protoPayload.methodName|contains:
      - ConfigServiceV2.DeleteSink
      - ConfigServiceV2.UpdateSink
      - ConfigServiceV2.CreateExclusion
      - LoggingServiceV2.DeleteLog
  condition: selection
`,
    },
    {
      id: "35ab59f2-2747-45d8-afc1-071b81de4c98",
      title: "Role assignment created in Azure",
      description:
        "Someone was given a role on an Azure subscription, resource group or resource. Expected for new access; worth a second look any other time.",
      category: DetectionRuleLibraryCategory.Cloud,
      dataSource: "Azure Activity Log",
      dataKind: DetectionRuleDataKind.AzureActivityLog,
      evaluationIntervalInMinutes: 5,
      groupByField: "principalUser",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Role assignment created in Azure
id: 35ab59f2-2747-45d8-afc1-071b81de4c98
description: A role assignment was created in an Azure subscription.
level: medium
tags:
  - attack.privilege_escalation
  - attack.t1098.003
detection:
  selection:
    activityName|contains: roleAssignments/write
    statusName: Success
  condition: selection
`,
    },
    {
      id: "4e89bd36-5acc-453b-b4be-ce3980d532a5",
      title: "Azure diagnostic setting deleted",
      description:
        "A diagnostic setting was deleted in Azure: the logs it sent to your SIEM or storage stop arriving.",
      category: DetectionRuleLibraryCategory.Cloud,
      dataSource: "Azure Activity Log",
      dataKind: DetectionRuleDataKind.AzureActivityLog,
      evaluationIntervalInMinutes: 5,
      groupByField: "principalUser",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Azure diagnostic setting deleted
id: 4e89bd36-5acc-453b-b4be-ce3980d532a5
description: A diagnostic setting was deleted in Azure.
level: high
tags:
  - attack.defense_impairment
  - attack.t1685
detection:
  selection:
    activityName|contains: diagnosticSettings/delete
  condition: selection
`,
    },

    // Network
    {
      id: "3c85f9a3-095a-4f77-8035-6fb7158dd458",
      title: "Port scan",
      description:
        "One IP address reaching twenty or more different ports within five minutes: somebody mapping which services you run.",
      category: DetectionRuleLibraryCategory.Network,
      dataSource: "Network activity events (firewalls, flow logs, IDS)",
      dataKind: DetectionRuleDataKind.NetworkActivity,
      evaluationIntervalInMinutes: 5,
      groupByField: "principalIp",
      distinctCountField: "targetPort",
      matchCountThreshold: 20,
      sigmaRuleYaml: `title: Port scan
id: 3c85f9a3-095a-4f77-8035-6fb7158dd458
description: One IP address reaching many different ports.
level: medium
tags:
  - attack.discovery
  - attack.t1046
detection:
  selection:
    className: Network Activity
  condition: selection
`,
    },
    {
      id: "8f0fe4f6-c29a-4eb1-9426-73bb4ae1f3aa",
      title: "Network sweep",
      description:
        "One IP address reaching twenty-five or more different hosts within five minutes: somebody looking for machines to move to.",
      category: DetectionRuleLibraryCategory.Network,
      dataSource: "Network activity events (firewalls, flow logs, IDS)",
      dataKind: DetectionRuleDataKind.NetworkActivity,
      evaluationIntervalInMinutes: 5,
      groupByField: "principalIp",
      distinctCountField: "targetIp",
      matchCountThreshold: 25,
      sigmaRuleYaml: `title: Network sweep
id: 8f0fe4f6-c29a-4eb1-9426-73bb4ae1f3aa
description: One IP address reaching many different hosts.
level: medium
tags:
  - attack.discovery
  - attack.t1018
detection:
  selection:
    className: Network Activity
  condition: selection
`,
    },

    // Web
    {
      id: "cfdf6ad4-7138-4201-8a1c-6bf962335cee",
      title: "SQL injection attempts",
      description:
        "Three or more requests from one IP address within five minutes carrying SQL injection patterns.",
      category: DetectionRuleLibraryCategory.Web,
      dataSource: "HTTP or web server events",
      dataKind: DetectionRuleDataKind.WebRequests,
      evaluationIntervalInMinutes: 5,
      groupByField: "principalIp",
      matchCountThreshold: 3,
      sigmaRuleYaml: `title: SQL injection attempts
id: cfdf6ad4-7138-4201-8a1c-6bf962335cee
description: Requests carrying SQL injection patterns.
level: high
tags:
  - attack.initial_access
  - attack.t1190
detection:
  selection:
    targetResource|contains:
      - "' or '1'='1"
      - "' or 1=1"
      - '%27%20or%201%3D1'
      - 'union select'
      - 'union all select'
      - 'union%20select'
      - 'sleep('
      - 'benchmark('
      - 'information_schema'
  condition: selection
`,
    },
    {
      id: "68d61e5d-79d2-4f41-8c1b-c017f6d0bd52",
      title: "Path traversal attempts",
      description:
        "Three or more requests from one IP address within five minutes trying to climb out of the web root with ../ sequences.",
      category: DetectionRuleLibraryCategory.Web,
      dataSource: "HTTP or web server events",
      dataKind: DetectionRuleDataKind.WebRequests,
      evaluationIntervalInMinutes: 5,
      groupByField: "principalIp",
      matchCountThreshold: 3,
      sigmaRuleYaml: `title: Path traversal attempts
id: 68d61e5d-79d2-4f41-8c1b-c017f6d0bd52
description: Requests trying to read files outside the web root.
level: medium
tags:
  - attack.initial_access
  - attack.t1190
detection:
  selection:
    targetResource|contains:
      - '../../'
      - '..%2f'
      - '..%2F'
      - '%2e%2e%2f'
      - '%2E%2E%2F'
      - '/etc/passwd'
  condition: selection
`,
    },
    {
      id: "866b7566-304e-442b-b1ad-ca08264af493",
      title: "Log4Shell exploit attempt",
      description:
        "A request or log line carrying a JNDI lookup, the Log4Shell (CVE-2021-44228) exploit string.",
      category: DetectionRuleLibraryCategory.Web,
      dataSource: "HTTP, web server or application events",
      dataKind: DetectionRuleDataKind.WebRequests,
      evaluationIntervalInMinutes: 5,
      groupByField: "principalIp",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Log4Shell exploit attempt
id: 866b7566-304e-442b-b1ad-ca08264af493
description: A request carrying a JNDI lookup string.
level: high
tags:
  - attack.initial_access
  - attack.t1190
detection:
  selection_resource:
    targetResource|contains: '\${jndi:'
  selection_message:
    message|contains: '\${jndi:'
  condition: 1 of selection_*
`,
    },
    /*
     * A scanner's first move (#10745): asking for the files that leak
     * secrets when a server serves them by mistake, and for the admin
     * pages of apps it might run. Only a request the site refused or does
     * not have is one (WebAttackKind.SensitiveFile, SensitiveFileProbe), so
     * a page the site serves - a WordPress site's own /wp-admin - never
     * counts, and it takes three different paths, each counted once
     * however it is spelled (web.sensitive_file.path), so a mistyped URL
     * asked for again and again never fires it. The Scanners policy acts
     * on it.
     */
    {
      id: "37aac329-ce8b-4ced-9255-4ae49d564451",
      title: "Scanning for sensitive files",
      description:
        "Requests from one IP address for three or more different well-known sensitive files or admin pages, such as /.env, /.git/config and /wp-admin, that your site refused or does not have, within five minutes: a scanner looking for secrets left on the server. A page your site serves never counts.",
      category: DetectionRuleLibraryCategory.Web,
      dataSource: "HTTP or web server events",
      dataKind: DetectionRuleDataKind.WebRequests,
      evaluationIntervalInMinutes: 5,
      groupByField: "principalIp",
      distinctCountField: "web.sensitive_file.path",
      matchCountThreshold: 3,
      sigmaRuleYaml: `title: Scanning for sensitive files
id: 37aac329-ce8b-4ced-9255-4ae49d564451
description: Requests for well-known sensitive files and admin pages that the site refused or does not have.
level: medium
tags:
  - attack.reconnaissance
  - attack.t1595.003
detection:
  selection:
    web.attack.kind: sensitive-file
  condition: selection
`,
    },
    /*
     * Not a scan but a leak (#10912): a file that holds secrets - /.env,
     * /.git/config, /.aws/credentials - that the site answered with the
     * file itself, so whoever asked holds its passwords, keys and tokens
     * now. A single-page app answers every path with its own page and a
     * 200, so a 200 alone is never one: only a request whose answer was
     * the file is (web.sensitive_file.answer: file) - its type says it is
     * no web page, or its size is no page the site answers other paths
     * with, on a site that refuses what it does not have
     * (SensitiveFileProbe, SensitiveFileAnswers). One is enough, and it
     * is Critical, as injected SQL that ran is: the case it opens says to
     * take the file down and rotate what it holds. An admin page a site
     * serves - WordPress's, phpMyAdmin - is never one.
     */
    {
      id: "fe1afb71-1434-444c-8091-baa8f5b83d1f",
      title: "Sensitive file served",
      description:
        "Your site answered a request for a well-known file that holds secrets, such as /.env, /.git/config or /.aws/credentials, with the file itself, not with its own page for a path it does not have: whoever asked holds the passwords, keys and tokens in it now.",
      category: DetectionRuleLibraryCategory.Web,
      dataSource: "HTTP or web server events",
      dataKind: DetectionRuleDataKind.WebRequests,
      evaluationIntervalInMinutes: 5,
      groupByField: "principalIp",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Sensitive file served
id: fe1afb71-1434-444c-8091-baa8f5b83d1f
description: A request for a well-known file that holds secrets that the site answered with the file itself.
level: critical
tags:
  - attack.credential_access
  - attack.t1552.001
detection:
  selection:
    web.attack.kind: sensitive-file
    web.sensitive_file.answer: file
  condition: selection
`,
    },

    /*
     * What happened next, as the request's trace showed it
     * (Types/SecurityEvent/SecurityEventRequestOutcome): the attempts above
     * say somebody tried; these say it worked.
     */
    {
      id: "a1218db8-8e28-4afb-ae8e-ed4f0aef7595",
      title: "Injected SQL reached the database",
      description:
        "A request carrying SQL injection reached the database: a query it made holds the payload, or it waited as long as its SQL asked the database to sleep.",
      category: DetectionRuleLibraryCategory.Web,
      dataSource: "Web requests followed into their traces",
      dataKind: DetectionRuleDataKind.WebRequests,
      evaluationIntervalInMinutes: 5,
      groupByField: "principalIp",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Injected SQL reached the database
id: a1218db8-8e28-4afb-ae8e-ed4f0aef7595
description: A request whose injected SQL ran in a query the app made.
level: critical
tags:
  - attack.initial_access
  - attack.t1190
detection:
  selection:
    requestOutcome: 'Reached Database'
  condition: selection
`,
    },
    {
      id: "47d32cc6-462c-44f9-8bcb-b99d7b083860",
      title: "Attack request broke the app",
      description:
        "A request carrying an attack made the app fail: it answered with a server error, or threw an exception. The payload reached code that did not expect it.",
      category: DetectionRuleLibraryCategory.Web,
      dataSource: "Web requests followed into their traces",
      dataKind: DetectionRuleDataKind.WebRequests,
      evaluationIntervalInMinutes: 5,
      groupByField: "principalIp",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Attack request broke the app
id: 47d32cc6-462c-44f9-8bcb-b99d7b083860
description: A request carrying an attack string that errored in the app.
level: high
tags:
  - attack.initial_access
  - attack.t1190
detection:
  selection:
    className: 'HTTP Activity'
    requestOutcome: 'Errored'
  condition: selection
`,
    },

    /*
     * What Cloudflare's firewall did at the edge (its connection, read as
     * HTTP Activity with OneUptime's edge action, EdgeAction), beside what
     * the app's own logs and traces show reached it.
     */
    {
      id: "00146e5e-0b2d-4e09-ad97-91f6f54715fc",
      title: "Many Cloudflare managed rule hits from one address",
      description:
        "Twenty or more requests from one IP address within ten minutes that Cloudflare's WAF managed rules matched, blocked or not: a scanner working through your site, or an exploit being tried until it works.",
      category: DetectionRuleLibraryCategory.Web,
      dataSource: "Cloudflare firewall events",
      dataKind: DetectionRuleDataKind.Cloudflare,
      evaluationIntervalInMinutes: 10,
      groupByField: "principalIp",
      matchCountThreshold: 20,
      sigmaRuleYaml: `title: Many Cloudflare managed rule hits from one address
id: 00146e5e-0b2d-4e09-ad97-91f6f54715fc
description: Cloudflare's WAF managed rules matched many requests from one address.
level: medium
tags:
  - attack.initial_access
  - attack.t1190
  - attack.reconnaissance
  - attack.t1595.002
detection:
  selection:
    productName: 'Cloudflare WAF'
    cloudflare.source:
      - firewallManaged
      - waf
  condition: selection
`,
    },
    {
      id: "38bf7cff-c78b-4958-a56d-e75628ff87b2",
      title: "An address passed a Cloudflare challenge, then sent attacks",
      description:
        "An IP address passed a Cloudflare challenge and, within thirty minutes, sent a request carrying an attack or one Cloudflare's managed rules matched: a person, or a bot that solves challenges, behind the attack.",
      category: DetectionRuleLibraryCategory.Web,
      dataSource: "Cloudflare firewall events and web requests",
      dataKind: DetectionRuleDataKind.Cloudflare,
      evaluationIntervalInMinutes: 5,
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: An address passed a Cloudflare challenge, then sent attacks
id: 38bf7cff-c78b-4958-a56d-e75628ff87b2
description: An address passed a Cloudflare challenge, then sent requests carrying attacks.
level: high
tags:
  - attack.initial_access
  - attack.t1190
correlation:
  type: temporal_ordered
  rules:
    - cloudflare_challenge_passed
    - attack_request_after_challenge
  group-by:
    - principalIp
  timespan: 30m
---
title: Passed a Cloudflare challenge
name: cloudflare_challenge_passed
detection:
  selection:
    productName: 'Cloudflare WAF'
    oneuptime.edge.action: passed-challenge
  condition: selection
---
title: A request carrying an attack
name: attack_request_after_challenge
detection:
  selection_attack:
    className: 'HTTP Activity'
    web.attack.kind:
      - sql-injection
      - path-traversal
      - log4shell
  selection_managed_rule:
    productName: 'Cloudflare WAF'
    cloudflare.source:
      - firewallManaged
      - waf
  condition: 1 of selection_*
`,
    },
    {
      id: "237b4117-52ca-42e3-85e8-cbcc518ccbae",
      title: "An attack Cloudflare let through reached your app",
      description:
        "Cloudflare logged an attack from an IP address, or a rule of yours let one through, and within fifteen minutes your app's own logs or traces show a request from that address reached the app.",
      category: DetectionRuleLibraryCategory.Web,
      dataSource:
        "Cloudflare firewall events and web requests followed into their traces",
      dataKind: DetectionRuleDataKind.Cloudflare,
      evaluationIntervalInMinutes: 5,
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: An attack Cloudflare let through reached your app
id: 237b4117-52ca-42e3-85e8-cbcc518ccbae
description: Cloudflare logged or let through attack requests from an address, and the app's own logs or traces show requests from it reached the app.
level: high
tags:
  - attack.initial_access
  - attack.t1190
correlation:
  type: temporal
  rules:
    - cloudflare_let_attack_through
    - request_reached_app
  group-by:
    - principalIp
  timespan: 15m
---
title: Cloudflare logged or let through an attack
name: cloudflare_let_attack_through
detection:
  selection:
    productName: 'Cloudflare WAF'
    oneuptime.edge.action:
      - logged
      - let-through
  condition: selection
---
title: A request reached the app
name: request_reached_app
detection:
  selection:
    className: 'HTTP Activity'
    requestOutcome:
      - 'Reached App'
      - 'Errored'
      - 'Reached Database'
  filter_edge:
    productName: 'Cloudflare WAF'
  condition: selection and not filter_edge
`,
    },

    // Kubernetes
    {
      id: "1ce3af71-a3d5-409a-b477-34e4a734aa83",
      title: "Shell opened in a pod",
      description:
        "Somebody ran kubectl exec into a running pod. Fine during an outage; worth knowing about any other time.",
      category: DetectionRuleLibraryCategory.Kubernetes,
      dataSource: "Kubernetes audit logs",
      dataKind: DetectionRuleDataKind.KubernetesAuditLogs,
      evaluationIntervalInMinutes: 5,
      groupByField: "user.username",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Shell opened in a pod
id: 1ce3af71-a3d5-409a-b477-34e4a734aa83
description: kubectl exec was run against a pod.
level: medium
tags:
  - attack.execution
  - attack.t1609
detection:
  selection:
    objectRef.resource: pods
    objectRef.subresource: exec
    verb: create
  condition: selection
`,
    },
    {
      id: "44e60520-facd-443a-bf1f-8c741819be91",
      title: "Privileged pod created",
      description:
        "A pod was created with a privileged container, which can take over the node it runs on.",
      category: DetectionRuleLibraryCategory.Kubernetes,
      dataSource: "Kubernetes audit logs",
      dataKind: DetectionRuleDataKind.KubernetesAuditLogs,
      evaluationIntervalInMinutes: 5,
      groupByField: "user.username",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Privileged pod created
id: 44e60520-facd-443a-bf1f-8c741819be91
description: A pod was created with a privileged container.
level: high
tags:
  - attack.privilege_escalation
  - attack.execution
  - attack.t1610
  - attack.t1611
detection:
  selection:
    objectRef.resource: pods
    verb: create
    requestObject.spec.containers.0.securityContext.privileged: 'true'
  condition: selection
`,
    },
    {
      id: "f18675fc-8708-44ff-9393-13e9c15250c0",
      title: "Cluster-admin granted",
      description:
        "A ClusterRoleBinding to cluster-admin was created: full control of the cluster for whoever it names.",
      category: DetectionRuleLibraryCategory.Kubernetes,
      dataSource: "Kubernetes audit logs",
      dataKind: DetectionRuleDataKind.KubernetesAuditLogs,
      evaluationIntervalInMinutes: 5,
      groupByField: "user.username",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Cluster-admin granted
id: f18675fc-8708-44ff-9393-13e9c15250c0
description: A ClusterRoleBinding to cluster-admin was created.
level: high
tags:
  - attack.privilege_escalation
  - attack.persistence
  - attack.t1098.006
detection:
  selection:
    objectRef.resource: clusterrolebindings
    verb: create
    requestObject.roleRef.name: cluster-admin
  condition: selection
`,
    },
    {
      id: "861ed734-f8ec-46da-a0f8-cadeb0e1c750",
      title: "First shell in a namespace by a user",
      description:
        "Somebody ran kubectl exec into a pod in a namespace where they had not opened a shell in thirty days.",
      category: DetectionRuleLibraryCategory.Kubernetes,
      dataSource: "Kubernetes audit logs",
      dataKind: DetectionRuleDataKind.KubernetesAuditLogs,
      evaluationIntervalInMinutes: 15,
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: First shell in a namespace by a user
id: 861ed734-f8ec-46da-a0f8-cadeb0e1c750
description: The first kubectl exec of a user in a namespace in thirty days.
level: medium
tags:
  - attack.execution
  - attack.t1609
correlation:
  type: new_value
  rules:
    - pod_shell
  group-by:
    - user.username
  timespan: 30d
  condition:
    field: objectRef.namespace
---
title: Shell opened in a pod
name: pod_shell
detection:
  selection:
    objectRef.resource: pods
    objectRef.subresource: exec
    verb: create
  condition: selection
`,
    },

    /*
     * OpenStack's audit trail (OpenStackAuditLogParser), as a project's logs bring it in.
     * Each rule reads what that parser keeps, and it keeps an allowlist.
     *
     * A rule that counts per address counts per principalIp (#10773), never
     * the parser's own openstack.audit.initiator_address: the log scan names
     * the address behind a Hash rule's token in principalIp (AddressVault),
     * while the parser's attribute holds real addresses only, on purpose -
     * so a sign-in whose address a Hash rule hid counts toward its real
     * address, and one a Redact or Mask rule hid toward none, never toward
     * one "[REDACTED]" every hidden sign-in shares (#10415).
     */
    {
      id: "6e7a4f92-2d3b-4b31-9a55-1f0c8e7d4a10",
      title: "OpenStack failed logins burst",
      description:
        "Ten or more failed sign-ins to Keystone from one address within five minutes: someone guessing passwords, or something using a password that has changed.",
      category: DetectionRuleLibraryCategory.Cloud,
      dataSource: "OpenStack audit trail",
      dataKind: DetectionRuleDataKind.OpenStackAuditTrail,
      evaluationIntervalInMinutes: 5,
      groupByField: "principalIp",
      matchCountThreshold: 10,
      sigmaRuleYaml: `title: OpenStack failed logins burst
id: 6e7a4f92-2d3b-4b31-9a55-1f0c8e7d4a10
description: Many failed Keystone sign-ins from one address in a short time.
level: medium
tags:
  - attack.credential_access
  - attack.t1110
detection:
  selection:
    openstack.audit.event_type: identity.authenticate
    openstack.audit.outcome: failure
  condition: selection
`,
    },
    {
      id: "b1d2c8a4-4e0f-4a1c-8f43-73a6d5e2c901",
      title: "OpenStack role granted on a protected project",
      description:
        "A role was granted on the project that administers the cloud, or the one its services run as. Add your own protected projects to the rule's list.",
      category: DetectionRuleLibraryCategory.Cloud,
      dataSource: "OpenStack audit trail",
      dataKind: DetectionRuleDataKind.OpenStackAuditTrail,
      evaluationIntervalInMinutes: 5,
      groupByField: "targetResource",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: OpenStack role granted on a protected project
id: b1d2c8a4-4e0f-4a1c-8f43-73a6d5e2c901
description: A role was granted on a project that holds the cloud's own administration.
level: high
tags:
  - attack.privilege_escalation
  - attack.persistence
  - attack.t1098
detection:
  selection:
    openstack.audit.event_type: identity.role_assignment.created
    openstack.audit.project_name:
      - admin
      - service
  condition: selection
`,
    },
    {
      id: "c94e1b77-8a26-4d57-b2f1-0ea3f6d81c22",
      title: "OpenStack admin credential used from a new address",
      description:
        "The admin account was used from an address it had not used in thirty days: a sign-in, a change or a call through the audit filter. If it is not someone you know, its password is somewhere it should not be. Add your other administrators to the rule's list.",
      category: DetectionRuleLibraryCategory.Cloud,
      dataSource: "OpenStack audit trail",
      dataKind: DetectionRuleDataKind.OpenStackAuditTrail,
      evaluationIntervalInMinutes: 15,
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: OpenStack admin credential used from a new address
id: c94e1b77-8a26-4d57-b2f1-0ea3f6d81c22
description: The first use of the admin account from an address in thirty days.
level: high
tags:
  - attack.initial_access
  - attack.t1078
correlation:
  type: new_value
  rules:
    - openstack_admin_used
  group-by:
    - principalUser
  timespan: 30d
  condition:
    field: principalIp
---
title: OpenStack admin account used
name: openstack_admin_used
detection:
  selection:
    openstack.audit.outcome: success
    openstack.audit.initiator_name:
      - admin
  condition: selection
`,
    },
    {
      id: "0a5d3e68-71f2-4c8b-a9d4-6b2f1e0c7d35",
      title: "OpenStack application credential created",
      description:
        "Someone made an application credential. Keystone's notification reads the same for one that is unrestricted, the kind that can make more of itself, so this fires on each of them, and openstack application credential show says which it was.",
      category: DetectionRuleLibraryCategory.Cloud,
      dataSource: "OpenStack audit trail",
      dataKind: DetectionRuleDataKind.OpenStackAuditTrail,
      evaluationIntervalInMinutes: 5,
      groupByField: "principalUser",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: OpenStack application credential created
id: 0a5d3e68-71f2-4c8b-a9d4-6b2f1e0c7d35
description: A Keystone application credential was created.
level: medium
tags:
  - attack.persistence
  - attack.t1098.001
detection:
  selection:
    openstack.audit.event_type: identity.application_credential.created
  condition: selection
`,
    },
    {
      id: "f7b2e94c-3a68-4e1d-b05f-92c7d1a4e680",
      title: "OpenStack security group opened to the world",
      description:
        "A security group rule lets anyone on the internet reach a sensitive port: SSH, RDP, a database or a cache. Every instance in that group is now open on it.",
      category: DetectionRuleLibraryCategory.Cloud,
      dataSource: "OpenStack audit trail",
      dataKind: DetectionRuleDataKind.OpenStackAuditTrail,
      evaluationIntervalInMinutes: 5,
      groupByField: "targetResource",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: OpenStack security group opened to the world
id: f7b2e94c-3a68-4e1d-b05f-92c7d1a4e680
description: A security group rule opened a sensitive port to any address.
level: high
tags:
  - attack.defense_evasion
  - attack.t1562.007
detection:
  selection:
    openstack.audit.signal: security-group-open-sensitive
  condition: selection
`,
    },
    {
      id: "2d8c6f13-9be4-47a0-8c1d-e5f30a7b9246",
      title: "OpenStack public image published",
      description:
        "An image is public that was not seen public in the last thirty days, so every project in the cloud can boot from it. A public image holds whatever its owner left in it, and everyone trusts what it runs. An edit to an image already known to be public stays quiet, because Glance says what an image is and not what it was.",
      category: DetectionRuleLibraryCategory.Cloud,
      dataSource: "OpenStack audit trail",
      dataKind: DetectionRuleDataKind.OpenStackAuditTrail,
      evaluationIntervalInMinutes: 15,
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: OpenStack public image published
id: 2d8c6f13-9be4-47a0-8c1d-e5f30a7b9246
description: The first time in thirty days a Glance image is seen public.
level: medium
tags:
  - attack.resource_development
  - attack.t1608
correlation:
  type: new_value
  rules:
    - openstack_image_public
  group-by:
    - targetHost
  timespan: 30d
  condition:
    field: openstack.audit.target_id
---
title: OpenStack image is public
name: openstack_image_public
detection:
  selection:
    openstack.audit.signal: image-public
  condition: selection
`,
    },

    /*
     * Your OneUptime data (SecurityTelemetrySource): the rest of what the
     * project already sends OneUptime - traces, network flows, the audit
     * log, session replays. Each source names what it found in the event's
     * oneuptime.signal (SecurityTelemetrySignal), which these read.
     */

    // Web, from traces
    {
      id: "a3d31a45-a620-48d2-895e-84b44f834b65",
      title: "Server-side request forgery toward cloud metadata",
      description:
        "A request that names a cloud metadata address (169.254.169.254 and the like) in its URL: somebody trying to make your server fetch its own cloud credentials.",
      category: DetectionRuleLibraryCategory.Web,
      dataSource: "OneUptime traces",
      dataKind: DetectionRuleDataKind.OneUptimeTraces,
      evaluationIntervalInMinutes: 5,
      groupByField: "principalIp",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Server-side request forgery toward cloud metadata
id: a3d31a45-a620-48d2-895e-84b44f834b65
description: A request that names a cloud metadata address in its URL.
level: high
tags:
  - attack.initial_access
  - attack.t1190
  - attack.credential_access
  - attack.t1552
detection:
  selection:
    oneuptime.signal: ssrf
  condition: selection
`,
    },
    {
      id: "48612a6d-c4b3-4ffb-a5da-0bc4e1e8a45b",
      title: "Prompt injection attempt",
      description:
        "A prompt to one of your LLM features that tries to override its instructions or pull out its system prompt.",
      category: DetectionRuleLibraryCategory.Web,
      dataSource: "OneUptime traces",
      dataKind: DetectionRuleDataKind.OneUptimeTraces,
      evaluationIntervalInMinutes: 5,
      groupByField: "principalUser",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Prompt injection attempt
id: 48612a6d-c4b3-4ffb-a5da-0bc4e1e8a45b
description: A prompt that tries to override an LLM's instructions.
level: medium
tags:
  - attack.initial_access
  - attack.t1190
detection:
  selection:
    oneuptime.signal: prompt-injection
  condition: selection
`,
    },

    // Network, from network flows
    {
      id: "c3a5a3a9-2f46-418f-b9e5-cea6f11fd2ff",
      title: "Port scan seen in network flows",
      description:
        "One address reaching twenty-five or more service ports of one host within five minutes, as your network devices' flows show it.",
      category: DetectionRuleLibraryCategory.Network,
      dataSource: "OneUptime network flows",
      dataKind: DetectionRuleDataKind.NetworkFlows,
      evaluationIntervalInMinutes: 5,
      groupByField: "principalIp",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Port scan seen in network flows
id: c3a5a3a9-2f46-418f-b9e5-cea6f11fd2ff
description: One address reaching many service ports of one host.
level: medium
tags:
  - attack.discovery
  - attack.t1046
detection:
  selection:
    oneuptime.signal: port-scan
  condition: selection
`,
    },
    {
      id: "ed597f63-c407-4b6e-81ff-674b917b7dbe",
      title: "Network sweep seen in network flows",
      description:
        "One address reaching the same service port on thirty or more hosts within five minutes: somebody looking for machines to move to.",
      category: DetectionRuleLibraryCategory.Network,
      dataSource: "OneUptime network flows",
      dataKind: DetectionRuleDataKind.NetworkFlows,
      evaluationIntervalInMinutes: 5,
      groupByField: "principalIp",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Network sweep seen in network flows
id: ed597f63-c407-4b6e-81ff-674b917b7dbe
description: One address reaching one service port on many hosts.
level: medium
tags:
  - attack.discovery
  - attack.t1018
detection:
  selection:
    oneuptime.signal: network-sweep
  condition: selection
`,
    },
    {
      id: "b608ce0e-3d76-46c8-bcc2-1726de3fb3f3",
      title: "Large transfer out of your network",
      description:
        "A private address sending a gigabyte or more to one public address within five minutes. Backups do this too; anything else is worth a look.",
      category: DetectionRuleLibraryCategory.Network,
      dataSource: "OneUptime network flows",
      dataKind: DetectionRuleDataKind.NetworkFlows,
      evaluationIntervalInMinutes: 5,
      groupByField: "principalIp",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Large transfer out of your network
id: b608ce0e-3d76-46c8-bcc2-1726de3fb3f3
description: A private address sending a lot of data to one public address.
level: medium
tags:
  - attack.exfiltration
  - attack.t1048
detection:
  selection:
    oneuptime.signal: large-outbound-transfer
  condition: selection
`,
    },
    {
      id: "0b89c3b4-d695-45e3-b4cb-27693cb77ae7",
      title: "Packet capture downloaded from OneUptime",
      description:
        "Somebody downloaded a packet capture: a copy of your network traffic left OneUptime.",
      category: DetectionRuleLibraryCategory.Network,
      dataSource: "OneUptime audit log",
      dataKind: DetectionRuleDataKind.OneUptimeAuditLog,
      evaluationIntervalInMinutes: 15,
      groupByField: "principalUser",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Packet capture downloaded from OneUptime
id: 0b89c3b4-d695-45e3-b4cb-27693cb77ae7
description: A packet capture was downloaded.
level: low
tags:
  - attack.collection
  - attack.t1040
detection:
  selection:
    oneuptime.signal: packet-capture-downloaded
  condition: selection
`,
    },

    // Identity, from OneUptime's own audit log and session replays
    {
      id: "0720ff0e-f7af-4adb-8e61-1ded25079a39",
      title: "New API key or MCP client in OneUptime",
      description:
        "Somebody created an API key or gave an MCP client access to the project: a new way in that does not sign in.",
      category: DetectionRuleLibraryCategory.Identity,
      dataSource: "OneUptime audit log",
      dataKind: DetectionRuleDataKind.OneUptimeAuditLog,
      evaluationIntervalInMinutes: 15,
      groupByField: "principalUser",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: New API key or MCP client in OneUptime
id: 0720ff0e-f7af-4adb-8e61-1ded25079a39
description: An API key created, or an MCP client given access.
level: low
tags:
  - attack.persistence
  - attack.t1098
detection:
  selection:
    oneuptime.signal:
      - api-key-created
      - mcp-client-authorized
  condition: selection
`,
    },
    {
      id: "976f75a0-9773-4be7-9b69-94b0262614a1",
      title: "Roles changed in OneUptime",
      description:
        "A custom role was created or changed, or given to an API key or a team: who may do what in the project changed.",
      category: DetectionRuleLibraryCategory.Identity,
      dataSource: "OneUptime audit log",
      dataKind: DetectionRuleDataKind.OneUptimeAuditLog,
      evaluationIntervalInMinutes: 15,
      groupByField: "principalUser",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Roles changed in OneUptime
id: 976f75a0-9773-4be7-9b69-94b0262614a1
description: A custom role created, changed, or given to an API key or a team.
level: medium
tags:
  - attack.privilege_escalation
  - attack.t1098
detection:
  selection:
    oneuptime.signal: role-changed
    activityName: Assign Privileges
  condition: selection
`,
    },
    {
      id: "51a51214-ca6e-43bc-b9ba-abf06cf4a135",
      title: "Many records deleted at once in OneUptime",
      description:
        "One person, API key or workflow deleted twenty-five or more records within five minutes: a mistake worth catching, a workflow gone wrong, or somebody destroying what they found.",
      category: DetectionRuleLibraryCategory.Identity,
      dataSource: "OneUptime audit log",
      dataKind: DetectionRuleDataKind.OneUptimeAuditLog,
      evaluationIntervalInMinutes: 5,
      groupByField: "principalUser",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Many records deleted at once in OneUptime
id: 51a51214-ca6e-43bc-b9ba-abf06cf4a135
description: One actor deleting many records in a few minutes.
level: high
tags:
  - attack.impact
  - attack.t1485
detection:
  selection:
    oneuptime.signal: mass-delete
  condition: selection
`,
    },
    {
      id: "d281b129-d12e-44e7-9b5b-957029e9a5a8",
      title: "Security controls changed in OneUptime",
      description:
        "A protected entity, an audit log export or a security playbook was changed or removed: the first thing somebody covering their tracks touches.",
      category: DetectionRuleLibraryCategory.Identity,
      dataSource: "OneUptime audit log",
      dataKind: DetectionRuleDataKind.OneUptimeAuditLog,
      evaluationIntervalInMinutes: 15,
      groupByField: "principalUser",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Security controls changed in OneUptime
id: d281b129-d12e-44e7-9b5b-957029e9a5a8
description: A protected entity, an audit log export or a security playbook changed or removed.
level: medium
tags:
  - attack.defense_impairment
  - attack.t1685
detection:
  selection:
    oneuptime.signal: security-control-changed
  condition: selection
`,
    },
    {
      id: "2d9c0872-c111-4db5-8651-33621280dcff",
      title: "Signed-in user in two countries within an hour",
      description:
        "One user of your app used it from two countries less than an hour apart, as session replays show: somebody else has their session or their password.",
      category: DetectionRuleLibraryCategory.Identity,
      dataSource: "OneUptime session replays",
      dataKind: DetectionRuleDataKind.SessionReplays,
      evaluationIntervalInMinutes: 15,
      groupByField: "rum.identified_user_key",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Signed-in user in two countries within an hour
id: 2d9c0872-c111-4db5-8651-33621280dcff
description: One identified user's sessions from two countries less than an hour apart.
level: medium
tags:
  - attack.initial_access
  - attack.t1078
detection:
  selection:
    oneuptime.signal: user-in-two-countries
  condition: selection
`,
    },

    /*
     * Data security: a change to a bucket or database Data Security found
     * Confidential or Restricted data in, as it writes one into Security
     * Events (Server/Utils/DataSecurity/DataSecurityChangeSignals) - the
     * cloud's own operation, under oneuptime.cloud.operation, and the
     * store under oneuptime.data_store.*. Each groups on the store, so its
     * case is the store's, and the store's risk and criticality count.
     * Only a change that went through counts: a refused one opened nothing.
     */
    /*
     * A public access block taken off reads as CloudTrail records it,
     * DeleteBucketPublicAccessBlock: S3's API name, DeletePublicAccessBlock,
     * never reached a change event, and the rule never fired on it. Earlier
     * copies get the fix through DETECTION_RULE_LIBRARY_UPGRADES.
     */
    {
      id: "7c8121cd-87ff-4e1c-bd5e-b1c3ab130737",
      title: "A sensitive bucket was made public",
      description:
        "The policy or ACL of a bucket Data Security found sensitive data in was changed, or its public access block removed: the changes that open a bucket to the internet.",
      category: DetectionRuleLibraryCategory.DataSecurity,
      dataSource: "AWS changes to the stores Data Security finds sensitive",
      dataKind: DetectionRuleDataKind.DataSecurity,
      evaluationIntervalInMinutes: 5,
      groupByField: "oneuptime.data_store.entity",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: A sensitive bucket was made public
id: 7c8121cd-87ff-4e1c-bd5e-b1c3ab130737
description: The policy or ACL of a bucket that holds sensitive data changed, or its public access block was removed.
level: high
tags:
  - attack.collection
  - attack.t1530
detection:
  selection:
    oneuptime.signal: data-security.store-change
    oneuptime.cloud.operation:
      - s3:PutBucketPolicy
      - s3:PutBucketAcl
      - s3:DeleteBucketPublicAccessBlock
    statusName: Success
  condition: selection
`,
    },
    {
      id: "281a4d7b-8fe9-4b78-b847-33b464cabe01",
      title: "A snapshot of a sensitive database was shared",
      description:
        "Who may restore a snapshot of a database Data Security found sensitive data in was changed, or the snapshot was copied: a whole copy of the data, on its way to another account.",
      category: DetectionRuleLibraryCategory.DataSecurity,
      dataSource: "AWS changes to the stores Data Security finds sensitive",
      dataKind: DetectionRuleDataKind.DataSecurity,
      evaluationIntervalInMinutes: 5,
      groupByField: "oneuptime.data_store.entity",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: A snapshot of a sensitive database was shared
id: 281a4d7b-8fe9-4b78-b847-33b464cabe01
description: A snapshot of a database that holds sensitive data was shared or copied.
level: high
tags:
  - attack.exfiltration
  - attack.t1537
detection:
  selection:
    oneuptime.signal: data-security.store-change
    oneuptime.cloud.operation:
      - rds:ModifyDBSnapshotAttribute
      - rds:ModifyDBClusterSnapshotAttribute
      - rds:CopyDBSnapshot
    statusName: Success
  condition: selection
`,
    },
    {
      id: "f2dd0b9c-be85-4199-aa1a-ef64a520f887",
      title: "Protection was removed from a sensitive store",
      description:
        "A store Data Security found sensitive data in had its encryption removed, or its versioning or access logging turned off: its data is easier to read, destroy or take without a trace.",
      category: DetectionRuleLibraryCategory.DataSecurity,
      dataSource: "AWS changes to the stores Data Security finds sensitive",
      dataKind: DetectionRuleDataKind.DataSecurity,
      evaluationIntervalInMinutes: 5,
      groupByField: "oneuptime.data_store.entity",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: Protection was removed from a sensitive store
id: f2dd0b9c-be85-4199-aa1a-ef64a520f887
description: A store that holds sensitive data lost its encryption, its versioning or its access logging.
level: medium
tags:
  - attack.defense_impairment
  - attack.t1600
  - attack.t1685
  - attack.impact
  - attack.t1490
detection:
  selection:
    oneuptime.signal: data-security.store-change
    oneuptime.cloud.operation:
      - s3:DeleteBucketEncryption
      - s3:PutBucketVersioning
      - s3:PutBucketLogging
    oneuptime.data_store.protection_removed:
      - encryption
      - versioning
      - access-logging
    statusName: Success
  condition: selection
`,
    },
    {
      id: "6a40541c-7d7f-4463-af86-8efdf6c9be9c",
      title: "A sensitive database was exported",
      description:
        "A snapshot of a database Data Security found sensitive data in was exported to an S3 bucket, where it can be read without the database.",
      category: DetectionRuleLibraryCategory.DataSecurity,
      dataSource: "AWS changes to the stores Data Security finds sensitive",
      dataKind: DetectionRuleDataKind.DataSecurity,
      evaluationIntervalInMinutes: 5,
      groupByField: "oneuptime.data_store.entity",
      matchCountThreshold: 1,
      sigmaRuleYaml: `title: A sensitive database was exported
id: 6a40541c-7d7f-4463-af86-8efdf6c9be9c
description: A database that holds sensitive data was exported to a bucket.
level: high
tags:
  - attack.exfiltration
  - attack.t1537
detection:
  selection:
    oneuptime.signal: data-security.store-change
    oneuptime.cloud.operation: rds:StartExportTask
    statusName: Success
  condition: selection
`,
    },
  ];

export function getDetectionRuleLibraryEntry(
  id: string,
): DetectionRuleLibraryEntry | undefined {
  return DETECTION_RULE_LIBRARY.find(
    (entry: DetectionRuleLibraryEntry): boolean => {
      return entry.id === id;
    },
  );
}

/*
 * The rules a project turns on first, in one click (Security Events >
 * Overview, the Rule Library's "Turn on recommended rules"): the ones that
 * find something in data most projects already have or can send in
 * minutes - sign-in failures from any source, and what "Your logs" reads
 * (SecurityLogFormat): sudo commands on Linux hosts, attacks on web
 * servers, Kubernetes audit logs and AWS CloudTrail. A rule only reads its
 * own kind of event, so one whose kind never arrives costs one quick query
 * per run and never fires.
 *
 * The rules that need one product's events (Okta, an EDR, a firewall) wait
 * in the library until that product is connected.
 */
export const RECOMMENDED_DETECTION_RULE_IDS: ReadonlyArray<string> = [
  // Identity, from any source of sign-ins (SSH and sudo included).
  "acf2a37e-301a-46de-87c7-d4343f3a8445",
  "c6b500e1-8b3c-4be3-b303-ef90a0355345",
  "e16d3ff9-32d3-4180-b4fc-c3c2fd4ca835",
  // A sequence: failed sign-ins from one address, then one that worked.
  "1e112332-583d-4fd9-b688-9b5d715d5896",
  // Linux commands, from sudo or an EDR.
  "aee4cdc7-f786-4023-a636-135397c6ff49",
  "deeb8c3e-02d1-465e-bc88-83b49be848b5",
  "738efe94-2259-4435-b346-f52c488409a0",
  "bbfee430-70b5-4d88-83aa-ef34aca8a8aa",
  // AWS CloudTrail.
  "e431079d-c7d4-4ae3-9bfc-b6407f2697b8",
  "0a8c9dcc-c2b4-46a0-8b41-8ac0c8b532a1",
  "3d89d3d5-2b7e-4650-bee7-dac72b6704c3",
  "388b42f9-2239-40bb-bf1a-2a476ad099c0",
  "066bf906-3932-4e5d-9920-131825734ea0",
  "2917bec0-2331-4e59-bdd4-a81211529156",
  /*
   * Attacks on web servers, scanners looking for secrets left on them
   * (#10745), and a secret file a site served (#10912).
   */
  "cfdf6ad4-7138-4201-8a1c-6bf962335cee",
  "68d61e5d-79d2-4f41-8c1b-c017f6d0bd52",
  "866b7566-304e-442b-b1ad-ca08264af493",
  "37aac329-ce8b-4ced-9255-4ae49d564451",
  "fe1afb71-1434-444c-8091-baa8f5b83d1f",
  // Kubernetes audit logs.
  "1ce3af71-a3d5-409a-b477-34e4a734aa83",
  "44e60520-facd-443a-bf1f-8c741819be91",
  "f18675fc-8708-44ff-9393-13e9c15250c0",
  /*
   * The rest of your OneUptime data: a forgery toward cloud metadata and a
   * prompt injection from traces, mass deletes and changed security
   * controls from the audit log, a user in two countries from session
   * replays - each rare in a healthy project.
   */
  "a3d31a45-a620-48d2-895e-84b44f834b65",
  "48612a6d-c4b3-4ffb-a5da-0bc4e1e8a45b",
  "51a51214-ca6e-43bc-b9ba-abf06cf4a135",
  "d281b129-d12e-44e7-9b5b-957029e9a5a8",
  "2d9c0872-c111-4db5-8651-33621280dcff",
];

export function isRecommendedDetectionRule(
  entry: Pick<DetectionRuleLibraryEntry, "id">,
): boolean {
  return RECOMMENDED_DETECTION_RULE_IDS.includes(entry.id);
}

// The recommended rules, in the library's order.
export function getRecommendedDetectionRules(): Array<DetectionRuleLibraryEntry> {
  return DETECTION_RULE_LIBRARY.filter(
    (entry: DetectionRuleLibraryEntry): boolean => {
      return isRecommendedDetectionRule(entry);
    },
  );
}

// The rule a setup test fires: many failed sign-ins from one address.
export const SETUP_TEST_DETECTION_RULE_ID: string =
  "acf2a37e-301a-46de-87c7-d4343f3a8445";

// Scanning for sensitive files (#10745): the Scanners policy acts on it.
export const SCANNING_FOR_SENSITIVE_FILES_RULE_ID: string =
  "37aac329-ce8b-4ced-9255-4ae49d564451";

/*
 * Sensitive file served (#10912): a leak, which a person answers - it opens
 * a Critical case, and no automatic response policy acts on it.
 */
export const SENSITIVE_FILE_SERVED_RULE_ID: string =
  "fe1afb71-1434-444c-8091-baa8f5b83d1f";
