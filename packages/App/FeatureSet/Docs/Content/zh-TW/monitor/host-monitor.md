# 主機監控

主機監測器監控一台機器的 CPU、記憶體、磁碟、負載和處理程序，並在它飽和或快要滿時通知你。它讀取 OpenTelemetry Collector 從主機傳送的 `system.*` OpenTelemetry 指標，也就是 **主機** 產品顯示的同一份資料，因此不會從外部探測任何東西。

:::cards
- [建立監測器](#建立主機監測器): 在儀表板中完成六個步驟。
- [範本](#現成的警示範本): 十一個現成的警示，涵蓋停止回報或重新啟動的主機、CPU、記憶體、交換空間、磁碟、inode、負載、處理程序、失敗的 systemd 單元和已停止的 Windows 服務。
- [指標](#收集的指標): 可用於警示的主機指標及其單位。
- [主機還是 Server / VM？](#主機監測器還是-伺服器-虛擬機器-監測器): 兩種機器監測器該用哪一個。
- [多個磁碟](#有多個磁碟的主機): 一個監測器涵蓋所有磁碟，每個磁碟一個事件。
:::

## 運作方式

主機上執行著帶有 `hostmetrics` 接收器的 OpenTelemetry Collector。它每 30 秒讀取主機的 CPU、記憶體、磁碟、網路、負載和處理程序數據，並透過 OTLP 傳送到 OneUptime。來自某台主機的第一批資料會把它註冊到 **主機** 下。

主機監測器綁定到一台主機。它每分鐘對這台主機的指標執行查詢，並把結果與條件比較。

```mermaid title="從主機到事件"
flowchart TB
    subgraph host["你的主機"]
        direction LR
        system["CPU、記憶體和磁碟"] --> collector["OpenTelemetry Collector"]
    end
    collector -->|"透過 OTLP 傳送系統指標"| oneuptime["OneUptime"]
    oneuptime -->|"第一批資料"| registered["主機已註冊"]
    oneuptime --> monitor["主機監測器"]
    monitor -->|"每分鐘"| criteria{"符合條件？"}
    criteria -->|"是"| incident["事件或警示"]
    criteria -->|"否"| online["監測器上線"]
```

### 主機監測器還是 伺服器 / 虛擬機器 監測器？

OneUptime 有兩種用於機器的監測器。它們可以在同一台主機上同時執行。

| | 主機監測器 | 伺服器 / 虛擬機器 監測器 |
| --- | --- | --- |
| **代理程式** | 帶有 `hostmetrics` 接收器的 OpenTelemetry Collector | OneUptime 基礎設施代理程式 |
| **資料** | `system.*` 和 `process.*` OpenTelemetry 指標，與 **主機** 頁面繪製的圖表相同 | 代理程式推送給監測器的狀態報告 |
| **條件** | 對任何指標查詢或公式設定閾值或異常偵測 | 內建檢查，例如 CPU、記憶體和磁碟使用率 |
| **設定** | 安裝 Collector；主機會自動註冊 | 建立監測器，然後把它的密鑰交給代理程式 |

如果主機已經在傳送 OpenTelemetry 資料，或你想從同一個 Collector 取得日誌和更豐富的指標，請使用主機監測器。另一種監測器請參閱 [伺服器 / 虛擬機器監控](/docs/monitor/server-monitor)。

## 開始之前

- **在主機上執行 OpenTelemetry Collector**，並啟用 `hostmetrics` 接收器。最快的方式是 [主機](/docs/telemetry/hosts)：一個命令即可安裝收集器，並由 OneUptime 設定。[主機 OpenTelemetry Collector](/docs/telemetry/host-otel-collector) 涵蓋 Linux、macOS 和 Windows，**產品 → 基礎設施 → 主機 → 文件** 提供現成的設定。
- **開啟使用率指標。** `system.cpu.utilization`、`system.memory.utilization` 和 `system.filesystem.utilization` 在接收器中是選用的，而 CPU、記憶體和檔案系統範本都需要它們。儀表板提供的設定會開啟它們。
- **確認主機已註冊。** 第一批資料到達後，它會以其 `host.name` 命名，出現在 **產品 → 基礎設施 → 主機 → 所有主機** 下。

## 建立主機監測器

:::steps
### 開始新的監測器

前往 **監測器** 並按一下 **建立監測器**。

### 選擇主機類型

在 **監測器類型** 下按一下 **更多監測器類型**，然後在 **基礎設施** 下選擇 **主機**。輸入 **名稱**（會用在事件和警示標題中），然後按一下 **下一步**。

### 選擇要監控的主機

在 **Host Monitor Configuration** 下，從 **主機** 中選擇機器。傳送過資料的每台主機都在清單中。選好後，欄位下方的一行會顯示是否有資料傳入。**新增主機** 會開啟已填好你的金鑰的設定步驟，並等待第一批資料。

### 選擇要監控的內容

新監測器從 **告警內容** 下的 **Host Stopped Reporting** 開始。要監測其他內容：

- **變更** – 選擇另一個 [範本](#現成的警示範本)。它會設定指標、彙總、時間範圍和閾值，並用自己的條件取代下方的條件。你仍然可以變更 **時間範圍**。
- **Custom Metric**（在 **更多欄位** 下） – 從 **Host Metric** 中選擇一個指標，然後設定 **彙總** 和 **時間範圍**。
- **進階**（在 **更多欄位** 下） – 在 **選擇指標** 下自行建立查詢和公式，例如依 `state` 篩選或依 `mountpoint` 分組。

### 檢查條件

開啟 **條件** 下的每個條件，檢查其 **指標**、**彙總**、**條件** 和 **閾值**。範本會填好這些內容。使用 **Custom Metric** 或 **進階** 時，監測器會從 [預設條件](#預設條件) 開始，這些條件只會注意到指標不再傳送資料，所以請設定你自己的閾值。

### 建立監測器

按一下 **建立監測器**。OneUptime 會開啟監測器的頁面，並每分鐘評估一次。它開啟的事件和警示也會列在主機的 **事件** 和 **警示** 頁面上。
:::

> [!TIP]
> 若要一次設定多個範本，請從 **產品 → 基礎設施 → 主機** 開啟主機，然後前往 **建議**。選擇你需要的範本和要呼叫的人，OneUptime 就會為每個範本建立一個監測器。

## 監測器設定

| 欄位 | 分頁 | 作用 |
| --- | --- | --- |
| **主機** | 全部 | 必填。把每個查詢限定在該主機的 `resource.host.name`。 |
| **Host Metric** | Custom Metric | [目錄](#收集的指標) 中的一個指標，依 CPU、記憶體、磁碟、網路、負載和處理程序分組。 |
| **彙總** | Custom Metric | 樣本的合併方式：**平均**、**最大值**、**最小值**、**總和** 或 **計數**。初始值為該指標通常的彙總方式。 |
| **時間範圍** | 全部 | 查詢讀取的滾動視窗，從 **Past 1 Minute** 到 **Past 365 Days**。新監測器從 **Past 1 Minute** 開始；範本會設定自己的值。 |
| **選擇指標** | 進階 | 查詢建立器：**指標**、**彙總方式**、**依屬性篩選**、**分組依據**，以及用來組合查詢的 **新增指標** 和 **新增公式**。 |

## 現成的警示範本

**告警內容** 清單提供十一個範本。每個範本都會建立一個完整的監測器：一個查詢、一個觸發的條件和一個恢復的條件。閾值只是起點，你可以編輯。

條件只有在其視窗的每一分鐘都成立時才會觸發，並在越過閾值 10% 處恢復，這樣在邊界附近徘徊的值就不會來回跳動。

| 範本 | 嚴重程度 | 監控內容 | 觸發時機 | 恢復時機 |
| --- | --- | --- | --- | --- |
| Host Stopped Reporting | 嚴重 | `system.memory.usage`，Count，最近 10 分鐘 | 整個視窗內都沒有資料 | 資料再次送達 |
| Host Restarted | 警告 | `system.uptime`，Min，最近 5 分鐘 | 任一值低於 600（十分鐘） | 所有值都不低於 660 |
| High CPU Utilization | 警告 | `user` 和 `system` 狀態的 `system.cpu.utilization`，相加後以百分比顯示，最近 5 分鐘 | 高於 80% | 不高於 72% |
| High Memory Utilization | 警告 | `used` 狀態的 `system.memory.utilization`，以百分比顯示，最近 5 分鐘 | 高於 85% | 不高於 76.5% |
| High Swap Usage | 警告 | `used` 和 `free` 狀態的 `system.paging.usage`，已用除以已用加可用，以百分比顯示，最近 5 分鐘 | 高於 80% | 不高於 72% |
| High Filesystem Usage | 嚴重 | `system.filesystem.utilization`，依 `mountpoint` 和 `device` 取 Max，以百分比顯示，最近 5 分鐘 | 高於 90% | 不高於 81% |
| Running Out of Inodes | 嚴重 | `used` 和 `free` 狀態的 `system.filesystem.inodes.usage`，已用除以已用加可用，依 `mountpoint` 和 `device`，以百分比顯示，最近 5 分鐘 | 高於 90% | 不高於 81% |
| High Load Average (1m) | 警告 | `system.cpu.load_average.1m`，Avg，最近 5 分鐘 | 高於 4 | 不高於 3.6 |
| High Process Count | 警告 | `system.processes.count`，Max，最近 5 分鐘 | 高於 2000 | 不高於 1800 |
| Systemd Unit Failed | 警告 | `systemd.unit.active_state = failed` 的 `systemd.unit.state`，依 `resource.systemd.unit.name` 取 Max，最近 5 分鐘 | 高於 0 | 不高於 0 |
| Windows Service Stopped | 警告 | `startup_mode = auto_start` 的 `windows.service.status`，依 `name` 取 Max，最近 5 分鐘 | 不為 4（執行中） | 為 4 |

**嚴重程度** 是選擇清單中顯示的標籤。範本建立的事件和警示會從專案中最嚴重的事件和警示嚴重程度開始；請在條件中變更它們。

- **Host Stopped Reporting** 會在主機 10 分鐘內沒有任何資料送達時觸發：機器當機或無法連線，或者它的 Collector 已停止、失去通往 OneUptime 的路由或權杖被撤銷。資料恢復後即會解決。資料中斷時，其他範本沒有可比較的資料，會維持最後的狀態，因此要靠這個範本告訴你。如果[探測器](/docs/telemetry/hosts-agentless)讀取主機的間隔超過 5 分鐘，它會在連續缺少兩次讀取後觸發，兩次讀取之間的檢查不會改變任何狀態。
- **Host Restarted** 會在開機後的第一次回報時觸發：主機運行時間不到十分鐘。它從 Collector 的 `system` 擷取器讀取 `system.uptime`，OneUptime 的預設設定會開啟這個擷取器；約在開機十五分鐘後，當其五分鐘時間窗內的每個值都不少於十一分鐘時自動解決。當機的主機會改為觸發 **Host Stopped Reporting**。
- **CPU** 是忙碌時間（`user` 加 `system`），與主機 **概覽** 圖表中的數字相同。不包括 iowait 和 steal。
- **記憶體** 不計緩衝區和頁面快取，所以大部分被快取占用的主機不會觸發它。
- **交換空間** 是已用交換空間除以已用加可用，涵蓋所有交換裝置，與 `free` 和 `swapon` 顯示的一致。沒有交換空間的主機不會回報，也永遠不會觸發。
- **檔案系統** 會為每個掛接點開啟一個事件。唯讀的虛擬檔案系統（例如 snap 的 `squashfs` 掛接或 macOS 的 `devfs`）永遠是 100% 已滿：OneUptime 的 Collector 設定用 `exclude_fs_types` 把它們排除在 `filesystem` 擷取器之外，你自己的設定也需要這樣做。
- **inode** 與 **檔案系統** 一樣，會為每個掛接點開啟一個事件。檔案系統的 inode 用盡後，無論還有多少可用空間，都無法再在其中建立檔案。沒有自己 inode 表的檔案系統（例如 btrfs）不會回報，也永遠不會觸發。
- **平均負載** 是原始的執行佇列長度，沒有除以核心數：4 在 2 核心主機上代表飽和，在 32 核心主機上則很平常，所以在大型主機上請調高它。
- **處理程序數** 比較的是最大的單一處理程序狀態（`running`、`sleeping`、…），而不是主機的總數，因此它與處理程序清單對不起來。程序抓取器在 Linux、macOS 和 BSD 上回報，Windows 上不回報。
- **Systemd Unit Failed** 會為每個處於 `failed` 狀態的 systemd 服務開啟一個警示，資料來自 Collector 的 `systemd` 接收器，OneUptime 的預設設定會在有 systemd 的 Linux 主機上讀取它。單元重新執行，或被 `systemctl reset-failed` 清除後即會解決。
- **Windows Service Stopped** 會為每個啟動類型為 **自動** 且已有五分鐘未執行的服務開啟一個警示，資料來自 Collector 的 `windows_service` 接收器，OneUptime 的預設設定會在 Windows 主機上讀取它。服務重新執行，或改為 **手動** 或 **已停用** 後即會解決。會自行停止的服務（例如更新程式）已被排除：監測器對 `name` 的篩選列出了它們，你也可以加入其他不想收到通知的服務。

## Android 裝置

作業系統為 Android 的主機，例如執行 [Android 代理程式](/docs/telemetry/android-agent) 的自助服務機或 POS 終端機，會獲得自己的範本，讀取代理程式傳送的資料，此外還有 Host Stopped Reporting、Host Restarted 和 High Memory Utilization。它不會獲得針對裝置從不傳送的資料的範本，例如交換空間、inode、負載或 systemd 單元。

| 範本 | 嚴重程度 | 監控內容 | 觸發時機 | 恢復時機 |
| --- | --- | --- | --- | --- |
| Device Unplugged | 警告 | `android.battery.plugged`，Max，最近 10 分鐘 | 整個視窗內裝置都靠電池運作 | 重新接上電源 |
| Low Battery | 警告 | `hw.battery.charge`，Min，以百分比顯示，最近 5 分鐘 | 低於 20% | 不低於 20% |
| Device Overheating | 警告 | `android.thermal.status`，Max，最近 5 分鐘 | 3（嚴重）或更糟 | 低於 3 |
| Restart Loop | 嚴重 | `android.boot.recent_count`，Max，最近一小時 | 任一值不低於 3 | 所有值都低於 3 |
| Storage Nearly Full | 嚴重 | `system.filesystem.utilization`，依 `mountpoint` 取 Max，以百分比顯示，最近 5 分鐘 | 高於 90% | 不高於 90% |
| Security Patch Out of Date | 警告 | `android.os.security_patch.age`，即裝置安全性修補程式等級距今的天數，Min，最近一小時 | 整個視窗內都超過 90 天 | 裝置更新後，出現不超過 90 天的讀數 |
| High CPU Utilization | 警告 | `idle` 狀態的 `system.cpu.utilization`，忙碌為 1 減去閒置，以百分比顯示，最近 5 分鐘 | 高於 80% | 不高於 80% |

裝置回報 CPU 使用率後才會提供 High CPU Utilization，而在 Android 8 及更新版本上，這需要代理程式成為裝置擁有者。Android 裝置的警示會以要先執行的 adb 命令開頭，例如 `adb shell dumpsys battery`、`adb shell getprop sys.boot.reason` 或 `adb shell getprop ro.build.version.security_patch`，而不是伺服器的 shell 命令。

## 收集的指標

**Host Metric** 清單提供以下指標。每個指標都帶有 `resource.host.name`，監測器就是用它把查詢限定到一台主機。在那裡選擇時，CPU 計算 `user` 狀態，記憶體和檔案系統用量計算 `used` 狀態，檔案系統和處理程序依掛載點和狀態各給出一個序列。

> [!IMPORTANT]
> 使用率指標是 0 到 1 之間的比率，而不是百分比：在原始指標上設定閾值時，80% 要寫成 `0.8`。範本會用公式換算成百分比，所以它們的閾值是 80、85 和 90。

### CPU

| 指標 | 單位 | 說明 |
| --- | --- | --- |
| `system.cpu.utilization` | 比率 | 每個 `state`（`user`、`system`、`idle`、…）所占的 CPU 時間比例。請依 `state` 篩選：所有狀態的平均值永遠到不了有用的閾值。 |
| `process.cpu.utilization` | 比率 | 主機上每個處理程序的 CPU 使用率。 |

### 記憶體

| 指標 | 單位 | 說明 |
| --- | --- | --- |
| `system.memory.utilization` | 比率 | 每個 `state`（`used`、`free`、`cached`、…）所占的實體記憶體比例。若要看使用中的記憶體，請依 `state = used` 篩選。 |
| `system.memory.usage` | 位元組 | 記憶體使用量，單位為位元組。 |

### 磁碟

| 指標 | 單位 | 說明 |
| --- | --- | --- |
| `system.filesystem.utilization` | 比率 | 每個檔案系統已用容量的比例，依 `mountpoint` 和 `device` 區分。 |
| `system.filesystem.usage` | 位元組 | 檔案系統使用量，單位為位元組。 |

### 網路

| 指標 | 單位 | 說明 |
| --- | --- | --- |
| `system.network.io` | 位元組 | 接收和傳送的位元組數。生命週期計數器。 |

### 負載

| 指標 | 單位 | 說明 |
| --- | --- | --- |
| `system.cpu.load_average.1m` | 計數 | 最近 1 分鐘的平均負載。 |
| `system.cpu.load_average.5m` | 計數 | 最近 5 分鐘的平均負載。 |
| `system.cpu.load_average.15m` | 計數 | 最近 15 分鐘的平均負載。 |

### 處理程序

| 指標 | 單位 | 說明 |
| --- | --- | --- |
| `system.processes.count` | 計數 | 主機上的處理程序，每個處理程序 `status` 一個序列。 |

**進階** 中的查詢建立器會列出主機傳送的所有指標，而不只是這些。

## 監控條件

條件會把監測器的某個查詢或公式與閾值比較。主機監測器的條件沒有 **篩選器類型**：每條規則都以下列欄位檢查指標值。

| 欄位 | 作用 |
| --- | --- |
| **指標** | 要檢查的查詢或公式，以其變數名稱指定。 |
| **彙總** | 視窗中的值如何變成一個結果：**平均**、**總和**、**最大值**、**最小值**、**所有值**（整個視窗內每個值都必須符合）或 **任一值**（一個就夠）。 |
| **條件** | **大於**、**小於**、**大於或等於**、**小於或等於**、**等於** 或 **不等於**，或是異常條件：**異常偏高**、**異常偏低** 或 **異常**。**無資料** 在查詢於視窗內沒有傳回任何資料時符合，**有資料** 在傳回了資料時符合。 **預計高於** 和 **預計低於** 在時間範圍內指標的趨勢到 **預測範圍** 結束時越過閾值時符合。 |
| **閾值** | 用來比較的值。如果指標有單位，旁邊會有單位清單。異常條件下不會顯示。 |
| **敏感度** | 僅限異常條件。**低**（4σ）、**中**（3σ，預設）或 **高**（2σ）。 |
| **基準視窗** | 僅限異常條件。14 天（預設）、28、60 或 90 天的歷史。 |
| **如果沒有資料** | 位於 **更多欄位** 下。視窗中沒有樣本時的處理方式：**Ignore**（預設）、**Treat As Zero** 或 **觸發器**。 |

異常條件會把每個值與基準中一週的同一小時比較。在基準視窗累積足夠的歷史之前，它們會停留在「Learning」狀態，不產生任何結果。 此監測器依屬性篩選查詢，因此每個查詢以及分組查詢的每個序列都與自身的歷史比較，回溯範圍取決於您的指標的保留時長。如果不足兩週，總和、計數或針對直方圖的查詢會一直保持這個狀態，其餘查詢則與該指標的所有序列比較。直方圖的百分位數始終保持這個狀態。

每個條件也會說明符合時要做什麼：變更監測器狀態、建立警示或宣告事件。條件會由上而下檢查，第一個符合的條件決定結果。

### 預設條件

不是從範本建立的監測器會以兩個條件開始：

| 順序 | 條件 | 符合時機 | 結果 |
| --- | --- | --- | --- |
| 1 | 檢查 _監測器名稱_ 是否離線 | 第一個查詢在整個視窗內沒有資料 | 將監測器標記為 **離線**，並宣告事件「_監測器名稱_ 已離線」，監測器恢復後該事件會自動解決。 |
| 2 | 檢查 _監測器名稱_ 是否在線 | 第一個查詢有資料 | 將監測器標記為 **運作中**。 |

> [!IMPORTANT]
> 值為 `0` 也是資料，因此經常為零的指標（例如重新啟動次數或錯誤數）不會讓監測器離線。要針對某個值告警，請從範本開始，或新增帶有閾值的條件。當完全沒有資料到達且沒有任何條件符合時，監測器會保持原有狀態，未解決的事件也保持開啟：沉默不等於恢復。單一資源在其他資源仍回報時變得沉默也是如此，直到它重新回報、被封存或已沉默 24 小時。OneUptime 本身未接收資料的時間絕不算作無資料：視窗包含這段時間的檢查會改為等待，詳見 [OneUptime 未接收資料時](/docs/monitor/when-oneuptime-is-not-receiving)。

## 有多個磁碟的主機

一個主機監測器涵蓋主機回報的所有磁碟。High Filesystem Usage 和 Running Out of Inodes 範本會依 `mountpoint` 和 `device` 將查詢分組，因此監測器會個別檢查每個磁碟，並為每個磁碟開啟一個事件：第二個磁碟快要寫滿時，不會被第一個磁碟已開啟的事件掩蓋。

| 位置 | 每個磁碟顯示的內容 |
| --- | --- |
| 監測器的 **指標** | 每個磁碟一條線，以該磁碟的 `mountpoint` 和 `device` 命名。 |
| 監測器的 **概覽** | **序列** 列出上次檢查讀取的每個磁碟：它的最新值、符合的條件，以及未解決的事件或警示。 |
| **監測日誌** | **已觀察到** 欄會計算每次檢查讀取的序列數：每個磁碟一個。 |
| **事件** 和 **警示** | 每個磁碟一個，標明該磁碟的掛接點和裝置。 |
| 主機的 **檔案系統** | Collector 回報的所有磁碟，無論你的監測器監控什麼。 |

每個條件都會針對每個磁碟分別檢查：

- 某個磁碟的事件開啟期間，開啟它的條件不會再為該磁碟開啟其他事件。符合該條件的另一個磁碟會開啟自己的事件。
- 同時符合同一指標上兩個條件（例如一個高於 98%、一個高於 90%）的磁碟只會得到一個事件，來自清單中較前面的那個條件。請把較嚴格的條件放在前面。不同指標上的條件會各自為該磁碟開啟自己的事件。
- 某個磁碟不再符合開啟其事件的條件時，該事件就會解決，無論其他磁碟情況如何。
- 監測器只有一個狀態。把它改成其他狀態（例如 **離線**）的條件，只要有一個磁碟符合就會設定狀態。把監測器恢復到 **預設監測器狀態** 的條件會等待符合過這類條件的磁碟，無論其他磁碟情況如何，要等它們每一個都符合後才相符。因此，從 96% 降到 89% 的磁碟會讓監測器保持 **離線**，直到它降到 81% 或以下，也就是 10% 的恢復餘量；不過只要它不再高於 90%，它的事件就會解決。**序列** 會把該磁碟顯示為 **保持狀態**。不再回報的磁碟不再保持狀態。

若只要監測部分磁碟，請開啟 **進階**，在 **選擇指標** 下的查詢中新增針對 `mountpoint` 的 **依屬性篩選**：要監測的磁碟用 **是下列任一項**，要排除的磁碟用 **不是下列任一項**。保留 **分組依據**，並依 **檔案系統** 顯示的樣子寫出每個磁碟，例如 `C:` 或 `/var`。若要完全停止收集某個磁碟，讓它也從主機的頁面中消失，請在 Collector 的 `filesystem` 擷取器上設定 `include_mount_points` 或 `exclude_mount_points`（[主機指標](/docs/telemetry/host-otel-collector#主機指標)）。

## 疑難排解

:::details 主機不在 主機 清單中
主機會依據 Collector 的資料自動註冊，這需要 `host.name` 和主機的作業系統類型，兩者都來自 Collector 的 `resourcedetection` 處理器。請檢查 Collector 是否正在執行，以及主機是否列在 **產品 → 基礎設施 → 主機 → 所有主機** 下。[主機 OpenTelemetry Collector](/docs/telemetry/host-otel-collector) 說明了相關設定。
:::

:::details CPU 或記憶體閾值從不觸發
使用率指標是最大值為 `1.0` 的比率，所以手動輸入的閾值 `80` 永遠不會被越過：請使用 `0.8`，或從會換算成百分比的範本開始。也請依 `state` 篩選：CPU 用 `user` 和 `system`，記憶體用 `used`。所有狀態的平均值會停在 1 除以狀態數附近。
:::

:::details 事件在錯誤的主機上觸發
監測器會以等於所選主機的 `resource.host.name` 限定每個查詢。回報相同 `host.name` 的多台主機會合併成一個序列，所以請為每台主機設定唯一的名稱。
:::

:::details High Filesystem Usage 在一個永遠是滿的掛接點上觸發
唯讀的虛擬檔案系統（例如 `/snap` 下 snap 的 `squashfs` 迴圈掛接，或 macOS 的 `devfs`）在設計上就是 100% 已滿，永遠不會恢復。OneUptime 執行和提供的設定用 `exclude_fs_types` 把它們排除在外；你自己的設定，或在此之前建立的收集器設定，也需要同樣的排除：請從 [主機指標](/docs/telemetry/host-otel-collector#主機指標) 複製。其他永遠是滿的掛接點（例如已掛接的 `.dmg`）請用 `exclude_mount_points` 排除。
:::

:::details High Filesystem Usage 在有多個磁碟的主機上只顯示一個序列
查詢沒有 **分組依據**。於是每次檢查只會讀取最滿的磁碟，一個事件代表所有磁碟：監測器的 **指標** 只繪製一條以查詢命名的線，**監測日誌** 中的 **已觀察到** 欄計算的是資料點而不是序列。在監測器的 **條件** 頁面中按一下 **編輯條件**，開啟 **更多欄位** 下的 **進階**，並把 **選擇指標** 下查詢的 **分組依據** 設為 `mountpoint` 和 `device`。在 **告警內容** 下重新選擇範本也會設定它，但會用範本的條件取代你的條件。下一次檢查時，每個超過閾值的磁碟都會開啟自己的事件，而為整個監測器開啟的那個事件，如果其條件會自動解決事件，就會解決。
:::

## 後續步驟

:::cards
- [免代理程式的主機](/docs/telemetry/hosts-agentless): 不使用代理程式，透過探測器監控 Linux、Windows、SNMP 或裸機 BMC 主機。
- [主機 OpenTelemetry Collector](/docs/telemetry/host-otel-collector): 安裝並設定本監測器讀取的 Collector。
- [伺服器 / 虛擬機器監控](/docs/monitor/server-monitor): 由代理程式推送資料的機器監測器。
- [指標監控](/docs/monitor/metrics-monitor): 跨主機和服務，針對任何指標發出警示。
- [事件概觀](/docs/incidents/index): 條件宣告事件之後會發生什麼事。
:::
