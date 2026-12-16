# コマンド リファレンス

`oneuptime` CLI のすべてのコマンドと、その引数、オプション、既定値です。どのコマンドにも `--help` を付けると、同じ内容をターミナルで確認できます。

:::cards
- [グローバルオプション](#グローバルオプション): すべてのコマンドが受け付けるオプション。
- [ログインとコンテキスト](#ログインとコンテキスト): login と context のコマンド。
- [リソースのコマンド](#リソースのコマンド): すべてのリソースの操作、フィールド、アクション。
- [その他のコマンド](#その他のコマンド): deploy、dbt upload、dsym upload、data-checks apply、whoami、resources、version、help。
:::

## コマンドの全体像

```mermaid title="oneuptime CLI のコマンド"
flowchart LR
    O["oneuptime"] --> L["login"]
    O --> C["context"]
    C --> C1["list<br/>use<br/>current<br/>delete"]
    O --> R["incident、monitor<br/>など各リソース"]
    R --> R1["list<br/>get<br/>create<br/>update<br/>delete<br/>count<br/>count-by-group<br/>fields"]
    R --> R2["acknowledge<br/>resolve<br/>start<br/>end<br/>add-note"]
    O --> D["dbt"]
    D --> D1["upload"]
    O --> S["dsym"]
    S --> S1["upload"]
    O --> U["deploy<br/>whoami<br/>resources<br/>version<br/>help"]
```

## グローバルオプション

| オプション | 内容 | 既定値 |
| --- | --- | --- |
| `--api-key <key>` | このコマンドで使う API キー | `ONEUPTIME_API_KEY`、次にコンテキストのキー |
| `--url <url>` | このコマンドで使う OneUptime のアドレス | `ONEUPTIME_URL`、次にコンテキストの URL |
| `--context <name>` | このコマンドで使う保存済みコンテキスト | 現在のコンテキスト |
| `-o, --output <format>` | `json`、`table`、`wide`、または `yaml` | ターミナルでは `table`、パイプでは `json` |
| `--json` | `-o json` と同じです | |
| `-q, --quiet` | 各行にリソース ID のみを出力します | |
| `--no-color` | 色なしで出力します | 色あり(`NO_COLOR` が設定されていない場合) |
| `-V, --version` | CLI のバージョンを表示します | |
| `-h, --help` | コマンドのヘルプを表示します | |

オプションはコマンドの前後どちらにも書けます。`oneuptime --context staging incident list` と `oneuptime incident list --context staging` は同じ動作をします。

すべてのコマンドが `-o` と `--json` を受け付けるため、以下の表では省略しています。`delete` のように応答が文になるコマンドは、`-o json` または `--json` で JSON を求めない限り文を出力します。[出力形式](/docs/cli/output-formats#json)を参照してください。

## ログインとコンテキスト

### `oneuptime login`

API キーとアドレスを検証してコンテキストとして保存し、現在のコンテキストに設定します。[ログインする](/docs/cli/authentication#ログインする)を参照してください。

```bash
oneuptime login [api-key] [instance-url] [--context-name <name>] [--api-key-stdin] [--skip-verify]
```

| 引数またはオプション | 必須 | 内容 | 既定値 |
| --- | --- | --- | --- |
| `[api-key]` | いいえ | プロジェクトの API キー（省略時は入力を求めます） | |
| `[instance-url]` | いいえ | OneUptime のアドレス(`https://oneuptime.com` など) | |
| `--context-name <name>` | いいえ | コンテキストを保存する名前 | `default` |
| `--api-key-stdin` | いいえ | 標準入力から API キーを読み取ります | |
| `--skip-verify` | いいえ | OneUptime での検証を行わずに認証情報を保存します | |

### `oneuptime context list`

保存したコンテキストを一覧表示します。`*` は現在のコンテキストを示します。API キーは表示されず、JSON では各コンテキストの `name`、`apiUrl`、`isCurrent` が得られます。

```bash
oneuptime context list
```

### `oneuptime context use`

保存したコンテキストを現在のコンテキストにします。

```bash
oneuptime context use <name>
```

| 引数 | 必須 | 内容 |
| --- | --- | --- |
| `<name>` | はい | 保存したコンテキストの名前 |

### `oneuptime context current`

現在のコンテキストの名前と URL、そして先頭 4 文字と末尾 4 文字以外を伏せた API キーを表示します。

```bash
oneuptime context current
```

### `oneuptime context delete`

保存したコンテキストを削除します。それが現在のコンテキストだった場合は、残ったうち最初のコンテキストが現在のコンテキストになります。

```bash
oneuptime context delete <name>
```

| 引数 | 必須 | 内容 |
| --- | --- | --- |
| `<name>` | はい | 保存したコンテキストの名前 |

## リソースのコマンド

`<resource>` は、[リソース](#リソース)の表にあるレコードの種類のコマンド(`incident` や `monitor` など)です。リソースには API が受け付ける操作があり、ほとんどは 7 つすべてです。そのリソースの操作は `oneuptime <resource> --help` で一覧表示できます。例は[リソース操作](/docs/cli/resource-operations)を参照してください。

### `oneuptime <resource> list`

レコードを新しい順に一覧表示します。ラベルは代わりに名前順で、番号付きのラベルが先に並びます（`2. Team` は `10. Owner` の前）。ドラッグで並べ替えるレコード（インシデントの状態など）は、その順に並びます。

```bash
oneuptime <resource> list [--query <json>] [--limit <n>] [--skip <n>] [--sort <json>] [--fields <names>] [--all]
```

| オプション | 内容 | 既定値 |
| --- | --- | --- |
| `--query <json>` | JSON で書いたフィルター | キーが読み取れるすべてのレコード |
| `--limit <n>` | 返すレコードの最大件数(最大 10,000) | `10` |
| `--skip <n>` | 最初に飛ばすレコードの件数 | `0` |
| `--sort <json>` | JSON で書いた順序: `{"<field>":"ASC"}` または `{"<field>":"DESC"}` | 新しい順 |
| `--fields <names>` | 返すフィールド。カンマで区切り、関連レコードのフィールドは `currentIncidentState.name` のようにドットの後に書きます | キーが読み取れるすべてのフィールド |
| `--all` | 一致するすべてのレコードを、`--limit` と `--skip` の代わりに一度に 100 件ずつ、最大 100,000 件まで取得します。レコードのみ: テレメトリには `--all` がありません | |

### `oneuptime <resource> get`

レコードを一件読み取ります。

```bash
oneuptime <resource> get <id> [--fields <names>]
```

| 引数またはオプション | 必須 | 内容 |
| --- | --- | --- |
| `<id>` | はい | レコードの ID(UUID) |
| `--fields <names>` | いいえ | 返すフィールド。カンマで区切ります。既定: キーが読み取れるすべてのフィールド |

### `oneuptime <resource> create`

レコードを作成して表示します。

```bash
oneuptime <resource> create [--<field> <value>]... [--data <json>] [--file <path>]
```

| オプション | 必須 | 内容 |
| --- | --- | --- |
| `--<field> <value>` | 作成時に必須のフィールド | フィールドの値: `--title <text>`、`--incident-severity-id <id>`、`--labels <ids>`。`oneuptime <resource> create --help` で一覧表示できます。レコードのみ |
| `--data <json>` | いいえ | JSON のレコード |
| `--file <path>` | いいえ | レコードを含む JSON ファイル。`--data` と一緒に指定するとファイルが使われます |

フラグは `--data` や `--file` の上に適用されます。ユーザー ID で人を指定するフィールドには、メールアドレスで指定するフラグもあります。`--user-email` が `--user-id` と対になります。

### `oneuptime <resource> update`

指定したフィールドを変更します。

```bash
oneuptime <resource> update <id> [--<field> <value>]... [--data <json>] [--file <path>]
```

| 引数またはオプション | 必須 | 内容 |
| --- | --- | --- |
| `<id>` | はい | レコードの ID |
| `--<field> <value>` | いいえ | 変更するフィールド: `oneuptime <resource> update --help` で一覧表示できます。レコードのみ |
| `--data <json>` | いいえ | 変更するフィールドの JSON |
| `--file <path>` | いいえ | 変更するフィールドを含む JSON ファイル。`--data` と一緒に指定するとファイルが使われます |

### `oneuptime <resource> delete`

レコードを削除します。ターミナルでは確認を求め、非対話モードでは `--force` または `-y` が必要です。

```bash
oneuptime <resource> delete <id> [--force] [-y, --yes] [--workflows-run-as <value>] [--workflows-run-as-custom-role-id <id>]
```

| 引数またはオプション | 必須 | 内容 |
| --- | --- | --- |
| `<id>` | はい | レコードの ID |
| `--force` | いいえ | 確認を省略します（非対話モードでは必須） |
| `-y, --yes` | いいえ | 確認を省略します（`--force` の別名） |
| `--workflows-run-as <value>` | いいえ | カスタムロールのみ: ロールを削除したあと、そのロールとして実行されていたワークフローを何として実行するか。`Default` または `CustomRole`。ワークフローが実行に使っているロールは、これを付けたときだけ削除されます |
| `--workflows-run-as-custom-role-id <id>` | いいえ | カスタムロールのみ: `--workflows-run-as CustomRole` と一緒に指定する、ワークフローを実行する別のカスタムロール |

### `oneuptime <resource> count`

レコードの件数を数えて表示します。

```bash
oneuptime <resource> count [--query <json>]
```

| オプション | 必須 | 内容 |
| --- | --- | --- |
| `--query <json>` | いいえ | JSON で書いたフィルター。指定しなければ、キーが読み取れるすべてのレコード |

### `oneuptime <resource> count-by-group`

1 つから 3 つのフィールドの値ごとにレコードの件数を数え、値ごとの件数を多い順に 1 行ずつ、最大 1,000 行表示します。

```bash
oneuptime <resource> count-by-group --group-by <fields> [--query <json>]
```

| オプション | 必須 | 内容 |
| --- | --- | --- |
| `--group-by <fields>` | はい | カンマ区切りで一つから三つのフィールド(`currentIncidentStateId` など)。リソースでグループ化できるフィールドは `oneuptime <resource> count-by-group --help` で一覧表示できます |
| `--query <json>` | いいえ | JSON で書いたフィルター。指定しなければ、キーが読み取れるすべてのレコード |

### `oneuptime <resource> fields`

リソースのフィールドを一覧表示します。用途、型、作成時に必須かどうか、それを設定するフラグがわかります。API キーもリクエストも使わずに、CLI 自身から読み取ります。

```bash
oneuptime <resource> fields
```

### `oneuptime <resource> acknowledge`

インシデント、アラート、またはそれらのエピソードを、ダッシュボードのボタンと同じようにプロジェクトの確認済み状態に移します。すでに確認済みか、それより先の状態にあるレコードはそのままです。

```bash
oneuptime <resource> acknowledge <id>
```

| 引数 | 必須 | 内容 |
| --- | --- | --- |
| `<id>` | はい | レコードの ID |

### `oneuptime <resource> resolve`

インシデント、アラート、またはそれらのエピソードをプロジェクトの解決済み状態に移します。

```bash
oneuptime <resource> resolve <id>
```

| 引数 | 必須 | 内容 |
| --- | --- | --- |
| `<id>` | はい | レコードの ID |

### `oneuptime <resource> start`

メンテナンスイベントをプロジェクトの進行中の状態に移します。

```bash
oneuptime <resource> start <id>
```

| 引数 | 必須 | 内容 |
| --- | --- | --- |
| `<id>` | はい | イベントの ID |

### `oneuptime <resource> end`

メンテナンスイベントをプロジェクトの終了状態に移します。

```bash
oneuptime <resource> end <id>
```

| 引数 | 必須 | 内容 |
| --- | --- | --- |
| `<id>` | はい | イベントの ID |

### `oneuptime <resource> add-note`

インシデント、アラート、それらのエピソード、またはメンテナンスイベントにメモを追加します。

```bash
oneuptime <resource> add-note <id> --note <markdown> [--public]
```

| 引数またはオプション | 必須 | 内容 |
| --- | --- | --- |
| `<id>` | はい | レコードの ID |
| `--note <markdown>` | はい | Markdown のメモ |
| `--public` | いいえ | レコードのステータスページにメモを載せ、購読者に知らせます。インシデント、そのエピソード、定期メンテナンスのみ |

### `oneuptime <resource> breakdown`

`cloud-cost` のみ。期間のクラウドのコストを **クラウド → 支出 → コスト** と同じように分け、各行の隣に前の期間を並べて表示します。サービス、リージョン、アカウント、リソース、アプリプラットフォームの環境、アプリ、タグの値、またはコストビューのグループ別です。キーがコストを読める範囲で読み取ります。[レポートとエクスポート](/docs/telemetry/cloud-costs#レポートとエクスポート) を参照してください。

```bash
oneuptime <resource> breakdown [--by <dimension>] [--tag-key <key>] [--view <id>] [--period <period>] [--start-date <date>] [--end-date <date>] [--account <id...>] [--currency <code>] [--basis <basis>] [--no-compare] [--csv]
```

| オプション | 必須 | 内容 | 既定値 |
| --- | --- | --- | --- |
| `--by <dimension>` | いいえ | 支出を分ける基準: `service`、`region`、`account`、`resource`、`environment`、`app`、`tag` または `group` | `service` |
| `--tag-key <key>` | `--by tag` のとき | 値ごとに支出を分けるタグ (`team` など) | |
| `--view <id>` | `--by group` のとき | グループごとに支出を分けるコストビュー | |
| `--period <period>` | いいえ | 読み取る日: `this-month`、`last-month`、`last-week`、`last-30-days` のいずれか (UTC の暦で) | `this-month` |
| `--start-date <date>` | いいえ | 最初の日 (`2026-11-01` など)。`--period` の代わりに指定します | |
| `--end-date <date>` | いいえ | 最後の日 (`2026-11-30` など)。`--start-date` と一緒に指定します | |
| `--account <id...>` | いいえ | このクラウド アカウントのコストだけ。複数指定するには繰り返します | すべてのアカウント |
| `--currency <code>` | いいえ | 通貨 (`USD` など) | ほとんどのアカウントの請求通貨 |
| `--basis <basis>` | いいえ | コスト基準: `billed`、`amortized`、`net` のいずれか | プロジェクトの基準 |
| `--no-compare` | いいえ | 前の期間を省きます | |
| `--csv` | いいえ | 「コスト」ページの **CSV をダウンロード** と同じ CSV を出力します | |

### `oneuptime <resource> export`

`cloud-cost` のみ。期間のすべてのコストを、FOCUS を読み取る財務ツール向けに FOCUS 1.2 ファイルとして出力します。一度に最大 93 日分です。[FOCUS](/docs/telemetry/cloud-costs#focus) を参照してください。

```bash
oneuptime <resource> export [--period <period>] [--start-date <date>] [--end-date <date>] [--account <id...>] [--file <path>]
```

| オプション | 必須 | 内容 | 既定値 |
| --- | --- | --- | --- |
| `--period <period>` | いいえ | エクスポートする日: `this-month`、`last-month`、`last-week`、`last-30-days` のいずれか | `last-month` |
| `--start-date <date>` | いいえ | 最初の日 (`2026-10-01` など)。`--period` の代わりに指定します | |
| `--end-date <date>` | いいえ | 最後の日 (`2026-12-31` など)。`--start-date` と一緒に指定します | |
| `--account <id...>` | いいえ | このクラウド アカウントのコストだけ。複数指定するには繰り返します | すべてのアカウント |
| `--file <path>` | いいえ | ファイルをここに書き込みます | 標準出力 |

### リソース

OneUptime の API のリソースはすべてコマンドになっており、API が受け付ける操作、`fields`、そしてアクションを持つレコードではそのアクションがあります。

{{CLI_RESOURCE_COMMANDS}}

CLI は OneUptime と一緒にリリースされるため、`oneuptime resources` はインストールしたバージョンのコマンドを一覧表示します。

### API リクエスト

各操作は API への 1 回のリクエストで、キーは `APIKey` ヘッダーで送られます。`<path>` は `oneuptime resources` が示すリソースの API パスです。`incident` なら `/incident`、`on-call-policy` なら `/on-call-duty-policy` です。

| 操作 | リクエスト | 本文 |
| --- | --- | --- |
| `list` | `POST /api/<path>/get-list` | `query`、`select`、`skip`、`limit`、`sort` |
| `get` | `POST /api/<path>/<id>/get-item` | `select` |
| `create` | `POST /api/<path>` | `{"data": ...}` |
| `update` | `PUT /api/<path>/<id>/` | `{"data": ...}` |
| `delete` | `DELETE /api/<path>/<id>/` | なし、または `--workflows-run-as` を付けたときは `miscDataProps` |
| `count` | `POST /api/<path>/count` | `query` |
| `count-by-group` | `POST /api/<path>/count-by-group` | `query`、`groupBy` |

アクションは、プロジェクトの状態とレコードを読み取ってから、ダッシュボードのボタンと同じようにレコードの状態タイムラインに行を作成します。インシデントに対する `acknowledge` は `incident-state-timeline` を作成します。`add-note` は `incident-internal-note` を作成し、`--public` を付けると `incident-public-note` を作成します。メールのフラグは、まずそのアドレスを持つプロジェクトのチームメンバーを一覧表示します。キーが読み取れないフィールドを OneUptime が拒否した場合、一覧や読み取りはそのフィールドを除いて要求し直します。

## その他のコマンド

### `oneuptime deploy`

パイプラインから、デプロイやその他の変更を記録します。記録した変更はサービスのグラフに描かれ、OneUptime AI がインシデントを調査するときに読み取ります。書き込みには、API キーではなくテレメトリ取り込みキーを使います。[デプロイと変更](/docs/telemetry/change-events)を参照してください。

```bash
oneuptime deploy [--service <name>] [--service-version <version>] [--previous-version <version>] [--commit <sha>] [--repository <url>] [--branch <name>] [--pull-request <number>] [--environment <name>] [--title <title>] [--description <text>] [--type <type>] [--time <time>] [--attribute <key=value...>] [--ingestion-key <key>]
```

| オプション | 必須 | 内容 | 既定値 |
| --- | --- | --- | --- |
| `--service <name>` | いいえ | デプロイされたサービス | プロジェクト全体の変更 |
| `--service-version <version>` | いいえ | デプロイされたバージョン | |
| `--previous-version <version>` | いいえ | 置き換えられたバージョン | |
| `--commit <sha>` | いいえ | デプロイされたコミット | |
| `--repository <url>` | いいえ | コミットがあるリポジトリ | |
| `--branch <name>` | いいえ | デプロイされたブランチ | |
| `--pull-request <number>` | いいえ | デプロイされたプルリクエスト | |
| `--environment <name>` | いいえ | デプロイ先の環境 | |
| `--title <title>` | いいえ | 変更のタイトル。デプロイ以外の種類の変更では必須です | `Deploy <version>` |
| `--description <text>` | いいえ | 変更の詳細 | |
| `--type <type>` | いいえ | 変更の種類(`config-change` や `rollback` など) | `deployment` |
| `--time <time>` | いいえ | 発生した日時(`2026-10-19T10:00:00Z` など) | 現在 |
| `--attribute <key=value...>` | いいえ | 追加の属性。`key=value` の形式で一つ以上 | |
| `--ingestion-key <key>` | いいえ | プロジェクトのテレメトリ取り込みキー | `ONEUPTIME_TELEMETRY_INGESTION_KEY` |

### `oneuptime dbt upload`

ビルドの後に、CI や dbt Cloud のジョブから、dbt プロジェクトのアーティファクトをデータオブザーバビリティに送ります。プロジェクトのモデルは、それが構築するテーブルにリネージとともに表示され、テストは OneUptime のチェックと並んで表示されてアラートを発生させることができ、各ビルドはプロジェクトのパイプラインの実行になります。dbt のターゲット フォルダーから `manifest.json` と `run_results.json` を読み取り、データオブザーバビリティが読み取る部分だけを送信します。書き込みには、API キーではなくテレメトリ取り込みキーを使います。ダッシュボードのデータオブザーバビリティにある「ドキュメント」ページに、CI ジョブでの使用例があります。

```bash
oneuptime dbt upload [--target-path <dir>] [--manifest <file>] [--run-results <file>] [--project <name>] [--ingestion-key <key>]
```

| オプション | 必須 | 内容 | 既定値 |
| --- | --- | --- | --- |
| `--target-path <dir>` | いいえ | dbt がアーティファクトを書き出したフォルダー | `target` |
| `--manifest <file>` | いいえ | 送信するマニフェスト | ターゲット フォルダー内の `manifest.json` |
| `--run-results <file>` | いいえ | 送信する実行結果 | ターゲット フォルダー内の `run_results.json` |
| `--project <name>` | いいえ | dbt プロジェクトの名前。マニフェストを送らないときにだけ必要です | マニフェストのプロジェクト |
| `--ingestion-key <key>` | いいえ | プロジェクトのテレメトリ取り込みキー | `ONEUPTIME_TELEMETRY_INGESTION_KEY` |

### `oneuptime dsym upload`

ビルドの後に、CI や Xcode のビルドフェーズから iOS アプリの dSYM を送ります。これにより、**例外** に表示されるクラッシュとハングのフレームが関数名で示され、リリースが変わっても関数ごとにグループ化されます。各 dSYM はお使いのマシン上で読み取ります。読み取れるのは、`.dSYM` バンドル、アーカイブの `dSYMs` フォルダーのようにそれらを含むフォルダー、App Store Connect が提供する形のそれらの zip、または dSYM の DWARF ファイルです。送信するのは各バイナリの UUID、アーキテクチャ、関数名だけで、書き込みには API キーではなくテレメトリ取り込みキーを使います。関数が取り除かれたバイナリは、警告を出して除外されます。OneUptime が混み合っていて待つよう求めた場合は、求められた時間（最長 1 分）待ってから送り直し、5 回目の試行でも受け付けられなければ失敗します。[dSYM をアップロードする](/docs/rum/mobile-setup#dsym-をアップロードする)を参照してください。

```bash
oneuptime dsym upload <paths...> [--app <name>] [--ingestion-key <key>]
```

| オプション | 必須 | 内容 | 既定値 |
| --- | --- | --- | --- |
| `--app <name>` | いいえ | dSYM の対象アプリ。その `service.name` で指定し、dSYM とともに保存されます | |
| `--ingestion-key <key>` | いいえ | プロジェクトのテレメトリ取り込みキー | `ONEUPTIME_TELEMETRY_INGESTION_KEY` |

### `oneuptime data-checks apply`

プロジェクトのデータチェックを YAML ファイルに一致させます。チェックをリポジトリで管理し、コードと同じようにレビューできます。ファイル内のどこかに誤りがあると、何も適用されず、エラーで終了します。ファイルの形式は [チェックと照合](/docs/data-observability/checks) にあります。

```bash
oneuptime data-checks apply <file> [--dry-run] [--prune]
```

| オプション | 必須 | 内容 | 既定値 |
| --- | --- | --- | --- |
| `--dry-run` | いいえ | 何が変わるかを表示し、何も変更しません | オフ |
| `--prune` | いいえ | 以前の apply が作成したチェックのうち、ファイルに名前がなくなったものを削除します | オフ |

### `oneuptime whoami`

次のコマンドが使う URL と API キー(キーはマスクされます)と、それらの取得元のコンテキストを表示します。`--check` を付けない限り、OneUptime は呼び出しません。[CLI が使う値を確認する](/docs/cli/authentication#cli-が使う値を確認する)を参照してください。

```bash
oneuptime whoami [--check]
```

| オプション | 必須 | 内容 |
| --- | --- | --- |
| `--check` | いいえ | OneUptime にキーを受け付けるか問い合わせ、キーのプロジェクト、お使いの OneUptime のバージョンと CLI のバージョンを表示します |

### `oneuptime resources`

CLI にコマンドがあるすべてのレコードの種類を、コマンド、単数形と複数形の名前、種類、API パス、そして合計とともに一覧表示します。JSON では、それぞれの `name`、`singularName`、`pluralName`、`modelType`、`apiPath`、`operations`、`actions` が得られます。

```bash
oneuptime resources [--type <type>] [--search <term>]
```

| オプション | 必須 | 内容 | 既定値 |
| --- | --- | --- | --- |
| `--type <type>` | いいえ | レコードなら `database`、テレメトリなら `analytics` | 両方 |
| `--search <term>` | いいえ | コマンド名、単数形・複数形名、または API パスでリソースを絞り込みます | |

### `oneuptime doctor`

CLI 認証情報、サーバー到達性、CLI とサーバーのバージョン一致、認証を診断します。マスター API キーを使う場合は、サーバー自身のチェックが見つけたもの、つまり Admin Dashboard の OneUptime のヘルスに一覧表示される検出事項も、`/api/admin/health/doctor` から取得します。

```bash
oneuptime doctor [--json]
oneuptime doctor --compose [folder] [--logs] [--since <duration>] [--reference <reference>] [--all] [--fix] [--yes] [--bundle]
oneuptime doctor --kubernetes [-n <namespace>] [-r <release>] [--kube-context <context>] [--logs] [--since <duration>] [--component <component>] [--all]
```

`server-health` チェックは、PostgreSQL が応答しないなど、直すべき検出事項をサーバーが一覧表示すると失敗し、コマンドは終了コード 1 で終了します。確認をおすすめする程度の検出事項があるときや、サーバーのチェックのどれかを実行できなかったときは警告し、サーバーが何も問題を見つけなかったときだけ成功します。各検出事項は、直し方とともにチェックの下に表示されます。ほかの API キーでは、このチェックはスキップされます。

`--json` では、`server-health` チェックに `findings` リストが含まれ、それぞれにサーバーの安定した `id`（`postgres` や `setup-email` など）、`level`（`fix` または `warn`）、`title`、`sentence`、`fix`、`link`（それを直す Admin Dashboard のページまたはガイド）があります。また、実行できなかったチェックの `unchecked` リストもあり、それぞれに `check`、`title`、`sentence` があります。

`--compose` または `--kubernetes` を付けると、API キーなしでインストールそのものをチェックします。`--compose` は、OneUptime を Docker Compose でインストールしたフォルダー (指定したフォルダー、または現在のフォルダー) で `npm run doctor` のチェックを実行します。そのフォルダー自身のチェックなので、常にそこにインストールされたリリースのチェックです。これらのチェックは、`npm run doctor` と同じく、`PATH` 上の `node` で実行します。`--kubernetes` は、`kubectl` が届く Helm リリースを、Windows を含め `kubectl` のあるどのコンピューターからでも、bash、jq、curl なしでチェックします: 各 Pod と、起動しない理由や再起動を繰り返す理由、それらが動くノード、アップグレードのマイグレーションの Job、PersistentVolumeClaim、オートスケーリング、チャートが values の中に見つけたもの、app の Pod の中で問い合わせた、OneUptime が自身について問題だとしているもの、そして利用者が開くアドレスが、お使いのコンピューターから、そのコンピューターが信頼する証明書でこの OneUptime に届くかどうかです。そこでは `--context` も、`--kube-context` と同じように kubectl のコンテキストを指定します。`diagnose.sh` は引き続き、データベースを各 Pod の中から、リソースの使用量、Ingress をチェックし、サポートバンドルを書き出します。

どちらも、見つけたものを重大な順に、それぞれの直し方とともに、`npm run doctor` と `diagnose.sh` が付けるのと同じ ID で表示し、OneUptime が自身について問題だとしているものも同じ言葉で表示します。`--json` を付けると、どちらも実行結果を、`Scripts/Install/DoctorReport.schema.json` が記述する同じ形の一つの JSON ドキュメントとして出力します。その `tool` は、`--compose` では `npm-run-doctor`、`--kubernetes` では `oneuptime-doctor` です。`-q` を付けると、すべて問題がなければ何も表示せず、そうでなければ対応が必要なものだけを表示します。どちらも、直すべきものがなければ `0`、あれば `1` で終了します。`--compose` が `2` で終了するのは、`npm run doctor` と同じように、doctor 自体を実行できなかったか最後まで実行できなかった場合だけです: 受け付けないオプション、OneUptime がインストールされていないフォルダー、書き出せなかったサポートバンドル、doctor 自身のエラーです。OneUptime 自身のチェックのうち実行できなかったものは一覧に示されますが、終了コードは変わりません。`--kubernetes` は、`diagnose.sh` と同じように、直すべきものはないがチェックのどれかを実行できなかった場合、またはどれも実行できなかった場合に `2` で終了します: 受け付けないオプションを渡された、`kubectl` がない、クラスターに届かない、OneUptime が動く namespace を見分けられない、チェックに必要な権限を Kubernetes が与えなかった、チェックに必要なものを `kubectl` が読めなかった、OneUptime が動かしていないコンポーネントを `--component` が指定した、OneUptime 自身のチェックのどれかを実行できなかった、のいずれかの場合です。

| オプション | 必須 | 内容 | 既定値 |
| --- | --- | --- | --- |
| `--compose [folder]` | いいえ | このフォルダーに Docker Compose でインストールされた OneUptime を、`npm run doctor` のチェックでチェックします | 現在のフォルダー |
| `--kubernetes` | いいえ | `kubectl` が届く OneUptime の Helm リリースをチェックします | |
| `-n, --namespace <namespace>` | いいえ | `--kubernetes` のとき: OneUptime が動く namespace | `appname=oneuptime` のラベルが付いた Pod の namespace |
| `-r, --release <release>` | いいえ | `--kubernetes` のとき: Helm リリース | app の Pod のラベルから読み取ります |
| `--kube-context <context>` | いいえ | `--kubernetes` のとき: 使用する kubectl のコンテキスト | 現在のコンテキスト |
| `--component <component>` | いいえ | `--kubernetes` のとき: このコンポーネント (`app` や `nginx` など) のログだけを読みます | すべてのコンポーネント |
| `--all` | いいえ | 合格したチェックも一覧表示します | |
| `--logs` | いいえ | 各コンポーネントが記録したエラーを表示します | |
| `--since <duration>` | いいえ | `--logs` のとき: どこまでさかのぼって読むか (`30m`、`6h`、`2d` など) | `1h` |
| `--reference <reference>` | いいえ | `--compose` のとき: エラーメッセージが示した参照を含むログの行を表示します | |
| `--fix` | いいえ | `--compose` のとき: 実行できる修正をそれぞれ提案し、yes と答えると実行します | |
| `--yes` | いいえ | `--fix` のとき: 提案するすべての修正を、確認せずに実行します | |
| `--bundle` | いいえ | `--compose` のとき: サポートリクエストに添付するアーカイブも一つ書き出します。Kubernetes では `diagnose.sh --bundle` が書き出します | |

### `oneuptime logs`

サービス、重大度、時間範囲、テキスト検索でアプリケーション ログを検索・追跡します。

```bash
oneuptime logs [--service <name>] [--severity <level>] [--since <duration>] [--search <text>] [--limit <n>] [-f, --follow] [--interval <seconds>]
```

| オプション | 必須 | 内容 | 既定値 |
| --- | --- | --- | --- |
| `--service <name>` | いいえ | サービス名または UUID で絞り込みます | |
| `--severity <level>` | いいえ | 重大度で絞り込みます: `Trace`、`Debug`、`Information`、`Warning`、`Error`、`Fatal` | |
| `--since <duration>` | いいえ | `15m`、`1h`、`24h`、`7d` などの相対期間、または ISO タイムスタンプ | `1h` |
| `--search <text>` | いいえ | このテキストに一致するログ本文を絞り込みます | |
| `--limit <n>` | いいえ | クエリごとに取得する最大ログ件数 | `50` |
| `-f, --follow` | いいえ | 中断されるまで新しいログを継続的に取得します | |
| `--interval <seconds>` | いいえ | `--follow` 有効時のポーリング間隔（秒）。新しいログのないポーリングのたびに待ち時間は倍になり（最大 30 秒）、新しいログが届くとこの間隔に戻ります | `2` |

### `oneuptime completion`

`bash`、`zsh`、`fish`、`powershell` 用のシェル補完スクリプトを生成します。 The script completes the commands, a resource's subcommands, each command's flags, the formats `-o` takes and the shells. After `--context`, `context use` and `context delete` it offers the contexts saved in `~/.oneuptime/config.json`, read as you complete with `jq`, or with `node` where there is no `jq`, so a context saved after you loaded the script is offered too.

```bash
oneuptime completion <shell>
```

| 引数 | 必須 | 内容 |
| --- | --- | --- |
| `<shell>` | はい | 対象シェル: `bash`、`zsh`、`fish`、`powershell` |

Load the script in your shell's startup file:

| Shell | Line to add |
| --- | --- |
| bash (`~/.bashrc`) | `eval "$(oneuptime completion bash)"` |
| zsh (`~/.zshrc`) | `eval "$(oneuptime completion zsh)"` |
| fish (`~/.config/fish/config.fish`) | `oneuptime completion fish \| source` |
| PowerShell (`$PROFILE`) | `oneuptime completion powershell \| Out-String \| Invoke-Expression` |

### `oneuptime version`

`oneuptime --version` と同じく、CLI のバージョンを表示します。

```bash
oneuptime version
```

### `oneuptime help`

CLI またはコマンドのヘルプを表示します。

```bash
oneuptime help [command]
```

## 環境変数

| 変数 | 内容 |
| --- | --- |
| `ONEUPTIME_API_KEY` | `--api-key` フラグで指定されていないときの API キー |
| `ONEUPTIME_URL` | `--url` フラグで指定されていないときの OneUptime のアドレス |
| `ONEUPTIME_TELEMETRY_INGESTION_KEY` | `--ingestion-key` フラグで指定されていないときに `oneuptime deploy`、`oneuptime dbt upload`、`oneuptime dsym upload` が書き込みに使うテレメトリ取り込みキー |
| `NO_COLOR` | 任意の値を設定すると色が消えます |

## ファイル

| ファイル | 内容 |
| --- | --- |
| `~/.oneuptime/config.json` | 保存したコンテキスト、その API キー、現在のコンテキスト |

## 終了コード

| コード | 意味 |
| --- | --- |
| `0` | 成功した |
| `1` | 失敗した: OneUptime がリクエストを拒否したか、コマンドが誤っていた |
| `2` | 使える API キーがない: 見つからない、無効、またはプラン未満 |
| `3` | 見つからない: OneUptime が `404` を返した |

例は[終了コード](/docs/cli/scripting#終了コード)を参照してください。

## 次のステップ

:::cards
- [CLI 概要](/docs/cli/index): CLI をインストールし、最初のコマンドを実行します。
- [リソース操作](/docs/cli/resource-operations): 各操作の例。
- [スクリプト & CI/CD](/docs/cli/scripting): スクリプトとパイプラインでの CLI。
:::
