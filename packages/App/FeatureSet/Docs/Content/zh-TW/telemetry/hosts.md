# 主機

用一個命令把 Linux、Windows 或 macOS 機器新增到 OneUptime。這個命令會在主機上安裝 OpenTelemetry Collector，OneUptime 會把設定傳給收集器並保持最新：不需要撰寫 `config.yaml`，也不需要把它複製到每台主機或保持一致。要變更主機收集的內容，只需編輯一次收集器設定，它適用的每台主機都會在兩分鐘內收到變更。

:::cards
- [新增主機](#新增主機): 在 Linux、Windows 或 macOS 上執行一個命令。
- [查看哪些主機需要注意](#查看哪些主機需要注意): 先看已損壞的內容，再看每台主機的健康狀態、CPU、記憶體和磁碟。
- [變更主機收集的內容](#變更主機收集的內容): 依系統與標籤劃分的收集器設定，保留每個版本。
- [檢查主機的收集器](#檢查主機的收集器): 它執行的設定、設定的版本，以及設定無法啟動的原因。
- [設定可以做什麼](#設定可以做什麼): 讀取主機，且只傳送到這個 OneUptime。
:::

## 運作方式

這個命令會從 OpenTelemetry Collector 的發行版本安裝兩個程式，並以發行版本公布的 SHA-256 逐一驗證：讀取主機的收集器 `otelcol-contrib`，以及執行收集器、並讓收集器維持使用 OneUptime 透過 OpAMP（OpenTelemetry Agent Management Protocol）傳送之設定的 `opampsupervisor`。兩者都以 `oneuptime-collector` 服務執行。

```mermaid title="一個命令之後，由 OneUptime 維持主機的設定"
flowchart TB
    command["主機上的<br/>安裝命令"] --> supervisor["opampsupervisor"]
    supervisor -->|"每 2 分鐘<br/>要求一次設定"| oneuptime["OneUptime"]
    oneuptime -->|"主機執行的<br/>設定"| supervisor
    supervisor --> collector["otelcol-contrib"]
    collector -->|"透過 HTTPS 的 OTLP"| oneuptime
```

監督程式大約每 2 分鐘以你的擷取金鑰向 OneUptime 要求一次主機的設定，並回報主機執行的是哪個設定以及它是否已啟動。監督程式第一次連線時，主機就會以機器名稱註冊到 **主機** 中，隨著指標與記錄送達，它的頁面會逐步填滿。

每台主機會執行一個設定，依以下順序選出：

| 主機執行的設定 | 條件 |
| --- | --- |
| 在主機的 **收集器** 頁面上為它選定的設定 | 有人選定了一個設定。 |
| **收集器設定** 中第一個適用於它的設定 | 設定是針對主機的系統，且若設定指定了標籤，主機具有其中之一時，該設定即適用。 |
| 其系統的 OneUptime 預設設定 | 沒有適用的設定。 |

OneUptime 預設設定在任何系統上都會讀取 CPU、記憶體、磁碟、檔案系統、網路與處理程序；在 Linux 上，若主機有 journal 與 systemd 單元，也會讀取它們；在 Windows 上讀取 System、Application 與 Security 事件記錄、主機上有的 Sysmon、Microsoft Defender 與 PowerShell 記錄以及 Windows 服務；在 macOS 上讀取 `/var/log` 中的安裝記錄與 Wi-Fi 記錄。在網域控制站上，它還會讀取目錄的事件記錄和數值。它會排除在設計上就是滿的檔案系統，例如 snap 套件和 macOS 的 `/dev`，因此它們永遠不會讓 High Filesystem Usage 範本一直觸發。它會隨 OneUptime 的發行版本更新，因此使用預設設定的主機會獲得 OneUptime 對它的改進。

## 開始之前

- 一個擷取金鑰。**新增主機** 會為你建立一個，你也可以選擇在 **專案設定 → 遙測與 APM → 擷取金鑰** 下建立的金鑰。
- 主機上的系統管理員權限：在 Linux 與 macOS 上使用 `sudo`，在 Windows 上使用以系統管理員身分執行的 PowerShell。
- 使用 systemd 的 Linux、Windows 10 或 Windows Server 2019 及更新版本，或是 Apple 晶片或 Intel 上的 macOS。
- 從主機到你的 OneUptime URL 的輸出 HTTPS，可直接連線，也可透過代理伺服器。

## 新增主機

:::steps
### 開啟新增主機

開啟 **產品 → 基礎設施 → 主機**，然後選擇 **新增主機**。選擇主機執行的系統：Linux、Windows 或 macOS。Kubernetes 叢集的節點則改由 [Kubernetes Agent](/docs/telemetry/kubernetes-agent) 監控。Android 自助終端機、POS 機與手持裝置使用 [Android 代理程式](/docs/telemetry/android-agent)。

### 選擇擷取金鑰

選擇一個金鑰，或在對話方塊中建立一個。下方的命令會填入它。

### 在主機上執行命令

從對話方塊複製命令，在主機上執行。大約需要一分鐘。以下是相同的命令，範例部分會換成你的 OneUptime URL 與金鑰：

:::tabs
@tab Linux
```bash
curl -fsSL https://oneuptime.com/docs/static/scripts/host-collector/install.sh | sudo sh -s -- --url https://oneuptime.com --key YOUR_INGESTION_KEY
```
@tab macOS
```bash
curl -fsSL https://oneuptime.com/docs/static/scripts/host-collector/install.sh | sudo sh -s -- --url https://oneuptime.com --key YOUR_INGESTION_KEY
```
@tab Windows
```powershell
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12; & ([scriptblock]::Create((Invoke-RestMethod -Uri 'https://oneuptime.com/docs/static/scripts/host-collector/install.ps1'))) -Url 'https://oneuptime.com' -Key 'YOUR_INGESTION_KEY'
```
:::

每個 OneUptime 都提供自己的安裝程式，因此自行架設的 OneUptime 會提供其自身發行版本的安裝程式：把兩處的 `https://oneuptime.com` 都換成你的 URL。

### 等待主機

對話方塊的最後一步會追蹤主機：在主機連線時以及第一批資料送達時（通常在一分鐘內）提示你，並附上指向主機的連結。如果主機的收集器回報了問題，例如某個設定無法啟動，這一步會說明問題所在，並附上指向主機 **收集器** 頁面的連結。如果幾分鐘後主機仍未連線或未傳送資料，這一步會說明需要檢查什麼，並提供在主機上讀取收集器記錄的命令。在清單中，它會顯示為 **正在啟動**，直到第一批指標送達，之後顯示其健康狀態，沒有需要查看的內容時為 **健康**，其收集器為 **執行中**。主機的 **拓撲** 頁面將在其上執行的內容、呼叫它的內容以及它呼叫的內容繪製在一張地圖上：請參閱 [拓撲](/docs/telemetry/topology#開啟資源自己的地圖)。
:::

## 什麼算是主機

**主機** 清單顯示的是透過機器上的收集器傳送自身遙測資料的機器。其他遙測資料也會在 `host.name` 中指出一台機器，但從不會新增主機：

- Docker 或 Podman 主機的遙測資料，帶有 `container.runtime`：它位於 **Docker** 或 **Podman** 之下；
- Kubernetes 叢集、節點或 Pod 的遙測資料，帶有 `k8s.cluster.name`、`k8s.node.name` 或 `k8s.pod.name`：它位於 **Kubernetes** 之下；
- 容器自身的遙測資料（帶有 `container.id`）和應用程式的遙測資料（帶有 `telemetry.sdk.name`）：它們位於該應用程式的服務之下。

早期版本曾把其中一些機器新增為主機：Docker 和 Podman 主機、Kubernetes 節點和 Pod，以及直接向 OneUptime 匯出資料的應用程式的每個 Pod 各一台主機，每次發布還會再多一台。升級已將它們封存，並在每台主機的動態消息中寫入一筆說明原因的項目。升級保留了你自己新增的每台主機、由 OneUptime 管理收集器的每台主機，以及傳送過主機自身讀數的每台主機。已封存的主機位於 **主機** 清單的 **進階 → 已封存** 下，在那裡 **取消封存** 可將其恢復。

## 查看哪些主機需要注意

**主機** 清單以 **需要注意** 開頭：列出所有已損壞或需要查看的主機，最緊急的在前，每台都附有原因和一步開啟其頁面的入口。停止回報的主機會顯示上次回報的時間。沒有需要注意的內容時，不會顯示卡片。

在它下面，每台主機的 **狀態** 用一個詞說明其狀況，下方附有原因；**CPU**、**記憶體** 和 **磁碟** 顯示它最後一次回報的值：

| 狀態 | 條件 |
| --- | --- |
| **健康** | 主機正在回報，且沒有需要查看的內容。 |
| **效能下降** | 有需要查看的內容：檔案系統或其 inode 使用超過 85%、記憶體使用超過 90%、交換空間使用超過 80%、15 分鐘平均負載超過核心數的兩倍、有失敗的 systemd 單元，或有未能啟動的收集器設定。 |
| **不健康** | 有嚴重問題：檔案系統或其 inode 使用超過 95%，或記憶體使用超過 95%。 |
| **未回報** | 15 分鐘內沒有收到它的任何資料；如果探測器讀取它的間隔超過 5 分鐘，則是連續缺少兩次讀取。它最後的讀數已不再可信，所以這一列不顯示數字，而是顯示上次回報的時間。 |
| **正在啟動** | 它的收集器在最近十分鐘內註冊，第一批指標正在路上。此後仍未傳送任何資料的主機顯示 **尚無資料**。 |
| **回報中** | 它在回報，但沒有傳送這些規則所判斷的讀數，例如收集器設定中沒有 `hostmetrics` 的主機。 |

這些讀數是主機的最後一次回報，OneUptime 大約每分鐘將其儲存到主機上，因此清單無需選擇時間範圍。主機需要查看時長條變為黃色，嚴重時變為紅色。**CPU** 是所有核心的忙碌時間，超過 90% 時變為黃色，但永遠不會變紅：忙碌的 CPU 是在工作的主機，工作是否在排隊要看平均負載。**磁碟** 是最滿的檔案系統，下方顯示其掛載點，與 `df` 顯示的 `Use%` 相同：不計入保留給 root 的空間。

主機的 **概覽** 顯示同樣的內容：收集器狀態旁邊的健康狀態、已運行時長，以及針對主機自身檔案系統、記憶體、交換空間和負載、收集器和每個失敗的 systemd 單元（會開啟該單元的頁面）的 **需要注意**。**主機警示** 列出 OneUptime 為主機[建議的警示](/docs/monitor/host-monitor#現成的警示範本)，以及其中哪些正在監看這台主機，它的按鈕會開啟 **建議**，並選取其餘警示。

主機的已運行時長來自 `system.uptime`，由 OneUptime 預設設定中的 `system` 擷取器傳送。你自己的設定也需要這個擷取器：請參閱 [主機 OpenTelemetry Collector](/docs/telemetry/host-otel-collector)。

## 為主機加上標籤

在命令中加上標籤，主機從連線的那一刻起就會帶有這些標籤：

:::tabs
@tab Linux
```bash
curl -fsSL https://oneuptime.com/docs/static/scripts/host-collector/install.sh | sudo sh -s -- --url https://oneuptime.com --key YOUR_INGESTION_KEY --label env=production --label team=payments
```
@tab macOS
```bash
curl -fsSL https://oneuptime.com/docs/static/scripts/host-collector/install.sh | sudo sh -s -- --url https://oneuptime.com --key YOUR_INGESTION_KEY --label env=production --label team=payments
```
@tab Windows
```powershell
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12; & ([scriptblock]::Create((Invoke-RestMethod -Uri 'https://oneuptime.com/docs/static/scripts/host-collector/install.ps1'))) -Url 'https://oneuptime.com' -Key 'YOUR_INGESTION_KEY' -Label 'env=production','team=payments'
```
:::

`env=production` 會成為標籤 `env:production`。標籤只會新增，不會被移除：以另一個標籤再次執行命令，主機就會同時帶有兩個標籤。你也可以在 **主機** 清單中或透過 **標籤規則** 為主機加上標籤。指定了標籤的收集器設定只適用於具有其中之一的主機，因此同一個命令搭配不同的標籤，就能讓每組主機使用各自的設定。

## 變更主機收集的內容

:::steps
### 建立收集器設定

開啟 **產品 → 基礎設施 → 主機 → 設定 → 收集器設定**，然後選擇 **建立收集器設定**。為它指定名稱、它所針對之主機的系統，若只想涵蓋其中部分主機，再指定這些主機的標籤。它的設定會從該系統的 OneUptime 預設設定開始。

### 編輯它的 config.yaml

在設定的頁面上選擇 **編輯設定**，修改 YAML 並儲存。OneUptime 會先檢查它，對無法傳送的設定予以拒絕並說明原因：請參閱 [設定可以做什麼](#設定可以做什麼)。在 Linux 設定中，請保留 `journald` 接收器的 `operators`：它們會將每一行 journal 日誌歸入其 systemd 單元，失敗單元的頁面據此說明它失敗的原因。沒有它們的設定可以從 Linux 預設設定的 **檢視設定** 中複製。

### 查看它送達主機

每次儲存的變更都是一個新版本，它適用的主機會在兩分鐘內收到。設定的 **主機** 分頁會顯示每台主機、其收集器的狀態以及它執行的版本。
:::

主機會執行清單中第一個適用於它的設定：在 **收集器設定** 中拖曳列即可變更順序。把範圍最窄的設定放在前面，例如針對 `env:production` Web 伺服器的設定，把範圍寬的設定放在後面，例如針對所有 Linux 主機的設定。每一列都會顯示有多少台主機執行該設定，以及它在其中多少台主機上失敗。清單下方的 **OneUptime 預設設定** 卡片會顯示沒有適用設定時主機執行的內容，以及有多少台主機正在執行它。若要為某個系統變更它，請在其預設設定上選擇 **檢視設定**，然後選擇 **以此為基礎建立設定**。

OneUptime 的 Windows 預設設定只從 Security 事件記錄讀取[安全性事件](/docs/telemetry/security-events)讀取的事件：登入和登出、啟動的處理程序、對帳戶、群組、服務、排程工作和稽核原則的變更，以及記錄被清除。對於網域控制站，它還會讀取對群組原則、信任關係和密碼原則的變更、網域密碼雜湊的複製，以及可被破解的 RC4 Kerberos 票證。網路登入、服務登入以及其他所有 Kerberos 票證佔網域控制站或檔案伺服器記錄的大部分，它們會留在主機上。若要傳送整個記錄，請從 Windows 預設設定建立一個設定，並在其 `windows_event_log/security` 接收器中用 `channel: Security` 取代 `query` 和 `operators`：接收器只接受通道或查詢之一，不能兩者都設。

對於網域控制站，OneUptime 的 Windows 預設設定還會傳送 Directory Service、DFS Replication 和 DNS Server 事件記錄中的錯誤和警告，每筆的記錄和事件識別碼位於屬性 `winlog.channel` 和 `winlog.event_id` 中；還會傳送目錄的五個數值：LDAP 工作階段數、每秒繫結數和搜尋數、最近一次成功繫結所花的時間，以及等待中的複寫作業數。其他 Windows 主機會傳送這三個記錄中自己有的記錄，例如 DNS 伺服器的記錄。一個都沒有的主機不會多傳送任何內容，其收集器的記錄會在啟動時指出缺少哪些。自行建立的收集器設定保持不變：若要把它們加進去，請從 Windows 預設設定的 **檢視設定** 中複製這四個接收器，並在設定的管線中寫上它們的名稱。[Active Directory](/docs/telemetry/active-directory) 指南會把它們變成儀表板、警示和安全性規則。

### 版本與還原

設定的 **版本** 分頁會保留每次儲存的變更，最新的在前，並記錄儲存者與儲存時間。選擇 **檢視** 閱讀某個版本，選擇 **還原** 把它再次傳送到主機：它會另存為新版本，並註明還原的是哪個版本，因此清單始終能說明每台主機收到了什麼。

### 為單一主機選擇設定

在主機的 **收集器** 頁面上選擇 **變更設定**，然後只為這台主機選擇一個設定。可選的設定包括針對該主機系統的設定與針對任何系統的設定。選擇「自動」即可讓主機重新依清單選擇。所選設定被刪除的主機會自動回到依清單選擇。

### 設定無法啟動時

監督程式在切換到新設定之前會先用收集器檢查它，如果新設定無法啟動，就會回到最後一個可運作的設定。主機在此期間持續傳送資料。主機的 **收集器** 頁面會顯示 **設定失敗** 以及收集器提供的原因，例如收集器無權讀取的記錄檔，而且在設定變更之前，OneUptime 不會再傳送該設定給這台主機。在主機上修正原因後，選擇 **再試一次** 再傳送一次。

## 設定可以做什麼

OneUptime 傳送的設定會在它適用的每台主機上執行，因此 OneUptime 每次儲存時都會檢查它，並拒絕違反規則的設定：

| 規則 | 原因 |
| --- | --- |
| 只能使用 OneUptime 清單中的 receivers、processors、exporters、extensions 與 connectors | 它讀取主機與主機上的服務。執行程式或讀取雲端或叢集憑證的元件不在清單中。 |
| 資料只能透過 exporter `otlp_http` 離開主機，傳往 `${env:ONEUPTIME_URL}/otlp`，並帶上標頭 `x-oneuptime-token: ${env:ONEUPTIME_INGESTION_KEY}` | 每台主機都以安裝時的金鑰傳送到這個 OneUptime。沒有任何設定包含金鑰。 |
| `${env:NAME}` 是它唯一可以使用的 `${...}` | `${file:...}` 或 `${https:...}` 會在每台主機上被讀取，並可能被轉送出去。 |
| 不允許執行程式或傳送所讀取檔案的設定，例如 journald 的 `journalctl_path` | 設定只能讀取主機，不能做更多事。 |

儘管如此，設定仍可能是主機無法執行的設定，例如針對其他系統的 receiver，或主機上不存在的記錄檔。每台主機上的收集器會在切換前檢查這一點，詳見 [設定無法啟動時](#設定無法啟動時)。

## 檢查主機的收集器

開啟主機及其 **收集器** 頁面。頁面會顯示收集器的狀況、它執行的設定與 **為何是此設定**、它執行的版本、它的 **最後回報** 與 **收集器版本**。**在主機上** 下方列出了從主機上的 shell 檢查它的命令：服務是否在執行、它的記錄以及重新啟動。

:::tabs
@tab Linux
```bash
sudo systemctl status oneuptime-collector
sudo journalctl -u oneuptime-collector -n 50
sudo systemctl restart oneuptime-collector
```
@tab macOS
```bash
sudo launchctl print system/com.oneuptime.collector
sudo tail -n 50 /usr/local/oneuptime-collector/log/collector.log
sudo launchctl kickstart -k system/com.oneuptime.collector
```
@tab Windows
```powershell
Get-Service oneuptime-collector
Get-WinEvent -FilterHashtable @{ LogName = 'Application'; ProviderName = 'oneuptime-collector' } -MaxEvents 50 | Format-List TimeCreated, Message
Restart-Service oneuptime-collector
```
:::

在 Linux 上，收集器以無特權使用者 `oneuptime-collector` 執行，並屬於 `systemd-journal` 與 `adm` 群組，以便讀取 journal 與 `/var/log` 中的記錄。在 macOS 上，它像 launchd 常駐程式一樣以 root 執行；在 Windows 上以 LocalSystem 執行，以便讀取每個事件記錄與 Windows 服務。

## 手動設定的主機

依照 [主機 OpenTelemetry Collector](/docs/telemetry/host-otel-collector) 指南自行安裝收集器的主機會繼續照常回報，OneUptime 不會傳送設定給它。若要交給 OneUptime 管理，請開啟該主機的 **收集器** 頁面：那裡的命令帶有 `--replace-existing`，它會停止並停用手動安裝的收集器（`otelcol-contrib` 服務），讓主機不會重複回報。主機會保留其名稱、歷程與標籤。

## 安裝選項

再次執行命令即可變更其中任何一項，或升級到較新的發行版本：它會取代先前安裝的內容，並讓主機在 OneUptime 中維持原樣。

| Linux 與 macOS | Windows | 作用 |
| --- | --- | --- |
| `--url URL` | `-Url URL` | OneUptime 的位址。 |
| `--key KEY` | `-Key KEY` | 你專案的遙測擷取金鑰。 |
| `--host-name NAME` | `-HostName NAME` | 這台機器是 OneUptime 中的哪台主機，用該主機的 **主機名稱 (host.name)** 指定，與機器自己的名稱無關。主機自己的 **收集器** 頁面上的命令已帶有此選項。 |
| `--label KEY=VALUE` | `-Label KEY=VALUE` | 為主機加上標籤。多個標籤請重複此選項；在 Windows 上以逗號列出。 |
| `--env NAME=VALUE` | `-EnvVar NAME=VALUE` | 為讀取 `${env:NAME}` 的設定提供收集器一個環境變數。 |
| `--version VERSION` | `-Version VERSION` | 要安裝的收集器發行版本，預設為 0.167.0。 |
| `--download-url URL` | `-DownloadUrl URL` | 從與 GitHub 資料夾結構相同的鏡像下載發行版本。 |
| `--proxy URL` | `-Proxy URL` | 讓下載與收集器的所有流量都透過 HTTP 代理伺服器。 |
| `--memory-limit MIB` | `-MemoryLimit MIB` | 收集器最多可使用的記憶體，單位為 MiB：預設 1024，至少 512，設為 0 則不限制。在 Linux 上，收集器超出它時會被重新啟動。 |
| `--replace-existing` | `-ReplaceExisting` | 停止並停用手動安裝的收集器。 |
| `--uninstall` | `-Uninstall` | 移除收集器以及命令安裝的所有內容。 |

## 解除安裝

:::tabs
@tab Linux
```bash
curl -fsSL https://oneuptime.com/docs/static/scripts/host-collector/install.sh | sudo sh -s -- --uninstall
```
@tab macOS
```bash
curl -fsSL https://oneuptime.com/docs/static/scripts/host-collector/install.sh | sudo sh -s -- --uninstall
```
@tab Windows
```powershell
& ([scriptblock]::Create((Invoke-RestMethod -Uri 'https://oneuptime.com/docs/static/scripts/host-collector/install.ps1'))) -Uninstall
```
:::

主機會連同其歷程保留在 OneUptime 中：在 **主機** 清單中封存或刪除它。

## 疑難排解

:::details 命令顯示 OneUptime 拒絕了金鑰
HTTP `401`：金鑰錯誤、已過期或已被刪除。HTTP `422`：金鑰已停用、是瀏覽器金鑰，或已綁定到單一服務。在 **新增主機** 中選擇一個已啟用的伺服器金鑰，然後再次執行命令：它會取代主機上的金鑰。
:::

:::details 命令顯示找不到 OneUptime
HTTP `404`：收集器要求設定的位址（你的 OneUptime URL 加上 `/telemetry/opamp/v1`）沒有連到 OneUptime。請檢查 `--url`（在 Windows 上為 `-Url`）是否就是你開啟 OneUptime 時使用的位址，而且後面沒有附加任何內容。如果 OneUptime 前面有你自己的代理伺服器或負載平衡器，請讓它像轉送 `/otlp` 一樣把 `/telemetry/opamp/v1` 也轉送給 OneUptime。收集器每 30 秒會再要求一次，因此位址一旦可用，主機就會連上。
:::

:::details 主機沒有出現
檢查主機能否透過 HTTPS 連到你的 OneUptime URL，然後用 [檢查主機的收集器](#檢查主機的收集器) 中對應系統的命令查看收集器的記錄。
:::

:::details 主機已連線，但沒有資料送達
收集器透過你的 OneUptime URL 加上 `/telemetry/opamp/v1` 進行連線，但會把資料傳送到你的 OneUptime URL 加上 `/otlp`。如果主機和 OneUptime 之間有代理伺服器、防火牆或負載平衡器，請讓它也放行 `/otlp`。收集器的記錄會說明它無法傳送的內容：請參閱 [檢查主機的收集器](#檢查主機的收集器)。
:::

:::details 主機回報其設定失敗
主機的 **收集器** 頁面會顯示設定無法啟動的原因。主機會繼續執行最後一個可運作的設定，並在設定變更或你選擇 **再試一次** 時再次收到失敗的設定。
:::

:::details 主機顯示「未回報」
OneUptime 已超過 15 分鐘沒有收到主機監督程式的訊息。請檢查 `oneuptime-collector` 服務是否在執行，以及主機是否仍能連到 OneUptime。
:::

:::details 主機的 CPU、記憶體或磁碟顯示一條短橫線
OneUptime 寧可不顯示數字，也不顯示舊數字：主機處於 **未回報** 狀態，或者它的收集器沒有傳送 `hostmetrics`。你自己設定的收集器需要帶有 `cpu`、`memory` 和 `filesystem` 擷取器的 `hostmetrics` 接收器，如 [主機 OpenTelemetry Collector](/docs/telemetry/host-otel-collector) 所示。
:::

## 後續步驟

:::cards
- [免代理程式的主機](/docs/telemetry/hosts-agentless): 無需安裝代理程式，透過探測器監控 Linux、Windows、SNMP 或裸機 BMC 主機。
- [主機 OpenTelemetry Collector](/docs/telemetry/host-otel-collector): 改為自行安裝收集器並撰寫其設定。
- [主機監測器](/docs/monitor/host-monitor): 根據主機回報的內容發出警示。
- [擷取金鑰](/docs/telemetry/ingestion-keys): 建立、限定與輪替主機傳送時使用的金鑰。
- [Kubernetes Agent](/docs/telemetry/kubernetes-agent): 監控叢集的節點與工作負載。
- [Android 代理程式](/docs/telemetry/android-agent): 透過裝置管理員監控 Android 自助終端機、POS 機與手持裝置。
:::
