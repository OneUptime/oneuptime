# Active Directory

도메인 컨트롤러나 그 서비스가 멈출 때, 도메인 컨트롤러가 더 이상 디렉터리를 서로 복사하지 않을 때, 누군가 도메인을 장악하려 할 때 알 수 있습니다. 도메인 컨트롤러는 다른 Windows 호스트와 같은 컬렉터를 실행합니다. OneUptime의 기본 구성은 도메인 컨트롤러에만 있는 것도 읽으므로 작성할 구성이 없습니다.

:::cards
- [OneUptime이 알려 주는 것](#oneuptime이-알려-주는-것): 도메인의 각 장애와 그것을 알리는 경고, 모니터 또는 규칙.
- [설정하기](#설정하기): 여섯 단계이며, 컬렉터가 먼저입니다.
- [네트워크에서 확인하기](#네트워크에서-확인하기): 디렉터리의 포트, 인증서, DNS 레코드와 시계.
- [시험해 보기](#시험해-보기): 여러분의 도메인에서 작동함을 보여 주는 작은 테스트 세 가지.
:::

## OneUptime이 알려 주는 것

| 잘못되는 것 | 알려 주는 것 |
| --- | --- |
| 도메인 컨트롤러가 중단되거나 디스크가 가득 참 | 경고 **Host Stopped Reporting**과 **High Filesystem Usage** |
| Active Directory Domain Services, Kerberos, DNS, Netlogon 같은 서비스가 멈춤 | 경고 **Windows Service Stopped** |
| 도메인 컨트롤러가 디렉터리나 그룹 정책을 더 이상 서로 복사하지 않음 | [도메인 컨트롤러가 기록하는 오류에 대한 경고](#실패한-복제에-대해-경고받기) |
| 디렉터리가 연결을 받지 않거나, 인증서가 만료되거나, DNS 레코드가 사라지거나, 시계가 어긋남 | [네트워크에서 확인하는 모니터](#네트워크에서-확인하기) |
| 누군가 암호를 추측하거나, 암호 해시를 복사하거나, 관리자 그룹·그룹 정책·트러스트를 변경함 | [보안 규칙](#보안-규칙-켜기) |

> [!NOTE]
> OneUptime은 도메인 컨트롤러의 이벤트와 카운터를 Microsoft가 문서화한 대로 읽습니다. 의지하기 전에 자신의 도메인에서 [시험해 보세요](#시험해-보기).

## 시작하기 전에

- Windows Server 2019 이상의 도메인 컨트롤러, 각각의 관리자 권한, 그리고 거기에서 OneUptime URL로 나가는 HTTPS.
- 그룹 정책이 [Windows가 기록하는 것](#windows가-기록하는-것-정하기)을 정하는 경우, 도메인 컨트롤러의 그룹 정책을 편집할 권한.
- [네트워크에서의 확인](#네트워크에서-확인하기)을 위한, 같은 네트워크의 [사용자 지정 프로브](/docs/probe/custom-probe).

## 설정하기

:::steps
### 도메인 컨트롤러 추가하기

**제품 → 인프라 → 호스트**를 열고 **호스트 추가**를 선택한 뒤 **Windows**를 고릅니다. 표시된 명령을 각 도메인 컨트롤러에서 관리자 권한으로 실행한 PowerShell로 실행합니다. 옵션은 [호스트 추가](/docs/telemetry/hosts#호스트-추가)에 설명되어 있습니다.

각 도메인 컨트롤러는 **호스트**에 나타납니다. 모든 Windows 호스트가 보내는 것에 더해 Directory Service, DFS Replication, DNS Server 이벤트 로그의 오류와 경고, 그리고 디렉터리의 다섯 가지 수치를 보냅니다. LDAP 세션, 초당 바인드와 검색, 마지막으로 성공한 바인드에 걸린 시간, 대기 중인 복제 작업입니다.

### 대시보드 열기

**제품 → 대시보드**를 열고 **대시보드 만들기**를 클릭한 뒤 **Active Directory Dashboard**를 고릅니다. 도메인 컨트롤러를 나란히 보여 줍니다. 위의 수치, 디렉터리의 서비스가 실행 중인지, 기록한 오류, 그리고 누가 계정·그룹·정책을 변경했는지입니다.

### 경고 켜기

**호스트**에서 도메인 컨트롤러 하나를 열고 **권장 사항**를 엽니다. **플리트 전체(모든 호스트)**를 고르고 **Host Stopped Reporting**, **High Filesystem Usage**, **Windows Service Stopped**를 선택해 만듭니다. 각각은 나중에 추가하는 호스트를 포함해 모든 호스트를 위한 모니터 하나입니다.

**Windows Service Stopped**는 Windows와 함께 시작되는 서비스를 감시합니다. 디렉터리의 서비스 중 어떤 것이 그런지 보려면 도메인 컨트롤러에서 다음을 실행합니다.

```powershell
Get-Service NTDS, Kdc, DNS, DFSR, Netlogon, W32Time, ADWS | Format-Table Name, StartType, Status
```

### 실패한 복제에 대해 경고받기

다른 도메인 컨트롤러에서 복사할 수 없는 도메인 컨트롤러는 이벤트 로그에 다음 이벤트 중 하나로 그 사실을 남깁니다.

```text
1311 OR 1388 OR 1864 OR 1925 OR 1988 OR 2042 OR 2087 OR 2088 OR 2213 OR 4012
```

[로그 모니터](/docs/monitor/logs-monitor)로 경고를 받습니다.

1. **모니터**로 이동해 **모니터 생성**를 클릭합니다. **더 많은 모니터 유형**를 클릭하고 **로그**를 고른 뒤 이름을 입력합니다.
2. **메시지가 나타남**를 고르고 **메시지에 포함된 단어**는 비워 둡니다.
3. **추가 필드**를 엽니다. **속성으로 필터링**에 속성 `winlog.event_id`를 추가하고 **일치함**를 고른 뒤 위의 줄을 붙여 넣습니다. 같은 방법으로 `winlog.channel`을 추가하고 `Directory Service OR DFS Replication`을 입력합니다. DNS 서버에도 자체 `4012`가 있기 때문입니다. **그룹화 기준 속성**에 `resource.host.name`을 추가합니다.
4. **알릴 조건**에서 **초과** `0`을 그대로 두고 **기간**를 **지난 24시간**로 설정합니다.
5. **일어나는 일**에서 **경고 생성**를 그대로 두고 경고의 제목을 `Active Directory replication fails on {{resource.host.name}}`로 합니다.

도메인 컨트롤러마다 자체 경고가 있으며, 하루 동안 이 이벤트를 하나도 기록하지 않으면 해결됩니다. 무엇이 실패했는지는 이벤트의 본문에 적혀 있고, [원인을 찾는 방법](https://learn.microsoft.com/en-us/windows-server/identity/ad-ds/manage/troubleshoot/troubleshooting-active-directory-replication-problems)은 Microsoft가 설명합니다. `2213`과 `4012`는 그룹 정책을 복사하는 DFS Replication의 이벤트입니다.

### 보안 규칙 켜기

**제품 → 보안 이벤트 → 개요**에서 **추천 항목 켜기**를 클릭합니다. 그러면 OneUptime이 호스트의 로그에서 보안 이벤트를 찾고, 누군가 암호를 추측하면 알려 줍니다. 나머지는 **탐지 → 규칙 라이브러리**를 열고 `Windows`를 검색한 뒤 원하는 규칙에서 **추가**를 클릭합니다. 다음은 도메인에 관한 규칙입니다.

| 규칙 | 알려 주는 것 |
| --- | --- |
| **Password hashes of a Windows domain requested** | 도메인 컨트롤러끼리 하듯이 누군가 모든 암호 해시의 사본을 요청함(DCSync) |
| **Crackable Kerberos tickets requested for many services** | 서비스 계정의 암호를 해독할 수 있는 티켓을 누군가 모으고 있음(Kerberoasting) |
| **Group policy of a Windows domain changed** | 누군가 그룹 정책을 만들거나, 변경하거나, 삭제하거나, 연결함 |
| **Windows account policy changed** | 누군가 암호나 계정 잠금에 대한 규칙을 변경함 |
| **Trust of a Windows domain changed** | 누군가 다른 도메인과의 트러스트를 추가하거나, 변경하거나, 제거함 |
| **Windows auditing turned off** | 누군가 Windows가 기록하는 것 중 일부를 끔 |
| **Member added to a Windows administrators group** | 누군가 관리자가 됨 |
| **Windows account locked out** | 잘못된 암호가 너무 많아 계정이 잠김 |
| **Windows event log cleared** | 누군가 Security 또는 System 로그를 지움 |

### Windows가 기록하는 것 정하기

규칙은 Windows가 각 도메인 컨트롤러의 Security 로그에 쓰는 내용을 읽습니다. 규칙에 필요한 설정 중 두 가지는 Windows Server에서 꺼져 있습니다. 디렉터리의 변경과 실패한 Kerberos 로그인입니다. 도메인 컨트롤러에서만 의미가 있는 네 가지를 관리자 권한으로 실행한 PowerShell에서 켭니다.

```powershell
auditpol /set /subcategory:"{0CCE923B-69AE-11D9-BED3-505054503030}","{0CCE923C-69AE-11D9-BED3-505054503030}","{0CCE9240-69AE-11D9-BED3-505054503030}" /success:enable
auditpol /set /subcategory:"{0CCE9242-69AE-11D9-BED3-505054503030}" /failure:enable
```

그룹 정책이 도메인 컨트롤러의 고급 감사 정책을 정하거나 그렇게 하려는 경우에는 대신 그곳의 **Computer Configuration → Policies → Windows Settings → Security Settings → Advanced Audit Policy Configuration**에서 설정합니다. 그러면 Windows는 [그룹 정책이 지정한 것만](https://learn.microsoft.com/en-us/previous-versions/windows/it-pro/windows-10/security/threat-protection/auditing/advanced-security-auditing-faq) 기록하므로, 규칙이 읽는 것을 모두 지정하세요.

| 범주 | 설정과 각각이 기록해야 하는 것 |
| --- | --- |
| Account Logon | Kerberos Authentication Service: 실패. Kerberos Service Ticket Operations: 성공 |
| Account Management | Security Group Management: 성공. User Account Management: 성공과 실패 |
| DS Access | Directory Service Access: 성공. Directory Service Changes: 성공 |
| Logon/Logoff | Logoff: 성공. Logon: 성공과 실패 |
| Policy Change | Authentication Policy Change: 성공 |

그러면 Security 로그가 더 빨리 차고, 가득 차면 가장 오래된 이벤트부터 덮어씁니다. 지난 기록을 찾아본다면 처음의 20 MB보다 크게 설정하세요. 대부분은 도메인 컨트롤러에 남습니다. OneUptime은 성공한 네트워크 및 서비스 로그인은 가져오지 않고, Kerberos 티켓은 해독될 수 있는 것만 가져오며, 도메인 컨트롤러나 Microsoft Entra Connect(`MSOL_…`)가 만드는 디렉터리 사본도 가져오지 않습니다.
:::

## 네트워크에서 확인하기

도메인 컨트롤러는 아무도 도달하지 못할 때도 안에서는 정상으로 보일 수 있습니다. 사용자 지정 프로브가 확인하는 다음 모니터를 추가합니다.

| 확인할 것 | 모니터 | 입력할 것 |
| --- | --- | --- |
| 디렉터리가 응답함 | [포트](/docs/monitor/port-monitor) | `dc01.corp.example.com`과 포트 `389`, **LDAP 응답 필수** 켜기. 포트 `3268`은 글로벌 카탈로그, `88`은 Kerberos입니다 |
| LDAP over TLS용 인증서가 유효하고 곧 만료되지 않음 | [SSL 인증서](/docs/monitor/ssl-certificate-monitor) | `https://dc01.corp.example.com:636`. 자체 인증 기관의 인증서라면 [조건을 변경합니다](/docs/monitor/ssl-certificate-monitor#문제-해결) |
| 컴퓨터가 도메인 컨트롤러를 찾음 | [DNS](/docs/monitor/dns-monitor) | `_ldap._tcp.dc._msdcs.corp.example.com`, 레코드 유형 `SRV`, 그리고 DNS 서버로 도메인 컨트롤러 |
| 시계가 맞음 | [NTP](/docs/monitor/ntp-monitor) | `dc01.corp.example.com`. 기본 조건은 1초부터 경고하며, Kerberos는 5분부터 로그인을 거부합니다 |

## 시험해 보기

| 할 일 | 일어나는 일 |
| --- | --- |
| 관리 도구만 사용하는 Active Directory Web Services를 도메인 컨트롤러 한 대에서 10분 동안 멈춥니다. `Stop-Service ADWS`, 그다음 `Start-Service ADWS` | **Windows Service Stopped**가 약 5분 뒤에 경고를 열고, 서비스가 실행되면 해결합니다 |
| 빈 그룹 정책을 만든 다음 삭제합니다 | **Group policy of a Windows domain changed**가 케이스를 엽니다 |
| 컴퓨터 한 대에서 테스트 계정으로, 5분 안에 잘못된 암호로 열 번 로그인합니다 | **Brute force from one IP address**가 케이스를 엽니다 |

## 문제 해결

:::details 대시보드에서 디렉터리의 수치가 계속 비어 있음
도메인 컨트롤러가 직접 만든 컬렉터 구성을 실행하고 있을 수 있으며, 그 구성은 거기에 적힌 것만 읽습니다. OneUptime의 기본값에서 어떤 수신기를 복사할지는 [호스트가 수집하는 항목 변경](/docs/telemetry/hosts#호스트가-수집하는-항목-변경)에 있습니다. 기본값을 실행한다면 [컬렉터의 로그](/docs/telemetry/hosts#호스트의-컬렉터-확인)를 확인하세요. 찾지 못한 로그와 카운터가 시작할 때마다 적혀 있습니다.
:::

:::details 빈 그룹 정책이 케이스를 열지 않음
변경한 도메인 컨트롤러에서 생성(`5137`)과 삭제(`5141`) 이벤트를 찾습니다.

```powershell
Get-WinEvent -FilterHashtable @{ LogName = 'Security'; Id = 5137, 5141 } -MaxEvents 5 | Format-List TimeCreated, Message
```

하나도 없으면 그룹 정책의 컨테이너에 감사 항목이 없는 것입니다. **Active Directory Users and Computers**에서 **View → Advanced Features**를 켜고 **System → Policies**에 **Everyone**, **Success**, **This object and all descendant objects**로 항목을 추가합니다. [도메인 전체에 대한 각 클릭](https://learn.microsoft.com/en-us/defender-for-identity/deploy/configure-windows-event-collection#configure-domain-object-auditing)은 Microsoft가 보여 줍니다.
:::

:::details 우리 서비스가 디렉터리를 복사하고, 복사할 때마다 케이스가 열림
백업이나 암호 동기화가 해시를 읽는 데는 타당한 이유가 있을 수 있습니다. **탐지 → 탐지 규칙**에서 규칙 **Password hashes of a Windows domain requested**를 열고 **Sigma 규칙(YAML)**에서 해당 계정을 제외합니다.

```yaml
detection:
  selection:
    EventID: 4662
    Properties|contains: 1131f6ad-9c07-11d1-f79f-00c04fc2dcd2
  filter_backup:
    SubjectUserName: svc-backup
  condition: selection and not filter_backup
```
:::

## 다음 단계

:::cards
- [보안 이벤트](/docs/telemetry/security-events): 도메인 컨트롤러가 기록한 것을 검색하고 자신만의 규칙을 작성합니다.
- [Microsoft Entra ID](/docs/integrations/microsoft-entra-id): 디렉터리의 클라우드 쪽 로그인과 변경을 가져옵니다.
- [Microsoft Defender XDR](/docs/integrations/microsoft-defender-xdr): 도메인 컨트롤러의 Defender for Identity 경고를 포함해 그 경고를 가져옵니다.
- [호스트](/docs/telemetry/hosts): 호스트가 수집하는 것을 변경하고 컬렉터를 살펴봅니다.
:::
