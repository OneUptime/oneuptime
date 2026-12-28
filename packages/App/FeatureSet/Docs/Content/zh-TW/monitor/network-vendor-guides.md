# 網路設備廠商指南(Sophos、Extreme、Cambium)

如何用 OneUptime 端對端監控三種常見環境：帶有 IPsec 通道、WAN 連結和 SD-WAN 的 Sophos Firewall（XGS、SFOS）；帶有 Fabric 的 Extreme Networks 交換器（EXOS / Switch Engine 和 Fabric Engine / VOSS）；以及 Cambium Networks cnMatrix 交換器和 Enterprise Wi-Fi 存取點，細到每個射頻的頻道和發射功率。這些指南也涵蓋 SAN 交換器（Brocade Fabric OS 和 Cisco MDS 9000），細到每個 Fibre Channel 連接埠的錯誤。

:::cards
- [Sophos Firewall](#sophos-firewall-xgs-sfos): 通道、WAN 連結、閘道和 SD-WAN。
- [Extreme Networks](#extreme-networks-exos-switch-engine-和-fabric-engine-voss): 交換器、Fabric 及其硬體。
- [Cambium Networks](#cambium-networks-enterprise-wi-fi-和-cnmatrix): 細到每個射頻的存取點，以及 cnMatrix 交換器。
- [Brocade Fabric OS](#brocade-fabric-os): Fibre Channel 連接埠、光學模組、感測器和 Fabric 事件。
- [Cisco MDS 9000](#cisco-mds-9000): Fibre Channel 介面、VSAN、慢速排空和連接埠監控警報。
:::

## 運作方式

每份指南都使用相同的組成部分：

```mermaid title="每份廠商指南使用的組成部分"
flowchart TB
    Device["防火牆、交換器或<br/>存取點"]
    Probe["探測器"]
    Snmp["廠商範本：<br/>健康 OID 和 SNMP 表格"]
    Syslog["Syslog：日誌管道、<br/>日誌監測器、記錄規則"]
    Monitor["帶有建議警示的<br/>Network Device 監測器"]
    Incident["事件和警示"]
    Device -->|"SNMP"| Probe
    Device -->|"Syslog 和 Trap"| Probe
    Probe --> Snmp
    Probe --> Syslog
    Snmp --> Monitor
    Monitor --> Incident
    Syslog --> Incident
```

- 每台設備一個[網路裝置](/docs/monitor/network-device-monitor)，由能到達它的探測器輪詢，並帶有一個廠商範本，提供合適的健康 OID 和 [SNMP 表格](/docs/monitor/network-device-monitor#snmp-表格)。
- 每台裝置一個用於警示的 網路裝置 監測器。從裝置頁面建立它，[建議警示](/docs/monitor/network-device-monitor#建議警示套件)就會自動填入，其中包括為每個知道何謂健康的表格設定的依列警示。對於裝置群，[警示策略](/docs/monitor/network-device-monitor#警示策略)會在每台裝置上維持一個監測器。
- 對於廠商只在日誌中回報的內容：傳送到探測器的 syslog（OneUptime 會自行把它讀取為[網路事件](/docs/monitor/network-events)）、依通道或閘道各發一次警示的[帶有 Group By 的日誌監測器](/docs/monitor/logs-monitor#依群組警示group-by)，以及把這些日誌中的數字繪製成圖表的[日誌記錄規則](/docs/telemetry/log-recording-rules)。

## Sophos Firewall (XGS / SFOS)

| 你想看到的 | 來自哪裡 |
| --- | --- |
| 防火牆健康狀況：記憶體、磁碟、交換空間、HA 狀態、IPsec 服務、每個核心的 CPU | SNMP，使用 **Sophos Firewall (SFOS / XGS)** 廠商範本 |
| 每條 IPsec 通道的狀態，依名稱 | SNMP 表格 `ipsec_tunnels`（SFOS v20 及更新版本） |
| 每條 WAN 連結的狀態、傳輸量、使用率和錯誤 | WAN 連接埠的介面遍歷 |
| 每條 WAN 連結的延遲、封包遺失率和抖動 | 來自 OneUptime 探測器的 Ping 監測器和裝置輪詢 |
| 閘道上線和停擺、SD-WAN SLA 是否達標、SD-WAN 路由變化 | 防火牆的 syslog |
| 每個閘道的 SD-WAN 延遲、抖動和封包遺失率圖表 | 以 SD-WAN SLA 日誌為基礎的日誌記錄規則 |

不論哪個 SFOS 版本，Sophos 都不會透過 SNMP 回報閘道或 SD-WAN 的健康狀況：這些資訊只存在於防火牆的日誌和 Sophos Central 的警示中，所以最後三列要透過 syslog 實現。

### 註冊防火牆

:::steps
1. 在防火牆上，在 **Administration → SNMP** 下開啟 SNMP：新增一個 SNMPv3 使用者或 v2c 社群字串，並允許探測器的位址查詢它。
2. 在 OneUptime 中，前往**網路 → 裝置**，按一下 **新增裝置**。輸入防火牆的管理位址，選擇一個能到達它的探測器，並在 **SNMP** 下新增 SNMP 憑證。
3. 在裝置的**設定**頁面上，在 **Polling & Data Collection** 下，從 **Vendor Health Template** 套用 **Sophos Firewall (SFOS / XGS)** 範本，並從 **Add a Vendor's Tables** 新增其表格。或者開啟 **Auto-Apply Vendor Health Template**，首次輪詢會同時完成這兩項。
:::

下一次輪詢後，裝置的 **SNMP 表格** 頁面會列出每個 IPsec 連線及其狀態（active、inactive、partially active），以及各個 CPU 核心。SFOS 從 196608 開始為其核心編號，這就是 CPU 來自表格而不是單一 `hrProcessorLoad.1` 的原因。

### 為每條 IPsec 通道發出警示

在裝置頁面上按一下**建立監測器**。建議警示包括 **IPsec Tunnels: row unhealthy**，也就是在 `ipsec_tunnels` 表格上 Row 為 `*` 的 **SNMP 表格列是否不健康** 條件：它會為每條非 active 的通道開啟一個以通道命名的事件，並在通道恢復時逐一解決。

Sophos 回報為 active 的通道只表示其安全關聯已建立。若要證明有流量通過，請從一個站點的探測器向每條通道另一端的主機新增 [Ping 監測器](/docs/monitor/ping-monitor)，並在**網路 → 拓撲 → 站點鏈路** 下把通道繪製為兩個[站點](/docs/monitor/network-sites)之間的站點連結，綁定到該監測器：地圖上的連結隨後會顯示該監測器的顏色。

### WAN 連結

- **連接埠健康狀況。** 介面遍歷已經測量了每個 WAN 連接埠的狀態、輸入和輸出位元、使用率和錯誤。在防火牆的監測器上，將**介面**設為 WAN 連接埠名稱（或設為 `*` 表示每個連接埠）的 **SNMP 介面是否停擺** 或 **SNMP 介面使用率（%）** 條件會依連結發出警示。
- **路徑品質。** 每條連結的延遲、封包遺失率和抖動從防火牆外部測量：從 OneUptime 雲端探測器到每條 WAN 連結公用位址的 Ping 監測器，以及從站點的探測器到每個 ISP 閘道的 Ping 監測器。這些監測器上的封包遺失率和抖動條件會依連結發出警示，**網路 → 拓撲 → 延遲矩陣** 則可以一眼看到每個探測器與每個監測器的對照。
- **流量。** SFOS 會匯出 NetFlow v5。把它傳送到探測器的 UDP 2055（探測器的流收集器預設在此監聽），裝置的 **流量** 頁面就會顯示每條 WAN 連結上誰在跟誰通訊；詳情請見[網路流量](/docs/monitor/network-traffic)。

### 從 syslog 取得閘道和 SD-WAN 資訊

:::steps
1. 探測器的 syslog 接收器預設為開啟。它在連接埠 5140 上透過 UDP 和 TCP 監聽（可用 `PROBE_SYSLOG_RECEIVER_PORT` 變更）；如果探測器在 Docker 中執行，請發布該連接埠。訊息會比對到主機名稱或某個**其他位址**是傳送方位址的網路裝置，並顯示在裝置的**事件**和**日誌**頁面上。
2. 在防火牆上，在 **System services → Log settings** 下新增指向探測器和該連接埠的 syslog 伺服器，並勾選 IPsec 和閘道的 **Event** 日誌類型以及 **SD-WAN** 日誌類型：在勾選之前，SLA 日誌一直處於關閉狀態。
3. 不需要剖析。OneUptime 會把防火牆的 `key=value` 欄位讀取為 `sophos.*` 屬性，並從中讀出通道、閘道、SD-WAN SLA 變化、容錯移轉和登入，作為[網路事件](/docs/monitor/network-events)。在裝置的**日誌**頁面上開啟一則日誌，即可看到你的 SFOS 版本產生的確切屬性名稱。
4. 在裝置的**事件**頁面上按一下**建立警示**並選擇一個警示。它會開啟一個已填好的[日誌監測器](/docs/monitor/logs-monitor)，其中設定了 **依屬性分組**，讓每條通道或每個閘道單獨發出警示，並設定了**依屬性解決**，讓每個警示在防火牆回報恢復時關閉。下表中的三列是可以先建立的監測器。
5. 繪製 SD-WAN 品質圖表：開啟 SD-WAN 日誌後，防火牆會依設定檔和閘道寫入 SLA 摘要（`latency`、`jitter`、`packet_loss`）。在**日誌 → 設定 → 記錄規則**下，為每個數字建立一條規則，例如依 `sophos.gw_name` 和 `sophos.profile_name` 分組的 `sophos.latency` 平均值，然後繪製結果圖表，或用依閘道分組的 [Metrics 監測器](/docs/monitor/metrics-monitor)為其發出警示。[日誌記錄規則](/docs/telemetry/log-recording-rules)逐步講解了這個範例。
:::

| 警示 | 計算的事件 | 每個警示對應 | 由什麼關閉 |
| --- | --- | --- | --- |
| VPN 通道中斷 | `vpn.tunnel_down` | `vpn.tunnel.name` | `vpn.tunnel_up` |
| WAN 鏈路中斷 | `gateway.down` | `network.gateway.name` | `gateway.up` |
| SD-WAN 鏈路低於其 SLA | `sdwan.sla_not_met` | `network.gateway.name` | `sdwan.sla_met` |

前兩個在**建立警示**清單中；第三個需要開啟它的某個事件，然後按一下**為此事件建立警示**。syslog 事件補足了 SNMP 表格：它們在通道中斷的那一刻到達，而表格還能發現從未建立起來的通道。

### Trap

每則 Sophos 通知都是同一個 Trap `sfosNotification`（`1.3.6.1.4.1.2604.5.1.8.1.1`），事件以文字形式放在 `sfosTrapMessage`（`1.3.6.1.4.1.2604.5.1.8.1.2`）中。若要為某一類事件發出警示，請把 **收到的 SNMP Trap（Trap OID）** 等於 `1.3.6.1.4.1.2604.5.1.8.1.1` 與針對該 varbind 的 **SNMP Trap Varbind 值** 結合起來，例如包含 `IPSec`。把防火牆的 Trap 目的地設為 SNMP v2c，或設為 SNMPv3 並使用 OneUptime 輪詢該防火牆所用的使用者：探測器的 Trap 接收器接收 v1、v2c 和 v3 Trap。

## Extreme Networks (EXOS / Switch Engine 和 Fabric Engine / VOSS)

| 你想看到的 | 來自哪裡 |
| --- | --- |
| EXOS：CPU、溫度及其警報、電源狀態、電源供應器、風扇、每個插槽的記憶體、堆疊成員 | **Extreme Networks EXOS / Switch Engine** 範本 |
| Fabric Engine：每個插槽的 CPU 和記憶體、溫度感測器、風扇、電源供應器、vIST 工作階段、I-SID 數量 | **Extreme Networks Fabric Engine / VOSS** 範本 |
| 每個 Fabric Connect（IS-IS）相鄰關係，依其鄰居命名 | Fabric Engine 範本的表格 `isis_adjacencies` |
| 連接埠、LLDP 鄰居、網路地圖 | 兩者都來自介面遍歷 |

### 選擇哪個範本

執行在 Extreme 通用硬體（5000 和 7000 系列）上的 Fabric Engine 回報的企業編號與 EXOS 相同：只有其系統描述（`7520-48Y-8C-FabricEngine (9.0.4.0)`）能說明正在執行哪個作業系統。OneUptime 會同時讀取兩者，所以自動套用和裝置頁面的建議都會選出正確的範本；較舊的 VSP 交換器回報的是 Avaya/Nortel 的 arc，會直接被辨識為 Fabric Engine。

### Fabric 和硬體警示

Fabric Engine 交換器上的建議警示包括 **Fabric Adjacencies (IS-IS): row unhealthy**，為相鄰關係未建立的每個鄰居開啟一個事件。Fabric Engine 還會在相鄰關係變化時傳送一個 Trap，也就是 `rcnIsisPlsbAdjStateTrap`（`1.3.6.1.4.1.2272.1.21.0.281`），針對它的 **收到的 SNMP Trap（Trap OID）** 條件能在幾秒內、趕在下一次輪詢之前發出警示。

電源供應器、風扇、溫度感測器和堆疊成員都是宣告了健康值的表格，所以它們在建議警示中各有一個依列警示。

### 流和 Wi-Fi

EXOS 和 Fabric Engine 會以 sFlow 和 IPFIX 匯出流。把 sFlow 傳送到探測器的 UDP 6343，或把 IPFIX 傳送到 UDP 4739，裝置的 **流量** 頁面就會顯示其流量；請參閱[網路流量](/docs/monitor/network-traffic)。

IQ Engine（HiveOS）存取點和 ExtremeCloud IQ Controller 有各自的廠商範本，會填入裝置的 **Wi-Fi** 頁面。[支援的 Wi-Fi 廠商](/docs/monitor/network-device-monitor#支援的-wi-fi-廠商)介紹了它們，以及 Ubiquiti UniFi、HPE Aruba、TP-Link Omada 和 Juniper Mist。

## Cambium Networks (Enterprise Wi-Fi 和 cnMatrix)

### 存取點

:::steps
1. 在存取點上開啟 SNMP。在 cnMaestro 中，SNMP 依 AP 群組設定：**Configuration → Wi-Fi Profiles → AP Groups → Management → SNMP**。使用 v2c 唯讀社群字串或 SNMPv3 使用者開啟它。
2. 用管理位址和這些憑證新增每個存取點，並套用 **Cambium Networks Enterprise Wi-Fi (cnPilot, XV, XE, XH)** 範本，或開啟自動套用。
3. 開啟裝置的 **Wi-Fi** 頁面。它會顯示有多少射頻開啟、用戶端和 SSID，接著是每個射頻的頻段、頻道、頻率、頻道頻寬、發射功率、用戶端、雜訊底限和空中時間，以及每個 SSID 及其用戶端。頻率根據頻段和頻道計算得出；存取點本身不回報它。
:::

有用的警示，全部設定在 `wifi_radios` 表格上，Row 為 `*`，讓每個射頻單獨發出警示：

| 警示 | 條件 |
| --- | --- |
| 射頻被關閉 | **SNMP 表格列是否不健康**，屬於建議警示 |
| 發射功率發生變化 | **SNMP 表格值**，欄 TX Power，不等於你規劃的功率 |
| 擁擠的射頻 | **SNMP 表格值**，欄 Clients，大於你的上限 |
| 雜訊多的頻道 | **SNMP 表格值**，欄 Noise Floor，大於 `-80` |

每個數值型射頻值也是一個指標（`oneuptime.monitor.snmp.table.value`，每個射頻和每一欄一個序列），所以頻道、功率和用戶端可以在儀表板上隨時間繪製圖表；不斷變化的頻道表示 DFS 正在運作。

Cambium 只從韌體 6.5.3 起回報用戶端總數；更早的韌體會傳回 0。

### cnMatrix 交換器

**Cambium Networks cnMatrix** 範本會收集 CPU、RAM、快閃記憶體、溫度和供電電壓，並以表格形式收集風扇、備援電源供應器和每個連接埠的 PoE 耗電量。連接埠和 LLDP 鄰居與任何交換器一樣來自介面遍歷。

### cnMaestro 警報

cnMaestro 可以把它的警報（例如存取點離線）傳送到 HTTPS Webhook。把它指向一個 [Incoming Request 監測器](/docs/monitor/incoming-request-monitor)，即可把這些警報變成與 SNMP 資料並列的 OneUptime 事件。

## Brocade Fabric OS

| 你想看到的 | 來自哪裡 |
| --- | --- |
| 交換器狀態、韌體、CPU 和記憶體 | SNMP，使用廠商範本 **Brocade Fabric OS (SAN switches)** |
| 交換器的狀態、感測器和可更換元件（FRU），逐列顯示 | 範本的表格 `switch_status`、`sensors` 和 `frus` |
| 每個 Fibre Channel 連接埠的類型、中斷的連接埠中斷的原因，以及每秒的錯誤、捨棄的訊框和額度等待 | SW-MIB 和 FCMGMT-MIB，在裝置的 **介面** 頁面 |
| 每個光學模組的接收和發送功率、溫度、電壓和偏壓電流 | FA-EXT-MIB，在 **收發器** 卡片上 |
| 交換器間連結中斷、Fabric 分裂或重新設定、分區變更、MAPS 警示、FRU 變更 | SNMPv3 trap |

每台執行 Fabric OS 的交換器和導向器都回報 `1.3.6.1.4.1.1588.2.1.1` 下的系統物件 ID，因此範本適用於這些裝置，而不適用於 Brocade 的其他產品：VDX 和 SLX 交換器保留原有範本。

### 在 Fabric OS 上設定 SNMP

:::steps
1. 新增一個具備驗證和加密（SHA 和 AES）的 SNMPv3 使用者：`snmpconfig --set snmpv3` 會詢問使用者、通訊協定和密語。
2. 用 `snmpconfig --set mibCapability` 開啟 FA-MIB。它包含每個連接埠的 64 位元錯誤計數器及其光學模組；沒有它，連接埠只以 32 位元計數器回報 CRC 錯誤、編碼錯誤、捨棄的第 3 類訊框和額度等待。
3. 在 OneUptime 中，用交換器的管理位址和該使用者新增交換器。開啟 **Auto-Apply Vendor Health Template** 時，第一次輪詢會套用範本 **Brocade Fabric OS (SAN switches)**；否則在裝置的 **設定** 頁面的 **Vendor Health Template** 中套用。
:::

之後，裝置的 **介面** 頁面會為每個 Fibre Channel 連接埠標出類型（例如 E-Port 或 F-Port），並像 `switchshow` 一樣說明中斷的連接埠中斷的原因：No light、No module、Disabled。它的 **Fibre Channel 連接埠** 卡片依秒繪製每個連接埠的錯誤、捨棄的訊框和額度計數器。

連接埠的 CRC 錯誤、無效傳輸字組、連結故障以及同步和訊號遺失就是它的錯誤：**SNMP 介面錯誤（每秒）** 據此發出警示，建議的警示包含 **Fibre Channel port errors**，在十秒超過一個錯誤時觸發。捨棄的訊框和額度等待不是錯誤；要依其中之一發出警示，請使用 **SNMP Fibre Channel 計數器（每秒）**。

### Virtual Fabrics

啟用 Virtual Fabrics 的機箱在各自的 SNMPv3 內容中回應每個邏輯交換器：`VF:` 加上邏輯交換器的 Fabric ID。為每個邏輯交換器新增一台裝置，都使用機箱的管理位址，並為每台設定 **SNMP v3 內容**（`VF:128`、`VF:20`）；沒有內容的裝置讀取預設邏輯交換器。

### Brocade trap

Fabric OS 透過 SNMPv3 傳送 trap。用 `snmpconfig --set snmpv3` 把探測器新增為 OneUptime 輪詢所用使用者的 trap 接收端，UDP 連接埠 162：探測器接收它所輪詢裝置的使用者傳來的 SNMPv3 trap（請參閱 [SNMPv3 trap 和 inform](/docs/monitor/network-device-monitor#snmpv3-trap-和-inform)），每個邏輯交換器的 trap 都帶有它的內容，因此只在它的裝置上觸發。Fabric OS 升級可能會重新關閉個別 trap：升級後用 `snmpconfig --show mibCapability` 檢查，並用 `snmpconfig --enable mibCapability -mib_name SW-MIB -trap_name swFCPortScn` 重新開啟。

Brocade 交換器的建議警示為每個重要的 Fabric 事件各包含一項：**Inter-switch link down**（E-Port 離線）、**Fabric segmented**、**Fabric reconfigured**、**Zone configuration changed**、**MAPS alert** 和 **Field-replaceable unit changed**。

## Cisco MDS 9000

| 你想看到的 | 來自哪裡 |
| --- | --- |
| CPU 和記憶體 | SNMP，使用廠商範本 **Cisco MDS 9000 (SAN switches)** |
| 電源供應器、模組和風扇托盤，逐列顯示 | 範本的表格 `power_supplies`、`modules` 和 `fan_trays` |
| 每個 VSAN 及其狀態 | 範本的表格 `vsans` |
| 每個 fc 介面的類型、中斷的介面中斷的原因，以及每秒的錯誤、捨棄的訊框、額度遺失和額度等待 | CISCO-FC-FE-MIB，在裝置的 **介面** 頁面 |
| 每個光學模組的讀數和警報臨界值 | CISCO-ENTITY-SENSOR-MIB，在 **收發器** 卡片上 |
| 連接埠監控警報、連結中斷、分區、VSAN、Fabric 和 FRU 變更 | Trap |

MDS 與所有其他 Cisco 裝置共用 Cisco 的企業編號，因此 OneUptime 透過型號或以 `Cisco NX-OS(tm) m9` 開頭的系統描述辨識它：IOS、IOS-XE 和 Nexus 交換器保留原有的 Cisco 範本。

### 在 NX-OS 上設定 SNMP

:::steps
1. 新增一個唯讀 SNMPv3 使用者：`snmp-server user oneuptime network-operator auth sha <auth-passphrase> priv aes-128 <priv-passphrase>`。`network-operator` 角色只能讀取，不能變更任何內容。
2. 以該使用者向探測器傳送 trap：`snmp-server host <probe-address> traps version 3 priv oneuptime`。
3. 開啟預設關閉的 trap：`snmp-server enable traps zone`、`snmp-server enable traps vsan`、`snmp-server enable traps fcdomain`、`snmp-server enable traps fspf`，以及用於光學模組的 `snmp-server enable traps link cisco-xcvr-mon-status-chg`。
4. 在 OneUptime 中，用交換器的管理位址和該使用者新增交換器：範本 **Cisco MDS 9000 (SAN switches)** 以相同方式套用。
:::

MDS 的建議警示包含 **Credit loss (slow drain)** 和 **Timeout discards (slow drain)**，每個介面一次：不再歸還緩衝區額度的主機或儲存陣列會拖慢其後的每個流量，而這些計數器最先顯示出來。

### 連接埠監控警報

MDS 的連接埠監控原則在連接埠計數器越過臨界值時觸發 RMON 警報。建議的警示包含 **Port monitor alarm**，其警示會寫明計數器和介面，例如 "Port monitor: Credit loss rising on fc1/5"。一個監視慢速排空的原則：

```text
port-monitor name slow-drain
  logical-type edge
  counter credit-loss-reco poll-interval 1 delta rising-threshold 1 event 4 falling-threshold 0 event 4
  counter timeout-discards poll-interval 60 delta rising-threshold 200 event 4 falling-threshold 10 event 4
port-monitor activate slow-drain
```

## 疑難排解

:::details IPsec Tunnels 表格沒有狀態
通道狀態需要 SFOS v20 或更新版本。還要檢查你憑證的 SNMP 檢視是否包含 Sophos 企業樹（`1.3.6.1.4.1.2604`）：受限的 v3 使用者通常只能看到系統群組和 IF-MIB。
:::

:::details 收不到防火牆的 syslog
除非探測器是以 `PROBE_SYSLOG_RECEIVER_ENABLED=false` 啟動的，否則它會在連接埠 5140 上透過 UDP 和 TCP 監聽 syslog：如果探測器在 Docker 中執行，請發布該連接埠或你的 `PROBE_SYSLOG_RECEIVER_PORT`。訊息會依傳送方的位址比對到裝置，所以防火牆在 OneUptime 中的主機名稱或其某個**其他位址**必須是它傳送 syslog 時使用的位址；在此之前，這些訊息會以**尚未成為裝置**列在網路的**事件**頁面上。
:::

:::details Fabric Engine 交換器被套用了 EXOS 範本
範本是根據交換器的系統描述選擇的。檢查裝置的概覽是否顯示了提到 Fabric Engine 的描述（例如 `7520-48Y-8C-FabricEngine (9.0.4.0)`）；如果是，請移除 EXOS 的 OID 和表格，並從 **Vendor Health Template** 套用 **Extreme Networks Fabric Engine / VOSS**。
:::

:::details Cambium 存取點回報 0 個用戶端
用戶端總數需要韌體 6.5.3 或更新版本。在更早的韌體上，射頻仍會回報其頻道、功率和雜訊底限。
:::

## 後續步驟

:::cards
- [網路設備監控](/docs/monitor/network-device-monitor): 裝置收集的一切，以及它可以發出警示的每個條件。
- [網路事件](/docs/monitor/network-events): 各廠商 syslog 的內容，以事件和警示的形式呈現。
- [日誌管道](/docs/telemetry/log-pipelines): 把防火牆日誌解析為屬性。
- [日誌監控](/docs/monitor/logs-monitor): 依通道或閘道各發一次警示。
:::
