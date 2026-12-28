# Prometheus, Loki, Splunk, Datadog & Sentry

已經在執行 Prometheus、Loki 用戶端、Splunk 轉送器、Datadog Agent 或 Sentry SDK？繼續使用它們即可。OneUptime 會在這些工具原本就使用的路徑上，接收它們各自傳送的資料，並將其儲存為 OpenTelemetry 資料。試用 OneUptime 只需更換 URL 與金鑰，不必重新檢測；你的捨棄過濾器、清理規則、日誌管道、資料保留與擷取預算，也會像對待其他資料一樣套用到這些資料上。

:::cards
- [Prometheus remote write](#prometheus-remote-write): 來自 Prometheus、Grafana Alloy 或任何 remote write 傳送端的指標。
- [Loki](#loki): 來自 Promtail、Grafana Alloy、Fluent Bit 或 Vector 的日誌。
- [Splunk HTTP Event Collector](#splunk-http-event-collector): 來自任何 HEC 用戶端的日誌與指標事件。
- [Datadog Agent](#datadog-agent): 來自 Datadog Agent 的指標、日誌與 APM 追蹤。
- [Sentry SDK](#sentry-sdk): 來自任何 Sentry SDK 的錯誤、交易、日誌、cron check-in、意見回饋與效能剖析資料。
:::

## 運作方式

```mermaid title="從你執行的工具到 OneUptime"
flowchart TB
    subgraph tools["你已在執行的代理程式與 SDK"]
        direction LR
        prometheus["Prometheus"]
        loki["Loki 用戶端"]
        splunk["Splunk HEC 用戶端"]
        datadog["Datadog Agent"]
        sentry["Sentry SDK"]
    end
    tools -->|"各自的協定 + 你的擷取金鑰"| endpoint["OneUptime 相容端點"]
    endpoint --> otlp["儲存為 OpenTelemetry 資料"]
    otlp --> signals["日誌、指標、追蹤、例外與效能剖析"]
```

每個端點都以其工具自己的方式回應：Prometheus 與 Loki 得到 `204`，HEC 得到 `{"text": "Success", "code": 0}`，Datadog 得到 `202`，Sentry 得到事件 ID，因此工具會像以往一樣回報成功與失敗。之後，這些資料的處理方式與來自 OpenTelemetry SDK 的資料完全相同。

## 開始之前

- **一個 OneUptime 專案**：在 OneUptime Cloud 上，遙測資料依擷取的 GB 計費，而且 Free 方案的專案必須先新增付款方式才能傳送遙測資料。
- **遙測擷取金鑰**：在 **產品 → 專案設定 → 遙測與 APM → 擷取金鑰** 下建立一個 **伺服器** 金鑰，並複製它的 **密鑰金鑰**。每個工具都會在傳送自身憑證的位置傳送它。瀏覽器應用程式的 Sentry DSN 則要改用一個 **瀏覽器** 金鑰，並在其中設定你網站的來源。
- **你的主機**：範例使用 `oneuptime.com`。如果你自行託管 OneUptime，請使用你自己的主機。

> [!TIP]
> 日誌、指標、追蹤與例外的設定指南分頁，在它自己的傳送方式中列出了這些工具，並已填好你的主機與你選擇的金鑰。

## 端點

| 工具 | 指向的位址 | 金鑰放在哪裡 |
| --- | --- | --- |
| Prometheus remote write | `https://oneuptime.com/telemetry/prometheus/api/v1/write` | Bearer 權杖，或以金鑰作為密碼的 Basic 驗證。 |
| Loki | `https://oneuptime.com/telemetry/loki/api/v1/push` | 以金鑰作為密碼的 Basic 驗證，或 Bearer 權杖。 |
| Splunk HTTP Event Collector | `https://oneuptime.com/telemetry/services/collector` | HEC 權杖：`Authorization: Splunk <key>`。 |
| Datadog Agent | `https://oneuptime.com/telemetry/datadog` | API 金鑰：`DD-API-KEY`。 |
| Sentry SDK | DSN `https://<key>@oneuptime.com/telemetry/sentry/1` | DSN 的公開金鑰。 |

每個端點也都接受放在 `x-oneuptime-token` 標頭中的金鑰，而 `x-oneuptime-service-name` 標頭用來指定所傳送的全部資料所屬的服務。金鑰可以寫成不含連字號的 32 個十六進位字元；Sentry DSN 與 Datadog API 金鑰必須這樣寫。

## Prometheus remote write

將 OneUptime 新增為 remote write 目標。Prometheus 會像現在一樣繼續抓取，並將每個樣本的副本傳送過來：

```yaml title="prometheus.yml"
remote_write:
  - url: https://oneuptime.com/telemetry/prometheus/api/v1/write
    authorization:
      credentials: YOUR_TELEMETRY_KEY
    send_exemplars: true
```

使用 Grafana Alloy 時，新增一個 `prometheus.remote_write` 元件，並將抓取結果轉送給它：

```text title="config.alloy"
prometheus.remote_write "oneuptime" {
  endpoint {
    url          = "https://oneuptime.com/telemetry/prometheus/api/v1/write"
    bearer_token = "YOUR_TELEMETRY_KEY"
  }
}

prometheus.scrape "app" {
  targets    = [{"__address__" = "localhost:8080"}]
  forward_to = [prometheus.remote_write.oneuptime.receiver]
}
```

remote write 1.0 與 2.0 都可以接受，並且與所有傳送端的傳送方式一樣，經過 snappy 壓縮。要傳送帶有每個序列的類型、單位與描述的 2.0，請設定 `protobuf_message: io.prometheus.write.v2.Request`（Prometheus 3）或 `protobuf_message = "io.prometheus.write.v2.Request"`（Alloy）。Prometheus 在儲存 exemplar 之後（`--enable-feature=exemplar-storage`），會透過 `send_exemplars: true` 傳送它們；Alloy 預設就會傳送。

當 OneUptime 仍在儲存某個專案先前傳送的指標時，該專案的 remote write 請求會在讀取內文之前收到帶有 `Retry-After` 的 `503`，Prometheus 會重新傳送這些請求。超過速率的請求會收到帶有 `Retry-After` 的 `429`，除非在 `queue_config` 中設定了 `retry_on_http_429`，否則 Prometheus 會捨棄它。

### 序列會變成什麼

- **名稱與標籤保持不變。** `http_requests_total{job="checkout", code="500"}` 會成為帶有屬性 `job` 與 `code` 的指標 `http_requests_total`，因此從 Grafana 移過來的查詢也能找到它。
- **job 就是服務。** 依照 OpenTelemetry 對 Prometheus 的對應規則，每個 `job` 成為一個服務，每個 `instance` 成為該服務的執行個體。
- **類型會保留。** 計數器，以及直方圖的區間與計數，都是累積總和，因此它們的速率能正確繪製成圖表。類型來自傳送端附帶的中繼資料；沒有中繼資料時，名稱以 `_total` 結尾的是計數器，帶有 `le` 標籤的 `_bucket` 是直方圖的區間。 Remote write 1.0 sends the metadata about once a minute, apart from the samples, and OneUptime remembers it: a counter whose name doesn't end in `_total` can be a gauge for its first minute.
- **傳統直方圖可以繪製百分位數。** 傳統直方圖保留其 `_bucket`、`_count` 與 `_sum` 序列。在[指標瀏覽器](/docs/telemetry/metrics-explorer)中以 P50 到 P99 繪製其 `_bucket` 指標，或用[指標監控](/docs/monitor/metrics-monitor)監視它，區間從一次抓取到下一次抓取的增長量會作為一個直方圖讀取，無論每個區間是透過哪個請求抵達。在 [PromQL](/docs/telemetry/promql) 中，`histogram_quantile(0.95, sum by (le) (rate(<name>_bucket[5m])))` 的結果與 Prometheus 中相同。
- **原生直方圖** 會變成指數直方圖，具有自訂區間的原生直方圖會變成直方圖。
- **exemplar 連結到追蹤。** 帶有 `trace_id`（或 `traceID`）標籤的 exemplar 會將它的資料點連結到該追蹤與 span：在指標的圖表上點選它的點，即可檢視該追蹤或它的日誌。它的值與其他標籤不會保留，資料點透過另一個請求抵達的 exemplar 也不會保留。
- **不保留：** 過時標記（staleness marker）以及其他 NaN 或無限大的值，以及計數器的 `_created` 序列。它們仍會計為已寫入，因此傳送端不會回報失敗的樣本。
- **拒絕：** 任何版本的 remote write 都不允許的資料，例如沒有指標名稱的序列，或時間戳記為負數的樣本。請求的其餘部分會被儲存，傳送端會收到說明哪些內容遭拒的 `400`。

## Loki

OneUptime 在 Loki 自己的路徑上接收 Loki 的 push API，格式可以是 JSON，也可以是 Promtail 與 Grafana Alloy 傳送的 snappy 壓縮 protobuf。將它新增為一個用戶端：

```yaml title="promtail.yaml"
clients:
  - url: https://oneuptime.com/telemetry/loki/api/v1/push
    bearer_token: YOUR_TELEMETRY_KEY
```

Fluent Bit 的 `loki` 輸出需要分開填寫主機與路徑：

```text title="fluent-bit.conf"
[OUTPUT]
    Name         loki
    Match        *
    Host         oneuptime.com
    Port         443
    Tls          On
    Uri          /telemetry/loki/api/v1/push
    Http_User    oneuptime
    Http_Passwd  YOUR_TELEMETRY_KEY
    Labels       job=fluent-bit
```

OneUptime 依 Loki 的方式回應：push 儲存後回傳 `204`，無法讀取的 push 回傳 `400`，超過下方限制的 push 回傳 `413`，缺少金鑰或金鑰未知時回傳 `401`，每日預算用完時回傳 `403`，超過速率時回傳帶有 `Retry-After` 的 `429`，暫時無法接收時回傳 `503`。Promtail、Alloy 與 Vector 會重試 `429` 或 `503`，對其他遭拒絕的批次則記錄原因並捨棄；Fluent Bit 會捨棄 `400`，其他情況一律重試，直到達到它的 `Retry_Limit`。

### 日誌串流會變成什麼

- **每個項目都是一筆日誌**，帶有精確到奈秒的自身時間戳記，並以該行作為內文。
- **標籤與結構化中繼資料都是屬性**，名稱與在 Loki 中的相同。
- **服務** 取串流所帶有的 `service_name`、`service`、`app`、`application`、`name`、`app_kubernetes_io_name`、`container`、`container_name`、`component`、`workload` 與 `job` 中排在最前面的一個，與 Loki 的尋找方式相同。`host` 或 `hostname` 標籤指定主機。
- **等級** 來自 `level`、`detected_level` 或 `severity` 標籤或中繼資料，否則來自 logfmt 的 `level=` 或 JSON 行的 `level` 欄位。
- **追蹤脈絡：** 結構化中繼資料中的 `trace_id` 與 `span_id` 會將日誌連結到它的追蹤。

## Splunk HTTP Event Collector

將 OneUptime 當作 HTTP Event Collector 使用，並以你的擷取金鑰作為 HEC 權杖。Splunk 的 Docker 記錄驅動程式會自行加上路徑，所以只需填寫主機：

```bash
docker run \
  --log-driver=splunk \
  --log-opt splunk-url=https://oneuptime.com \
  --log-opt splunk-token=YOUR_TELEMETRY_KEY \
  --log-opt splunk-format=json \
  your-image
```

其他任何 HEC 用戶端都會 POST 到 `/services/collector/event` 或 `/services/collector/raw`。傳送一個事件：

```bash
curl https://oneuptime.com/telemetry/services/collector/event \
  -H "Authorization: Splunk YOUR_TELEMETRY_KEY" \
  -d '{"event": "Payment failed for order 42", "sourcetype": "app", "fields": {"service": "checkout"}}'
```

回應 `200` 並帶有 `{"text": "Success", "code": 0}`，表示事件已被接受。此端點也會以 HEC 自己的代碼回應：`No data`（5）、附帶無效事件編號的 `Invalid data format`（6），以及 `Event field is required`（12）；而且不需權杖即可回應 `GET /services/collector/health`。

### 事件會變成什麼

- **一筆日誌**，以其 `time` 作為時間戳記。字串事件本身就是內文；物件事件的 `message`、`msg`、`log`、`line` 或 `text` 是內文，其他欄位是屬性。容器輸出的 JSON 行由 Docker 驅動程式以物件形式放入 `line`，讀取方式相同：它自己的訊息是內文，`level` 是日誌的等級，其他欄位是 `line.order` 這樣的屬性。
- **中繼資料會保留：** `host` 是主機，`source`、`sourcetype` 與 `index` 分別保存為 `com.splunk.source`、`com.splunk.sourcetype` 與 `com.splunk.index`。事件中缺少的部分，由查詢字串中的 `host`、`source`、`sourcetype` 與 `index` 補上。
- **欄位都是屬性。** `service.name` 欄位指定服務，日誌的 `service` 欄位也一樣。
- **指標事件**（`"event": "metric"`，帶有 `metric_name` 與 `_value`，或 `metric_name:<name>` 欄位）會儲存為指標，絕不會儲存為日誌。
- **不提供：** 索引子確認（indexer acknowledgement）。要求它的用戶端不會得到 `ackId`。

## Datadog Agent

將 Agent 的指標、日誌與 APM 追蹤指向 OneUptime，並以你的擷取金鑰作為它的 API 金鑰：

```yaml title="datadog.yaml"
api_key: YOUR_TELEMETRY_KEY_WITHOUT_HYPHENS
dd_url: https://oneuptime.com/telemetry/datadog
logs_enabled: true
logs_config:
  use_http: true
  logs_dd_url: oneuptime.com:443
apm_config:
  enabled: true
  apm_dd_url: https://oneuptime.com/telemetry/datadog
process_config:
  process_collection:
    enabled: false
```

Agent 會在 `dd_url` 與 `apm_dd_url` 後加上自己的路徑，並將日誌傳送到 `logs_dd_url` 所指定主機與連接埠上的 `/api/v2/logs`。只有對帶有 `DD-API-KEY` 標頭的請求，OneUptime 才會在根路徑上回應這些路徑。修改後重新啟動 Agent；當 OneUptime 接受該 API 金鑰時，`datadog-agent status` 會顯示它有效。

### Agent 的資料會變成什麼

- **指標** 保留名稱。Gauge 仍為 Gauge，Count 變為 Sum，Rate 變為其每秒值的 Gauge。
- **分佈**（distribution）會變為帶有計數、總和、最小值與最大值的摘要（summary）。
- **服務檢查** 會變成以該檢查命名的指標，其值為檢查的狀態：0 表示 OK，1 表示警告，2 表示嚴重，3 表示未知。
- **日誌** 保留訊息、狀態、主機與服務，其餘欄位作為屬性保留。
- **APM 追蹤** 會出現在「追蹤」中。每個 span 以它的資源命名（`GET /users/:id`、一則查詢），並屬於它的服務；整合為其另取服務名稱的 span（例如 `checkout-postgres`）屬於發出呼叫的服務。它的作業名稱與類型保留為 `datadog.operation_name` 與 `datadog.span_type`。
- **span 中的錯誤** 會出現在「例外」中，並帶有追蹤器記錄的堆疊追蹤。
- **標籤都是屬性**，`service`、`env` 與 `version` 標籤分別指定服務、其環境與其版本。span 的 HTTP 標籤與資料庫標籤也會以它們的 OpenTelemetry 名稱寫入：`http.status_code` 寫為 `http.response.status_code`，`db.type` 寫為 `db.system.name`。
- **尚未讀取：** 處理程序、容器、網路資料與效能剖析資料。請像上面那樣在 `datadog.yaml` 中將它們關閉。Agent 的 APM 統計會被接受但不保留：OneUptime 會根據 span 自行計算。

Datadog 的 HTTP API 用戶端（向 `/api/v2/logs` 傳送 POST 的日誌程式庫、傳送序列的指令碼）也可以帶上 `DD-API-KEY` 標頭，傳送到同一個端點。

### 不經過 Agent

dd-trace-go 可以自己將追蹤傳送到 OneUptime，只需把你的擷取金鑰作為它的 Agent URL 的密碼：

```bash
DD_TRACE_AGENT_URL=https://oneuptime:YOUR_TELEMETRY_KEY@oneuptime.com/telemetry/datadog
```

Python 與 Node.js 的追蹤器會去掉 URL 中的路徑與密碼，因此請透過 Agent 傳送它們的追蹤。

## Sentry SDK

在你設定 Sentry 的地方替換 DSN。其餘的 Sentry 程式碼保持不變：

```javascript
Sentry.init({
  dsn: "https://YOUR_TELEMETRY_KEY_WITHOUT_HYPHENS@oneuptime.com/telemetry/sentry/1",
  release: "checkout@1.4.2",
  environment: "production",
});
```

```python
sentry_sdk.init(
    dsn="https://YOUR_TELEMETRY_KEY_WITHOUT_HYPHENS@oneuptime.com/telemetry/sentry/1",
    release="checkout@1.4.2",
    environment="production",
)
```

DSN 結尾的 `1` 是 Sentry SDK 所要求的，不會被讀取。瀏覽器應用程式的 DSN 是公開的，所以那裡請使用一個 **瀏覽器** 擷取金鑰，並在其中設定你網站的來源。這樣它傳送的所有內容都會以該瀏覽器應用程式的 RUM 遙測形式儲存，絕不會以後端服務的形式儲存。

### 信封會變成什麼

- **錯誤** 會出現在「例外」中，帶有它們的堆疊追蹤與導致它們的例外，並像其他例外一樣分組。每個錯誤都是其追蹤上的一個 span，位於當時處於作用中的 span 之下。
- **交易** 及其 span 會出現在「追蹤」中。
- **Sentry 日誌** 以及用 `capture_message` 捕捉的訊息會出現在「日誌」中。
- **cron check-in** 會出現在「日誌」中，每個 check-in 一筆記錄，監控的 slug 在 `sentry.monitor.slug` 中，狀態在 `sentry.check_in.status` 中。失敗、逾時或錯過的 check-in 以 Error 層級記錄。若要在工作失敗或沒有執行時得知，請針對它的 slug 建立[日誌監控](/docs/monitor/logs-monitor)。
- **使用者意見回饋** 來自 Sentry 的意見回饋小工具或 `capture_user_feedback`，會出現在「日誌」中，位於傳送它的追蹤裡。它的 `sentry.feedback.associated_event_id` 就是它所涉及錯誤的 `sentry.event_id`。
- **效能剖析資料** 無論來自交易還是持續效能剖析，都會以掛鐘時間（wall time）剖析的形式出現在「效能剖析」中，並連結到其交易的追蹤。Android 的效能剖析資料尚未讀取。
- **服務** 取 `service` 標籤，否則取發行版本名稱中 `@` 之前的部分：`checkout@1.4.2` 即 `checkout`。發行版本即服務版本，環境也會保留。
- **不保留：** 工作階段、重播與附件。SDK 仍會傳送它們；OneUptime 接受後將其捨棄。

## 限制與擷取預算

- **請求大小**：OneUptime 的輸入端在 `/telemetry` 下接受最大 4 MB 的請求，無論由哪個用戶端傳送，每個內文解壓縮後最多 50 MB。
- **請求中的記錄**：一個請求的記錄讀取後，最多占用伺服器 256 MB 記憶體，因此任何單一請求都無法耗盡伺服器的記憶體。每個樣本、日誌、事件與 span 至少以 1 KB 計算，再加上它的文字與標籤，包括它所屬序列或日誌串流的標籤。因此，含有大量小記錄的請求，在解壓縮後遠未達到 50 MB 時就會被拒絕：最多約可容納 260,000 筆，標籤越多，可容納的越少。在 JSON 內文中，每個物件、陣列與字串（包括名稱）以 256 位元組計算；MessagePack 內文最多包含 1,000,000 個值。
- **以 `413` 拒絕的請求**：它超過了其中一個上限，請減少每個請求中的記錄：在 Prometheus 與 Alloy 中調低 `queue_config` 的 `max_samples_per_send`，在傳送日誌的用戶端中調低批次大小。預設值遠低於這些上限：Prometheus 與 Alloy 每個請求傳送 2,000 個樣本，Promtail 與 Alloy 傳送 1 MB 日誌的批次。
- **擷取預算**：Prometheus remote write 與 Loki 在讀取內文之前，就會對照指標或日誌預算進行檢查，預算用完時以 `403` 拒絕。之後，每個請求都會像 OTLP 請求一樣按儲存的大小計入，也會計入團隊或標籤的預算。HEC 批次、Datadog 承載或 Sentry 信封可能帶有多種訊號，因此每種訊號會在儲存時計入它自己的預算，並在該預算用完時遭到捨棄：HEC 批次中的日誌與指標事件以及 Sentry 信封中的每個項目都計入它們自己的訊號——效能剖析資料計入效能剖析預算，check-in 與意見回饋計入日誌預算——而不保留的附件、重播與工作階段不計入任何預算。

## 疑難排解

### 每個請求都以 401 遭到拒絕

金鑰沒有出現在端點尋找它的位置，或者它不是這個專案的金鑰。對照[端點](#端點)表檢查工具的憑證設定，並確認該金鑰沒有被關閉或過期。

### Sentry SDK 顯示 DSN 無效

Sentry SDK 會拒絕金鑰中含有連字號的 DSN。請將金鑰寫成不含連字號的 32 個十六進位字元。

### Datadog 指標有送達，但日誌沒有

檢查 `logs_config.use_http` 是否為 `true`，以及 `logs_config.logs_dd_url` 是否為主機與連接埠，而不是 URL。未設定 `use_http` 時，Agent 會透過 TCP 傳送日誌。

### Datadog 日誌沒有連結到它的追蹤

追蹤器只將追蹤 ID 的低 64 位元寫入了日誌。請在追蹤器上設定 `DD_TRACE_128_BIT_TRACEID_LOGGING_ENABLED=true`，讓它寫入完整的 ID。

### Prometheus 回報 415

傳送端要求了 OneUptime 不讀取的 remote write 協定。請傳送 remote write 1.0 或 2.0。
