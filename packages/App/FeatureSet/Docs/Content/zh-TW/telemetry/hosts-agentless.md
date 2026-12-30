# 免代理程式的主機

無需在目標機器上安裝軟體，即可監控 Linux、FreeBSD、OpenBSD 與 Windows 伺服器、支援 SNMP 的主機與裝置以及裸機 BMC。OneUptime 探測器會使用唯讀命令輪詢每台主機，並將收集到的資料轉換為與 [OpenTelemetry Collector](/docs/telemetry/hosts) 所傳送相同的 OpenTelemetry 指標，因此每個 **主機** 頁面、健康狀態規則以及 [主機監控](/docs/monitor/host-monitor) 範本的運作方式完全一致。

:::cards
- [收集器還是探測器？](#收集器還是探測器): 比較免代理程式輪詢與 OpenTelemetry Collector。
- [開始之前](#開始之前): 設定自訂探測器並準備最小權限的唯讀認證。
- [新增免代理程式的主機](#新增免代理程式的主機): 建立認證設定檔、測試連線並信任指紋。
- [疑難排解](#疑難排解): 解決指紋、驗證、權限與連線能力錯誤。
:::

## 運作方式

```mermaid
flowchart TB
    OU["OneUptime"] -->|"每 10 秒輪詢<br/>待收集主機"| P["你的探測器"]
    P -->|"SSH、WinRM、<br/>SNMP 或 Redfish"| H["Linux、Windows、<br/>SNMP 或 BMC 主機"]
    P -->|"透過 HTTPS 傳送<br/>OTLP 指標"| OU
    OU --> V["主機頁面、健康狀態<br/>與主機監測器"]
```

每 10 秒，你的探測器就會向 OneUptime 詢問待收集的主機以及待執行的連線測試。針對每台待收集主機，探測器會透過設定好的通訊協定建立連線並執行唯讀查詢，將讀數轉換為標準的 OpenTelemetry `system.*`、`process.*`、`systemd.unit.state`、`windows.service.status` 與 `hw.*` 指標，然後上傳至 OneUptime。所有現有的主機檢視畫面、健康狀態檢查和警示範本都會以與收集器管理的主機完全相同的方式評估這些指標。

## 收集器還是探測器？

| | OpenTelemetry Collector | 探測器（本頁） |
| --- | --- | --- |
| 主機上的軟體 | `otelcol-contrib` 與 `opampsupervisor` | 無 |
| CPU、記憶體、磁碟、網路、處理程序、服務 | 包含 | [協定能讀取的內容](#每種協定讀取的內容) |
| 裸機硬體（電源供應器、風扇、溫度、RAID） | 不包含 | 包含（Redfish BMC） |
| 系統日誌、Windows 事件記錄、持續效能分析 | 包含 | 不包含（隨時可切換至收集器） |
| 網路方向 | 由每台主機對外連線的 HTTPS | 由探測器連入每台主機 |
| 單次收集的最大報告大小 | 無限制 | 16 MiB |
| 最適合的情境 | 需要日誌與深入遙測的正式環境主機 | 高度管控的主機、Windows 伺服器群、舊型裝置、裸機 BMC |

你可以隨時在主機的 **設定** 頁面上，將任意主機在 **免代理程式（探測器）** 與 **OpenTelemetry Collector** 之間切換，同時保留其歷史紀錄、監測器、標籤和擁有者。

### 每種協定讀取的內容

| | Linux (SSH) | FreeBSD / OpenBSD (SSH) | Windows (WinRM) | SNMP |
| --- | --- | --- | --- | --- |
| CPU、記憶體、交換空間、運行時間 | 是 | 是 | 是 | 是 |
| 平均負載 | 是 | 是 | 否 | 需要 `UCD-SNMP-MIB` |
| 檔案系統空間 | 是 | 是 | 是 | 是 |
| 檔案系統 inode | 是 | 是 | 否 | 否 |
| 網路流量 | 是 | 是 | 是 | 是 |
| 磁碟讀寫 | 是 | 是 | 是 | 否 |
| 處理程序數 | 依狀態 | 依狀態 | 總數 | 總數 |
| 高用量處理程序（開啟後） | 是 | 是 | 是 | 否 |
| 服務 | systemd 單元 | 否 | Windows 服務 | 否 |

Redfish 只讀取伺服器的硬體，不讀取其作業系統。使用 SSH 和 WinRM 時，主機未能提供的內容及其原因會列在連線測試的結果中和主機的 **設定** 頁面上。

## 開始之前

- **可連線至目標主機的探測器。** 使用部署在私人網路中的 [自訂探測器](/docs/probe/custom-probe)。在 OneUptime Cloud 上，共用探測器絕不會收到主機認證。在自行架設的安裝中，你的執行個體內建探測器也可以進行收集。
- **每個打算使用之通訊協定的唯讀認證。** 請建立專用的最小權限帳戶，而不要使用 `root` 或網域管理員：

:::tabs
@tab Linux / BSD (SSH)
建立一個沒有 `sudo` 權限的專用唯讀使用者，將 Ed25519 金鑰組的公鑰加入其 `authorized_keys`，並記下主機的 SSH 指紋以便在首次連線時驗證：

```bash
sudo useradd --system --create-home --shell /bin/sh oneuptime
sudo -u oneuptime mkdir -p /home/oneuptime/.ssh
sudo -u oneuptime chmod 700 /home/oneuptime/.ssh
# Append your public key to /home/oneuptime/.ssh/authorized_keys with chmod 600
ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub
```

在 FreeBSD 和 OpenBSD 上，以 root 身分使用系統內建的命令建立使用者：

```bash
# FreeBSD
pw useradd oneuptime -m -s /bin/sh
# OpenBSD
useradd -m -s /bin/sh oneuptime
# Both, with your public key in oneuptime.pub
install -d -o oneuptime -m 700 /home/oneuptime/.ssh
install -o oneuptime -m 600 oneuptime.pub /home/oneuptime/.ssh/authorized_keys
```

探測器透過 TCP 連接埠 `22` 只執行讀取命令，從不使用 `sudo`：

- **Linux**：`uname`、`hostname`、`nproc`、`df`、`ps`、`systemctl`、`cat` 和 `head`。它讀取 `/proc` 中的檔案和 `/etc/os-release`。
- **FreeBSD**：`uname`、`sysctl`、`df`、`swapinfo`、`netstat`、`iostat`、`ifconfig`、`ps`、`date`、`id` 和 `cat`。
- **OpenBSD**：`uname`、`sysctl`、`vmstat`、`systat`、`df`、`mount`、`swapctl`、`netstat`、`ifconfig`、`ps`、`date` 和 `cat`。

@tab Windows (WinRM)
在 TCP 連接埠 `5986` 上啟用透過 HTTPS 的 WinRM，並建立專用的本機帳戶或 Active Directory 帳戶。讀取 CPU、記憶體、磁碟、網路和處理程序不需要系統管理員權限：

```powershell
winrm quickconfig -transport:https
Add-LocalGroupMember -Group "Remote Management Users" -Member "oneuptime"
Add-LocalGroupMember -Group "Performance Monitor Users" -Member "oneuptime"
```

透過 `wmimgmt.msc`（或在整個網域透過群組原則）為該帳戶授予 `root\cimv2` WMI 命名空間的 **Enable Account** 和 **Remote Enable** 權限。在網域控制站上，這兩個群組是網域的群組：請用 `Add-ADGroupMember` 新增該帳戶。建議優先使用 **WinRM NTLM**（透過 HTTPS `5986` 的 NTLMv2），而非 **WinRM Basic**。

Windows 服務需要更多權限。透過網路存取時，Windows 只向伺服器的管理員，或已取得[列出和查詢服務的權限](https://learn.microsoft.com/windows/win32/services/service-security-and-access-rights)的帳戶列出服務。最好使用網域帳戶：除非設定了 `LocalAccountTokenFilterPolicy`，Windows 會限制本機管理員透過網路存取時的權限。如果不需要服務，請關閉 **更多欄位** 下的 **收集服務狀態**，或之後在主機的 **設定** 頁面上關閉。

@tab SNMP
在 UDP 連接埠 `161` 上設定 `snmpd`，並配置唯讀的 SNMPv3 `authPriv` 使用者（SHA-256 或 SHA-512 驗證，搭配 AES-128 或 AES-256 隱私加密）。僅在隔離的舊型網路中使用 SNMPv2c 社群字串：

```conf title="snmpd.conf"
rouser oneuptime priv
```

探測器會讀取標準的 `SNMPv2-MIB`、`HOST-RESOURCES-MIB`、`UCD-SNMP-MIB` 與 `IF-MIB` OID。

@tab 裸機 BMC (Redfish)
在可透過 TCP 連接埠 `443` 連線的伺服器 BMC 網頁介面（Dell iDRAC、HPE iLO、Supermicro BMC 或 Lenovo XCC）中建立一個 **ReadOnly** 使用者。

探測器只會呼叫 `/redfish/v1/` 下的 HTTP `GET` 端點，並產生 `hw.host.power_state`、`hw.host.health`、`hw.power`、`hw.power_supply.status`、`hw.temperature`、`hw.temperature.status`、`hw.fan.speed`、`hw.fan.status` 與 `hw.disk.status` 指標，這些指標可搭配 OneUptime 的裸機警示範本運作。
:::

## 新增免代理程式的主機

:::steps
### 建立認證設定檔

開啟 **產品 → 基礎設施 → 主機 → 設定 → 認證設定檔**，針對你的通訊協定與驗證方式建立設定檔。設定檔只需儲存一次，即可依需求重複套用於任意數量的主機。

### 開啟新增主機

開啟 **產品 → 基礎設施 → 主機**，按一下 **新增主機**，然後選擇 **不使用代理程式進行監控**。

### 選擇通訊協定、探測器與設定檔

選擇 **Linux / BSD (SSH)**、**Windows (WinRM / WMI)**、**SNMP** 或 **裸機 BMC (Redfish)**。輸入主機的 IP 位址或主機名稱，選擇你的自訂探測器和認證設定檔。開啟 **更多欄位** 可變更連接埠、TLS 設定、收集間隔（1 到 60 分鐘）以及收集的內容：**收集服務狀態** 預設開啟，**收集高用量處理程序** 在你開啟之前是關閉的。

### 測試連線並信任指紋

按一下 **測試連線**。探測器會連線到主機、驗證身分，並回報偵測到的作業系統、CPU 核心數、記憶體和檔案系統。它還會列出未能讀取的內容及原因，例如沒有 systemd 的主機上的服務，或在 Windows 上無權讀取的服務。

對於 SSH 主機以及使用自我簽署憑證的 WinRM HTTPS 或 Redfish，首次測試會在傳送認證前停止（或憑證驗證失敗），並顯示主機的 SHA-256 指紋。在目標主機上核對該指紋後，按一下 **信任此指紋並重新測試**。

### 儲存並開始監控

按一下 **儲存並開始監控**。主機頁面開啟後，首次輪詢成功時其 **免代理程式資料收集（探測器）** 狀態卡片會顯示 **收集中**。
:::

## 一次新增多台主機

### 批次匯入（CSV 或清單）

開啟 **新增主機 → 不使用代理程式進行監控** 並切換至 **批次匯入（CSV / 清單）**，即可使用共用的通訊協定、探測器與認證設定檔，一次批次匯入最多 250 台主機。每行貼上一台主機，或貼上包含選用欄位的 CSV：

```csv title="hosts.csv"
address,name,port,trusted_fingerprint
10.0.1.10,web-prod-01,22,
10.0.1.11,web-prod-02,22,SHA256:47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU
10.0.1.12,db-prod-01,2222,
```

### 基礎設施即程式碼（Terraform）

`HostCredentialProfile` 與 `Host` 都可透過 OneUptime API 和 Terraform 提供者操作，且所有密鑰屬性皆標記為唯寫與敏感：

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

## 安全性與指紋釘選

- **加密的唯寫認證。** 密碼、SSH 私鑰、SSH 密語、SNMP 社群字串和 SNMPv3 金鑰在靜態儲存時都會加密，絕不會由 API 或儀表板傳回。它們只會在透過 HTTPS 派送至指定探測器時於記憶體中解密。
- **嚴格的身分釘選。** 絕不會盲目接受 SSH 主機金鑰與 TLS 憑證（WinRM HTTPS 與 Redfish）。釘選一次 SHA-256 指紋後，若主機的金鑰或憑證日後變更，收集會立即以 `HostKeyChanged` 或 `CertificateChanged` 狀態暫停，直到你檢視新指紋並按一下 **信任新指紋並重試**。
- **自動鎖定保護。** 發生 `AuthenticationFailed` 時，OneUptime 會立即暫停排程輪詢，而不會繼續以錯誤認證重試，以避免 Active Directory 帳戶遭到鎖定或被 `fail2ban` 封鎖。修正認證設定檔後，按一下 **再試一次**。

## 在探測器與收集器之間切換

開啟任意主機的 **設定** 頁面：

- 在免代理程式主機上，按一下 **切換為收集器**，然後在機器上執行該主機 **收集器** 頁面上的命令。它會安裝用於日誌、Windows 事件記錄或持續效能分析的 [OpenTelemetry Collector](/docs/telemetry/hosts)，並說明這台機器是哪台主機（`--host-name`）：無論機器自己叫什麼名稱，主機都會保留其歷史紀錄、監測器、標籤和擁有者。
- 在收集器主機上，按一下 **切換至免代理程式（探測器）**，選擇通訊協定、探測器與認證設定檔，並在首次探測器輪詢成功後停止收集器。

## 參考

| 設定 | 預設值 | 限制或說明 |
| --- | --- | --- |
| 收集頻率 | 1 分鐘 | 1 到 60 之間的整分鐘數。讀取間隔超過 5 分鐘的主機不是在 15 分鐘後，而是在連續缺少兩次讀取後才變為 **未回報**，它的 [Host Stopped Reporting](/docs/monitor/host-monitor) 監測器也會等待同樣長的時間。 |
| 每個探測器的並行收集數 | 16 | 較慢的收集不會堆積 |
| 單次收集的最大報告大小 | 16 MiB | 較大型的主機請改用 OpenTelemetry Collector |
| 連線測試逾時 | 90 秒內啟動，120 秒內完成執行 | 每個專案最多 10 個進行中的測試 |
| 收集的高用量處理程序數 | 在你開啟 **收集高用量處理程序** 之前為零，之後為 25 | 1 到 100，透過 API 或 Terraform 在主機的 `collectionOptions` 中用 `maxProcesses` 設定 |
| 批次 CSV 匯入 | 1 個批次 | 每次匯入最多 250 台主機 |

## 疑難排解

:::details 主機金鑰或 TLS 憑證不受信任或已變更
當主機提供未釘選的 SSH 金鑰（`HostKeyUntrusted`）或自我簽署 TLS 憑證（`CertificateUntrusted`）時，請在目標機器上驗證其 SHA-256 指紋並在 OneUptime 中信任它。如果金鑰或憑證已經輪替（`HostKeyChanged` 或 `CertificateChanged`），請確認該輪替符合預期，然後在主機的 **設定** 頁面上按一下 **信任新指紋並重試**。
:::

:::details 驗證失敗且收集已暫停
OneUptime 在遇到 `AuthenticationFailed` 時會自動暫停輪詢，以防觸發 Active Directory 帳戶鎖定或 `fail2ban` 封鎖。請在 **主機 → 設定 → 認證設定檔** 下檢查使用者名稱、網域、金鑰或 SNMPv3 金鑰，然後在主機的 **設定** 頁面上按一下 **再試一次**。
:::

:::details 讀取指標或服務時權限遭拒
請確認 Linux 使用者可以讀取 `/proc` 並執行 `systemctl list-units`，Windows 帳戶屬於 `Remote Management Users` 和 `Performance Monitor Users` 且擁有 `root\cimv2` 的唯讀存取權限，或 Redfish 使用者具備 **ReadOnly** 角色。如果只有一部分被拒絕，例如 Windows 服務，其餘部分仍會收集，主機的 **設定** 頁面會列出缺少的內容及原因。
:::

:::details 無法連線至主機或連線逾時
請確認你的自訂探測器可以透過 TCP `22`（SSH）、TCP `5986`（WinRM HTTPS）、UDP `161`（SNMP）或 TCP `443`（Redfish）連線至目標主機，且主機防火牆允許來自探測器 IP 位址的流量。
:::

:::details 探測器沒有領取連線測試
請確認所選的自訂探測器處於連線狀態，並已更新至支援免代理程式主機收集的 OneUptime 版本。若沒有任何探測器領取測試，測試會在 90 秒後逾期。
:::

:::details 切換為收集器後，主機在清單中出現兩次
收集器是用沒有說明這台機器是哪台主機的命令安裝的，例如 **新增主機** 中的命令，而機器自己的名稱與主機在 OneUptime 中的名稱不同：例如是 `web-prod-01`，而不是 `web-prod-01.example.com`。請在機器上執行第一台主機 **收集器** 頁面上的命令，然後刪除第二台主機。對於你自己手動設定的收集器，請改為在其環境中設定 `OTEL_RESOURCE_ATTRIBUTES=oneuptime.host.identifier=NAME`，其中 `NAME` 是第一台主機 **設定** 頁面上的 **主機名稱 (host.name)**。
:::

## 後續步驟

:::cards
- [主機](/docs/telemetry/hosts): 用一個命令安裝受控的 OpenTelemetry Collector。
- [主機 OpenTelemetry Collector](/docs/telemetry/host-otel-collector): 手動設定 `otelcol-contrib` 以收集日誌與自訂擷取器資料。
- [主機監控](/docs/monitor/host-monitor): 針對 CPU、記憶體、磁碟、服務與裸機 BMC 硬體發出警示。
- [自訂探測器](/docs/probe/custom-probe): 在你的私人網路內部署自訂探測器。
:::
