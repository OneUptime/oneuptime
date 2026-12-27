# 에이전트 없는 호스트

대상 머신에 소프트웨어를 설치하지 않고도 Linux, FreeBSD, OpenBSD, Windows 서버, SNMP 지원 호스트와 어플라이언스, 베어메탈 BMC를 모니터링합니다. OneUptime 프로브가 읽기 전용 명령으로 각 호스트를 폴링하고 수집한 데이터를 [OpenTelemetry Collector](/docs/telemetry/hosts)가 보내는 것과 동일한 OpenTelemetry 메트릭으로 변환하므로, 모든 **호스트** 페이지, 상태 규칙, [호스트 모니터](/docs/monitor/host-monitor) 템플릿이 똑같이 작동합니다.

:::cards
- [컬렉터와 프로브 비교](#컬렉터와-프로브-비교): 에이전트 없는 폴링과 OpenTelemetry Collector를 비교합니다.
- [시작하기 전에](#시작하기-전에): 사용자 지정 프로브와 최소 권한 읽기 전용 자격 증명을 준비합니다.
- [에이전트 없이 호스트 추가](#에이전트-없이-호스트-추가): 자격 증명 프로필을 만들고 연결을 테스트한 뒤 지문을 신뢰합니다.
- [문제 해결](#문제-해결): 지문, 인증, 권한 및 연결 오류를 해결합니다.
:::

## 작동 방식

```mermaid
flowchart TB
    OU["OneUptime"] -->|"10초마다<br/>대상 호스트 폴링"| P["사용자 프로브"]
    P -->|"SSH, WinRM,<br/>SNMP 또는 Redfish"| H["Linux, Windows,<br/>SNMP 또는 BMC 호스트"]
    P -->|"HTTPS를 통한<br/>OTLP 메트릭"| OU
    OU --> V["호스트 페이지, 상태<br/>및 호스트 모니터"]
```

10초마다 프로브는 수집 시점이 된 호스트와 대기 중인 연결 테스트를 OneUptime에 요청합니다. 수집 대상 호스트마다 프로브는 구성된 프로토콜로 연결해 읽기 전용 쿼리를 실행하고, 측정값을 표준 OpenTelemetry `system.*`, `process.*`, `systemd.unit.state`, `windows.service.status`, `hw.*` 메트릭으로 변환해 OneUptime에 업로드합니다. 기존의 모든 호스트 보기, 상태 확인, 경고 템플릿은 컬렉터로 관리되는 호스트와 동일하게 이 메트릭을 평가합니다.

## 컬렉터와 프로브 비교

| | OpenTelemetry Collector | 프로브(이 페이지) |
| --- | --- | --- |
| 호스트에 설치하는 소프트웨어 | `otelcol-contrib` 및 `opampsupervisor` | 없음 |
| CPU, 메모리, 디스크, 네트워크, 프로세스, 서비스 | 포함 | [프로토콜이 읽는 항목](#프로토콜별로-읽는-항목) |
| 베어메탈 하드웨어(PSU, 팬, 온도, RAID) | 미포함 | 포함(Redfish BMC) |
| 시스템 로그, Windows 이벤트 로그, 연속 프로파일 | 포함 | 미포함(언제든 컬렉터로 전환 가능) |
| 네트워크 방향 | 각 호스트에서 나가는 HTTPS | 프로브에서 각 호스트로 들어가는 연결 |
| 수집당 최대 보고서 크기 | 제한 없음 | 16 MiB |
| 적합한 환경 | 로그와 심층 텔레메트리가 필요한 프로덕션 호스트 | 잠금 환경의 호스트, Windows 서버군, 레거시 어플라이언스, 베어메탈 BMC |

호스트의 **설정** 페이지에서 기록, 모니터, 레이블, 소유자를 유지한 채 언제든지 **에이전트 없음 (프로브)** 과 **OpenTelemetry Collector** 간에 전환할 수 있습니다.

### 프로토콜별로 읽는 항목

| | Linux (SSH) | FreeBSD / OpenBSD (SSH) | Windows (WinRM) | SNMP |
| --- | --- | --- | --- | --- |
| CPU, 메모리, 스왑, 가동 시간 | 예 | 예 | 예 | 예 |
| 평균 부하 | 예 | 예 | 아니요 | `UCD-SNMP-MIB`가 있는 경우 |
| 파일 시스템 공간 | 예 | 예 | 예 | 예 |
| 파일 시스템 inode | 예 | 예 | 아니요 | 아니요 |
| 네트워크 트래픽 | 예 | 예 | 예 | 예 |
| 디스크 읽기와 쓰기 | 예 | 예 | 예 | 아니요 |
| 프로세스 수 | 상태별 | 상태별 | 합계 | 합계 |
| 상위 프로세스(켠 경우) | 예 | 예 | 예 | 아니요 |
| 서비스 | systemd 유닛 | 아니요 | Windows 서비스 | 아니요 |

Redfish는 서버의 하드웨어를 읽으며 운영 체제에서는 아무것도 읽지 않습니다. SSH와 WinRM에서는 호스트가 주지 않은 항목이 이유와 함께 연결 테스트 결과와 호스트의 **설정** 페이지에 표시됩니다.

## 시작하기 전에

- **호스트에 연결할 수 있는 프로브.** 프라이빗 네트워크에 배포한 [사용자 지정 프로브](/docs/probe/custom-probe)를 사용하세요. OneUptime Cloud에서는 공유 프로브가 호스트 자격 증명을 받지 않습니다. 자체 호스팅 설치에서는 인스턴스 자체의 프로브로도 수집할 수 있습니다.
- **사용할 각 프로토콜용 읽기 전용 자격 증명.** `root`나 도메인 관리자 대신 전용 최소 권한 계정을 만드세요.

:::tabs
@tab Linux / BSD (SSH)
`sudo` 권한이 없는 전용 읽기 전용 사용자를 만들고, Ed25519 키 쌍의 공개 키를 `authorized_keys`에 추가한 다음, 첫 연결 시 검증할 수 있도록 호스트의 SSH 지문을 기록해 두세요.

```bash
sudo useradd --system --create-home --shell /bin/sh oneuptime
sudo -u oneuptime mkdir -p /home/oneuptime/.ssh
sudo -u oneuptime chmod 700 /home/oneuptime/.ssh
# Append your public key to /home/oneuptime/.ssh/authorized_keys with chmod 600
ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub
```

FreeBSD와 OpenBSD에서는 root로 시스템 자체 명령을 사용해 사용자를 만드세요.

```bash
# FreeBSD
pw useradd oneuptime -m -s /bin/sh
# OpenBSD
useradd -m -s /bin/sh oneuptime
# Both, with your public key in oneuptime.pub
install -d -o oneuptime -m 700 /home/oneuptime/.ssh
install -o oneuptime -m 600 oneuptime.pub /home/oneuptime/.ssh/authorized_keys
```

프로브는 TCP 포트 `22`를 통해 읽기 명령만 실행하며 `sudo`는 사용하지 않습니다.

- **Linux:** `uname`, `hostname`, `nproc`, `df`, `ps`, `systemctl`, `cat`, `head`. `/proc`의 파일과 `/etc/os-release`를 읽습니다.
- **FreeBSD:** `uname`, `sysctl`, `df`, `swapinfo`, `netstat`, `iostat`, `ifconfig`, `ps`, `date`, `id`, `cat`.
- **OpenBSD:** `uname`, `sysctl`, `vmstat`, `systat`, `df`, `mount`, `swapctl`, `netstat`, `ifconfig`, `ps`, `date`, `cat`.

@tab Windows (WinRM)
TCP 포트 `5986`에서 HTTPS를 통한 WinRM을 활성화하고, 전용 로컬 또는 Active Directory 계정을 만드세요. CPU, 메모리, 디스크, 네트워크, 프로세스를 읽는 데는 관리자 권한이 필요하지 않습니다.

```powershell
winrm quickconfig -transport:https
Add-LocalGroupMember -Group "Remote Management Users" -Member "oneuptime"
Add-LocalGroupMember -Group "Performance Monitor Users" -Member "oneuptime"
```

`wmimgmt.msc`(또는 도메인 전체의 그룹 정책)를 통해 `root\cimv2` WMI 네임스페이스에 대한 **Enable Account** 및 **Remote Enable** 권한을 계정에 부여하세요. 도메인 컨트롤러에서는 두 그룹이 도메인의 그룹이므로 `Add-ADGroupMember`로 계정을 추가하세요. **WinRM Basic** 보다 **WinRM NTLM**(HTTPS `5986`을 통한 NTLMv2)을 권장합니다.

Windows 서비스에는 더 많은 권한이 필요합니다. 네트워크를 통해서는 Windows가 서버의 관리자 또는 [서비스를 나열하고 조회할 권한](https://learn.microsoft.com/windows/win32/services/service-security-and-access-rights)을 받은 계정에만 서비스를 나열합니다. 도메인 계정을 쓰는 것이 가장 좋습니다. `LocalAccountTokenFilterPolicy`가 설정되어 있지 않으면 Windows는 네트워크를 통한 로컬 관리자의 권한을 제한합니다. 서비스 없이 사용하려면 **추가 필드** 아래의 **서비스 상태 수집** 을 끄거나, 나중에 호스트의 **설정** 페이지에서 끄세요.

@tab SNMP
UDP 포트 `161`에서 `snmpd`를 구성하고 읽기 전용 SNMPv3 `authPriv` 사용자(SHA-256 또는 SHA-512 인증 및 AES-128 또는 AES-256 암호화)를 설정하세요. SNMPv2c 커뮤니티 문자열은 격리된 레거시 네트워크에서만 사용하세요.

```conf title="snmpd.conf"
rouser oneuptime priv
```

프로브는 표준 `SNMPv2-MIB`, `HOST-RESOURCES-MIB`, `UCD-SNMP-MIB`, `IF-MIB` OID를 읽습니다.

@tab 베어메탈 BMC (Redfish)
TCP 포트 `443`으로 연결할 수 있는 서버의 BMC 웹 인터페이스(Dell iDRAC, HPE iLO, Supermicro BMC 또는 Lenovo XCC)에서 **ReadOnly** 사용자를 만드세요.

프로브는 `/redfish/v1/` 아래의 HTTP `GET` 엔드포인트만 호출하며 `hw.host.power_state`, `hw.host.health`, `hw.power`, `hw.power_supply.status`, `hw.temperature`, `hw.temperature.status`, `hw.fan.speed`, `hw.fan.status`, `hw.disk.status` 메트릭을 내보냅니다. 이 메트릭은 OneUptime의 베어메탈 경고 템플릿과 함께 작동합니다.
:::

## 에이전트 없이 호스트 추가

:::steps
### 자격 증명 프로필 만들기

**제품 → 인프라 → 호스트 → 구성 → 자격 증명 프로필** 을 열고 사용할 프로토콜과 인증 방식에 맞는 프로필을 만듭니다. 프로필을 한 번 저장해 두면 필요한 만큼 많은 호스트에서 재사용할 수 있습니다.

### 호스트 추가 열기

**제품 → 인프라 → 호스트** 를 열고 **호스트 추가** 를 클릭한 다음 **에이전트 없이 모니터링** 을 선택합니다.

### 프로토콜, 프로브 및 프로필 선택

**Linux / BSD (SSH)**, **Windows (WinRM / WMI)**, **SNMP**, 또는 **베어메탈 BMC (Redfish)** 중에서 선택합니다. 호스트의 IP 주소나 호스트 이름을 입력하고, 사용자 지정 프로브와 자격 증명 프로필을 고릅니다. 포트, TLS 설정, 수집 간격(1~60분)이나 수집할 내용을 바꾸려면 **추가 필드** 를 엽니다. **서비스 상태 수집** 은 켜져 있고, **상위 프로세스 수집** 은 켜기 전까지 꺼져 있습니다.

### 연결 테스트 및 지문 신뢰

**연결 테스트** 를 클릭합니다. 프로브가 호스트에 연결해 인증을 검증하고 감지된 OS, CPU 코어 수, 메모리, 파일 시스템을 보고합니다. 읽지 못한 항목과 그 이유도 보여 줍니다. 예를 들어 systemd가 없는 호스트의 서비스나 권한이 없는 Windows의 서비스입니다.

SSH 호스트와 자체 서명된 WinRM HTTPS 또는 Redfish 인증서의 경우 첫 테스트는 자격 증명을 보내기 전에 중지되거나(또는 인증서 검증에 실패하고) 호스트의 SHA-256 지문을 표시합니다. 대상 호스트에서 지문을 확인한 뒤 **이 지문 신뢰 및 다시 테스트** 를 클릭합니다.

### 저장 및 모니터링 시작

**저장 및 모니터링 시작** 을 클릭합니다. 호스트 페이지가 열리며 첫 폴링이 성공하면 **에이전트 없는 데이터 수집 (프로브)** 상태 카드에 **수집 중** 이 표시됩니다.
:::

## 여러 호스트를 한 번에 추가

### 대량 가져오기(CSV 또는 목록)

**호스트 추가 → 에이전트 없이 모니터링** 을 열고 **대량 가져오기 (CSV / 목록)** 탭으로 전환하면 공통 프로토콜, 프로브, 자격 증명 프로필을 사용해 한 번에 최대 250대의 호스트를 온보딩할 수 있습니다. 한 줄에 호스트 하나씩 붙여넣거나 선택적 열을 포함한 CSV를 붙여넣으세요.

```csv title="hosts.csv"
address,name,port,trusted_fingerprint
10.0.1.10,web-prod-01,22,
10.0.1.11,web-prod-02,22,SHA256:47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU
10.0.1.12,db-prod-01,2222,
```

### 코드형 인프라(Terraform)

`HostCredentialProfile`과 `Host` 모두 OneUptime API와 Terraform 프로바이더를 통해 제공되며, 모든 비밀 속성은 쓰기 전용이자 민감한 값으로 표시됩니다.

```hcl title="agentless-hosts.tf"
resource "oneuptime_host_credential_profile" "linux_ssh" {
  name            = "Linux Prod SSH"
  protocol        = "SSH"
  auth_method     = "SshKey"
  username        = "oneuptime"
  ssh_private_key = var.oneuptime_ssh_private_key
}

resource "oneuptime_host" "web_prod_01" {
  name                           = "web-prod-01"
  host_identifier                = "web-prod-01"
  collection_method              = "Probe"
  collection_protocol            = "SSH"
  collection_address             = "10.0.1.10"
  collection_port                = 22
  collection_probe_id            = var.custom_probe_id
  host_credential_profile_id     = oneuptime_host_credential_profile.linux_ssh.id
  collection_interval_in_minutes = 1

  # Top processes are off by default. maxProcesses is how many to read, 25 if left out.
  collection_options = jsonencode({ collectProcesses = true, maxProcesses = 50 })
}
```

## 보안 및 지문 고정

- **암호화된 쓰기 전용 자격 증명.** 비밀번호, SSH 개인 키, SSH 암호 문구, SNMP 커뮤니티 문자열, SNMPv3 키는 저장 시 암호화되며 API나 대시보드에서 반환되지 않습니다. 지정된 프로브로 HTTPS를 통해 전달될 때만 메모리에서 복호화됩니다.
- **엄격한 신원 고정.** SSH 호스트 키와 TLS 인증서(WinRM HTTPS 및 Redfish)는 확인 없이 수락되지 않습니다. SHA-256 지문을 한 번 고정해 두면 이후 호스트의 키나 인증서가 바뀌었을 때 `HostKeyChanged` 또는 `CertificateChanged` 상태로 수집이 즉시 일시 중지되며, 새 지문을 검토하고 **새 지문 신뢰 및 다시 시도** 를 클릭해야 재개됩니다.
- **자동 잠금 보호.** `AuthenticationFailed`가 발생하면 OneUptime은 잘못된 자격 증명으로 계속 재시도하지 않고 예약된 폴링을 즉시 일시 중지해 Active Directory 계정 잠금과 `fail2ban` 차단을 방지합니다. 자격 증명 프로필을 수정한 뒤 **다시 시도** 를 클릭하세요.

## 프로브와 컬렉터 간 전환

임의의 호스트의 **설정** 페이지를 엽니다.

- 에이전트 없는 호스트에서는 **컬렉터로 전환** 을 클릭한 다음, 호스트의 **컬렉터** 페이지에 있는 명령을 머신에서 실행합니다. 이 명령은 로그, Windows 이벤트 로그 또는 연속 프로파일링을 위한 [OpenTelemetry Collector](/docs/telemetry/hosts)를 설치하고 머신이 어느 호스트인지 알려 줍니다(`--host-name`). 머신이 스스로 쓰는 이름이 무엇이든 호스트의 기록, 모니터, 레이블, 소유자는 그대로 유지됩니다.
- 컬렉터 호스트에서는 **에이전트 없음 (프로브)으로 전환** 을 클릭해 프로토콜, 프로브, 자격 증명 프로필을 선택하고 첫 프로브 폴링이 성공하면 컬렉터를 중지합니다.

## 참조

| 설정 | 기본값 | 제한 또는 참고 |
| --- | --- | --- |
| 수집 주기 | 1분 | 1~60 사이의 정수(분). 5분보다 긴 간격으로 읽는 호스트는 15분 뒤가 아니라 읽기가 두 번 연속 빠졌을 때 **보고 없음**이 되고, 해당 모니터 [Host Stopped Reporting](/docs/monitor/host-monitor)도 그만큼 기다립니다. |
| 프로브당 동시 수집 수 | 16 | 느린 수집이 쌓이지 않음 |
| 수집당 최대 보고서 크기 | 16 MiB | 더 큰 호스트에는 OpenTelemetry Collector 사용 |
| 연결 테스트 시간 제한 | 시작 90초, 실행 120초 | 프로젝트당 최대 10개의 활성 테스트 |
| 수집하는 상위 프로세스 수 | **상위 프로세스 수집** 을 켜기 전에는 없음, 이후 25 | 1~100. API 또는 Terraform에서 호스트의 `collectionOptions`에 있는 `maxProcesses`로 설정 |
| CSV 대량 가져오기 | 1회 일괄 | 가져오기당 최대 250대 호스트 |

## 문제 해결

:::details 호스트 키 또는 TLS 인증서가 신뢰되지 않았거나 변경됨
호스트가 고정되지 않은 SSH 키(`HostKeyUntrusted`)나 자체 서명된 TLS 인증서(`CertificateUntrusted`)를 제시하면, 대상 머신에서 SHA-256 지문을 확인한 뒤 OneUptime에서 신뢰하세요. 키나 인증서가 교체된 경우(`HostKeyChanged` 또는 `CertificateChanged`) 의도된 교체인지 확인한 다음 호스트의 **설정** 페이지에서 **새 지문 신뢰 및 다시 시도** 를 클릭합니다.
:::

:::details 인증에 실패해 수집이 일시 중지됨
OneUptime은 Active Directory 계정 잠금과 `fail2ban` 차단을 방지하기 위해 `AuthenticationFailed` 발생 시 폴링을 자동으로 일시 중지합니다. **호스트 → 구성 → 자격 증명 프로필** 에서 사용자 이름, 도메인, 키 또는 SNMPv3 키를 확인한 뒤 호스트의 **설정** 페이지에서 **다시 시도** 를 클릭하세요.
:::

:::details 메트릭 또는 서비스 읽기 권한 거부됨
Linux 사용자가 `/proc`을 읽고 `systemctl list-units`를 실행할 수 있는지, Windows 계정이 `Remote Management Users` 및 `Performance Monitor Users` 그룹에 속하며 `root\cimv2`에 대한 읽기 전용 권한이 있는지, 또는 Redfish 사용자에게 **ReadOnly** 역할이 있는지 확인하세요. Windows 서비스처럼 일부만 거부되면 나머지는 수집되며, 호스트의 **설정** 페이지에 무엇이 왜 빠졌는지 표시됩니다.
:::

:::details 호스트에 연결할 수 없거나 연결 시간 초과
사용자 지정 프로브가 대상 호스트의 TCP `22`(SSH), TCP `5986`(WinRM HTTPS), UDP `161`(SNMP) 또는 TCP `443`(Redfish)에 도달할 수 있는지, 그리고 호스트 방화벽이 프로브 IP 주소에서 오는 트래픽을 허용하는지 확인하세요.
:::

:::details 프로브가 연결 테스트를 가져가지 않음
선택한 사용자 지정 프로브가 연결되어 있고 에이전트 없는 호스트 수집을 지원하는 OneUptime 릴리스로 업데이트되었는지 확인하세요. 어떤 프로브도 테스트를 가져가지 않으면 90초 후 테스트가 만료됩니다.
:::

:::details 컬렉터로 전환한 뒤 호스트가 목록에 두 번 표시됨
머신이 어느 호스트인지 알려 주지 않는 명령(예: **호스트 추가** 의 명령)으로 컬렉터를 설치했고, 머신이 스스로 쓰는 이름이 OneUptime에 있는 호스트 이름과 다릅니다. 예를 들어 `web-prod-01.example.com`이 아니라 `web-prod-01`입니다. 첫 번째 호스트의 **컬렉터** 페이지에 있는 명령을 머신에서 실행한 다음 두 번째 호스트를 삭제하세요. 직접 설정한 컬렉터라면 대신 컬렉터의 환경에 `OTEL_RESOURCE_ATTRIBUTES=oneuptime.host.identifier=NAME` 을 설정하세요. `NAME`은 첫 번째 호스트의 **설정** 페이지에 있는 **호스트 이름 (host.name)** 입니다.
:::

## 다음 단계

:::cards
- [호스트](/docs/telemetry/hosts): 명령 하나로 관리형 OpenTelemetry Collector를 설치합니다.
- [호스트 OpenTelemetry 수집기](/docs/telemetry/host-otel-collector): 로그와 사용자 지정 스크레이퍼를 위해 `otelcol-contrib`을 직접 구성합니다.
- [호스트 모니터](/docs/monitor/host-monitor): CPU, 메모리, 디스크, 서비스 및 베어메탈 BMC 하드웨어에 대해 경고를 보냅니다.
- [사용자 지정 프로브](/docs/probe/custom-probe): 프라이빗 네트워크 내부에 사용자 지정 프로브를 배포합니다.
:::
