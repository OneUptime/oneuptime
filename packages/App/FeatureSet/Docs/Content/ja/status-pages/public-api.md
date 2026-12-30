# 公開 API

すべてのステータスページは、読み取り専用の小さな JSON エンドポイント群に応答します。概要、サマリー、稼働率、インシデント、エピソード、メンテナンスイベント、お知らせです。これらはステータスページ自体が読み込むエンドポイントなので、訪問者が見るものとまったく同じものを返し、公開ページなら API キーは不要です。自分のアプリ、チャットボット、壁掛けディスプレイにステータスを表示するのに使えます。

:::cards
- [エンドポイント](#エンドポイント): ページが表示するものごとに 1 つのエンドポイント。
- [概要を読む](#概要を読む): 1 回のリクエストでページ全体を取得します (curl、Node.js、Python)。
- [サマリーを読む](#サマリーを読む): 各リソースのステータスと、メンテナンス中のもの。
- [期間を指定した稼働率](#期間を指定した稼働率): リソースとグループごとの稼働率 (最大 90 日)。
- [エラー](#エラー): 各ステータスコードの意味。
:::

## リクエストへの応答のしかた

各リクエストは、ステータスページをその ID またはカスタムドメインのいずれかで指定します。OneUptime はページを見つけ、訪問者に適用されるのと同じアクセスルールを適用して、JSON で応答します。

```mermaid title="ステータスページ API へのリクエストへの応答のしかた"
flowchart TB
    R["ステータスページの<br/>ID またはドメインを<br/>指定したリクエスト"] --> F{"正しい形式の ID、<br/>または検証済み<br/>ドメイン?"}
    F -->|"はい"| A{"ページは<br/>アーカイブ済み?"}
    F -->|"いいえ"| E404["404: Status Page<br/>not found"]
    A -->|"いいえ"| IP{"IP 許可リストが<br/>呼び出し元を通す?"}
    A -->|"はい"| E404
    IP -->|"はい"| P{"ページは公開?"}
    IP -->|"いいえ"| E403["403: IP アドレスが<br/>ブロック"]
    P -->|"いいえ"| S{"サインイン済み、パスワード、<br/>または API キー?"}
    P -->|"はい"| OK["200 と JSON"]
    S -->|"はい"| OK
    S -->|"いいえ"| E401["401: 未認証"]
```

非公開のページは、そのページにサインインしたブラウザーやパスワードでロックを解除したブラウザー、または `ApiKey` ヘッダーにプロジェクト API キーを含むサーバー側リクエストに応答します。[ページを見られる人を制限する](/docs/status-pages/index#ページを見られる人を制限する) を参照してください。

形式は正しいものの、どのステータスページにも該当しない ID は、非公開ページと同じ経路をたどり、`401` が返されます。公開ページが `401` を返す場合は ID を確認してください。

### Reading a private status page with an API key

Server-side integrations and backend proxies can read a private status page by sending a project API key in the `ApiKey` header. The key must belong to the status page's project and have permission to read status pages (such as **Status Page Viewer**, **Viewer**, **Project Member**, **Project Admin**, **Project Owner**, or **Read Project Status Page**), including any label-scoped allow or block rules on the key. See [OneUptime API Reference](/docs/api-reference/api-reference).

```bash
curl -H "ApiKey: $ONEUPTIME_API_KEY" \
  https://oneuptime.com/status-page-api/summary/YOUR_STATUS_PAGE_ID
```

Keep your API key on the server and never embed a project API key in client-side browser code. Private status page responses always carry `Cache-Control: no-store`.

## 始める前に

- **ステータスページの ID。** ダッシュボードでページを開きます (**ステータスページ → すべてのステータスページ** からそのページへ)。その **概要** の **ステータスページの詳細** カードに **ステータスページ ID** が表示されます。
- **ベース URL。** 以下のエンドポイントはすべて `/status-page-api` の下にあります。

| ページの稼働場所 | ベース URL |
| ------------------- | -------- |
| OneUptime Cloud | `https://oneuptime.com/status-page-api` |
| セルフホストの OneUptime | `https://<your-oneuptime-host>/status-page-api` |
| ページのカスタムドメイン | `https://status.example.com/status-page-api` |

以下のパスに `{statusPageIdOrDomain}` とある箇所には、ページの ID か、検証済みのカスタムドメイン (`status.example.com` など) のいずれかを指定できます。稼働率のエンドポイントは ID だけを受け付け、ドメインには `401` を返します。

## エンドポイント

| エンドポイント | メソッド | 返すもの |
| -------- | ------- | ------- |
| `/overview/{statusPageIdOrDomain}` | `GET`、`POST` | 概要に表示されるすべて: 全体のステータス、リソースとグループ、進行中のインシデントとエピソード、定期メンテナンス、表示中のお知らせ、稼働率バーの元データ。 |
| `/summary/{statusPageIdOrDomain}` | `GET`, `POST` | ページの要点です。全体のステータス、各リソースのステータスと進行中のメンテナンスの影響を受けているかどうか、アクティブなインシデント、進行中と予定のメンテナンス。 |
| `/uptime/{statusPageId}` | `POST` | 指定期間の、リソースごととグループごとの稼働率。 |
| `/incidents/{statusPageIdOrDomain}` | `GET`、`POST` | ページが一覧に載せるインシデントと、その公開メモと状態の変化。 |
| `/incidents/{statusPageIdOrDomain}/{incidentId}` | `GET`, `POST` | 1 件のインシデント。 |
| `/episodes/{statusPageIdOrDomain}` | `GET`, `POST` | ページが一覧に載せるインシデントのエピソード。 |
| `/episodes/{statusPageIdOrDomain}/{episodeId}` | `GET`, `POST` | 1 件のエピソード。 |
| `/scheduled-maintenance-events/{statusPageIdOrDomain}` | `GET`、`POST` | ページが一覧に載せるメンテナンスイベントと、その公開メモと状態の変化。 |
| `/scheduled-maintenance-events/{statusPageIdOrDomain}/{scheduledMaintenanceId}` | `GET`, `POST` | 1 件のメンテナンスイベント。 |
| `/announcements/{statusPageIdOrDomain}` | `GET`、`POST` | ページが一覧に載せるお知らせ。 |
| `/announcements/{statusPageIdOrDomain}/{announcementId}` | `GET`, `POST` | 1 件のお知らせ。 |

エンドポイントは、**ステータスページに表示する内容** カードにあるページ自身の設定に従います ([ページに表示する内容を選ぶ](/docs/status-pages/index#ページに表示する内容を選ぶ) を参照)。

- オフにした一覧は、そのエンドポイントを拒否します。たとえば `Incidents are not enabled on this status page.` が返されます。
- 各一覧は、その **過去 … 日間を表示** の設定 (既定は 14) の分だけさかのぼります。インシデントの一覧には、まだ解決していないすべてのインシデントも、エピソードの一覧には、まだ解決していないすべてのエピソードも含まれ、定期メンテナンスの一覧には、これから始まるイベントと進行中のイベントがすべて含まれます。
- ID を指定すると、インシデント、エピソード、イベント、お知らせは古さに関係なく返されるので、古いものへのリンクも使い続けられます。ページにまったく表示されないもの (たとえばページにないモニターのインシデント) は空の一覧として返り、プライベートなエピソードやステータスページで非表示のエピソードも同じです。どのインシデントもページにないエピソードには `404` が返されます。

**ページが返すインシデント。** インシデントのエンドポイントは、ページのモニターのインシデントから、ほかのステータスページに限定されたものを除き、さらにページがそのページに限定されたインシデントだけを表示する設定なら、このページに限定されていないインシデントもすべて除いたものを返します ([対象者ごとのステータス ページ](/docs/status-pages/one-status-page-per-audience) を参照)。インシデントがどのページに限定されているかは、応答には一切含まれません。

**ページによるインシデントの並べ方。** 概要と、インシデントおよびエピソードの一覧は、ページのモードを `incidentListMode` で示します: `GroupedByEpisode`、`Separate`、`IncidentsOnly`、`EpisodesOnly`、またはどちらも表示しないページの概要では `None` です。ページがインシデントとエピソードの両方を表示し、**エピソードに関連インシデントを表示** がオンの間は、`episodes` と `activeEpisodes` の各エピソードに `incidents` が付きます。そのエピソードのインシデントのうちページが表示するものが新しい順に並び、それぞれに `_id`、`title`、`declaredAt`、`incidentSeverity`、`currentIncidentState`、`monitors` が付きます。このとき、ID で読み取ったインシデントには `partOfEpisodes` が付きます。そのインシデントが含まれる各エピソードで、それぞれ `_id` と `title` を持ちます。エピソードごとにまとめる場合、つまり **インシデントをエピソードごとにまとめて表示** がオンの場合は、ページはエピソードを 1 枚のカードとして描いてそのインシデントをインシデントのカードから外し、該当するインシデントが 1 つもないエピソードは一覧から除かれます。それでも `incidents` と `activeIncidents` にはページが表示するすべてのインシデントが含まれるので、エピソードを無視するクライアントも取りこぼしません。インシデントやエピソードが `monitors` を示すときは、どこでもページ自身のモニターだけです。**エピソードに関連インシデントを表示** がオフのときは `incidents` は省略され（エピソードに個別インシデントのタイトルは含まれません）、**インシデントをエピソードごとにまとめて表示** がオンの間は代わりに `incidentIds` が含まれるため、読み取り側は引き続きそれらのインシデントをエピソードカードにまとめることができます。

## 概要を読む

概要は、ページ全体を 1 回で取得するリクエストです。ステータスページが描画するのと同じデータで、古くても 15 秒前のものです。

稼働率バーの日は、タイムゾーンを指定しない限り UTC の日です。`GET` に `?timezone=Asia/Shanghai` を付けるか、`POST` の本文として `{"timezone": "Asia/Shanghai"}` を送ると、ステータスページが訪問者ごとに求めるのと同じように、`uptimeDailyAggregate` と `monitorGroupUptimeDailyAggregate` がそのタイムゾーンの日で区切られます。サーバーが知らないタイムゾーンは UTC になり、どちらも区切りに使ったタイムゾーンを `timezone` で示します。[サービス提供時間](/docs/status-pages/resources-and-groups#稼働率と履歴チャート) のあるページでは、常にサービス提供時間のタイムゾーンでの日になります。

`monitorStatusTimelines` には、稼働率バーの期間におけるページのモニターのステータス変化が、新しい順に最大 10,000 件入ります。モニターのステータスが頻繁に切り替わるページでは、これがレスポンスの大半を占めます。ステータスページはここから何も描画せず、これを除いた概要を求めます。同じことができます。`GET` に `?monitorStatusTimelines=false` を付けるか、`POST` の本文として `{"monitorStatusTimelines": false}` を送ってください。バーと稼働率は、サーバーがすべてのステータス変化から測る `uptimeDailyAggregate`、`monitorGroupUptimeDailyAggregate`、`monitorGroupMergedDowntime` から読み取られます。

:::tabs
@tab curl
```bash
curl https://oneuptime.com/status-page-api/overview/YOUR_STATUS_PAGE_ID
```
@tab Node.js
```javascript title="status.mjs"
// Node.js 18 or later: fetch is built in. Run with `node status.mjs`.
const statusPageId = "YOUR_STATUS_PAGE_ID";

const response = await fetch(
  `https://oneuptime.com/status-page-api/overview/${statusPageId}`,
);
const body = await response.json();

if (!response.ok) {
  throw new Error(`${response.status}: ${body.error}`);
}

console.log(body.overallStatus?.name); // "Operational"
```
@tab Python
```python title="status.py"
# Python 3, standard library only. Run with `python3 status.py`.
import json
import urllib.request

STATUS_PAGE_ID = "YOUR_STATUS_PAGE_ID"
url = f"https://oneuptime.com/status-page-api/overview/{STATUS_PAGE_ID}"

with urllib.request.urlopen(url, timeout=10) as response:
    overview = json.load(response)

print((overview.get("overallStatus") or {}).get("name"))  # Operational
```
:::

全体のステータスは、ページ上のモニターとモニターグループの現在のステータスのうち最も悪いもの、つまり優先度が最も高いものです。ページが **未監視** と表示するリソース (`notMonitoredResourceIds` に並ぶもの) は含まれません。モニターのステータスは次のようになります。

```json
{
  "_id": "cc80b385-4190-42a3-ae8b-9b391e90d79f",
  "name": "Operational",
  "color": { "_type": "Color", "value": "#2ab57d" },
  "isOperationalState": true,
  "priority": 1
}
```

### 概要が返すもの

| キー | 内容 |
| --- | ------------- |
| `overallStatus` | ページ全体のステータス。上と同じモニターのステータスで、ページに何もない場合は、プロジェクトで優先度が最も低いステータス。リソースがすべて **未監視** のページでは `null`。 |
| `statusPage` | ページの公開設定: タイトル、説明、ブランディング、表示する内容。[サービス提供時間](/docs/status-pages/resources-and-groups#稼働率と履歴チャート) のあるページでは `serviceHours` と `serviceHoursTimezone` も、休日を除く場合は `serviceHoursExceptHolidays` も含みます。 |
| `statusPageResources` | 各リソース: 表示名、説明、グループ、モニターまたはモニターグループ、表示オプション。 |
| `resourceGroups` | グループ。入れ子のグループには `parentStatusPageGroupId` が付きます。 |
| `monitorStatuses` | プロジェクトのすべてのモニターのステータス。優先度の低いものから高いものの順。 |
| `monitorGroupCurrentStatuses`、`monitorsInGroup` | ページ上の各モニターグループの現在のステータスと、そのグループ内のモニター。 |
| `notMonitoredResourceIds` | ページが **未監視** と表示するリソースの ID。監視がオフのモニターや、すべてのモニターで監視がオフのモニターグループです。`notMonitoredYetResourceIds` のリソースもここに含まれます。どのステータスも左右せず、そのようなグループは `monitorGroupCurrentStatuses` に含まれません。 |
| `notMonitoredYetResourceIds` | ページが **まだ監視されていません** と表示するリソースの ID。まだ何にもチェックされておらず、どのモニターも最初に置かれる稼働中のステータスのままのモニターや、どのモニターもまだチェックされていないモニターグループです。 |
| `uptimeDailyAggregate`、`monitorGroupUptimeDailyAggregate`、`monitorGroupMergedDowntime`、`statusPageHistoryChartBarColorRules` | 稼働率バーを描く元データと、ページのバーの色ルール。サービス提供時間のあるページでは、各日の `serviceSeconds` が、その日の何秒がサービス提供時間かを示します。定休日は `0` です。 |
| `monitorStatusTimelines` | 稼働率バーの期間におけるページのモニターのステータス変化。新しい順に最大 10,000 件。これを除いた概要を求めると含まれません。 |
| `activeIncidents`、`incidentPublicNotes`、`incidentStateTimelines`、`incidentStates` | ページが表示する未解決のインシデント、その公開メモと状態の変化、そしてプロジェクトのインシデントの状態。 |
| `timelineIncidents` | 稼働率バーの期間内のインシデント (解決済みを含む)。バーのツールチップ用です。 |
| `timelineEpisodes` | エピソードのみを表示しインシデントを表示しないページ、または **エピソードに関連インシデントを表示** をオフにしてインシデントをエピソードごとにまとめて表示するページで、稼働率バーのツールチップと日別ダイアログにグループ化されたインシデントの代わりに表示される内容です。バーの期間内のインシデントに対応する各エピソードについて、ページが単独で表示するインシデントごとの `declaredAt` とページの `monitors` のみを含みます。その他のページでは空です。 |
| `activeEpisodes`, `episodePublicNotes`, `episodeStateTimelines` | インシデントエピソードに関する同様のデータです。各エピソードには表示対象インシデントが属するページのモニターである `monitors` が含まれ、ページがインシデントも表示している間は `incidents`（**エピソードに関連インシデントを表示** がオフでグループ化されている場合は `incidentIds`）が含まれます。 |
| `incidentListMode` | ページがインシデントとエピソードをどう並べるか: `GroupedByEpisode`、`Separate`、`IncidentsOnly`、`EpisodesOnly`、`None` のいずれか。 |
| `scheduledMaintenanceEvents`、`scheduledMaintenanceEventsPublicNotes`、`scheduledMaintenanceStateTimelines`、`scheduledMaintenanceStates` | これから始まる、または進行中のメンテナンスイベントと、その公開メモと状態の変化。 |
| `timelineScheduledMaintenanceEvents` | 稼働率バーの期間内の、開始済みのメンテナンスイベント (進行中または終了済み)。バーのツールチップと各日のダイアログ用です。ページが表示し、そのモニターのいずれかを含むイベントだけで、それぞれページのモニターだけが付きます。 |
| `activeAnnouncements` | いま表示中のお知らせ: 開始済みで、まだ終了していないもの。 |

## サマリーを読む

サマリーは、監視ツールがページに求めるものだけに絞った概要です。各リソースのステータスと、進行中のメンテナンスイベントがそのリソースに影響しているかどうかを返します。ページが表示する履歴がどれだけ多くても小さいままで、別の OneUptime の [外部ステータスページモニター](/docs/monitor/external-status-page-monitor#oneuptime-のステータスページ) が読み取るのもこのサマリーです。概要と同じキャッシュから、同じアクセスルールの後で返されます。

```bash
curl https://oneuptime.com/status-page-api/summary/YOUR_STATUS_PAGE_ID
```

応答:

```json
{
  "overallStatus": {
    "name": "Operational",
    "color": "#2ab57d",
    "isOperational": true
  },
  "resources": [
    {
      "id": "cfffa3c3-fdf3-4cd7-9585-d6d408a14663",
      "name": "Checkout API",
      "groupName": "Core / APIs",
      "currentStatus": {
        "name": "Operational",
        "color": "#2ab57d",
        "isOperational": true
      },
      "isMonitored": true,
      "isUnderMaintenance": true
    }
  ],
  "activeIncidents": [],
  "ongoingScheduledMaintenance": [
    {
      "id": "6a1e2a3b-0f4c-4d5e-8f60-718293a4b5c6",
      "title": "Database upgrade",
      "startsAt": "2026-10-25T02:00:00.000Z",
      "endsAt": "2026-10-25T04:00:00.000Z",
      "state": "Ongoing",
      "affectedResourceIds": ["cfffa3c3-fdf3-4cd7-9585-d6d408a14663"]
    }
  ],
  "upcomingScheduledMaintenance": []
}
```

| キー | サマリーの内容 |
| --- | -------------- |
| `overallStatus` | バナーが示すとおりのページ全体のステータス: `name`、`color`、`isOperational`。ページのすべてのリソースが **未監視** の場合は `null`。 |
| `resources` | ページが表示する各リソース (ページの順): ページ上の `name`、上位のグループを含む `groupName`、`currentStatus`、`isMonitored`、`isUnderMaintenance`。 |
| `activeIncidents` | ページが表示する未解決のインシデント。それぞれ、影響するリソースの `affectedResourceIds` が付きます。エピソードは表示するがインシデントは表示しないページでは、そのページの進行中のエピソードで、概要ではこれが進行中のインシデントとして一覧されます。 |
| `ongoingScheduledMaintenance`, `upcomingScheduledMaintenance` | 進行中のメンテナンスイベントと、これから始まるイベント。それぞれに `affectedResourceIds` が付きます。 |

ページがリソースの `currentStatus` を表示しない場合、その値は `null` です。`isMonitored` が `false` の場合も同じです。そのリソースは、モニターの監視がオフか、モニターグループのすべてのモニターで監視がオフのため何にもチェックされず、ページには **未監視** と表示されます。まだ何にもチェックされていないリソースも同じで、ページには **まだ監視されていません** と表示されます。 `isUnderMaintenance` は、進行中のイベントがリソースのモニターか、そのモニターグループ内のモニターを指定している間、それらのモニターのステータスにかかわらず `true` です。

## 期間を指定した稼働率

`POST /uptime/{statusPageId}` は、2 つの日付の間の、ページ上の各リソースとグループの稼働率を返します。どちらの日付も省略できます。

| フィールド | 既定値 | 補足 |
| ----- | ------- | ----- |
| `startDate` | 14 日前 | ISO 8601 の日時。 |
| `endDate` | 現在 | `startDate` より前にはできません。期間は最大 90 日です。 |

:::tabs
@tab curl
```bash
curl -X POST https://oneuptime.com/status-page-api/uptime/YOUR_STATUS_PAGE_ID \
  -H "Content-Type: application/json" \
  -d '{"startDate": "2026-09-01T00:00:00Z", "endDate": "2026-09-30T23:59:59Z"}'
```
@tab Node.js
```javascript title="uptime.mjs"
// Node.js 18 or later. Run with `node uptime.mjs`.
const statusPageId = "YOUR_STATUS_PAGE_ID";

const response = await fetch(
  `https://oneuptime.com/status-page-api/uptime/${statusPageId}`,
  {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({
      startDate: "2026-09-01T00:00:00Z",
      endDate: "2026-09-30T23:59:59Z",
    }),
  },
);
const uptime = await response.json();

for (const group of uptime.groupUptimes) {
  console.log(group.statusPageGroupName, group.uptimePercent);
}
```
@tab Python
```python title="uptime.py"
# Python 3, standard library only. Run with `python3 uptime.py`.
import json
import urllib.request

STATUS_PAGE_ID = "YOUR_STATUS_PAGE_ID"

request = urllib.request.Request(
    f"https://oneuptime.com/status-page-api/uptime/{STATUS_PAGE_ID}",
    data=json.dumps(
        {"startDate": "2026-09-01T00:00:00Z", "endDate": "2026-09-30T23:59:59Z"}
    ).encode(),
    headers={"Content-Type": "application/json"},
    method="POST",
)

with urllib.request.urlopen(request, timeout=10) as response:
    uptime = json.load(response)

for group in uptime["groupUptimes"]:
    print(group["statusPageGroupName"], group["uptimePercent"])
```
:::

応答:

```json
{
  "statusPageResourceUptimes": [
    {
      "statusPageResourceId": {
        "_type": "ObjectID",
        "value": "cfffa3c3-fdf3-4cd7-9585-d6d408a14663"
      },
      "uptimePercent": 99.98,
      "statusPageResourceName": "Checkout API",
      "currentStatus": {
        "_id": "cc80b385-4190-42a3-ae8b-9b391e90d79f",
        "name": "Operational",
        "color": { "_type": "Color", "value": "#2ab57d" },
        "isOperationalState": true,
        "priority": 1
      },
      "isMonitored": true
    }
  ],
  "groupUptimes": [
    {
      "statusPageGroupId": {
        "_type": "ObjectID",
        "value": "df7632c4-c5c0-453c-88bf-9ee3d68d45f2"
      },
      "parentStatusPageGroupId": null,
      "uptimePercent": 99.98,
      "statusPageResourceUptimes": [
        {
          "statusPageResourceId": {
            "_type": "ObjectID",
            "value": "8175534f-aa77-456c-ad5b-b8e7b85876aa"
          },
          "uptimePercent": 99.98,
          "statusPageResourceName": "Web app",
          "currentStatus": {
            "_id": "cc80b385-4190-42a3-ae8b-9b391e90d79f",
            "name": "Operational",
            "color": { "_type": "Color", "value": "#2ab57d" },
            "isOperationalState": true,
            "priority": 1
          },
          "isMonitored": true
        }
      ],
      "statusPageGroupName": "Web",
      "currentStatus": {
        "_id": "cc80b385-4190-42a3-ae8b-9b391e90d79f",
        "name": "Operational",
        "color": { "_type": "Color", "value": "#2ab57d" },
        "isOperationalState": true,
        "priority": 1
      },
      "isMonitored": true
    }
  ],
  "startDate": "2026-09-01T00:00:00.000Z",
  "endDate": "2026-09-30T23:59:59.000Z"
}
```

| キー | 内容 |
| --- | ------------- |
| `statusPageResourceUptimes` | どのグループにも属さないリソース。訪問者がページの上部で見るものです。 |
| `groupUptimes` | グループごとに 1 件。グループの `uptimePercent` と `currentStatus` は、入れ子のグループを含め、その下のすべてのリソースを対象にします。グループの `statusPageResourceUptimes` は、そのグループの直下にあるリソースだけを列挙します。ツリーは `parentStatusPageGroupId` で組み立て直します。 |
| `uptimePercent` | リソースまたはグループ自身の精度で丸めた値。リソースやグループが稼働率を表示しない場合は `null`。 |
| `currentStatus` | リソースやグループが現在のステータスを表示しない場合は `null`。 |
| `isMonitored` | ページがリソースを **未監視** と表示する場合、またグループの場合はその下のすべてのリソースがそうである場合に `false`。そのとき `currentStatus` は `null`。 |

モニターのステータスが、ページの **ダウンタイムとしてカウント** のステータスのいずれかである時間は、ダウンタイムとして数えられます。サービス提供時間のあるページでは、その中の時間だけが数えられ、応答は概要の `statusPage` と同じキーでサービス提供時間を示します。

## インシデント、エピソード、メンテナンス、お知らせ

これらのエンドポイントは、一覧も単一項目も、すべて `POST` だけでなく `GET` にも応答します。

:::tabs
@tab curl
```bash
# The incidents the page lists
curl https://oneuptime.com/status-page-api/incidents/YOUR_STATUS_PAGE_ID

# One maintenance event
curl https://oneuptime.com/status-page-api/scheduled-maintenance-events/YOUR_STATUS_PAGE_ID/EVENT_ID
```
@tab Node.js
```javascript title="incidents.mjs"
// Node.js 18 or later. Run with `node incidents.mjs`.
const statusPageId = "YOUR_STATUS_PAGE_ID";

const response = await fetch(
  `https://oneuptime.com/status-page-api/incidents/${statusPageId}`,
);
const { incidents } = await response.json();

for (const incident of incidents) {
  console.log(incident.title, incident.currentIncidentState?.name);
}
```
@tab Python
```python title="incidents.py"
# Python 3, standard library only. Run with `python3 incidents.py`.
import json
import urllib.request

STATUS_PAGE_ID = "YOUR_STATUS_PAGE_ID"
url = f"https://oneuptime.com/status-page-api/incidents/{STATUS_PAGE_ID}"

with urllib.request.urlopen(url, timeout=10) as response:
    incidents = json.load(response)["incidents"]

for incident in incidents:
    print(incident["title"], (incident.get("currentIncidentState") or {}).get("name"))
```
:::

| エンドポイント | 応答のキー |
| -------- | -------------------- |
| インシデント | `incidents`、`incidentPublicNotes`、`incidentStateTimelines`、`incidentStates`、`statusPageResources`、`monitorsInGroup`、`incidentListMode` |
| エピソード | `episodes`、`episodePublicNotes`、`episodeStateTimelines`、`incidentStates`、`statusPageResources`、`monitorsInGroup`、`incidentListMode` |
| メンテナンスイベント | `scheduledMaintenanceEvents`、`scheduledMaintenanceEventsPublicNotes`、`scheduledMaintenanceStateTimelines`、`scheduledMaintenanceStates`、`statusPageResources`、`monitorsInGroup` |
| お知らせ | `announcements`、`statusPageResources`、`monitorsInGroup` |

単一項目のリクエストは同じキーで応答し、その 1 件のレコードが入ります。

## エラー

エラーは、ステータスコードと理由を示す JSON の本文で応答します。

```json
{ "error": "You can only get uptime for 90 days. Please select a date range within 90 days." }
```

| ステータス | 発生する場合 |
| ------ | ---- |
| `400` | オフにした一覧などページが表示しないものを求めた場合、稼働率の期間が 90 日を超えるか開始より前に終わる場合、または `ApiKey` ヘッダーが無効・期限切れ・無効化されている場合。 |
| `401` | ページが非公開で、リクエストにサインイン済みのセッション、パスワード、または `ApiKey` ヘッダーがない場合。形式は正しいもののどのステータスページにも該当しない ID にも `401` が返されます。 |
| `402` | The `ApiKey` header belongs to a project whose plan does not include API keys. |
| `403` | ページの IP 許可リストに呼び出し元のアドレスが含まれていない場合。 |
| `404` | ID の形式が正しくない、一致する検証済みのカスタムドメインがない、ページがアーカイブ済み、または `ApiKey` ヘッダーが別のプロジェクトに属している場合。どのインシデントもページにないエピソードにも `404` が返されます。 |
| `422` | The `ApiKey` header belongs to the page's project, but does not have permission to read this status page (or is excluded by label-scoped permissions or a block rule). |

## ステータスページを読むほかの方法

- **RSS。** すべてのステータスページは `/rss` を提供します。インシデントとエピソード、お知らせ、メンテナンスイベントのフィードで、どの項目もページと同じ日付が付き、インシデントはページと同じように並びます。[埋め込みバッジと RSS フィード](/docs/status-pages/index#埋め込みバッジと-rss-フィード) を参照してください。
- **llms.txt。** `/rss` と並んで、すべてのステータスページが `/llms.txt` を提供します。AI エージェントに RSS フィードと概要の JSON の場所を示すものです。
- **MCP。** AI エージェントは、OneUptime の MCP サーバー (`https://oneuptime.com/mcp`) を通じて、API キーなしでページを読めます。ページの ID またはドメインを `statusPageIdOrDomain` として渡します。既定でオンになっており、ページのサイドメニューの **詳細 → 共有とレポート**（**MCP** タブ） にある **MCP サーバーを有効化** でオフにできます。[MCP サーバー](/docs/ai/mcp-server) を参照してください。
- **REST API。** ステータスページ、リソース、購読者、お知らせを作成または変更するには、API キーを使って [OneUptime API](/docs/api-reference/api-reference) を使用します。

## 次のステップ

:::cards
- [ステータス ページ 概要](/docs/status-pages/index): ステータスページが表示する内容と、それを見られる人。
- [ステータス ページのリソースとグループ](/docs/status-pages/resources-and-groups): これらのエンドポイントが返すリソースとグループ。
- [対象者ごとのステータス ページ](/docs/status-pages/one-status-page-per-audience): あるページには載るインシデントが、別のページには載らない理由。
- [ステータス ページのブランディングとドメイン](/docs/status-pages/branding-and-domains): ページとこれらのエンドポイントを独自ドメインで提供します。
:::
