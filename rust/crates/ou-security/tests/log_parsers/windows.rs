//! Parity and coverage suite for `ou_security::log_parsers::windows` and `windows_record`
//! (#16237): Windows Security Auditing (4624/4625/4648/4688/4697-4702/4719/4720-4781, and a domain's
//! own in `windows_security_log.rs`),
//! Eventlog (104/1102), Service Control Manager (7040/7045), Sysmon (1-29),
//! Microsoft Defender (1006-1015/1116-1122/5001/5007/5010/5012), PowerShell (4104),
//! Fluent Bit `StringInserts`, and XML entity decoding.

use super::common::{log_line, log_line_attrs};
use ou_security::log_parsers::windows::{
    common_name_of, logon_type_markers, parse, windows_prefilter_groups, windows_providers,
    NOISY_LOGON_TYPES,
};
use ou_security::log_parsers::windows_record::{
    get_string_insert_names, read_windows_event_record,
};
use serde_json::{json, Value};

fn win_json(provider: &str, event_id: u16, extra: Value) -> String {
    let mut obj = json!({
        "EventID": event_id,
        "ProviderName": provider,
        "Computer": "DC01.corp.example",
        "Channel": "Security",
        "EventRecordID": "9001",
    });
    if let (Some(dst), Some(src)) = (obj.as_object_mut(), extra.as_object()) {
        for (k, v) in src {
            dst.insert(k.clone(), v.clone());
        }
    }
    obj.to_string()
}

#[test]
fn windows_helpers_prefilter_groups_and_common_name_cover_all_forms() {
    assert_eq!(
        common_name_of("CN=Bob Smith,OU=Staff,DC=corp,DC=example"),
        "Bob Smith"
    );
    assert_eq!(
        common_name_of(r"cn=Smith\, Bob,OU=Admins,DC=corp"),
        "Smith, Bob"
    );
    assert_eq!(common_name_of("plain-account"), "plain-account");

    let groups = windows_prefilter_groups();
    assert_eq!(groups.len(), 9);
    assert!(groups.iter().any(|g| !g.none_of.is_empty()));

    for noisy in NOISY_LOGON_TYPES {
        let markers = logon_type_markers(noisy);
        assert_eq!(markers.len(), 10);
        assert!(markers.iter().all(|m| m.contains(noisy)));
    }
}

#[test]
fn windows_security_4624_4625_4648_4688_and_4771_cover_all_logon_and_failure_branches() {
    let sec = windows_providers::SECURITY_AUDITING;

    // 4624: all 7 kept logon types (2, 8, 9, 10, 11, 12, 13)
    for (lt, expected_phrase) in [
        ("2", "at the keyboard"),
        ("8", "cleartext password"),
        ("9", "new credentials"),
        ("10", "Remote Desktop"),
        ("11", "cached credentials"),
        ("12", "Remote Desktop with cached credentials"),
        ("13", "unlock with cached credentials"),
    ] {
        let body = win_json(
            sec,
            4624,
            json!({
                "TargetUserName": "alice",
                "TargetDomainName": "CORP",
                "LogonType": lt,
                "IpAddress": "198.51.100.10",
                "WorkstationName": "WKSTN-7",
                "ProcessName": r"C:\Windows\System32\winlogon.exe",
                "Level": "Information",
                "Keywords": "0x8020000000000000",
                "UserID": "S-1-5-18"
            }),
        );
        let events = parse(&log_line(&body));
        assert_eq!(events.len(), 1, "logon type {lt}");
        assert!(events[0].message.contains(expected_phrase));
        assert_eq!(events[0].principal_user, "alice");
        assert_eq!(events[0].principal_ip, "198.51.100.10");
        assert_eq!(
            events[0].event_uid,
            "windows:DC01.corp.example:Security:9001"
        );
    }

    // 4624 without IP and without Computer falls back to host attr / "Windows"
    let minimal_4624 = json!({
        "EventID": 4624,
        "ProviderName": sec,
        "TargetUserName": "alice@corp.example",
        "TargetDomainName": "CORP",
        "LogonType": "2",
        "IpAddress": "-"
    })
    .to_string();
    let min_ev = parse(&log_line(&minimal_4624));
    assert_eq!(min_ev.len(), 1);
    assert!(min_ev[0].message.contains("Windows at the keyboard"));
    assert!(!min_ev[0].event_uid.starts_with("windows:"));

    // 4624 skips noisy types (3, 4, 5, 7) and service/machine/DWM/UMFD accounts
    for noisy in NOISY_LOGON_TYPES {
        let body = win_json(
            sec,
            4624,
            json!({ "TargetUserName": "alice", "LogonType": noisy }),
        );
        assert!(parse(&log_line(&body)).is_empty());
    }
    for svc in [
        "SYSTEM",
        "LOCAL SERVICE",
        "NETWORK SERVICE",
        "ANONYMOUS LOGON",
        "DC01$",
        "DWM-1",
        "UMFD-0",
        "",
    ] {
        let body = win_json(
            sec,
            4624,
            json!({ "TargetUserName": svc, "LogonType": "2" }),
        );
        assert!(parse(&log_line(&body)).is_empty(), "should skip {svc}");
    }

    // 4625: all failure codes + noisy logon type wording (3/4/5/7) + empty user/IP/reason
    for (code, reason) in [
        ("0xc000006a", "wrong password"),
        ("0xc0000064", "no such user"),
        ("0xc0000234", "account locked out"),
        ("0xc0000072", "account disabled"),
        ("0xc000006f", "outside the allowed hours"),
        ("0xc0000070", "not allowed from this workstation"),
        ("0xc0000071", "password expired"),
        ("0xc0000193", "account expired"),
        ("0xc0000133", "clocks out of sync"),
        ("0xc0000224", "must change password"),
        ("0xc000015b", "logon type not allowed"),
        ("0xc000005e", "no logon server available"),
        ("0xc0000413", "authentication firewall"),
    ] {
        let body = win_json(
            sec,
            4625,
            json!({
                "TargetUserName": "bob",
                "TargetDomainName": "CORP",
                "LogonType": "3",
                "IpAddress": "203.0.113.5",
                "SubStatus": code
            }),
        );
        let ev = parse(&log_line(&body));
        assert_eq!(ev.len(), 1);
        assert!(ev[0].message.contains(reason), "code {code}");
        assert!(ev[0].message.contains("over the network"));
    }
    for (lt, phrase) in [
        ("4", "as a batch job"),
        ("5", "as a service"),
        ("7", "to unlock"),
        ("99", ""),
    ] {
        let body = win_json(sec, 4625, json!({ "LogonType": lt }));
        let ev = parse(&log_line(&body));
        assert_eq!(ev.len(), 1);
        if !phrase.is_empty() {
            assert!(ev[0].message.contains(phrase));
        }
    }

    // 4648: explicit credentials (remote server, localhost, empty subject, machine subject skipped, empty target skipped)
    let exp_remote = parse(&log_line(&win_json(
        sec,
        4648,
        json!({
            "SubjectUserName": "alice",
            "TargetUserName": "admin",
            "TargetDomainName": "CORP",
            "TargetServerName": "SQL01",
            "IpAddress": "198.51.100.22",
            "ProcessName": r"C:\Windows\System32\runas.exe"
        }),
    )));
    assert_eq!(exp_remote.len(), 1);
    assert!(exp_remote[0]
        .message
        .contains("alice signed in as CORP\\admin on SQL01 with explicit credentials"));

    let exp_local = parse(&log_line(&win_json(
        sec,
        4648,
        json!({
            "SubjectUserName": "-",
            "TargetUserName": "admin",
            "TargetServerName": "localhost"
        }),
    )));
    assert_eq!(exp_local.len(), 1);
    assert!(exp_local[0]
        .message
        .starts_with("Someone signed in as admin with explicit"));
    assert!(parse(&log_line(&win_json(
        sec,
        4648,
        json!({ "SubjectUserName": "WKSTN$", "TargetUserName": "admin" })
    )))
    .is_empty());
    assert!(parse(&log_line(&win_json(
        sec,
        4648,
        json!({ "SubjectUserName": "alice", "TargetUserName": "" })
    )))
    .is_empty());

    // 4688: process created with TargetUserName vs SubjectUserName vs empty user + empty path
    let p1 = parse(&log_line(&win_json(
        sec,
        4688,
        json!({
            "TargetUserName": "alice",
            "NewProcessName": r"C:\Windows\System32\cmd.exe",
            "ParentProcessName": r"C:\Windows\explorer.exe",
            "CommandLine": "cmd.exe /c whoami"
        }),
    )));
    assert_eq!(p1.len(), 1);
    assert_eq!(p1[0].principal_process, "explorer.exe");
    assert!(p1[0]
        .message
        .contains("cmd.exe started on DC01.corp.example as alice"));

    let p2 = parse(&log_line(&win_json(
        sec,
        4688,
        json!({ "SubjectUserName": "bob", "NewProcessName": "" }),
    )));
    assert_eq!(p2.len(), 1);
    assert!(p2[0].message.starts_with("A process started on"));

    let p3 = parse(&log_line(&win_json(sec, 4688, json!({}))));
    assert_eq!(p3.len(), 1);
    assert!(!p3[0].message.contains(" as "));

    // 4771: Kerberos pre-auth failure codes + empty variant
    for (code, reason) in [
        ("0x12", "account disabled, locked out or expired"),
        ("0x17", "password expired"),
        ("0x18", "wrong password"),
        ("0x25", "clocks out of sync"),
    ] {
        let ev = parse(&log_line(&win_json(
            sec,
            4771,
            json!({
                "TargetUserName": "carol",
                "IpAddress": "203.0.113.99",
                "Status": code
            }),
        )));
        assert_eq!(ev.len(), 1);
        assert!(ev[0].message.contains(reason));
    }
    let k_empty = parse(&log_line(&win_json(sec, 4771, json!({}))));
    assert_eq!(k_empty.len(), 1);
    assert_eq!(k_empty[0].message, "Kerberos pre-authentication failed");
}

#[test]
fn windows_security_services_tasks_audit_accounts_groups_and_log_clearing() {
    let sec = windows_providers::SECURITY_AUDITING;

    // 4697 service installed (full & minimal)
    let svc = parse(&log_line(&win_json(
        sec,
        4697,
        json!({
            "ServiceName": "EvilSvc",
            "ServiceFileName": r"C:\Temp\evil.exe",
            "SubjectUserName": "alice"
        }),
    )));
    assert_eq!(svc.len(), 1);
    assert_eq!(svc[0].activity_name, "Install");
    assert_eq!(svc[0].mitre_techniques, vec!["T1543.003"]);
    let svc_min = parse(&log_line(&win_json(
        sec,
        4697,
        json!({ "SubjectUserName": "DC01$" }),
    )));
    assert_eq!(svc_min.len(), 1);
    assert!(svc_min[0].principal_user.is_empty());

    // 4698-4702 scheduled tasks
    for (id, activity, expect_mitre) in [
        (4698, "Create", true),
        (4699, "Delete", false),
        (4700, "Enable", false),
        (4701, "Disable", false),
        (4702, "Update", false),
    ] {
        let ev = parse(&log_line(&win_json(
            sec,
            id,
            json!({ "TaskName": r"\Updater", "SubjectUserName": "alice" }),
        )));
        assert_eq!(ev.len(), 1);
        assert_eq!(ev[0].activity_name, activity);
        assert_eq!(!ev[0].mitre_techniques.is_empty(), expect_mitre);
    }
    let task_min = parse(&log_line(&win_json(sec, 4698, json!({}))));
    assert_eq!(task_min.len(), 1);

    // 4719 audit policy changed (with & without subject)
    let ap = parse(&log_line(&win_json(
        sec,
        4719,
        json!({ "SubjectUserName": "alice", "SubcategoryGuid": "{0CCE9215}" }),
    )));
    assert_eq!(ap.len(), 1);
    assert_eq!(ap[0].severity_name, "Medium");
    assert_eq!(ap[0].mitre_techniques, vec!["T1685"]);
    assert_eq!(parse(&log_line(&win_json(sec, 4719, json!({})))).len(), 1);

    // 4720, 4722, 4723, 4724, 4725, 4726, 4767, 4781 account lifecycle
    for (id, activity) in [
        (4720, "Create"),
        (4722, "Enable"),
        (4723, "Password Change"),
        (4724, "Password Reset"),
        (4725, "Disable"),
        (4726, "Delete"),
        (4767, "Unlock"),
        (4781, "Rename"),
    ] {
        let ev = parse(&log_line(&win_json(
            sec,
            id,
            json!({
                "SubjectUserName": "admin",
                "TargetUserName": "newuser",
                "TargetDomainName": "CORP"
            }),
        )));
        assert_eq!(ev.len(), 1);
        assert_eq!(ev[0].activity_name, activity);
        if id == 4720 {
            assert_eq!(ev[0].mitre_techniques, vec!["T1136"]);
        }
    }
    let acc_min = parse(&log_line(&win_json(sec, 4720, json!({}))));
    assert_eq!(acc_min.len(), 1);

    // 4740 account locked out (with & without target/caller)
    let lock = parse(&log_line(&win_json(
        sec,
        4740,
        json!({ "TargetUserName": "bob", "TargetDomainName": "WKSTN-9" }),
    )));
    assert_eq!(lock.len(), 1);
    assert!(lock[0]
        .message
        .contains("after failed sign-ins from WKSTN-9"));
    let lock_min = parse(&log_line(&win_json(sec, 4740, json!({}))));
    assert_eq!(lock_min.len(), 1);
    assert!(lock_min[0].message.contains("Account unknown locked out"));

    // 4728/4732/4756 group add (privileged -> Medium, regular -> Low, MemberSid fallback, empty)
    let priv_add = parse(&log_line(&win_json(
        sec,
        4728,
        json!({
            "SubjectUserName": "admin",
            "TargetUserName": "Domain Admins",
            "TargetDomainName": "CORP",
            "MemberName": "CN=Evil User,OU=Users,DC=corp"
        }),
    )));
    assert_eq!(priv_add.len(), 1);
    assert_eq!(priv_add[0].severity_name, "Medium");
    assert_eq!(priv_add[0].target_user, "Evil User");

    let reg_add = parse(&log_line(&win_json(
        sec,
        4732,
        json!({ "TargetUserName": "Developers", "MemberSid": "S-1-5-21-99" }),
    )));
    assert_eq!(reg_add.len(), 1);
    assert_eq!(reg_add[0].severity_name, "Low");
    assert_eq!(reg_add[0].target_user, "S-1-5-21-99");

    let empty_add = parse(&log_line(&win_json(sec, 4756, json!({}))));
    assert_eq!(empty_add.len(), 1);
    assert!(empty_add[0]
        .message
        .starts_with("A member added to a group"));

    // 4729/4733/4757 group remove -> Informational, no MITRE
    for id in [4729, 4733, 4757] {
        let rm = parse(&log_line(&win_json(
            sec,
            id,
            json!({ "TargetUserName": "Domain Admins", "MemberName": "CN=Bob,DC=corp" }),
        )));
        assert_eq!(rm.len(), 1);
        assert_eq!(rm[0].activity_name, "Remove User");
        assert_eq!(rm[0].severity_name, "Informational");
        assert!(rm[0].mitre_techniques.is_empty());
    }

    // Eventlog 1102 & 104 (with & without Channel/SubjectUserName)
    let clr_sec = parse(&log_line(&win_json(
        windows_providers::EVENT_LOG,
        1102,
        json!({
            "Channel": "",
            "SubjectUserName": "attacker",
            "SubjectDomainName": "CORP"
        }),
    )));
    assert_eq!(clr_sec.len(), 1);
    assert_eq!(clr_sec[0].severity_name, "High");
    assert!(clr_sec[0].message.contains("The Security log was cleared"));
    assert!(clr_sec[0].message.contains("by CORP\\attacker"));

    let clr_sys = parse(&log_line(&win_json(
        windows_providers::EVENT_LOG,
        104,
        json!({ "Channel": "System" }),
    )));
    assert_eq!(clr_sys.len(), 1);
    assert!(clr_sys[0].message.contains("The System log was cleared"));

    // Service Control Manager 7045 & 7040 (disabled vs auto skipped)
    let scm_install = parse(&log_line(&win_json(
        windows_providers::SERVICE_CONTROL_MANAGER,
        7045,
        json!({ "ServiceName": "Backdoor", "ImagePath": r"C:\bad.exe" }),
    )));
    assert_eq!(scm_install.len(), 1);

    let scm_dis = parse(&log_line(&win_json(
        windows_providers::SERVICE_CONTROL_MANAGER,
        7040,
        json!({ "param1": "WinDefend", "param3": "disabled" }),
    )));
    assert_eq!(scm_dis.len(), 1);
    assert_eq!(scm_dis[0].activity_name, "Disable");

    let scm_dis_min = parse(&log_line(&win_json(
        windows_providers::SERVICE_CONTROL_MANAGER,
        7040,
        json!({ "NewStartType": "Disabled" }),
    )));
    assert_eq!(scm_dis_min.len(), 1);

    assert!(parse(&log_line(&win_json(
        windows_providers::SERVICE_CONTROL_MANAGER,
        7040,
        json!({ "param1": "WinDefend", "param3": "auto start" })
    )))
    .is_empty());

    // Unknown IDs & unknown provider -> empty
    assert!(parse(&log_line(&win_json(sec, 9999, json!({})))).is_empty());
    assert!(parse(&log_line(&win_json(
        windows_providers::EVENT_LOG,
        999,
        json!({})
    )))
    .is_empty());
    assert!(parse(&log_line(&win_json(
        windows_providers::SERVICE_CONTROL_MANAGER,
        999,
        json!({})
    )))
    .is_empty());
    assert!(parse(&log_line(&win_json("Unknown-Provider", 1, json!({})))).is_empty());
}

#[test]
fn windows_sysmon_events_1_through_29_cover_every_event_id() {
    let sm = windows_providers::SYSMON;

    // 1: Process Create (with & without User)
    let e1 = parse(&log_line(&win_json(
        sm,
        1,
        json!({
            "User": r"CORP\alice",
            "Image": r"C:\Windows\System32\powershell.exe",
            "CommandLine": "powershell -enc AAAA",
            "ParentImage": r"C:\Windows\System32\cmd.exe",
            "ParentCommandLine": "cmd.exe"
        }),
    )));
    assert_eq!(e1.len(), 1);
    assert_eq!(e1[0].activity_name, "Launch");
    assert_eq!(parse(&log_line(&win_json(sm, 1, json!({})))).len(), 1);

    // 2: File creation time changed
    assert_eq!(
        parse(&log_line(&win_json(
            sm,
            2,
            json!({ "Image": r"C:\tool.exe", "TargetFilename": r"C:\a.dll" })
        )))
        .len(),
        1
    );

    // 3: Network connection (with hostname+port, and IP-only without port)
    let e3a = parse(&log_line(&win_json(
        sm,
        3,
        json!({
            "Image": r"C:\curl.exe",
            "SourceIp": "198.51.100.1",
            "DestinationIp": "203.0.113.5",
            "DestinationHostname": "c2.evil.example",
            "DestinationPort": "443"
        }),
    )));
    assert_eq!(e3a.len(), 1);
    assert!(e3a[0].message.contains("c2.evil.example:443"));
    assert_eq!(e3a[0].target_port, 443);

    let e3b = parse(&log_line(&win_json(
        sm,
        3,
        json!({ "Image": r"C:\curl.exe", "DestinationIp": "203.0.113.5" }),
    )));
    assert_eq!(e3b.len(), 1);
    assert!(e3b[0].message.contains("203.0.113.5"));

    // 4: Sysmon state changed (with & without State)
    let e4a = parse(&log_line(&win_json(sm, 4, json!({ "State": "Stopped" }))));
    assert_eq!(e4a[0].activity_name, "Stopped");
    let e4b = parse(&log_line(&win_json(sm, 4, json!({}))));
    assert_eq!(e4b[0].activity_name, "Update");

    // 5 is skipped
    assert!(parse(&log_line(&win_json(sm, 5, json!({})))).is_empty());

    // 6: Driver loaded
    assert_eq!(
        parse(&log_line(&win_json(
            sm,
            6,
            json!({ "ImageLoaded": r"C:\evil.sys" })
        )))
        .len(),
        1
    );

    // 7: Image loaded (named & empty)
    assert_eq!(
        parse(&log_line(&win_json(
            sm,
            7,
            json!({ "Image": r"C:\app.exe", "ImageLoaded": r"C:\evil.dll" })
        )))
        .len(),
        1
    );
    let e7_empty = parse(&log_line(&win_json(sm, 7, json!({}))));
    assert!(e7_empty[0].message.contains("loaded a module"));

    // 8: CreateRemoteThread (named & empty)
    let e8 = parse(&log_line(&win_json(
        sm,
        8,
        json!({
            "SourceImage": r"C:\inj.exe",
            "TargetImage": r"C:\Windows\System32\svchost.exe",
            "SourceUser": "alice"
        }),
    )));
    assert_eq!(e8[0].activity_name, "Inject");
    let e8_empty = parse(&log_line(&win_json(sm, 8, json!({}))));
    assert!(e8_empty[0].message.contains("another process"));

    // 9: RawAccessRead (named & empty)
    assert_eq!(
        parse(&log_line(&win_json(
            sm,
            9,
            json!({ "Image": r"C:\dump.exe", "Device": r"\Device\HarddiskVolume1" })
        )))
        .len(),
        1
    );
    let e9_empty = parse(&log_line(&win_json(sm, 9, json!({}))));
    assert!(e9_empty[0].message.contains("read a disk directly"));

    // 10: ProcessAccess (non-lsass Informational + empty GrantedAccess)
    let e10 = parse(&log_line(&win_json(
        sm,
        10,
        json!({ "SourceImage": r"C:\a.exe", "TargetImage": "" }),
    )));
    assert_eq!(e10[0].severity_name, "Informational");
    assert!(e10[0].message.contains("another process"));

    // 11: FileCreate
    assert_eq!(
        parse(&log_line(&win_json(
            sm,
            11,
            json!({ "Image": r"C:\a.exe", "TargetFilename": r"C:\drop.exe" })
        )))
        .len(),
        1
    );

    // 12: Registry Create & Delete (EventType arrives inside EventData since top-level EventType is NXLog metadata)
    let e12c = parse(&log_line(&win_json(
        sm,
        12,
        json!({ "EventData": { "EventType": "CreateKey", "TargetObject": r"HKLM\Software\Bad" } }),
    )));
    assert_eq!(e12c[0].activity_name, "Create");
    let e12d = parse(&log_line(&win_json(
        sm,
        12,
        json!({ "EventData": { "EventType": "DeleteKey", "TargetObject": r"HKLM\Software\Bad" } }),
    )));
    assert_eq!(e12d[0].activity_name, "Delete");

    // 13, 14, 15, 16, 17, 18
    for (id, extra) in [
        (13, json!({ "TargetObject": r"HKLM\Run\Bad" })),
        (14, json!({ "TargetObject": r"HKLM\Run\Old" })),
        (15, json!({ "TargetFilename": r"C:\file.txt:zone" })),
        (16, json!({ "Configuration": "sysmon.xml" })),
        (17, json!({ "PipeName": r"\msagent_123" })),
        (18, json!({ "PipeName": r"\msagent_123" })),
    ] {
        assert_eq!(
            parse(&log_line(&win_json(sm, id, extra))).len(),
            1,
            "sysmon {id}"
        );
    }

    // 19, 20, 21: WMI (with Operation+Name and empty)
    for id in [19, 20, 21] {
        let w = parse(&log_line(&win_json(
            sm,
            id,
            json!({ "Operation": "Create", "Name": "EvilSub" }),
        )));
        assert_eq!(w[0].class_name, "WMI Activity");
        assert_eq!(w[0].mitre_techniques, vec!["T1546.003"]);
    }
    let w_empty = parse(&log_line(&win_json(sm, 19, json!({}))));
    assert!(w_empty[0].message.contains("changed on"));

    // 22..=29
    for (id, extra) in [
        (22, json!({ "QueryName": "evil.example" })),
        (23, json!({ "TargetFilename": r"C:\ev.log" })),
        (24, json!({ "Image": r"C:\clip.exe" })),
        (
            25,
            json!({ "Image": r"C:\svchost.exe", "Type": "Image is replaced" }),
        ),
        (25, json!({ "Image": r"C:\svchost.exe" })),
        (26, json!({ "TargetFilename": r"C:\ev2.log" })),
        (27, json!({ "TargetFilename": r"C:\bad.exe" })),
        (28, json!({ "TargetFilename": r"C:\shred.bin" })),
        (29, json!({ "TargetFilename": r"C:\new.exe" })),
    ] {
        assert_eq!(
            parse(&log_line(&win_json(sm, id, extra))).len(),
            1,
            "sysmon {id}"
        );
    }
    assert!(parse(&log_line(&win_json(sm, 99, json!({})))).is_empty());
}

#[test]
fn windows_defender_powershell_fluent_bit_and_xml_record_parsing() {
    let def = windows_providers::DEFENDER;

    // Defender detections: Found (1006/1116), Acted (1007/1117), Failed (1008/1118/1119), Behavior (1015)
    for (id, sev, extra, expected_sev) in [
        (
            1006,
            "High",
            json!({ "Threat Name": "Ransom", "Path": "C:\\a.exe;C:\\b.exe" }),
            "High",
        ),
        (1116, "Moderate", json!({}), "Medium"),
        (
            1007,
            "Low",
            json!({ "Threat Name": "Adware", "Action Name": "Quarantine" }),
            "Medium",
        ),
        (
            1117,
            "Unknown",
            json!({ "Threat Name": "Adware" }),
            "Medium",
        ),
        (
            1008,
            "Low",
            json!({ "Threat Name": "Rootkit", "Action Name": "Remove" }),
            "Critical",
        ),
        (1118, "Low", json!({}), "Critical"),
        (1119, "Low", json!({ "Threat Name": "Trojan" }), "Critical"),
        (
            1015,
            "Low",
            json!({ "Threat Name": "Behavior:Win32/Dump" }),
            "Low",
        ),
        (1015, "Other", json!({}), "High"),
    ] {
        let mut payload = extra;
        if let Some(m) = payload.as_object_mut() {
            m.insert("Severity Name".to_string(), json!(sev));
        }
        let ev = parse(&log_line(&win_json(
            def,
            id,
            json!({ "EventData": payload }),
        )));
        assert_eq!(ev.len(), 1, "defender {id}");
        assert_eq!(ev[0].severity_name, expected_sev, "defender {id} sev {sev}");
    }

    // Protection turned off (5001, 5010, 5012), config changed (5007), ASR (1121 blocked, 1122 audit)
    for id in [5001, 5010, 5012] {
        let ev = parse(&log_line(&win_json(def, id, json!({}))));
        assert_eq!(ev[0].severity_name, "High");
        assert_eq!(ev[0].mitre_techniques, vec!["T1685"]);
    }
    let cfg_val = parse(&log_line(&win_json(
        def,
        5007,
        json!({ "EventData": { "New Value": "HKLM\\Exclusions\\C:\\Temp" } }),
    )));
    assert!(cfg_val[0].message.contains("HKLM\\Exclusions"));
    let cfg_empty = parse(&log_line(&win_json(def, 5007, json!({}))));
    assert_eq!(cfg_empty.len(), 1);

    let asr_blk = parse(&log_line(&win_json(
        def,
        1121,
        json!({ "EventData": { "Process Name": r"C:\winword.exe", "Path": r"C:\cmd.exe", "User": "alice" } }),
    )));
    assert_eq!(asr_blk[0].status_name, "Blocked");
    assert_eq!(asr_blk[0].severity_name, "Medium");

    let asr_aud = parse(&log_line(&win_json(def, 1122, json!({}))));
    assert_eq!(asr_aud[0].status_name, "Detected");
    assert_eq!(asr_aud[0].severity_name, "Low");
    assert!(parse(&log_line(&win_json(def, 9999, json!({})))).is_empty());

    // PowerShell 4104 with numeric Level "3" + Path, and unknown ID
    let ps = parse(&log_line(&win_json(
        windows_providers::POWER_SHELL,
        4104,
        json!({ "Level": "3", "Path": r"C:\evil.ps1" }),
    )));
    assert_eq!(ps.len(), 1);
    assert!(ps[0].message.contains(r"from C:\evil.ps1"));
    assert!(parse(&log_line(&win_json(
        windows_providers::POWER_SHELL,
        4103,
        json!({ "Level": "Warning" })
    )))
    .is_empty());

    // EventUid fallback when Channel is empty uses provider_key; computer fallback from log attrs
    let no_ch = parse(&log_line_attrs(
        &json!({
            "EventID": 4625,
            "ProviderName": windows_providers::SECURITY_AUDITING,
            "Computer": "SRV02",
            "EventRecordID": "42"
        })
        .to_string(),
        json!({ "host.name": "attr-host" }),
    ));
    assert_eq!(
        no_ch[0].event_uid,
        "windows:SRV02:microsoft-windows-security-auditing:42"
    );

    // windows_record: Fluent Bit StringInserts mapping coverage across providers & event IDs
    for (prov, id, count) in [
        (windows_providers::SECURITY_AUDITING, 4624, 20),
        (windows_providers::SECURITY_AUDITING, 4625, 20),
        (windows_providers::SECURITY_AUDITING, 4688, 14),
        (windows_providers::SECURITY_AUDITING, 4648, 13),
        (windows_providers::SECURITY_AUDITING, 4697, 10),
        (windows_providers::SECURITY_AUDITING, 4698, 6),
        (windows_providers::SECURITY_AUDITING, 4702, 6),
        (windows_providers::SECURITY_AUDITING, 4719, 8),
        (windows_providers::SECURITY_AUDITING, 4720, 8),
        (windows_providers::SECURITY_AUDITING, 4726, 8),
        (windows_providers::SECURITY_AUDITING, 4728, 8),
        (windows_providers::SECURITY_AUDITING, 4771, 8),
        (windows_providers::SECURITY_AUDITING, 4781, 8),
        (windows_providers::EVENT_LOG, 1102, 4),
        (windows_providers::EVENT_LOG, 104, 4),
        (windows_providers::SERVICE_CONTROL_MANAGER, 7045, 5),
        (windows_providers::POWER_SHELL, 4104, 5),
        (windows_providers::DEFENDER, 1116, 25),
        (windows_providers::DEFENDER, 5007, 6),
        (windows_providers::SYSMON, 1, 22),
        (windows_providers::SYSMON, 3, 18),
        (windows_providers::SYSMON, 8, 12),
        (windows_providers::SYSMON, 10, 12),
        (windows_providers::SYSMON, 11, 6),
        (windows_providers::SYSMON, 13, 8),
        (windows_providers::SYSMON, 22, 8),
    ] {
        assert!(
            !get_string_insert_names(prov, id, count).is_empty(),
            "{prov}:{id}"
        );
    }
    assert!(get_string_insert_names(windows_providers::SYSMON, 1, 10).is_empty());
    assert!(get_string_insert_names("Unknown", 1, 10).is_empty());

    // XML entity decoding in windows_record (&amp;, &lt;, &gt;, &quot;, &apos;, &#65;, &#x42;, invalid, long)
    let xml = concat!(
        r#"<Event xmlns="http://schemas.microsoft.com/win/2004/08/events/event">"#,
        r#"<System><Provider Name="Microsoft-Windows-Security-Auditing"/><EventID>4688</EventID>"#,
        r#"<Computer>XMLHOST</Computer><Channel>Security</Channel><EventRecordID>77</EventRecordID></System>"#,
        r#"<EventData><Data Name="NewProcessName">C:\cmd.exe</Data>"#,
        r#"<Data Name="CommandLine">echo &amp;&lt;&gt;&quot;&apos;&#65;&#x42;&#0;&#xZZ;&unknown;&verylongwithoutsemi; &amp</Data>"#,
        r#"</EventData></Event>"#
    );
    let parsed = read_windows_event_record(xml);
    assert!(parsed.is_some(), "expected xml event to parse");
    if let Some(rec) = parsed {
        let cmd = rec
            .data
            .get("CommandLine")
            .map(String::as_str)
            .unwrap_or("");
        assert!(cmd.contains("&<>\"'AB"));
        assert!(cmd.contains("&unknown;"));
        assert!(cmd.contains("&amp"));
    }
}
