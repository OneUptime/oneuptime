# 네트워크 공급업체별 가이드(Sophos, Extreme, Cambium)

OneUptime으로 흔한 세 가지 환경을 처음부터 끝까지 모니터링하는 방법입니다. IPsec 터널, WAN 링크, SD-WAN이 있는 Sophos Firewall(XGS, SFOS), 패브릭이 있는 Extreme Networks 스위치(EXOS / Switch Engine과 Fabric Engine / VOSS), 그리고 무선마다 채널과 송신 전력까지 보는 Cambium Networks cnMatrix 스위치와 Enterprise Wi-Fi 액세스 포인트입니다. SAN 스위치(Brocade Fabric OS와 Cisco MDS 9000)도 각 Fibre Channel 포트의 오류까지 다룹니다.

:::cards
- [Sophos Firewall](#sophos-firewall-xgs-sfos): 터널, WAN 링크, 게이트웨이, SD-WAN.
- [Extreme Networks](#extreme-networks-exos-switch-engine-및-fabric-engine-voss): 스위치, 패브릭, 하드웨어.
- [Cambium Networks](#cambium-networks-enterprise-wi-fi-및-cnmatrix): 무선 하나하나까지 보는 액세스 포인트와 cnMatrix 스위치.
- [Brocade Fabric OS](#brocade-fabric-os): Fibre Channel 포트, 광 모듈, 센서와 패브릭 이벤트.
- [Cisco MDS 9000](#cisco-mds-9000): Fibre Channel 인터페이스, VSAN, 슬로 드레인과 포트 모니터 경보.
:::

## 작동 방식

모든 가이드는 같은 구성 요소를 씁니다.

```mermaid title="모든 공급업체 가이드가 쓰는 구성 요소"
flowchart TB
    Device["방화벽, 스위치 또는<br/>액세스 포인트"]
    Probe["프로브"]
    Snmp["벤더 템플릿:<br/>상태 OID와 SNMP 테이블"]
    Syslog["Syslog: 로그 파이프라인,<br/>로그 모니터, 기록 규칙"]
    Monitor["권장 경고가 있는<br/>Network Device 모니터"]
    Incident["인시던트와 경고"]
    Device -->|"SNMP"| Probe
    Device -->|"Syslog와 트랩"| Probe
    Probe --> Snmp
    Probe --> Syslog
    Snmp --> Monitor
    Monitor --> Incident
    Syslog --> Incident
```

- 장비마다 하나의 [네트워크 디바이스](/docs/monitor/network-device-monitor). 도달할 수 있는 프로브가 폴링하며, 알맞은 상태 OID와 [SNMP 테이블](/docs/monitor/network-device-monitor#snmp-테이블)을 가져오는 벤더 템플릿을 씁니다.
- 경고를 위한 디바이스마다 하나의 네트워크 디바이스 모니터. 디바이스 페이지에서 만들면, 정상이 무엇인지 아는 테이블마다 행별 경고 하나를 포함한 [권장 경고](/docs/monitor/network-device-monitor#권장-경고-팩)이 채워집니다. 여러 디바이스에는 [경고 정책](/docs/monitor/network-device-monitor#경고-정책)이 모든 디바이스에 모니터를 하나씩 유지합니다.
- 벤더가 로그로만 보고하는 것을 위해: 프로브로 보내는 syslog(OneUptime이 알아서 [네트워크 이벤트](/docs/monitor/network-events)로 읽습니다), 터널이나 게이트웨이마다 한 번씩 알리는 [Group By를 쓰는 로그 모니터](/docs/monitor/logs-monitor#그룹별-경고group-by), 그 로그의 숫자를 차트로 그리는 [로그 기록 규칙](/docs/telemetry/log-recording-rules).

## Sophos Firewall (XGS / SFOS)

| 보고 싶은 것 | 출처 |
| --- | --- |
| 방화벽 상태: 메모리, 디스크, 스왑, HA 상태, IPsec 서비스, 코어별 CPU | **Sophos Firewall (SFOS / XGS)** 벤더 템플릿을 쓰는 SNMP |
| 모든 IPsec 터널의 상태(이름별) | SNMP 테이블 `ipsec_tunnels`(SFOS v20 이상) |
| 각 WAN 링크의 상태, 처리량, 사용률, 오류 | WAN 포트의 인터페이스 워크 |
| 각 WAN 링크의 지연 시간, 패킷 손실, 지터 | OneUptime 프로브의 Ping 모니터와 디바이스 폴링 |
| 게이트웨이 작동 및 다운, SD-WAN SLA 충족 여부, SD-WAN 경로 변경 | 방화벽의 syslog |
| 게이트웨이별 SD-WAN 지연 시간, 지터, 패킷 손실 차트 | SD-WAN SLA 로그에 대한 로그 기록 규칙 |

Sophos는 어떤 SFOS 버전에서도 게이트웨이나 SD-WAN 상태를 SNMP로 보고하지 않습니다. 그 정보는 방화벽의 로그와 Sophos Central의 경고에만 있으며, 그래서 마지막 세 행은 syslog를 거칩니다.

### 방화벽 등록하기

:::steps
1. 방화벽에서 **Administration → SNMP** 아래의 SNMP를 켭니다. SNMPv3 사용자나 v2c 커뮤니티를 추가하고, 프로브의 주소가 조회할 수 있도록 허용하세요.
2. OneUptime에서 **네트워크 → 디바이스**로 이동해 **디바이스 추가**를 클릭합니다. 방화벽의 관리 주소를 입력하고, 도달할 수 있는 프로브를 고르고, **SNMP** 아래에 SNMP 자격 증명을 추가하세요.
3. 디바이스의 **설정** 페이지에서 **Polling & Data Collection** 아래의 **Vendor Health Template**에서 **Sophos Firewall (SFOS / XGS)** 템플릿을 적용하고, **Add a Vendor's Tables**에서 그 테이블을 추가합니다. 또는 **Auto-Apply Vendor Health Template**을 켜면 첫 폴링이 둘 다 해 줍니다.
:::

다음 폴링 후 디바이스의 **SNMP 테이블** 페이지에 모든 IPsec 연결이 상태(active, inactive, partially active)와 함께 나열되고, CPU 코어도 나열됩니다. SFOS는 코어 번호를 196608부터 매기므로, CPU는 단일 `hrProcessorLoad.1`이 아니라 테이블에서 가져옵니다.

### 모든 IPsec 터널에 경고 걸기

디바이스 페이지에서 **모니터 생성**을 클릭합니다. 권장 경고에는 **IPsec Tunnels: row unhealthy**가 포함됩니다. `ipsec_tunnels` 테이블에 대해 Row `*`로 설정한 **SNMP 테이블 행 비정상 여부** 기준으로, active가 아닌 터널마다 터널 이름을 딴 인시던트를 하나씩 열고, 터널이 돌아오면 각각 해결합니다.

Sophos가 active로 보고하는 터널은 보안 연결(SA)이 올라와 있다는 뜻일 뿐입니다. 트래픽이 실제로 지나가는지 증명하려면 한 사이트의 프로브에서 각 터널 건너편의 호스트로 가는 [Ping 모니터](/docs/monitor/ping-monitor)를 추가하고, **네트워크 → 토폴로지 → 사이트 링크**에서 두 [사이트](/docs/monitor/network-sites) 사이의 사이트 링크로 터널을 그려 그 모니터에 바인딩하세요. 그러면 맵의 링크가 모니터의 색을 띱니다.

### WAN 링크

- **포트 상태.** 인터페이스 워크가 이미 모든 WAN 포트의 상태, 들어오고 나가는 비트, 사용률, 오류를 측정합니다. 방화벽의 모니터에서 **인터페이스**를 WAN 포트의 이름으로, 또는 모든 포트를 위해 `*`로 설정한 **SNMP 인터페이스 다운 여부** 또는 **SNMP 인터페이스 사용률(%)** 기준이 링크마다 경고를 보냅니다.
- **경로 품질.** 각 링크의 지연 시간, 패킷 손실, 지터는 방화벽 밖에서 측정합니다. OneUptime 클라우드 프로브에서 각 WAN 링크의 공인 주소로 가는 Ping 모니터와, 사이트의 프로브에서 각 ISP 게이트웨이로 가는 Ping 모니터입니다. 이 모니터의 패킷 손실 및 지터 기준이 링크마다 경고를 보내며, **네트워크 → 토폴로지 → 지연 시간 매트릭스**는 모든 프로브와 모든 모니터를 한눈에 보여 줍니다.
- **트래픽.** SFOS는 NetFlow v5를 내보냅니다. 프로브의 플로 수집기가 기본으로 수신 대기하는 UDP 2055로 프로브에 보내면, 디바이스의 **트래픽** 페이지가 각 WAN 링크에서 누가 누구와 통신하는지 보여 줍니다. 자세한 내용은 [네트워크 트래픽](/docs/monitor/network-traffic)에 있습니다.

### syslog로 보는 게이트웨이와 SD-WAN

:::steps
1. 프로브의 syslog 수신기는 기본적으로 켜져 있습니다. 포트 5140에서 UDP와 TCP로 수신 대기하며(`PROBE_SYSLOG_RECEIVER_PORT`로 바꿀 수 있음), 프로브가 Docker에서 실행되면 포트를 게시하세요. 메시지는 호스트 이름이나 **기타 주소** 중 하나가 보낸 쪽의 주소인 네트워크 디바이스에 매칭되며, 디바이스의 **이벤트** 페이지와 **로그** 페이지에 나타납니다.
2. 방화벽의 **System services → Log settings**에서 프로브와 그 포트를 가리키는 syslog 서버를 추가하고, IPsec과 게이트웨이에 대한 **Event** 로그 유형과 **SD-WAN** 로그 유형을 체크하세요. SLA 로그는 체크할 때까지 꺼져 있습니다.
3. 파싱할 것은 없습니다. OneUptime이 방화벽의 `key=value` 필드를 `sophos.*` 속성으로 읽고, 거기서 터널, 게이트웨이, SD-WAN SLA 변화, 장애 조치, 로그인을 [네트워크 이벤트](/docs/monitor/network-events)로 읽어 냅니다. 디바이스의 **로그** 페이지에서 로그를 열면 사용 중인 SFOS 버전이 만드는 정확한 속성 이름을 볼 수 있습니다.
4. 디바이스의 **이벤트** 페이지에서 **경고 만들기**를 클릭하고 경고를 고릅니다. 내용이 채워진 [로그 모니터](/docs/monitor/logs-monitor)가 열리며, 터널이나 게이트웨이마다 따로 알리도록 **그룹화 기준 속성**이, 방화벽이 복구를 보고하면 각 경고가 닫히도록 **해결 기준 속성**이 설정되어 있습니다. 아래 행이 시작하기 좋은 세 가지입니다.
5. SD-WAN 품질을 차트로 그립니다. SD-WAN 로깅이 켜져 있으면 방화벽은 프로필과 게이트웨이마다 SLA 요약(`latency`, `jitter`, `packet_loss`)을 씁니다. **로그 → 설정 → 기록 규칙**에서 숫자마다 규칙을 하나씩 만드세요. 예를 들어 `sophos.gw_name`과 `sophos.profile_name`으로 그룹화한 `sophos.latency`의 평균입니다. 그런 다음 결과를 차트로 그리거나, 게이트웨이로 그룹화하는 [Metrics 모니터](/docs/monitor/metrics-monitor)로 경고를 거세요. [로그 기록 규칙](/docs/telemetry/log-recording-rules)에서 이 예시를 차례로 설명합니다.
:::

| 경고 | 세는 이벤트 | 경고 단위 | 닫는 이벤트 |
| --- | --- | --- | --- |
| VPN 터널이 다운될 때 | `vpn.tunnel_down` | `vpn.tunnel.name` | `vpn.tunnel_up` |
| WAN 링크가 다운될 때 | `gateway.down` | `network.gateway.name` | `gateway.up` |
| SD-WAN 링크가 SLA 미달 | `sdwan.sla_not_met` | `network.gateway.name` | `sdwan.sla_met` |

처음 두 가지는 **경고 만들기** 목록에 있고, 세 번째는 해당 이벤트 중 하나를 열어 **이 이벤트에 대한 경고 만들기**를 클릭합니다. syslog 이벤트는 SNMP 테이블을 보완합니다. 터널이 끊기는 순간 도착하며, 테이블은 한 번도 올라오지 않은 터널도 잡아냅니다.

### 트랩

Sophos의 모든 알림은 같은 트랩 `sfosNotification`(`1.3.6.1.4.1.2604.5.1.8.1.1`)이며, 이벤트는 `sfosTrapMessage`(`1.3.6.1.4.1.2604.5.1.8.1.2`)에 텍스트로 들어 있습니다. 한 종류의 이벤트에 알림을 걸려면 **SNMP 트랩 수신(트랩 OID)** 같음 `1.3.6.1.4.1.2604.5.1.8.1.1`과, 그 varbind에 대한 **SNMP 트랩 Varbind 값**(예: 포함 `IPSec`)을 결합하세요. 방화벽의 트랩 대상은 SNMP v2c로 설정하거나, OneUptime이 방화벽을 폴링할 때 쓰는 사용자와 함께 SNMPv3로 설정하세요. 프로브의 트랩 수신기는 v1, v2c, v3 트랩을 받습니다.

## Extreme Networks (EXOS / Switch Engine 및 Fabric Engine / VOSS)

| 보고 싶은 것 | 출처 |
| --- | --- |
| EXOS: CPU, 온도와 그 알람, 전원 상태, 전원 공급 장치, 팬, 슬롯별 메모리, 스택 멤버 | **Extreme Networks EXOS / Switch Engine** 템플릿 |
| Fabric Engine: 슬롯별 CPU와 메모리, 온도 센서, 팬, 전원 공급 장치, vIST 세션, I-SID 수 | **Extreme Networks Fabric Engine / VOSS** 템플릿 |
| 이웃 이름으로 명명된 모든 Fabric Connect(IS-IS) 인접 관계 | Fabric Engine 템플릿의 테이블 `isis_adjacencies` |
| 포트, LLDP 이웃, 네트워크 맵 | 두 경우 모두 인터페이스 워크 |

### 어느 템플릿인가

Extreme의 범용 하드웨어(5000 및 7000 시리즈)에서 실행되는 Fabric Engine은 EXOS와 같은 엔터프라이즈 번호를 보고합니다. 시스템 설명(`7520-48Y-8C-FabricEngine (9.0.4.0)`)만이 어떤 운영 체제가 실행 중인지 알려 줍니다. OneUptime은 둘 다 읽으므로 자동 적용과 디바이스 페이지의 제안이 알맞은 템플릿을 고르며, 구형 VSP 스위치는 Avaya/Nortel 아크를 보고하므로 바로 Fabric Engine으로 인식됩니다.

### 패브릭과 하드웨어 경고

Fabric Engine 스위치의 권장 경고에는 **Fabric Adjacencies (IS-IS): row unhealthy**가 포함되어, 인접 관계가 올라와 있지 않은 이웃마다 인시던트를 엽니다. Fabric Engine은 인접 관계가 바뀔 때 트랩 `rcnIsisPlsbAdjStateTrap`(`1.3.6.1.4.1.2272.1.21.0.281`)도 보내며, 이 트랩에 대한 **SNMP 트랩 수신(트랩 OID)** 기준은 다음 폴링 전에 몇 초 안에 알립니다.

전원 공급 장치, 팬, 온도 센서, 스택 멤버는 정상 값을 선언하는 테이블이므로, 각각 권장 경고에서 행별 경고를 받습니다.

### 플로와 Wi-Fi

EXOS와 Fabric Engine은 플로를 sFlow와 IPFIX로 내보냅니다. sFlow는 UDP 6343으로, IPFIX는 UDP 4739로 프로브에 보내면 디바이스의 **트래픽** 페이지에 트래픽이 표시됩니다. [네트워크 트래픽](/docs/monitor/network-traffic)을 참조하세요.

IQ Engine(HiveOS) 액세스 포인트와 ExtremeCloud IQ Controller에는 자체 벤더 템플릿이 있으며, 디바이스의 **Wi-Fi** 페이지를 채웁니다. [지원되는 Wi-Fi 벤더](/docs/monitor/network-device-monitor#지원되는-wi-fi-벤더)에서 Ubiquiti UniFi, HPE Aruba, TP-Link Omada, Juniper Mist와 함께 다룹니다.

## Cambium Networks (Enterprise Wi-Fi 및 cnMatrix)

### 액세스 포인트

:::steps
1. 액세스 포인트에서 SNMP를 켭니다. cnMaestro에서 SNMP는 AP 그룹별로 설정합니다. **Configuration → Wi-Fi Profiles → AP Groups → Management → SNMP**입니다. v2c 읽기 커뮤니티나 SNMPv3 사용자로 켜세요.
2. 각 액세스 포인트를 관리 주소와 그 자격 증명으로 추가하고, **Cambium Networks Enterprise Wi-Fi (cnPilot, XV, XE, XH)** 템플릿을 적용하거나 자동 적용을 켜세요.
3. 디바이스의 **Wi-Fi** 페이지를 엽니다. 켜진 무선 수, 클라이언트, SSID가 표시되고, 그다음 모든 무선의 대역, 채널, 주파수, 채널 폭, 송신 전력, 클라이언트, 노이즈 플로어, 에어타임과, 모든 SSID와 그 클라이언트가 표시됩니다. 주파수는 대역과 채널에서 계산되며, 액세스 포인트가 보고하지 않습니다.
:::

유용한 경고입니다. 모두 `wifi_radios` 테이블에 Row `*`로 걸어 무선마다 따로 알립니다.

| 경고 | 기준 |
| --- | --- |
| 꺼진 무선 | **SNMP 테이블 행 비정상 여부**, 권장 경고에 포함 |
| 송신 전력 변경 | **SNMP 테이블 값**, 열 TX Power, 계획한 전력과 같지 않음 |
| 붐비는 무선 | **SNMP 테이블 값**, 열 Clients, 한도보다 큼 |
| 시끄러운 채널 | **SNMP 테이블 값**, 열 Noise Floor, 보다 큼 `-80` |

모든 숫자 무선 값은 메트릭(`oneuptime.monitor.snmp.table.value`, 무선과 열마다 하나의 시계열)이기도 하므로, 채널, 전력, 클라이언트를 대시보드에서 시간에 따라 차트로 그릴 수 있습니다. 계속 바뀌는 채널은 DFS가 작동하고 있다는 뜻입니다.

Cambium은 펌웨어 6.5.3부터만 전체 클라이언트 수를 보고하며, 이전 펌웨어는 0을 반환합니다.

### cnMatrix 스위치

**Cambium Networks cnMatrix** 템플릿은 CPU, RAM, 플래시, 온도, 공급 전압을 수집하고, 팬, 이중화 전원 공급 장치, 각 포트의 PoE 전력 사용량을 테이블로 수집합니다. 포트와 LLDP 이웃은 다른 스위치와 마찬가지로 인터페이스 워크에서 옵니다.

### cnMaestro 알람

cnMaestro는 액세스 포인트가 오프라인이 되는 것 같은 알람을 HTTPS 웹후크로 보낼 수 있습니다. 이를 [Incoming Request 모니터](/docs/monitor/incoming-request-monitor)로 향하게 하면 그 알람이 SNMP 데이터 옆에서 OneUptime 인시던트가 됩니다.

## Brocade Fabric OS

| 보고 싶은 것 | 출처 |
| --- | --- |
| 스위치 상태, 펌웨어, CPU와 메모리 | SNMP, 벤더 템플릿 **Brocade Fabric OS (SAN switches)** |
| 스위치의 상태, 센서, 교체 가능 디바이스(FRU)를 행별로 | 템플릿의 테이블 `switch_status`, `sensors`, `frus` |
| 각 Fibre Channel 포트의 유형, 다운된 포트가 다운된 이유, 초당 오류, 폐기된 프레임과 크레딧 대기 | SW-MIB와 FCMGMT-MIB, 디바이스의 **인터페이스** 페이지 |
| 각 광 모듈의 수신·송신 전력, 온도, 전압과 바이어스 전류 | FA-EXT-MIB, **트랜시버** 카드 |
| 스위치 간 링크 다운, 패브릭 분할이나 재구성, 조닝 변경, MAPS 경고, FRU 변경 | SNMPv3 트랩 |

Fabric OS를 실행하는 모든 스위치와 디렉터는 `1.3.6.1.4.1.1588.2.1.1` 아래의 시스템 객체 ID를 보고하므로, 템플릿은 이들 모두에 적용되고 Brocade의 다른 제품에는 적용되지 않습니다. VDX와 SLX 스위치는 기존 템플릿을 유지합니다.

### Fabric OS에서 SNMP 설정

:::steps
1. 인증과 암호화(SHA와 AES)를 사용하는 SNMPv3 사용자를 추가합니다. `snmpconfig --set snmpv3`가 사용자, 프로토콜과 암호 문구를 묻습니다.
2. `snmpconfig --set mibCapability`로 FA-MIB를 켭니다. 각 포트의 64비트 오류 카운터와 광 모듈이 여기에 있습니다. 끄면 포트는 CRC 오류, 인코딩 오류, 클래스 3 폐기 프레임과 크레딧 대기만 32비트 카운터로 보고합니다.
3. OneUptime에서 관리 주소와 그 사용자로 스위치를 추가합니다. **Auto-Apply Vendor Health Template** 설정이 켜져 있으면 첫 폴링에서 **Brocade Fabric OS (SAN switches)** 템플릿이 적용되고, 아니면 디바이스의 **설정** 페이지에 있는 **Vendor Health Template** 항목에서 적용합니다.
:::

그러면 디바이스의 **인터페이스** 페이지가 각 Fibre Channel 포트에 E-Port나 F-Port 같은 유형을 표시하고, 다운된 포트가 다운된 이유를 `switchshow`와 같은 말(No light, No module, Disabled)로 알려 줍니다. **Fibre Channel 포트** 카드는 각 포트의 오류, 폐기된 프레임과 크레딧 카운터를 초당으로 차트에 그립니다.

포트의 CRC 오류, 잘못된 전송 워드, 링크 장애, 동기화와 신호 손실이 그 포트의 오류입니다. **SNMP 인터페이스 오류(초당)** 조건이 이를 경고하고, 권장 경고에는 10초에 한 번을 넘는 오류에서 발생하는 **Fibre Channel port errors** 경고가 포함됩니다. 폐기된 프레임과 크레딧 대기는 오류가 아닙니다. 그중 하나로 경고하려면 **SNMP Fibre Channel 카운터(초당)** 조건을 사용합니다.

### Virtual Fabrics

Virtual Fabrics를 쓰는 섀시는 논리 스위치마다 자체 SNMPv3 컨텍스트(`VF:`와 논리 스위치의 패브릭 ID)로 응답합니다. 논리 스위치마다 디바이스를 하나씩, 모두 섀시의 관리 주소로 추가하고, 각각 **SNMP v3 컨텍스트** 값(`VF:128`, `VF:20`)을 설정합니다. 컨텍스트가 없는 디바이스는 기본 논리 스위치를 읽습니다.

### Brocade 트랩

Fabric OS는 트랩을 SNMPv3로 보냅니다. `snmpconfig --set snmpv3`로 OneUptime이 폴링에 쓰는 사용자의 트랩 수신자로 UDP 포트 162의 프로브를 추가합니다. 프로브는 자신이 폴링하는 디바이스의 사용자가 보낸 SNMPv3 트랩을 받습니다([SNMPv3 트랩과 inform](/docs/monitor/network-device-monitor#snmpv3-트랩과-inform) 참고). 각 논리 스위치의 트랩은 그 컨텍스트를 밝히므로 그 디바이스에서만 발생합니다. Fabric OS 업그레이드로 개별 트랩이 다시 꺼질 수 있습니다. 업그레이드 후 `snmpconfig --show mibCapability`로 확인하고, `snmpconfig --enable mibCapability -mib_name SW-MIB -trap_name swFCPortScn`으로 다시 켭니다.

Brocade 스위치의 권장 경고에는 중요한 패브릭 이벤트마다 하나씩 포함됩니다. **Inter-switch link down** (E-Port가 오프라인이 됨), **Fabric segmented**, **Fabric reconfigured**, **Zone configuration changed**, **MAPS alert**, **Field-replaceable unit changed**입니다.

## Cisco MDS 9000

| 보고 싶은 것 | 출처 |
| --- | --- |
| CPU와 메모리 | SNMP, 벤더 템플릿 **Cisco MDS 9000 (SAN switches)** |
| 전원 공급 장치, 모듈과 팬 트레이를 행별로 | 템플릿의 테이블 `power_supplies`, `modules`, `fan_trays` |
| 모든 VSAN과 그 상태 | 템플릿의 테이블 `vsans` |
| 각 fc 인터페이스의 유형, 다운된 인터페이스가 다운된 이유, 초당 오류, 폐기된 프레임, 크레딧 손실과 크레딧 대기 | CISCO-FC-FE-MIB, 디바이스의 **인터페이스** 페이지 |
| 각 광 모듈의 측정값과 경보 임계값 | CISCO-ENTITY-SENSOR-MIB, **트랜시버** 카드 |
| 포트 모니터 경보, 링크 다운, 존, VSAN, 패브릭과 FRU 변경 | 트랩 |

MDS는 Cisco의 엔터프라이즈 번호를 다른 모든 Cisco 디바이스와 공유하므로, OneUptime은 모델이나 `Cisco NX-OS(tm) m9`로 시작하는 시스템 설명으로 MDS를 알아봅니다. IOS, IOS-XE, Nexus 스위치는 기존 Cisco 템플릿을 유지합니다.

### NX-OS에서 SNMP 설정

:::steps
1. 읽기 전용 SNMPv3 사용자를 추가합니다: `snmp-server user oneuptime network-operator auth sha <auth-passphrase> priv aes-128 <priv-passphrase>`. `network-operator` 역할은 읽기만 하고 아무것도 바꿀 수 없습니다.
2. 그 사용자로 트랩을 프로브에 보냅니다: `snmp-server host <probe-address> traps version 3 priv oneuptime`.
3. 기본으로 꺼져 있는 트랩을 켭니다: `snmp-server enable traps zone`, `snmp-server enable traps vsan`, `snmp-server enable traps fcdomain`, `snmp-server enable traps fspf`, 그리고 광 모듈용 `snmp-server enable traps link cisco-xcvr-mon-status-chg`.
4. OneUptime에서 관리 주소와 그 사용자로 스위치를 추가합니다. **Cisco MDS 9000 (SAN switches)** 템플릿도 같은 방식으로 적용됩니다.
:::

MDS의 권장 경고에는 인터페이스마다 한 번씩 **Credit loss (slow drain)** 경고와 **Timeout discards (slow drain)** 경고가 포함됩니다. 버퍼 크레딧을 돌려주지 않는 호스트나 어레이는 그 뒤의 모든 흐름을 느리게 하고, 이 카운터들이 가장 먼저 그것을 보여 줍니다.

### 포트 모니터 경보

MDS 포트 모니터 정책은 포트의 카운터가 임계값을 넘으면 RMON 경보를 발생시킵니다. 권장 경고에는 **Port monitor alarm** 경고가 포함되며, 그 경고는 "Port monitor: Credit loss rising on fc1/5"처럼 카운터와 인터페이스를 밝힙니다. 슬로 드레인을 감시하는 정책의 예입니다:

```text
port-monitor name slow-drain
  logical-type edge
  counter credit-loss-reco poll-interval 1 delta rising-threshold 1 event 4 falling-threshold 0 event 4
  counter timeout-discards poll-interval 60 delta rising-threshold 200 event 4 falling-threshold 10 event 4
port-monitor activate slow-drain
```

## 문제 해결

:::details IPsec Tunnels 테이블에 상태가 없음
터널 상태에는 SFOS v20 이상이 필요합니다. 자격 증명의 SNMP 뷰에 Sophos 엔터프라이즈 트리(`1.3.6.1.4.1.2604`)가 포함되는지도 확인하세요. 제한된 v3 사용자는 시스템 그룹과 IF-MIB만 보는 경우가 많습니다.
:::

:::details 방화벽에서 syslog가 도착하지 않음
프로브는 `PROBE_SYSLOG_RECEIVER_ENABLED=false`로 시작하지 않은 한 포트 5140에서 UDP와 TCP로 syslog를 수신합니다. 프로브가 Docker에서 실행되면 그 포트, 또는 설정한 `PROBE_SYSLOG_RECEIVER_PORT`를 게시하세요. 메시지는 보낸 쪽의 주소로 디바이스에 매칭되므로, OneUptime에 있는 방화벽의 호스트 이름이나 **기타 주소** 중 하나가 syslog를 보내는 주소여야 합니다. 그렇게 될 때까지는 네트워크의 **이벤트** 페이지에 **아직 디바이스가 아님**으로 나열됩니다.
:::

:::details Fabric Engine 스위치에 EXOS 템플릿이 적용됨
템플릿은 스위치의 시스템 설명으로 고릅니다. 디바이스의 개요에 Fabric Engine이라고 적힌 설명(예: `7520-48Y-8C-FabricEngine (9.0.4.0)`)이 표시되는지 확인하세요. 표시된다면 EXOS OID와 테이블을 제거하고 **Vendor Health Template**에서 **Extreme Networks Fabric Engine / VOSS**를 적용하세요.
:::

:::details Cambium 액세스 포인트의 클라이언트가 0으로 보고됨
전체 클라이언트 수에는 펌웨어 6.5.3 이상이 필요합니다. 이전 펌웨어에서도 무선은 채널, 전력, 노이즈 플로어를 보고합니다.
:::

## 다음 단계

:::cards
- [네트워크 디바이스 모니터](/docs/monitor/network-device-monitor): 디바이스가 수집하는 모든 것과 경고를 걸 수 있는 모든 기준.
- [네트워크 이벤트](/docs/monitor/network-events): 각 벤더의 syslog가 알려 주는 내용을 이벤트와 경고로.
- [로그 파이프라인](/docs/telemetry/log-pipelines): 방화벽 로그를 속성으로 파싱합니다.
- [로그 모니터](/docs/monitor/logs-monitor): 터널이나 게이트웨이마다 한 번씩 알립니다.
:::
