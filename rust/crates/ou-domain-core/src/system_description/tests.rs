//! The descriptions of Node's `SystemDescriptionUtil.test.ts`, and what it reads out of each.

use super::*;

/// The maker, the model, the system, its release and the firmware; "" for what is not said.
fn said(description: &str) -> [String; 5] {
    let facts = parse_system_description(description);
    [
        facts.manufacturer.map(str::to_string),
        facts.model,
        facts.operating_system.map(str::to_string),
        facts.os_version,
        facts.firmware_version,
    ]
    .map(Option::unwrap_or_default)
}

#[test]
fn every_pattern_is_read() {
    for (at, platform) in PLATFORMS.iter().enumerate() {
        assert!(platform.shape.is_read(), "platform {at}");
        let places = platform
            .model
            .iter()
            .chain(&platform.os_version)
            .chain(platform.build.iter().map(|(place, _)| place))
            .chain(&platform.firmware_version);
        for place in places {
            if let Place::Elsewhere(pattern, _) = place {
                assert!(pattern.is_read(), "platform {at}");
            }
        }
    }
}

#[test]
fn a_network_device_says_what_it_is() {
    for (description, expected) in [
        (
            "Meraki MX85",
            ["Cisco Meraki", "MX85", "Meraki MX firmware", "", ""],
        ),
        (
            "=Meraki MR28 Cloud Managed AP",
            ["Cisco Meraki", "MR28", "Meraki MR firmware", "", ""],
        ),
        (
            "Meraki MS220-8P Cloud Managed Switch",
            ["Cisco Meraki", "MS220-8P", "Meraki MS firmware", "", ""],
        ),
        (
            "Meraki Z3 Cloud Managed Teleworker Gateway",
            ["Cisco Meraki", "Z3", "Meraki MX firmware", "", ""],
        ),
        (
            "Cisco Wireless CW9176I Cloud Managed AP",
            ["Cisco Meraki", "CW9176I", "Meraki MR firmware", "", ""],
        ),
        (
            "Meraki GX20 Cloud Managed Router",
            ["Cisco Meraki", "GX20", "", "", ""],
        ),
        (
            "Cisco IOS Software, C2960 Software (C2960-LANBASEK9-M), Version 15.0(2)SE11, RELEASE SOFTWARE (fc3)\r\nTechnical Support: http://www.cisco.com/techsupport",
            ["Cisco", "", "Cisco IOS", "15.0(2)SE11", ""],
        ),
        (
            "Cisco Internetwork Operating System Software \r\nIOS (tm) C2950 Software (C2950-I6Q4L2-M), Version 12.1(22)EA14, RELEASE SOFTWARE (fc1)",
            ["Cisco", "", "Cisco IOS", "12.1(22)EA14", ""],
        ),
        (
            "Cisco IOS Software [Gibraltar], Catalyst L3 Switch Software (CAT3K_CAA-UNIVERSALK9-M), Version 16.12.4, RELEASE SOFTWARE (fc5)",
            ["Cisco", "", "Cisco IOS XE", "16.12.4", ""],
        ),
        (
            "Cisco IOS Software, IOS-XE Software, Catalyst 4500 L3 Switch Software (cat4500e-UNIVERSALK9-M), Version 03.06.06.E RELEASE SOFTWARE (fc1)",
            ["Cisco", "", "Cisco IOS XE", "03.06.06.E", ""],
        ),
        (
            "Cisco IOS XR Software (Cisco ASR9K Series),  Version 6.1.4[Default]\nCopyright (c) 2017 by Cisco Systems, Inc.",
            ["Cisco", "", "Cisco IOS XR", "6.1.4", ""],
        ),
        (
            "Cisco NX-OS(tm) n9000, Software (n9000-dk9), Version 9.3(5), RELEASE SOFTWARE",
            ["Cisco", "", "Cisco NX-OS", "9.3(5)", ""],
        ),
        (
            "Cisco Adaptive Security Appliance Version 9.8(4)32",
            ["Cisco", "", "Cisco ASA", "9.8(4)32", ""],
        ),
        (
            "Cisco Firepower Threat Defense, Version 6.6.1 (Build 91), ASA Version 9.14(1)150",
            ["Cisco", "", "Cisco Firepower Threat Defense", "6.6.1", ""],
        ),
        (
            "Juniper Networks, Inc. ex2200-24t-4g Ethernet Switch, kernel JUNOS 12.3R6.6, Build date: 2014-03-13 07:40:03 UTC",
            ["Juniper", "ex2200-24t-4g", "Junos OS", "12.3R6.6", ""],
        ),
        (
            "Juniper Networks, Inc. mx480 internet router",
            ["Juniper", "mx480", "Junos OS", "", ""],
        ),
        (
            "Arista Networks EOS version 4.20.1F running on an Arista Networks DCS-7050SX-64",
            ["Arista", "DCS-7050SX-64", "Arista EOS", "4.20.1F", ""],
        ),
        (
            "Arista Networks EOS version 4.28.0F",
            ["Arista", "", "Arista EOS", "4.28.0F", ""],
        ),
        (
            "RouterOS RB4011iGS+",
            ["MikroTik", "RB4011iGS+", "RouterOS", "", ""],
        ),
        (
            "HP J9774A 2530-8G-PoEP Switch, revision YA.16.02.0012, ROM YA.15.20 (/ws/swbuildm/rel_yakima)",
            [
                "HPE",
                "J9774A 2530-8G-PoEP",
                "ArubaOS-Switch",
                "YA.16.02.0012",
                "YA.15.20",
            ],
        ),
        (
            "Aruba JL258A 2930F-8G-PoE+-2SFP+ Switch, revision WC.16.10.0012, ROM WC.16.01.0008 (/ws/swbuildm/rel_xxx)",
            [
                "Aruba",
                "JL258A 2930F-8G-PoE+-2SFP+",
                "ArubaOS-Switch",
                "WC.16.10.0012",
                "WC.16.01.0008",
            ],
        ),
        (
            "ProCurve J9086A Switch 2610-24/12PWR, revision R.11.72, ROM R.10.06 (/sw/code/build/nemo(R_ndx))",
            [
                "HPE",
                "J9086A Switch 2610-24/12PWR",
                "ArubaOS-Switch",
                "R.11.72",
                "R.10.06",
            ],
        ),
        (
            "S5720-28X-PWR-SI-AC\r\nHuawei Versatile Routing Platform Software VRP (R) software,Version 5.170 (S5720 V200R011C10SPC500) Copyright (C) 2000-2018 HUAWEI TECH CO., LTD",
            [
                "Huawei",
                "S5720-28X-PWR-SI-AC",
                "Huawei VRP",
                "5.170 (S5720 V200R011C10SPC500)",
                "",
            ],
        ),
        (
            "Huawei Versatile Routing Platform Software\r\nVRP (R) software, Version 8.180 (CE6810EI V200R005C10SPC800)\r\nCopyright (C) 2012-2018 Huawei Technologies Co., Ltd.\r\nHUAWEI CE6810-48S4Q-EI\r\n",
            [
                "Huawei",
                "CE6810-48S4Q-EI",
                "Huawei VRP",
                "8.180 (CE6810EI V200R005C10SPC800)",
                "",
            ],
        ),
        (
            "Palo Alto Networks PA-220 series firewall",
            ["Palo Alto Networks", "PA-220", "PAN-OS", "", ""],
        ),
        (
            "BIG-IP 10350v : Linux 3.10.0-862.14.4.el7.ve.x86_64 : BIG-IP software release 15.1.0.4, build 0.0.6",
            ["F5", "BIG-IP 10350v", "BIG-IP", "15.1.0.4", ""],
        ),
        (
            "ExtremeXOS (X440G2-48p-10G4) version 22.6.1.4 22.6.1.4 by release-manager on Thu Mar 21 08:34:40 EDT 2019",
            [
                "Extreme Networks",
                "X440G2-48p-10G4",
                "ExtremeXOS",
                "22.6.1.4",
                "",
            ],
        ),
        (
            "Dell EMC Networking OS10 Enterprise.\r\nCopyright (c) 1999-2020 by Dell Inc. All Rights Reserved.\r\nSystem Description: OS10 Enterprise.\r\nOS Version: 10.5.1.3.\r\nSystem Type: S4148F-ON",
            ["Dell", "S4148F-ON", "Dell OS10", "10.5.1.3", ""],
        ),
        (
            "EdgeSwitch 24-Port Lite, 1.9.3.5089037, Linux 3.6.5-f4a26ed5, 0.0.00.0000",
            ["Ubiquiti", "EdgeSwitch 24-Port Lite", "", "", "1.9.3.5089037"],
        ),
        ("U6+ 6.6.62", ["Ubiquiti", "U6+", "", "", "6.6.62"]),
        (
            "UAP-AC-Pro-Gen2 6.5.62.14789",
            ["Ubiquiti", "UAP-AC-Pro-Gen2", "", "", "6.5.62.14789"],
        ),
        (
            "EdgeOS v2.0.9-hotfix.6.5574651.221230.1015",
            [
                "Ubiquiti",
                "",
                "EdgeOS",
                "2.0.9-hotfix.6.5574651.221230.1015",
                "",
            ],
        ),
    ] {
        assert_eq!(said(description), expected, "{description}");
    }
}

#[test]
fn a_computer_says_its_system_and_no_maker() {
    for (description, system, release) in [
        (
            "VMware ESXi 7.0.3 build-21424296 VMware, Inc. x86_64",
            "VMware ESXi",
            "7.0.3 (build 21424296)",
        ),
        (
            "pfSense fw.example.com 2.6.0-RELEASE FreeBSD 12.3-STABLE amd64",
            "pfSense",
            "2.6.0-RELEASE",
        ),
        (
            "OPNsense opnsense.localdomain 23.1 FreeBSD 13.1-RELEASE-p6 amd64",
            "OPNsense",
            "23.1",
        ),
        (
            "FreeBSD host 13.2-RELEASE FreeBSD 13.2-RELEASE releng/13.2-n254617 GENERIC amd64",
            "FreeBSD",
            "13.2-RELEASE",
        ),
        (
            "Hardware: Intel64 Family 6 Model 85 Stepping 7 AT/AT COMPATIBLE - Software: Windows Version 6.3 (Build 17763 Multiprocessor Free)",
            "Windows",
            "6.3 (Build 17763)",
        ),
        (
            "Hardware: x86 Family 6 Model 8 Stepping 3 AT/AT COMPATIBLE - Software: Windows 2000 Version 5.0 (Build 2195 Uniprocessor Free)",
            "Windows",
            "5.0 (Build 2195)",
        ),
        (
            "Hardware: Intel64 - Software: Windows Server (Build 20348)",
            "Windows",
            "Build 20348",
        ),
        (
            "Linux fw01 5.10.0-21-amd64 #1 SMP Debian 5.10.162-1 (2023-01-21) x86_64",
            "Linux",
            "5.10.0-21-amd64",
        ),
        (
            "Linux 4.4.153 #1 SMP PREEMPT Wed Jan 4 12:00:00 UTC 2023 mips",
            "Linux",
            "4.4.153",
        ),
    ] {
        assert_eq!(
            said(description),
            ["", "", system, release, ""],
            "{description}"
        );
    }
}

#[test]
fn what_only_looks_like_a_platform_says_nothing() {
    for description in [
        "FortiGate-60F",
        "Cisco Controller",
        "SG350-28 28-Port Gigabit Managed Switch",
        "Main office printer on the second floor",
        "Ubuntu 22.04.3",
        "U6-Lite 6.6.55 beta",
        "Juniper",
        "",
        "   ",
        "\r\n",
    ] {
        assert_eq!(
            parse_system_description(description),
            SystemDescriptionFacts::default(),
            "{description}"
        );
    }
}

#[test]
fn a_long_description_is_read_no_further_than_a_poll_writes_one() {
    let system = "Cisco IOS Software";
    let near = format!("{system}, {} Version 15.2,", "x".repeat(900));
    let far = format!("{system}, {} Version 15.2,", "x".repeat(1100));
    assert_eq!(said(&near), ["Cisco", "", "Cisco IOS", "15.2", ""]);
    assert_eq!(said(&far), ["Cisco", "", "Cisco IOS", "", ""]);
}

#[test]
fn a_meraki_model_names_its_firmware_and_the_dashboard_its_release() {
    for (model, firmware) in [
        ("mx85", Some("Meraki MX firmware")),
        (" MX68CW-HW ", Some("Meraki MX firmware")),
        ("Z4C", Some("Meraki MX firmware")),
        ("MS225-48LP", Some("Meraki MS firmware")),
        ("CW9178I", Some("Meraki MR firmware")),
        ("MG41", Some("Meraki MG firmware")),
        ("MV12W", Some("Meraki MV firmware")),
        ("MT12", None),
        ("C9300-48UXM", None),
        ("12345", None),
        ("", None),
    ] {
        assert_eq!(meraki_operating_system(model), firmware, "{model}");
    }
    for (firmware, release) in [
        ("wired-18-211-2", Some("18.211.2")),
        ("  switch-16-7 ", Some("16.7")),
        ("cellular-gateway-1-3", Some("1.3")),
        ("Not running configured version", None),
        ("wired-", None),
        ("18-211-2", None),
        ("wired-18-211-beta", None),
    ] {
        assert_eq!(
            meraki_firmware_release(firmware).as_deref(),
            release,
            "{firmware}"
        );
    }
}
