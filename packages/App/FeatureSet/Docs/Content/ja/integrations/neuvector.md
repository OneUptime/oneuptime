# NeuVector

[NeuVector](https://open-docs.neuvector.com/) (SUSE Security) のコンテナランタイムアラートと CVE スキャンレポートを発生と同時に OneUptime のセキュリティイベントで受信し、監視している Kubernetes クラスターやノードに検出結果を紐付けて、セキュリティプレイブックから侵害されたコンテナを隔離します。NeuVector の JSON Webhook は HTTP Basic Auth を使って HTTPS でアウトバウンド送信するため、ポーリングは不要であり、コンテナ隔離を有効にしない限りコントローラーへのインバウンドのインターネットアクセスも必要ありません。

:::cards
- [接続を設定する](#接続を設定する): NeuVector 接続を作成し、JSON Webhook を設定して Response Rules に紐付けます。
- [受信される内容](#受信される内容): NeuVector の脅威、インシデント、違反、CVE レポート、コンプライアンス検出結果が OCSF イベントとエンティティリスクにどうマッピングされるか。
- [プレイブックでコンテナを隔離する](#プレイブックでコンテナを隔離する): 承認、保護対象のエンティティ、ワンクリック解放とともに、侵害されたコンテナや Kubernetes Pod を隔離します。
- [トラブルシューティング](#トラブルシューティング): 各エラーの意味と対処方法。
:::

## 仕組み

```mermaid title="NeuVector イベントからセキュリティケースと隔離まで"
flowchart TB
    nv["NeuVector がアラートや<br/>CVE レポートを発生"] --> rule["Response Rule が<br/>oneuptime Webhook<br/>を実行"]
    rule --> ingest["Basic Auth で<br/>OneUptime に POST"]
    ingest --> event["OCSF で保存し<br/>クラスターに紐付け"]
    event --> play["ケースを開くか<br/>エンティティリスク更新"]
```

NeuVector の Response Rules は、一致したセキュリティイベントと CVE スキャンレポートを JSON Webhook 経由で OneUptime のセキュリティイベント取り込みエンドポイント (`/security-events/v1/ingest?connection=<id>&format=neuvector`) に送信します。NeuVector の Webhook はカスタムヘッダーではなく HTTP Basic Auth で認証するため、OneUptime はユーザー名 `oneuptime` とパスワードとしてサーバーテレメトリ取り込みキーを受け付け、シークレットを URL に含めないようにします。

- ランタイムの脅威、インシデント、ネットワークポリシー違反、および拒否されたアドミッション制御イベントは、[OCSF](https://schema.ocsf.io/) の Detection Finding イベント (クラス `2004`) として保存され、接続の **ケースを開く重大度** 以上でケースを開きます。
- CVE スキャンレポート (`Container.Scan.Report`、`Host.Scan.Report`、`Registry.Scan.Report`、`Platform.Scan.Report`) は Vulnerability Finding イベント (クラス `2002`) として保存されます。スキャンのたびに不要なケースを開くのではなく、対象ノードの **エンティティリスク** にレポート種別ごとに一度リスクポイントを加算するため、高重大度の CVE がランタイムアラートと組み合わさり、リスクがしきい値を超えたときにケースが開きます。
- コンプライアンス違反は Compliance Finding イベント (クラス `2003`) として保存され、同じ方法で **エンティティリスク** に加算されます。
- `Container.Quarantined` および `Container.Unquarantined` イベントは Informational イベントとして保存され、ケースを開くことはありません。これにより、OneUptime がワークロードを隔離した際のフィードバックループを防ぎます。

## 前提条件

- OneUptime でプロジェクト所有者、プロジェクト管理者、またはセキュリティ管理者のロール。セキュリティメンバーとセキュリティ閲覧者は接続を見ることはできますが、変更はできません。
- `Settings > Configuration > Webhooks` および `Policy > Response Rules` にアクセスできる NeuVector 5.x (NeuVector v5.7.0 に基づいて記述)。
- NeuVector コントローラーから OneUptime 環境へのアウトバウンド HTTPS。
- プレイブックからコンテナを隔離する場合も: OneUptime が NeuVector コントローラーの REST API (通常ポート `10443`) に到達できること、およびワークロードの閲覧と隔離の権限を持つ NeuVector API キー (またはユーザーアカウント)。

## 接続を設定する

:::steps
### OneUptime で接続を追加する

**製品 → セキュリティイベント → 接続** (`/dashboard/{projectId}/security-events/connections`) を開き、**接続を追加** をクリックし、**NeuVector** を選んで **次へ** をクリックします。アラートと CVE レポートの受信のみを行う場合はコントローラー設定をすべて空のままにします。コンテナ隔離を有効にする場合は、下のコントローラー設定を入力します。

### 保存する前にテストする

**保存前にテスト** の下の **これらの設定をテスト** をクリックします。コントローラー URL が未設定の場合、テストはアウトバウンドリクエストを送らずにプッシュ専用モードであることを確認します。コントローラー URL が設定されている場合、OneUptime は接続性、TLS 検証、認証、およびワークロードの読み取りアクセスを確認します。**次へ** をクリックし、**アラート** ステップで接続に **名前** を付け、**ケースを開く重大度** を選んで保存します。

### NeuVector に JSON Webhook を追加する

接続を保存すると **アラートを送信** が開きます (接続の行からいつでも開き直せます)。サーバー取り込みキーを選択し、NeuVector コンソールで `Settings > Configuration > Webhooks` を開き、`Add` をクリックして `Use Basic Auth` を有効にし、次の値を入力します。

| NeuVector フィールド | 値 |
| --- | --- |
| Name | `oneuptime` |
| Type | `JSON` |
| URL | `https://oneuptime.com/security-events/v1/ingest?connection=YOUR_CONNECTION_ID&format=neuvector` |
| Username | `oneuptime` |
| Password | OneUptime のサーバーテレメトリ取り込みキー |

### Response Rules に紐付ける

`Policy > Response Rules` を開き、`Actions` に `oneuptime` を指す `webhook` を含むルールを追加します。

- `Security Event` ルール: ランタイムの脅威、プロセス・ファイル・権限のインシデント、およびネットワークポリシー違反に一致します。
- `CVE Report` ルール (任意): コンテナ、ホスト、レジストリ、プラットフォームの脆弱性スキャンレポートを転送します。

一致するイベントが発生するとすぐに、**アラートを送信** に到着時刻が表示され、**アラートを表示** への直接リンクが表示されます。
:::

| 設定 | 入力する内容 |
| --- | --- |
| **コントローラー URL** | コンテナを隔離する場合のみ: OneUptime が NeuVector コントローラーの REST API に `https` で到達するアドレス (通常ポート `10443`)。例: `https://neuvector-controller.example.com:10443`。 |
| **ユーザー名** | **その他の項目** の中にある任意の項目: API キーではなく NeuVector ユーザーアカウントでサインインする場合のみ。ワークロードを隔離できるロールが必要です。 |
| **API キー** | コンテナを隔離する場合のみ: ワークロードの閲覧と隔離の権限を持つ `name:secret` 形式の NeuVector API キー。ユーザー名とパスワードより推奨されます。保存時に暗号化され、API から返されることはありません。 |
| **パスワード** | **その他の項目** の中にある任意の項目: API キーを使用しない場合の、上記の NeuVector ユーザーアカウントのパスワード。保存時に暗号化され、API から返されることはありません。 |
| **CA 証明書** | **その他の項目** の中にある任意の項目: コントローラーの証明書にクラスター CA またはプライベート CA が署名している場合の、その CA 証明書 (PEM 形式)。OneUptime はそれに対してコントローラーの TLS 証明書を検証し、TLS 検証を省略することはありません。 |

## 受信される内容

すべての NeuVector イベントはベンダーと製品が `NeuVector` として保存され、OCSF にマッピングされます。

| NeuVector ペイロード | OCSF クラス | ケースを開く | エンティティリスクに反映 |
| --- | --- | --- | --- |
| 脅威 (`threat_id`、IPS/WAF/DLP) | Detection Finding (`2004`) | **ケースを開く重大度** 以上で | はい |
| ランタイムインシデント (プロセス、権限、ファイル、トンネル、パッケージ) | Detection Finding (`2004`) | **ケースを開く重大度** 以上で | はい |
| ネットワークポリシー違反 (`policy_action`) | Detection Finding (`2004`) | **ケースを開く重大度** 以上で | はい |
| Admission Control (`Denied`、`Violation`) | Detection Finding (`2004`) | **ケースを開く重大度** 以上で | はい |
| CVE スキャンレポート (`*.Scan.Report`) | Vulnerability Finding (`2002`) | エンティティリスクのしきい値経由 | はい (レポート種別ごとに一度) |
| コンプライアンス違反 (`Compliance.*.Violation`、CIS) | Compliance Finding (`2003`) | エンティティリスクのしきい値経由 | はい (チェック種別ごとに一度) |
| `Container.Quarantined` / `Container.Unquarantined` | Detection Finding (`2004`、Informational) | 開かない | いいえ |
| `Exposure.Report` (JSON syslog 経由で転送された場合) | Network Activity (`4001`、Informational) | 開かない | いいえ |

各イベントは、OneUptime がすでに監視しているインフラストラクチャと紐付けられます。

- `host_name` は **送信元ホスト** と **宛先ホスト** に格納され、OneUptime の **ホスト**、**Kubernetes ノード**、**エンティティリスク** に直接リンクされます。
- `cluster_name` は observables と `k8s.cluster.name` に保存され、**Kubernetes クラスター** とそれに影響するすべての **インシデント** にリンクされます。
- コンテナおよび Pod のワークロードは `<namespace>/<workload_name>` 形式 (スタンドアロンコンテナの場合は `<workload_name>`) の **コンテナ** エンティティとして紐付けられるため、同じノード上の無関係な Pod をまとめるのではなく、侵害された Pod ごとにケースがグループ化されます。
- スキャンレポートの Critical および High の CVE ID は `neuvector.cve.*` 属性と observables に保存されるため、クラスターをまたいで任意の CVE を検索できます。

## プレイブックでコンテナを隔離する

NeuVector 接続に **コントローラー URL** と認証情報が設定されている場合、セキュリティプレイブックで侵害されたコンテナの隔離と解除を行えます。

- **NeuVector でコンテナを隔離する** — ケースの **コンテナ** エンティティを NeuVector で解決し、`PATCH /v1/workload/{id}` を `{"config": {"quarantine": true}}` で呼び出し、その Pod とのすべてのネットワーク通信を遮断します。影響の大きい操作であるため、既定では承認待ちになります。
- **NeuVector でコンテナの隔離を解除する** — 隔離を解除します (`{"config": {"quarantine": false}}`)。プレイブックの実行画面から直接ワンクリックで取り消せる **解放** としても利用できます。

重要な安全動作:

- **コンテナと Pod のみ:** NeuVector の REST API が隔離するのはコンテナと Pod のワークロードだけで、Kubernetes のワーカーノードや Linux ホストは対象外です。ホストのみのアラートが NeuVector の隔離に送られることはありません。
- **Pod コンテナの解決:** Kubernetes では、NeuVector は Pod コンテナ (`share_ns_with` が空) に対する隔離のみを受け付けます。コンテナ ID が子アプリケーションコンテナを指している場合、OneUptime は自動的に `share_ns_with` をたどって Pod コンテナを隔離します。
- **曖昧さの防止:** 名前空間のないコンテナ名が複数の名前空間で実行中の複数の Pod に一致した場合、OneUptime は推測せず、誤った Pod を隔離する代わりにステップを明確に失敗させます。
- **保護対象のエンティティ:** プレイブックによって絶対に隔離されないよう、重要な名前空間やワークロード (例: `kube-system/*` や `neuvector/*`) を **セキュリティイベント → 保護対象のエンティティ** にタイプ **コンテナ** で追加してください。

## トラブルシューティング

| 症状 | 原因と対処 |
| --- | --- |
| Webhook が HTTP `401` を返す | NeuVector で `Use Basic Auth` が有効になっており、ユーザー名に `oneuptime`、パスワードに有効なサーバーテレメトリ取り込みキーが設定されているか確認してください。 |
| Webhook が HTTP `400` を返す | URL に **アラートを送信** からコピーした `?connection=<id>&format=neuvector` が含まれていること、および NeuVector Webhook の `Type` が `JSON` に設定されていることを確認してください。 |
| コントローラーのテストが信頼されていない証明書のエラーで失敗する | NeuVector コントローラーはポート `10443` で自己署名証明書またはクラスター CA 証明書を使用することが一般的です。署名元の CA 証明書 (PEM) を **その他の項目 → CA 証明書** に貼り付けてください。 |
| 隔離が HTTP `401` または `403` を返す | **API キー** が `name:secret` 形式で期限切れになっておらず、ワークロードの閲覧と隔離の権限を持つ NeuVector ロールに属しているか確認してください。 |
| ワークロードを隔離できないと報告される | ホストネットワーク Pod (`hostNetwork: true`) や NeuVector 自身のシステムコンテナは NeuVector 側で `cap_quarantine: false` になっており、隔離できません。 |

:::details NeuVector はアラートを送信するが、何も保存されない
NeuVector が送信したものは、バックグラウンド worker が保存します。ジョブを処理する別の worker デプロイがないままアプリで `DISABLE_QUEUE_WORKERS=true` になっているセルフホスト環境では、アラートは受け付けられても保存されません。**接続をテスト** では、**Background workers** のチェックの失敗として表示されます。`false` に設定するか、worker デプロイを実行します（Helm: `worker.enabled: true`）。
:::

## 次のステップ

:::cards
- [セキュリティイベント](/docs/telemetry/security-events): NeuVector が送信したものを検索、相関付けし、アラートを出します。
- [セキュリティケース](/docs/telemetry/security-cases): NeuVector の検出が開いたケースに対応し、プレイブックからコンテナを隔離します。
- [インテグレーションの概要](/docs/integrations/index): 接続できるその他のツール。
:::
