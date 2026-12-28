# Active Directory

當網域控制站或其某個服務停止、網域控制站之間不再複製目錄，或有人試圖接管網域時，你都會知道。你的網域控制站執行的收集器與其他 Windows 主機相同。OneUptime 的預設設定會讀取只有網域控制站才有的內容，因此不需要撰寫任何設定。

:::cards
- [OneUptime 會告訴你什麼](#oneuptime-會告訴你什麼)：網域的每種故障，以及告知它的警示、監測器或規則。
- [完成設定](#完成設定)：六個步驟，先從收集器開始。
- [從網路檢查](#從網路檢查)：目錄的連接埠、憑證、DNS 記錄和時鐘。
- [試試看](#試試看)：三個小測試，證明它在你的網域中有效。
:::

## OneUptime 會告訴你什麼

| 出了什麼問題 | 由什麼告訴你 |
| --- | --- |
| 網域控制站停機，或其磁碟寫滿 | 警示 **Host Stopped Reporting** 和 **High Filesystem Usage** |
| 它的某個服務停止，例如 Active Directory Domain Services、Kerberos、DNS 或 Netlogon | 警示 **Windows Service Stopped** |
| 網域控制站之間不再複製目錄或其群組原則 | [針對它們所記錄錯誤的警示](#複寫失敗時發出警示) |
| 目錄不接受連線、其憑證到期、其 DNS 記錄消失，或其時鐘偏移 | [從網路檢查的監測器](#從網路檢查) |
| 有人猜測密碼、複製密碼雜湊，或變更系統管理員群組、群組原則或信任關係 | [安全性規則](#開啟安全性規則) |

> [!NOTE]
> OneUptime 依照 Microsoft 的文件讀取網域控制站的事件和計數器。在仰賴它之前，請先在你自己的網域中[試試看](#試試看)。

## 開始之前

- 執行 Windows Server 2019 或更新版本的網域控制站、每台上的系統管理員權限，以及從它們到你的 OneUptime URL 的輸出 HTTPS。
- 編輯網域控制站群組原則的權限，如果[Windows 記錄什麼](#設定-windows-記錄什麼)由群組原則決定。
- 位於同一網路中的[自訂探測器](/docs/probe/custom-probe)，用於[從網路檢查](#從網路檢查)。

## 完成設定

:::steps
### 新增你的網域控制站

開啟 **產品 → 基礎設施 → 主機**，選取 **新增主機**，再選擇 **Windows**。在每台網域控制站上，在以系統管理員身分執行的 PowerShell 中執行所顯示的命令。[新增主機](/docs/telemetry/hosts#新增主機)說明了它的選項。

每台網域控制站都會出現在 **主機** 下。除了每台 Windows 主機都會傳送的內容，它還會傳送其 Directory Service、DFS Replication 和 DNS Server 事件記錄中的錯誤和警告，以及目錄的五個數值：LDAP 工作階段數、每秒繫結數和搜尋數、最近一次成功繫結所花的時間，以及等待中的複寫作業數。

### 開啟儀表板

開啟 **產品 → 儀表板**，按一下 **建立儀表板**，選擇 **Active Directory Dashboard**。它並排顯示你的網域控制站：上述數值、目錄的服務是否在執行、它們記錄的錯誤，以及誰變更了帳戶、群組和原則。

### 開啟警示

在 **主機** 下開啟其中一台網域控制站，然後開啟它的 **建議**。選擇 **叢集級（所有主機）**，勾選 **Host Stopped Reporting**、**High Filesystem Usage** 和 **Windows Service Stopped**，然後建立它們。每個都是針對你所有主機的一個監測器，包括你之後新增的主機。

**Windows Service Stopped** 監看隨 Windows 啟動的服務。若要查看目錄的哪些服務屬於此類，請在網域控制站上執行：

```powershell
Get-Service NTDS, Kdc, DNS, DFSR, Netlogon, W32Time, ADWS | Format-Table Name, StartType, Status
```

### 複寫失敗時發出警示

無法從其他網域控制站複製的網域控制站，會在其事件記錄中以下列事件之一說明：

```text
1311 OR 1388 OR 1864 OR 1925 OR 1988 OR 2042 OR 2087 OR 2088 OR 2213 OR 4012
```

使用[日誌監測器](/docs/monitor/logs-monitor)對它們發出警示：

1. 前往 **監測器**，按一下 **建立監測器**。按一下 **更多監測器類型**，選擇 **日誌** 並輸入名稱。
2. 選擇 **出現某則訊息**，並將 **訊息包含** 留空。
3. 開啟 **更多欄位**。在 **依屬性篩選** 中新增屬性 `winlog.event_id`，選擇 **符合**，並貼上上面那一行。用同樣的方式新增 `winlog.channel`，值為 `Directory Service OR DFS Replication`：DNS 伺服器有它自己的 `4012`。在 **依屬性分組** 中新增 `resource.host.name`。
4. 在 **何時發出警示** 中保留 **多於** `0`，並將 **時間範圍** 設為 **過去 24 小時**。
5. 在 **會發生什麼** 中保留 **建立警示**，並將警示標題設為 `Active Directory replication fails on {{resource.host.name}}`。

每台網域控制站都有自己的警示；當它一整天沒有再記錄這些事件中的任何一個時，警示就會解決。事件的文字會說明什麼失敗了，Microsoft 則說明了[如何尋找原因](https://learn.microsoft.com/en-us/windows-server/identity/ad-ds/manage/troubleshoot/troubleshooting-active-directory-replication-problems)。`2213` 和 `4012` 屬於複製群組原則的 DFS Replication。

### 開啟安全性規則

在 **產品 → 安全事件 → 概覽** 中，按一下 **開啟推薦設定**。接著 OneUptime 會在你主機的記錄中尋找安全性事件，並在有人猜測密碼時告訴你。至於其他規則，請開啟 **偵測 → 規則庫**，搜尋 `Windows`，在你想要的規則處按一下 **新增**。以下規則與網域有關：

| 規則 | 它告訴你什麼 |
| --- | --- |
| **Password hashes of a Windows domain requested** | 有人像網域控制站彼此之間那樣，要求了所有密碼雜湊的複本（DCSync） |
| **Crackable Kerberos tickets requested for many services** | 有人在收集可用來破解服務帳戶密碼的票證（Kerberoasting） |
| **Group policy of a Windows domain changed** | 有人建立、變更、刪除或連結了群組原則 |
| **Windows account policy changed** | 有人變更了密碼規則或帳戶鎖定規則 |
| **Trust of a Windows domain changed** | 有人新增、變更或移除了與另一個網域的信任關係 |
| **Windows auditing turned off** | 有人關閉了 Windows 所記錄內容的一部分 |
| **Member added to a Windows administrators group** | 有人成為了系統管理員 |
| **Windows account locked out** | 某個帳戶因錯誤密碼過多而遭鎖定 |
| **Windows event log cleared** | 有人清除了 Security 或 System 記錄 |

### 設定 Windows 記錄什麼

這些規則讀取 Windows 寫入每台網域控制站 Security 記錄的內容。在它們需要的設定中，Windows Server 有兩項是關閉的：對目錄的變更，以及失敗的 Kerberos 登入。在以系統管理員身分執行的 PowerShell 中，開啟只在網域控制站上才有意義的四項：

```powershell
auditpol /set /subcategory:"{0CCE923B-69AE-11D9-BED3-505054503030}","{0CCE923C-69AE-11D9-BED3-505054503030}","{0CCE9240-69AE-11D9-BED3-505054503030}" /success:enable
auditpol /set /subcategory:"{0CCE9242-69AE-11D9-BED3-505054503030}" /failure:enable
```

如果網域控制站的進階稽核原則由群組原則設定，或你希望如此，請改為在群組原則中設定，位於 **Computer Configuration → Policies → Windows Settings → Security Settings → Advanced Audit Policy Configuration**。此後 Windows [只記錄群組原則所指明的內容](https://learn.microsoft.com/en-us/previous-versions/windows/it-pro/windows-10/security/threat-protection/auditing/advanced-security-auditing-faq)，因此請指明規則讀取的所有內容：

| 類別 | 設定，以及每項必須記錄什麼 |
| --- | --- |
| Account Logon | Kerberos Authentication Service：失敗。Kerberos Service Ticket Operations：成功 |
| Account Management | Security Group Management：成功。User Account Management：成功和失敗 |
| DS Access | Directory Service Access：成功。Directory Service Changes：成功 |
| Logon/Logoff | Logoff：成功。Logon：成功和失敗 |
| Policy Change | Authentication Policy Change：成功 |

這樣 Security 記錄會更快寫滿，寫滿後會覆寫最舊的事件：如果你要在其中回溯，請給它比初始 20 MB 更大的空間。其中大部分留在網域控制站上。OneUptime 不接收成功的網路登入或服務登入，Kerberos 票證只接收可被破解的，也不接收網域控制站或 Microsoft Entra Connect（`MSOL_…`）所做的目錄複製。
:::

## 從網路檢查

網域控制站從內部看可能一切正常，而實際上沒有人能連上它。新增以下監測器，由你的自訂探測器檢查：

| 檢查什麼 | 監測器 | 輸入什麼 |
| --- | --- | --- |
| 目錄會回應 | [連接埠](/docs/monitor/port-monitor) | `dc01.corp.example.com` 和連接埠 `389`，並開啟 **要求 LDAP 回應**。連接埠 `3268` 是通用類別目錄，`88` 是 Kerberos |
| 它用於 LDAP over TLS 的憑證有效且不會很快到期 | [SSL 憑證](/docs/monitor/ssl-certificate-monitor) | `https://dc01.corp.example.com:636`。對於你自己的憑證授權單位簽發的憑證，請[變更條件](/docs/monitor/ssl-certificate-monitor#疑難排解) |
| 電腦能找到網域控制站 | [DNS](/docs/monitor/dns-monitor) | `_ldap._tcp.dc._msdcs.corp.example.com`、記錄類型 `SRV`，並以一台網域控制站作為 DNS 伺服器 |
| 它的時鐘準確 | [NTP](/docs/monitor/ntp-monitor) | `dc01.corp.example.com`。預設條件在偏差達到一秒時發出警示；偏差達到五分鐘時，Kerberos 會拒絕登入 |

## 試試看

| 這樣做 | 會發生什麼 |
| --- | --- |
| 在一台網域控制站上將只有管理工具才使用的 Active Directory Web Services 停止十分鐘：`Stop-Service ADWS`，然後 `Start-Service ADWS` | **Windows Service Stopped** 在大約五分鐘後開啟警示，並在服務執行後將其解決 |
| 建立一個空的群組原則，然後刪除它 | **Group policy of a Windows domain changed** 開啟一個案件 |
| 在一台電腦上以測試帳戶在五分鐘內用錯誤密碼登入十次 | **Brute force from one IP address** 開啟一個案件 |

## 疑難排解

:::details 儀表板上目錄的數值一直為空
該網域控制站執行的可能是你自己的收集器設定，它只讀取其中寫明的內容：[變更主機收集的內容](/docs/telemetry/hosts#變更主機收集的內容)說明了要從 OneUptime 的預設設定中複製哪些接收器。如果它執行的是預設設定，請查看[其收集器的記錄](/docs/telemetry/hosts#檢查主機的收集器)，其中會在每次啟動時說明未找到哪些記錄和計數器。
:::

:::details 空的群組原則沒有開啟案件
在你進行變更的那台網域控制站上，尋找它的建立事件（`5137`）和刪除事件（`5141`）：

```powershell
Get-WinEvent -FilterHashtable @{ LogName = 'Security'; Id = 5137, 5141 } -MaxEvents 5 | Format-List TimeCreated, Message
```

如果沒有，表示群組原則的容器沒有稽核項目。在 **Active Directory Users and Computers** 中開啟 **View → Advanced Features**，並為 **System → Policies** 新增一項：主體 **Everyone**，**Success**，套用到 **This object and all descendant objects**。Microsoft 展示了[針對整個網域的每一步點按](https://learn.microsoft.com/en-us/defender-for-identity/deploy/configure-windows-event-collection#configure-domain-object-auditing)。
:::

:::details 我們的某個服務會複製目錄，每次複製都會開啟案件
備份或密碼同步可能有正當理由讀取雜湊。在 **偵測 → 偵測規則** 下開啟規則 **Password hashes of a Windows domain requested**，並在 **Sigma 規則（YAML）** 中排除它的帳戶：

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

## 後續步驟

:::cards
- [安全事件](/docs/telemetry/security-events)：搜尋你的網域控制站所記錄的內容，並撰寫自己的規則。
- [Microsoft Entra ID](/docs/integrations/microsoft-entra-id)：匯入目錄雲端部分的登入和變更。
- [Microsoft Defender XDR](/docs/integrations/microsoft-defender-xdr)：匯入它的警示，包括網域控制站上 Defender for Identity 的警示。
- [主機](/docs/telemetry/hosts)：變更你的主機收集的內容，並查看它們的收集器。
:::
