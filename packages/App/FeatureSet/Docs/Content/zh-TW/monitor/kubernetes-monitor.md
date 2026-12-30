# Kubernetes 監控

Kubernetes 監測器依據 OneUptime Kubernetes 代理程式從叢集傳送的指標發出警示，涵蓋節點、Pod、容器、工作負載、自動調整器和控制平面。你可以從現成的警示範本開始，選擇單一指標，或撰寫自己的查詢，然後設定開啟警示或事件的閾值。

:::cards
- [安裝代理程式](/docs/monitor/kubernetes-agent): 一個 Helm 指令就能把叢集接入 OneUptime。
- [建立監測器](#建立-kubernetes-監測器): 選擇叢集，然後選擇範本、指標或查詢。
- [警示範本](#現成的警示範本): 二十六個現成的警示，從停止回報的叢集到 etcd。
- [條件](#監控條件): 靜態閾值和異常偵測。
:::

## 運作方式

代理程式透過 OTLP 把叢集的指標傳送到 OneUptime，每一筆都帶有叢集名稱（`k8s.cluster.name`，也就是 chart 的 `clusterName`）。來自新名稱的第一批資料會把叢集註冊到 **Kubernetes** 下，此後就能在 Kubernetes 監測器中選擇該叢集。監測器每分鐘在其 **時間範圍** 內查詢這些指標、加以彙總，並把結果與條件比較。

```mermaid title="從叢集指標到事件"
flowchart TB
    agent["Kubernetes 代理程式"] -->|"OTLP 指標"| metrics["叢集指標"]
    metrics --> monitor["Kubernetes 監測器"]
    monitor -->|"符合條件"| incident["警示或事件"]
```

## 開始之前

- 叢集中正在執行 OneUptime Kubernetes 代理程式。請參閱 [Kubernetes 代理程式(Helm 安裝)](/docs/monitor/kubernetes-agent)；安裝後幾分鐘，叢集就會出現在 **Kubernetes** 下。
- 控制平面範本（**etcd No Leader**、**API Server Request Saturation**、**Scheduler Backlog**）需要代理程式的控制平面擷取，也就是 `controlPlane.enabled`，它開箱即可讀取 API 伺服器；etcd 和排程器還需要列出它們的端點（請參閱 [啟用控制平面監控](/docs/telemetry/kubernetes-agent#啟用控制平面監控)）。代管叢集（EKS、GKE、AKS）不公開這些端點，因此在那裡這些監測器永遠收不到資料。
- 成本範本（**Cluster Daily Cost Over Budget**、**Namespace Daily Cost Over Budget**、**High Idle Spend**）需要代理程式的成本監控，它在你用 `--set cost.enabled=true` 開啟之前一直是關閉的（請參閱 [Kubernetes 成本可觀測性](/docs/telemetry/kubernetes-cost)）。

## 建立 Kubernetes 監測器

:::steps
### 開始新的監測器

前往 **監測器** 並按一下 **建立監測器**。在 **更多監測器類型** 下選擇 **Kubernetes**，或在搜尋方塊中輸入 `k8s`。

### 選擇叢集

在 **Kubernetes叢集** 中選擇它。清單中包含代理程式回報過的所有叢集。選好後，欄位下方的一行會顯示是否有資料傳入。**新增 Kubernetes 叢集** 會開啟已填好你的金鑰的設定步驟，並等待第一批資料。

### 選擇要監控的內容

新監測器從 **告警內容** 下的 **Cluster Stopped Reporting** 開始；**變更** 可選擇另一個範本。**Custom Metric** 和 **進階** 位於 **更多欄位** 下：

| 位置 | 你要選擇的內容 |
| --- | --- |
| **告警內容** | 一個 [現成的警示範本](#現成的警示範本)。它會填入指標、範圍、時間範圍和條件；你仍然可以變更 **時間範圍**。 |
| **Custom Metric** | [指標目錄](#指標目錄) 中的一個指標，接著是它的 **資源範圍**、篩選器、**彙總**（平均、最大值、最小值、總和或計數）和 **時間範圍**。 |
| **進階** | **資源範圍**、篩選器和 **時間範圍**，以及在 **選擇指標** 下撰寫的自訂指標查詢和公式，並附上結果的即時圖表。 |

### 設定條件

設定監測器何時變更狀態，以及何時開啟警示或事件，請參閱 [監控條件](#監控條件)。範本已經填好這些內容：請檢查閾值、嚴重程度和待命原則。

### 儲存監測器

完成表單並儲存。監測器會出現在 **監測器** 下，從第一次評估起，它的狀態就依照你的條件變化。
:::

## 設定選項

### 資源範圍與篩選器

**資源範圍** 設定評估指標的層級，並決定表單顯示哪些篩選器。所有篩選器都是選用的。

| 範圍 | 監控對象 | 篩選器 |
| --- | --- | --- |
| 叢集 | 整個叢集 | — |
| 命名空間 | 某個命名空間中的資源 | **命名空間** |
| 工作負載 | Deployment、StatefulSet、DaemonSet、Job 或 CronJob | **命名空間**、**工作負載類型**、**工作負載名稱** |
| 節點 | 叢集中的一個節點 | **節點名稱** |
| Pod | 一個 Pod | **命名空間**、**Pod 名稱** |

容器和 Pod 的指標帶有該 Pod 所屬工作負載的名稱（Deployment 的 Pod 帶有該 Deployment 的名稱及其 ReplicaSet 的名稱），因此將範圍設為工作負載時，會監控該工作負載的容器和 Pod。工作負載本身的指標（例如 Job 的失敗 Pod）只帶有它自己的工作負載名稱：請依該工作負載的類型限定範圍。

### 時間範圍

**時間範圍** 是每次評估監測器時指標查詢涵蓋的視窗，從 **Past 1 Minute** 到 **Past 365 Days**。較短的視窗（1 到 15 分鐘）適合發出警示；較長的視窗可以平滑雜訊較多的指標。

### 指標查詢與公式

在 **進階** 分頁上，每個查詢都會指定一個指標、其值的彙總方式，以及選用的屬性篩選器。**公式** 以算術組合多個查詢，例如節點使用率範本會把使用量除以可配置容量。

## 指標目錄

**Custom Metric** 分頁依資源類型分組提供以下指標：

| 類別 | 指標 |
| --- | --- |
| Pod | Pod CPU 使用量, Pod 記憶體使用量, Pod 階段（代碼）, Pod 檔案系統使用量, 磁碟區容量, 磁碟區可用空間, Pod 記憶體限制使用率, Pod CPU 限制使用率, Pod 網路 I/O（累計，雙向） |
| 節點 | 節點 CPU 使用量, 節點可分配 CPU, 節點記憶體使用量, 節點記憶體工作集, 節點檔案系統使用量, 節點可分配記憶體, 節點 Ready 狀況, 節點 MemoryPressure 狀況, 節點 DiskPressure 狀況, 節點 PIDPressure 狀況, 節點檔案系統可用空間, 節點檔案系統容量 |
| 容器 | 容器重新啟動次數, 容器重新啟動次數（增量）, 容器 CPU 限制, 容器 CPU 請求, 容器記憶體限制, 容器記憶體請求, 容器就緒, 容器檔案系統可用空間, 容器檔案系統容量 |
| 工作負載 | Deployment 可用副本數, Deployment 期望副本數, DaemonSet 期望節點數, DaemonSet 錯誤排程的節點數, DaemonSet 就緒節點數, StatefulSet 期望副本數, StatefulSet 就緒副本數, Job 失敗的 Pod 數, Job 失敗的 Pod 數（增量）, Job 成功的 Pod 數 |
| HPA | HPA 目前副本數, HPA 期望副本數, HPA 最大副本數, HPA 最小副本數 |
| 控制平面 | etcd 有領導者, API 伺服器進行中的請求, 排程器待處理的 Pod |
| 成本 | 叢集成本, 閒置成本, 工作負載成本, 工作負載成本效率 |

> [!NOTE]
> **Pod CPU 使用量** 和 **節點 CPU 使用量** 的單位是核心而不是百分比：`0.18` 表示 0.18 個核心。**Pod 階段（代碼）** 指標是一個代碼（1 Pending、2 Running、3 Succeeded、4 Failed、5 Unknown），請以最大值或最小值彙總，切勿使用總和。只有在代理程式的控制平面擷取開啟時，才會收到控制平面指標。**節點 Ready 狀況** 在 Ready 時為 1，NotReady 時為 0，Unknown 時為 -1，當機的節點回報的正是 Unknown：請在小於 1 時告警。 **容器重新啟動次數** 是容器的累計重新啟動計數；**容器重新啟動次數（增量）** 是代理程式隨每個樣本傳送的值，也就是自它上一次取樣該容器以來的重新啟動次數，所以它在一個視窗內的總和就是該視窗內的重新啟動次數。它帶有 **容器重新啟動次數** 帶有的屬性，包括容器所在 Pod 的工作負載名稱，但不包括每次重新啟動都會改變的容器 ID。**Job 失敗的 Pod 數** 是 Job 的累計失敗 Pod 計數；**Job 失敗的 Pod 數（增量）** 是代理程式隨每個樣本傳送的值，也就是自它上一次取樣該 Job 以來失敗的 Pod 數，所以它在一個視窗內的總和就是該視窗內的失敗次數。它和 **Job 失敗的 Pod 數** 一樣，帶有 Job 的名稱和命名空間。

## 監控條件

### 評估的內容

這些監測器一律評估 **指標值**，也就是所設定指標查詢或公式的值。條件表單中沒有篩選器類型選擇器；它會顯示 **指標**、**彙總**、**條件** 和 **閾值**。

### 彙總類型

| 彙總 | 說明 |
| --- | --- |
| 平均 | 時間視窗內的平均值 |
| 總和 | 所有值的總和 |
| 最大值 | 時間視窗內的最高值 |
| 最小值 | 時間視窗內的最低值 |
| 所有值 | 所有值都必須符合條件，並且要涵蓋整個時間視窗 |
| 任一值 | 至少有一個值符合即可 |

### 條件類型

靜態閾值會與你輸入的 **閾值** 比較：**大於**、**小於**、**大於或等於**、**小於或等於**、**等於** 和 **不等於**。**無資料** 在查詢於視窗內沒有傳回任何資料時符合，**有資料** 在傳回了資料時符合。

以基準為依據的異常偵測不需要閾值。選擇以下其中一個條件後，表單會改為顯示 **敏感度** 和 **基準視窗**：

| 條件 | 值出現以下情況時符合 |
| --- | --- |
| **異常偏高** | 高於預期範圍 |
| **異常偏低** | 低於預期範圍 |
| **異常** | 往任一方向偏離預期範圍 |

每個樣本都會與依 **基準視窗**（預設 14 天；也可選 28、60 或 90 天）建立的、一週中同一小時的基準比較。**敏感度** 決定預期範圍的寬度：**低 (4σ — 僅限明顯偏差)**、預設的 **中 (3σ — 建議)**，或 **高 (2σ — 雜訊較多，適用於非常穩定的服務)**。在一週中的這一小時累積兩週的歷史之前，異常條件會停留在「Learning」狀態，不會產生警示。 此監測器依屬性篩選查詢，因此每個查詢以及分組查詢的每個序列都與自身的歷史比較，回溯範圍取決於您的指標的保留時長。如果不足兩週，總和、計數或針對直方圖的查詢會一直保持這個狀態，其餘查詢則與該指標的所有序列比較。直方圖的百分位數始終保持這個狀態。

**更多欄位** 下的 **如果沒有資料** 決定查詢在視窗內沒有傳回任何內容時的處理方式：**Ignore**（預設）不符合，**觸發器** 把靜默視為問題，**Treat As Zero** 以零比較。OneUptime 本身未接收資料的時間永遠不算是沒有資料：視窗中包含這類時間的檢查會改為等待，詳見 [OneUptime 未接收資料時](/docs/monitor/when-oneuptime-is-not-receiving)。

## 現成的警示範本

**告警內容** 清單依類別列出這些範本。每個範本會填入兩個條件：一個在條件成立時把監測器標記為離線並開啟事件與警示，另一個在條件消失後讓監測器恢復上線。

| 範本 | 類別 | 觸發時機 | 嚴重程度 |
| --- | --- | --- | --- |
| Cluster Stopped Reporting | 可用性 | 10 分鐘內沒有從叢集的代理程式收到任何資料 | 嚴重 |
| CrashLoopBackOff Detection | 工作負載 | 某個容器在 15 分鐘內重新啟動不止一次，且其中不到一半的時間處於就緒狀態 | 嚴重 |
| Pod Stuck in Pending | 排程中 | 在 15 分鐘視窗的每個樣本中，都有某個 Pod 處於 Pending 階段 | 警告 |
| Node Not Ready | 節點 | 某個節點回報 NotReady，或不再回報其狀態（Unknown） | 嚴重 |
| Node Under Pressure | 節點 | 某個節點在 10 分鐘內一直回報 MemoryPressure、DiskPressure 或 PIDPressure | 警告 |
| High Node CPU Utilization | 節點 | 節點的平均 CPU 使用量超過其可配置 CPU 的 90% | 警告 |
| High Node Memory Utilization | 節點 | 節點的平均記憶體工作集超過其可配置記憶體的 85% | 警告 |
| Deployment Replica Mismatch | 工作負載 | Deployment 的可用複本數在 15 分鐘內一直少於期望值 | 警告 |
| StatefulSet Replica Mismatch | 工作負載 | StatefulSet 的就緒複本數在 15 分鐘內一直少於期望值 | 警告 |
| Job Failures | 工作負載 | 某個 Job 的 Pod 在 15 分鐘內失敗 | 警告 |
| etcd No Leader | 控制平面 | etcd 沒有選出領導者 | 嚴重 |
| API Server Request Saturation | 控制平面 | API 伺服器在整個視窗內持有 200 個以上正在處理的請求 | 嚴重 |
| Scheduler Backlog | 排程中 | 排程器的待處理 Pod 佇列在 5 分鐘內一直不是空的 | 警告 |
| High Node Disk Usage | 儲存空間 | 節點的檔案系統使用率超過 85% | 警告 |
| Node Image Disk Almost Full | 儲存空間 | 節點存放容器映像的磁碟使用率超過 85% | 警告 |
| PVC Almost Full | 儲存空間 | 持久卷宣告的使用率超過 90% | 警告 |
| DaemonSet Pods Not Ready | 工作負載 | DaemonSet 在 15 分鐘內一直有節點上沒有它的就緒 Pod | 警告 |
| DaemonSet Misscheduled Nodes | 工作負載 | DaemonSet 在不再符合其節點選取器、親和性或容忍度的節點上執行 Pod | 警告 |
| High Node CPU Request Commitment | 節點 | 節點上容器的 CPU 請求總和超過其可配置 CPU 的 90% | 警告 |
| High Node Memory Request Commitment | 節點 | 節點上容器的記憶體請求總和超過其可配置記憶體的 90% | 警告 |
| HPA Saturated at Max Replicas | 工作負載 | 擴展到高於其 `minReplicas` 的 HPA 執行在其 `maxReplicas` 的 90% 以上 | 嚴重 |
| Pod Memory Saturating Container Limit | 工作負載 | Pod 使用了超過其容器記憶體限制的 90% | 嚴重 |
| Pod CPU Saturating Container Limit | 工作負載 | Pod 使用了超過其容器 CPU 限制的 90% | 警告 |
| Cluster Daily Cost Over Budget | 成本 | 叢集過去一天的成本超過 100，這是需要你依自己的情況設定的預算 | 警告 |
| Namespace Daily Cost Over Budget | 成本 | 某個命名空間過去一天的成本超過 20，這是需要你依自己的情況設定的預算 | 警告 |
| High Idle Spend | 成本 | 叢集過去一天的成本中有超過 40% 花在閒置容量上 | 警告 |

以個別物件指標為基礎的範本會分別評估每個節點、Pod、Deployment、Job、DaemonSet 或 HPA，因此有多個不健康 Pod 的叢集會為每個 Pod 建立一個事件，而不是整個叢集只建立一個。

成本範本讀取 OneUptime 根據代理程式每小時的成本列寫入的指標，每小時一個資料點，因此它們會把過去一天的資料加總；它們的預算以叢集的貨幣計，預設為 USD。

**High Node CPU Request Commitment** 和 **High Node Memory Request Commitment** 與排程器一樣，只計算尚未結束的 Pod 的請求（request）。處於 Succeeded 或 Failed 的 Pod（例如已完成的 Job 的 Pod）在被刪除之前，叢集仍會回報其請求：這些不計入。

**Node Image Disk Almost Full** 讀取 kubelet 回報的、每個執行中的容器寫入自身檔案的磁碟，因為代理程式本身不回報節點的映像磁碟。在常見配置中這就是映像磁碟，但並非每個節點都如此：如果節點像大多數節點一樣把映像放在根檔案系統上，它就是根檔案系統，因此該範本會與 **High Node Disk Usage** 同時觸發；在 kubelet 的分割映像檔案系統（`KubeletSeparateDiskGC`）下，它是容器寫入的磁碟，而不是映像所在的磁碟；沒有執行中容器的節點則不回報任何內容。只有當某個節點把映像放在自己專用的磁碟上時，叢集的建議才會提供它，此時節點清單會顯示 **映像專用磁碟** 欄；**告警內容** 清單則對任何叢集都列出它。kubelet 預設在存放映像的磁碟使用率達到 85% 時刪除未使用的映像，並在可用空間低於 15% 時逐出 Pod，因此該範本和 **High Node Disk Usage** 會在 85% 時觸發，並在 80% 時讓監測器恢復上線，映像垃圾回收會把磁碟降到這個水準。在映像有專用磁碟的節點上，kubelet 依根檔案系統從 90% 起逐出 Pod，因此在那裡 **High Node Disk Usage** 會在逐出開始之前觸發。

**Cluster Stopped Reporting** 會在叢集的代理程式 10 分鐘內沒有任何資料送達時觸發：代理程式被解除安裝或不斷當機、它的 API 金鑰被撤銷、它失去通往 OneUptime 的路由，或者叢集的 API 伺服器不再回應它。資料恢復後即會解決。資料中斷時，其他範本沒有可比較的資料，會維持最後的狀態，因此要靠這個範本告訴你。

> [!NOTE]
> **CrashLoopBackOff Detection** 會加總代理程式隨每個樣本傳送的 `k8s.container.restarts.increase`，也就是自它上一次取樣該容器以來的重新啟動次數。因此無論樣本相隔多遠，它都會計入每一次重新啟動；重新啟動停止後會自動恢復；重新建立的 Pod 會從頭計數，而不會被當成重新啟動。舊版代理程式不會傳送 `k8s.container.restarts.increase`：請先[升級代理程式](/docs/monitor/kubernetes-agent#升級)。在此之前用此範本建立的監控讀取的是 `k8s.container.restarts` 在每一分鐘內增加了多少，會漏掉崩潰迴圈約一半的重新啟動：請刪除它並重新用範本建立。

> [!NOTE]
> **Job Failures** 會加總代理程式隨每個樣本傳送的 `k8s.job.failed_pods.increase`，也就是自它上一次取樣該 Job 以來失敗的 Pod 數。因此無論樣本相隔多遠，它都會計入每一次失敗；失敗停止後會自動恢復；以相同名稱重新建立的 Job 會從頭計數，而不會被當成失敗。代理程式第一次取樣某個 Job 之前的失敗是它計數的起點，因此在最初半分鐘內失敗且不再重試的 Job 可能被漏掉。舊版代理程式不會傳送 `k8s.job.failed_pods.increase`：請先[升級代理程式](/docs/monitor/kubernetes-agent#升級)。在此之前用此範本建立的監控讀取的是 `k8s.job.failed_pods` 在每一分鐘內增加了多少，會漏掉約一半的失敗：請刪除它並重新用範本建立。

### 捕捉原因，而不只是症狀

節點層級範本（High Node CPU Utilization、High Node Memory Utilization、Node Not Ready、Pod Stuck in Pending）會在資源耗盡鏈的*末端*觸發，此時叢集已經處於降級狀態。有三個範本會在鏈的*起點*觸發，而解決辦法通常就在那裡：

- **Pod Memory Saturating Container Limit** 和 **Pod CPU Saturating Container Limit** 會捕捉緊貼自身限制執行的工作負載。超過記憶體限制會立即遭到 OOMKill；超過 CPU 限制會讓核心對 Pod 進行節流，使它在不回報任何錯誤的情況下變慢。兩者都是 CrashLoopBackOff 和無法解釋的延遲的常見原因。
- **HPA Saturated at Max Replicas** 會捕捉已經沒有餘裕的自動調整器。每個 Pod 限制過低的工作負載會被節流或終止，這又會推高 HPA 據以調整的那個指標，於是自動調整器持續加入同樣資源不足的複本，直到碰到上限。解決辦法是提高限制；提高 `maxReplicas` 只會讓情況更糟。

在每個執行自動調整工作負載的命名空間中同時啟用它們：這個組合能區分「確實需要更多容量」和「每個 Pod 的資源不足」。

> [!NOTE]
> 兩個 Pod 限制範本會把 Pod 的使用量除以其各容器限制的**總和**，因此帶有 sidecar 的 Pod 也能正確量測。kubelet 回報的 Pod 記憶體包含可回收的頁面快取，所以大量讀寫檔案的工作負載可能在記憶體範本上一直偏高，卻從未遭到 OOMKill：請把它理解為「接近限制」，而不是「即將被終止」。

## 疑難排解

:::details 叢集不在 Kubernetes叢集 清單中
叢集會依據代理程式的資料自動註冊，使用安裝代理程式時設定的 `clusterName`。請檢查代理程式的 Pod 是否正在執行，以及叢集是否列在 **產品 → 基礎設施 → Kubernetes → 所有叢集** 下。[Kubernetes 代理程式(Helm 安裝)](/docs/monitor/kubernetes-agent) 說明了安裝方式，以及沒有資料到達時要檢查的內容。
:::

:::details 控制平面範本從不觸發
**etcd No Leader**、**API Server Request Saturation** 和 **Scheduler Backlog** 讀取的指標只有代理程式的控制平面擷取才會收集。請在代理程式的 Helm 值中開啟 `controlPlane.enabled`；它預設是關閉的。這樣會讀取 API 伺服器。etcd 和排程器執行在控制平面節點上，因此 **etcd No Leader** 和 **Scheduler Backlog** 還需要將 `controlPlane.etcd.endpoints` 和 `controlPlane.scheduler.endpoints` 設定為代理程式的 Pod 能連線的位址（請參閱 [啟用控制平面監控](/docs/telemetry/kubernetes-agent#啟用控制平面監控)）。代管叢集（EKS、GKE、AKS）不公開這些端點，因此在這些叢集上，這些監測器永遠收不到資料。
:::

:::details CPU 閾值從不觸發
**Pod CPU 使用量** 和 **節點 CPU 使用量** 的單位是核心而不是百分比，所以閾值 `80` 表示 80 個核心。請以核心為單位設定閾值，或從比較百分比的 **High Node CPU Utilization** 或 **Pod CPU Saturating Container Limit** 開始。
:::

:::details CrashLoopBackOff Detection 沒有因一次重新啟動而觸發
當容器在 15 分鐘內重新啟動不止一次、且它在其中不到一半的時間處於就緒狀態時，此範本觸發；因此偶發的單次重新啟動（或重新啟動後立即恢復的容器）不會告警。此範本讀取 `k8s.container.restarts.increase`，而舊版代理程式不會傳送它：請[升級代理程式](/docs/monitor/kubernetes-agent#升級)。在此之前用此範本建立的監控讀取的是 `k8s.container.restarts` 在同一分鐘的兩個樣本之間增加了多少，會漏掉跨兩分鐘的樣本之間的重新啟動：請刪除它並重新用範本建立。如果 `filters.metrics.include` 列出了代理程式要傳送的指標，請把 `k8s.container.restarts.increase` 加進去。限定到某個工作負載的監控還需要 `k8s.container.restarts.increase` 上的工作負載名稱，而舊版代理程式傳送它時不帶這些名稱：請[升級代理程式](/docs/monitor/kubernetes-agent#升級)。
:::

:::details Job Failures 沒有因一個失敗的 Job 而觸發
當 Job 的某個 Pod 在 15 分鐘內失敗時，此範本觸發，並在最後一次失敗的十五分鐘後恢復。此範本讀取 `k8s.job.failed_pods.increase`，而舊版代理程式不會傳送它：請[升級代理程式](/docs/monitor/kubernetes-agent#升級)。在此之前用此範本建立的監控讀取的是 `k8s.job.failed_pods` 在同一分鐘的兩個樣本之間增加了多少，會漏掉跨兩分鐘的樣本之間的失敗：請刪除它並重新用範本建立。代理程式第一次取樣某個 Job 之前的失敗是它計數的起點，因此唯一的 Pod 在最初半分鐘內就失敗的 Job 會被漏掉。如果 `filters.metrics.include` 列出了代理程式要傳送的指標，請把 `k8s.job.failed_pods.increase` 加進去。限定到某個工作負載的監控必須指定 Job 本身：Job 的失敗 Pod 帶有該 Job 的名稱和命名空間，而不是建立它的 CronJob 的名稱。
:::

## 後續步驟

:::cards
- [Kubernetes 代理程式(Helm 安裝)](/docs/monitor/kubernetes-agent): 使用 Helm 安裝、升級和調整代理程式。
- [Kubernetes 代理程式](/docs/telemetry/kubernetes-agent): 命名空間篩選器、控制平面指標、日誌嚴重程度篩選器和 AI 代理程式。
- [指標監控](/docs/monitor/metrics-monitor): 針對任何指標發出警示，包括代理程式的自訂指標和 eBPF 指標。
- [事件與警示範本](/docs/monitor/incident-alert-templating): 把超出閾值的 Pod 或節點寫進事件標題。
:::
