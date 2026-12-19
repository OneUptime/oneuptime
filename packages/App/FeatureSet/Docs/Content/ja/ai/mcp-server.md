# MCP サーバー

OneUptime の MCP サーバーを使うと、AI アシスタントが OneUptime プロジェクトを直接操作できます。Claude、Cursor、GitHub Copilot 付きの VS Code など、Model Context Protocol(MCP)の任意のクライアントを接続し、インシデントの調査、ログやトレースの照会、アラートの確認、モニターの設定を依頼できます。クライアントは、あなたの権限、または API キーの権限で OneUptime のツールを呼び出します。

:::cards
- [クライアントを接続する](#クライアントを接続する): クライアントにサーバーのアドレスを渡し、サインインします。
- [OneUptime でサインインする](#oneuptime-でサインインする): 接続したクライアントにできることと、切断の方法です。
- [API キーを取得する](#api-キーを取得する): 人の監視なしで動くエージェント向けです。
- [トラブルシューティング](#トラブルシューティング): サインイン、権限、接続の問題です。
:::

このページは、OneUptime に接続する AI アシスタントについて説明します。逆に AWS や GitHub など、ほかの MCP サーバーのツールを OneUptime AI に使わせるには、[外部 MCP サーバー](/docs/ai/external-mcp-servers) を参照してください。

## 仕組み

MCP サーバーはすべての OneUptime インスタンスに含まれており、ダッシュボードと同じアドレスの `/mcp` にあり、streamable HTTP トランスポートを使います。インストールするものはありません。

- **OneUptime Cloud**: `https://oneuptime.com/mcp`
- **セルフホスト**: `https://your-oneuptime-domain.com/mcp`

```mermaid title="クライアントがプロジェクトに届くまで"
flowchart TB
    C["MCP クライアント:<br/>Claude、Cursor、<br/>VS Code"] -->|"/mcp への HTTP"| M["OneUptime の<br/>MCP サーバー"]
    M --> W{"クライアントは<br/>どう名乗るか"}
    W -->|"サインイン済み"| P["あなたとして、<br/>選んだ<br/>プロジェクトで"]
    W -->|"API キー"| K["キーとして、<br/>キーの<br/>プロジェクトで"]
    W -->|"どちらもなし"| U["公開ステータス<br/>ページのツール<br/>だけ"]
    P --> A["OneUptime の<br/>API を<br/>まさにその権限で"]
    K --> A
```

サーバーはステートレスです。セッション ID を発行せず、各リクエストは独立しているため、ロードバランサーの背後でも、複数のレプリカでも動作します。

## ツールでできること

- **モニター**: モニターを作成・設定し、状態を確認し、履歴を見ます。
- **インシデント対応**: インシデントを作成・確認・解決し、内部メモや公開メモを追加して、解決まで追跡します。
- **アラート**: アラートを確認・解決し、メモを追加し、アラートの状態と重大度を管理します。
- **チームとオンコール**: チームとオンコールポリシーを管理します。
- **ステータスページ**: ステータスページを管理し、お知らせを投稿します。
- **定期メンテナンス**: メンテナンスイベントを作成・管理します。
- **テレメトリ**: ログ、メトリクス、トレース、例外、モニターログ、セキュリティイベントなどを照会します(読み取り専用)。

68 種類のレコードについて作成・取得・一覧・更新・削除・件数のツールがあり、9 種類のテレメトリについて一覧と件数のツールがあり、インシデント対応用のツールもあります。インシデントとアラートの関連付けのように、作成後に変更できるフィールドがない種類のレコードには、更新ツールはありません。読み取り専用のツールには `readOnlyHint` が、何かを変更するすべてのツールには `destructiveHint` が付くため、クライアントは読み取り専用の呼び出しを自分で実行し、何かを変更する前にはあなたに確認できます。`openWorldHint` は、プロジェクトの外に届くツールに付きます。公開ステータスページのツール、ステータスページに表示されてその購読者に送られる変更（たとえば新しいインシデント、その状態の変更、公開メモ）、まだプロジェクトにいなくてもよい人にメールで送られる招待、そしてモニター、データストア、BI ツールを作成または変更するツールです。作成や変更のあと、OneUptime は指定されたアドレスにアクセスします。失敗したツール呼び出しは、MCP プロトコルのエラーではなく、`statusCode`、詳細、提案を含むツールの結果(`isError: true`)として返るため、エージェントは失敗を読んで自分で修正できます。 既定では `tools/list` は厳選された `core` ツールセット（最大 60 個）を返すため、IDE クライアントのツール上限内に収まります。表示するツールグループを選ぶには `?toolsets=core,incidents,monitors,telemetry` または `?toolsets=all` を付けてください。日付と色のフィールドは型付きオブジェクトに加えて、通常の ISO-8601 文字列（`"2026-07-04T00:00:00Z"`）と 16 進カラー（`"#ff0000"`）も受け付けます。

## 始める前に

- OneUptime インスタンス: OneUptime Cloud またはセルフホスト。
- Claude Code、Claude、GitHub Copilot 付きの VS Code、Cursor などの MCP クライアント。
- サインインに使う OneUptime アカウント、または人の監視なしで動くエージェント用の OneUptime の API キー。公開ステータスページのツールにはどちらも不要です。
- OneUptime Cloud では Growth プラン以上: MCP クライアントの接続は、API キーと同じプランで使えます。

## クライアントを接続する

クライアントにはサーバーのアドレスだけを渡します。初めてデータが必要になったとき、クライアントはサインイン用にブラウザーで OneUptime を開きます([OneUptime でサインインする](#oneuptime-でサインインする) を参照)。セルフホストのインスタンスでは、`https://oneuptime.com/mcp` の代わりに `https://your-oneuptime-domain.com/mcp` を使います。

:::tabs
@tab Claude Code
```bash
claude mcp add --transport http oneuptime https://oneuptime.com/mcp
```
その後、Claude Code の中で `/mcp` を実行し、**oneuptime** を選んでサインインします。
@tab Claude
Claude で **Customize → Connectors** を開き、**Add custom connector** を選んで、`https://oneuptime.com/mcp` を入力します。Claude は初めてデータが必要になったときに OneUptime へのサインインを求めます。
@tab VS Code
これを MCP の設定に追加します(設定の場所は [GitHub Copilot 付きの VS Code](#github-copilot-付きの-vs-code) を参照)。サーバーを起動すると、VS Code がサインイン用に OneUptime を開きます:
```json
{
  "servers": {
    "oneuptime": {
      "type": "http",
      "url": "https://oneuptime.com/mcp"
    }
  }
}
```
@tab Cursor
```json
{
  "mcpServers": {
    "oneuptime": {
      "url": "https://oneuptime.com/mcp"
    }
  }
}
```
@tab ChatGPT
ChatGPT で設定 > アプリとコネクターを開き、作成を選んで `https://oneuptime.com/mcp` を入力してください。初めてデータが必要になったとき、ChatGPT から OneUptime へのサインインを求められます。
@tab Codex CLI
```bash
codex mcp add oneuptime --url https://oneuptime.com/mcp
```
次に `codex mcp login oneuptime` を実行してサインインしてください。
@tab Windsurf
```json
{
  "mcpServers": {
    "oneuptime": {
      "serverUrl": "https://oneuptime.com/mcp"
    }
  }
}
```
:::

MCP の認可に対応したほかのクライアントも同じように動作します。アドレスを渡せば、残りはすべて自分で見つけます。プロトコルについては [サインイン(OAuth 2.1)](#サインインoauth-21) を参照してください。

ダッシュボードにも、インスタンスのアドレスが入った状態でこの手順があります: **プロジェクト設定 → AI → MCP サーバー**。また、どのリソース(モニター、インシデント、ステータスページなど)からでも、サイドメニューの **開発者** を開いて **AI アシスタント** を選べます。このページでは、リソースとその ID を含むプロンプトも提案されるので、アシスタントがすぐにリソースを見つけられます。モニターグループのように MCP サーバーにまだツールがないリソースについては、コマンドを実行できるアシスタントが代わりに REST API で操作する方法がページに表示されます。

## OneUptime でサインインする

最も簡単な接続方法は、MCP クライアントにサーバーのアドレスだけを渡すことです。クライアントが初めてデータを必要とすると、ブラウザーで OneUptime のページが開きます:

:::steps
1. まだサインインしていなければ、OneUptime にサインインします。
2. クライアントが作業するプロジェクトを選びます。
3. **読み取りと書き込み** または **読み取り専用** を選びます。
4. **許可する** をクリックします。
:::

その後、クライアントはそのプロジェクトであなたとして動作します。作成、コピー、ローテーションする API キーはなく、秘密情報が設定ファイルに保存されることもありません。

接続したクライアントにできること:

- **権限はあなたと同じで、それを超えることはありません。** プロジェクトでチームがあなたに許可していることが、クライアントにできることです。ロールが変わったり、プロジェクトを離れたりすると、クライアントの次のリクエストからそれが適用されます。プロジェクトを離れるとクライアントも切断されます。クライアントの認可は削除され、プロジェクトに戻ったときはクライアントをもう一度接続します。
- **読み取り専用は文字どおり読み取り専用です。** 読み取り専用として認可されたクライアントは、`get_`、`list_`、`count_` のツールを使えます。作成、更新、削除、確認、解決を行うツールは、MCP サーバーとその背後の OneUptime API の両方で拒否されます。クライアントが求めた以上のアクセスを与えることはできません。
- **対象は一つのプロジェクトです。** 別のプロジェクトを使うには、クライアントを接続し直してそのプロジェクトを選びます。
- **MCP サーバー経由でしか使えません。** クライアントのアクセストークンは MCP エンドポイントでのみ受け付けられ、ほかでは使えません。OneUptime の REST API を直接呼び出すことはできません。
- **インスタンス管理者も特別扱いされません。** マスター管理者が接続したクライアントの権限は、その人のチームがプロジェクトで与えているものだけで、インスタンス全体へのアクセスではありません。

### 接続したクライアントを管理する

サインインで接続したクライアントはすべて、**プロジェクト設定 → AI → MCP サーバー** の **接続済みの MCP クライアント** に、接続した人、できること、最後に使われた日時とともに一覧表示されます。自分が接続したクライアントが表示され、プロジェクト所有者とプロジェクト管理者には全員のクライアントが表示されます。

クライアントをサインアウトさせるには **切断** をクリックします。すぐに動作しなくなります。

クライアントは使われている限り接続されたままです。30 日間使われなかったクライアントは、もう一度サインインする必要があります。

### クライアントを接続できる人を制御する

既定では、プロジェクトのメンバーなら誰でも MCP クライアントを接続できます。あるチームのメンバーに接続させないようにするには、チームの **権限** ページを開き、下部の **その他の設定** を開いて、**ブロック権限** に **Authorize MCP Client** 権限を追加します。それらのメンバーがすでに接続していたクライアントは、すぐに動作しなくなります。

プロジェクトでシングルサインオンが必須の場合は、クライアントを認可する前にブラウザーで SSO を使ってプロジェクトにサインインしてください。クライアントの接続は、その SSO サインインが有効な間だけ続きます。期限が切れたり、サインインに使った SSO プロバイダーが無効化または削除されたりした場合は、クライアントを接続し直します。

OneUptime Cloud では、MCP クライアントの接続は API キーと同じプラン(Growth 以上)で使えます。

Enterprise Edition では、接続したクライアントが行った変更はすべて、接続した人の名前とクライアント名とともに監査ログに記録されます。API キーで行った変更には、キーの名前が表示されます。

## API キーを取得する

スケジュールされたジョブや CI パイプラインのように、サインインする人がいない、人の監視なしで動くエージェントには API キーを使います。

:::steps
### キーを作成する

**プロジェクト設定 → 詳細 → API キー** に移動し、**API キーを作成** をクリックします。"MCP Server" のような名前を付けます。

### できることを選ぶ

**アクセス** で、読み取るだけのエージェントには **閲覧者** を、作成・更新・削除も行うエージェントには **プロジェクト管理者** を選びます([API キーの権限](#api-キーの権限) を参照)。

### キーをコピーする

**API キーを作成** をクリックします。OneUptime はキーを一度だけ **API キーをコピー** ダイアログに表示します。**完了** を押す前にコピーしてください。
:::

API キーは一つのプロジェクトに属します。MCP サーバーはキーからプロジェクトを特定するため、作成ツールに `projectId` 引数は不要です。

> [!WARNING]
> AI エージェントにマスターキーを渡さないでください。OneUptime のマスター API キーもこのヘッダーで受け付けられ、インスタンス全体の管理者アクセスを与えます。必ず、エージェントに必要な最小限の権限を持つプロジェクトの API キーを使ってください。`get_`、`list_`、`count_` のツールなら、読み取り専用のキーで十分です。

## API キーで接続する

キーは `x-api-key` ヘッダーで送ります。API キーを含むリクエストがサインインを求められることはありません。セルフホストのインスタンスでは、`oneuptime.com` の代わりに自分のドメインを使います。

:::tabs
@tab Claude Code
```bash
claude mcp add --transport http oneuptime https://oneuptime.com/mcp --header "x-api-key: your-api-key-here"
```
@tab Claude Desktop
これを `claude_desktop_config.json` に追加します。macOS では `~/Library/Application Support/Claude/`、Windows では `%APPDATA%\Claude\`、Linux では `~/.config/Claude/` にあります:
```json
{
  "mcpServers": {
    "oneuptime": {
      "transport": "streamable-http",
      "url": "https://oneuptime.com/mcp",
      "headers": {
        "x-api-key": "your-api-key-here"
      }
    }
  }
}
```
@tab VS Code
`"password": true` を付けた入力変数は、キーを平文で保存する代わりに、サーバーの起動時にキーを尋ねます:
```json
{
  "servers": {
    "oneuptime": {
      "type": "http",
      "url": "https://oneuptime.com/mcp",
      "headers": {
        "x-api-key": "${input:oneuptime-api-key}"
      }
    }
  },
  "inputs": [
    {
      "type": "promptString",
      "id": "oneuptime-api-key",
      "description": "OneUptime API Key",
      "password": true
    }
  ]
}
```
@tab Cursor
```json
{
  "mcpServers": {
    "oneuptime": {
      "url": "https://oneuptime.com/mcp",
      "headers": {
        "x-api-key": "your-api-key-here"
      }
    }
  }
}
```
@tab ChatGPT
```json
{
  "url": "https://oneuptime.com/mcp",
  "headers": {
    "x-api-key": "your-api-key-here"
  }
}
```
@tab Codex CLI
```bash
codex mcp add oneuptime --url https://oneuptime.com/mcp --header "x-api-key: your-api-key-here"
```
@tab Windsurf
```json
{
  "mcpServers": {
    "oneuptime": {
      "serverUrl": "https://oneuptime.com/mcp",
      "headers": {
        "x-api-key": "your-api-key-here"
      }
    }
  }
}
```
:::

## GitHub Copilot 付きの VS Code

VS Code 1.99 以降は、GitHub Copilot Chat で MCP サーバーをネイティブにサポートしています。

:::steps
### 必要なものを確認する

VS Code 1.99 以降、GitHub Copilot 拡張機能をインストールしてサインインし、GitHub Copilot Chat を有効にしておきます。

### MCP の設定を開く

`Ctrl+Shift+P`(macOS では `Cmd+Shift+P`)を押し、"MCP: Open User Configuration" と入力して Enter を押します。`mcp.json` ファイルが開くか、作成されます。一つのワークスペースだけで使う場合は、代わりにその中に `.vscode/mcp.json` を作成します。

### OneUptime を追加する

上の VS Code の設定を貼り付けます。サインイン用のキーなしの設定か、API キー付きの設定のどちらかです。

### サーバーを起動する

`Ctrl+Shift+P`(macOS では `Cmd+Shift+P`)を押し、"MCP: List Servers" と入力して、**oneuptime** を選んで起動します。VS Code は最初にサーバーを信頼するかを尋ね、次にサインインまたは API キーの入力を求めます。

### Copilot に質問する

エージェントモードで GitHub Copilot Chat を開き、たとえば「OneUptime にはどんなモニターがある?」「最近のインシデントを見せて」「https://example.com の新しいモニターを作成して」と質問します。
:::

## 認証

MCP サーバーの使い方は三つあります。

### 公開ツール(認証不要)

API キーもサインインもなしで、クライアントは公開ツールを使えます:

- **`oneuptime_help`**: OneUptime の MCP ツールについてのヘルプとガイダンス
- **`oneuptime_list_resources`**: リソースと、それぞれでできること
- **`oneuptime_describe_resource`**: リソースのフィールドと、それらで絞り込み、並べ替え、選択する方法
- **`search_docs`**: OneUptime の組み込みドキュメントを検索
- **`read_docs`**: ドキュメントページを完全な Markdown で取得
- **`get_public_status_page_overview`**: 公開ステータスページの概要
- **`get_public_status_page_incidents`**: 公開ステータスページのインシデント
- **`get_public_status_page_scheduled_maintenance`**: そのメンテナンスイベント
- **`get_public_status_page_announcements`**: そのお知らせ

公開ステータスページのツールは、ステータスページの ID(UUID)かドメイン名を受け取ります。これらだけを使うには、アドレスだけで、認証情報なしで接続します:

```json
{
  "mcpServers": {
    "oneuptime": {
      "transport": "streamable-http",
      "url": "https://oneuptime.com/mcp"
    }
  }
}
```

ステータスページのオーナーは、そのページの MCP アクセスをオフにできます。ステータスページのサイドメニューの **詳細** セクションで **共有とレポート** を開き、**MCP** タブを開いて **MCP サーバーを有効化** をオフにします。スイッチは切り替えた時点で保存されます。MCP アクセスは既定でオンです。オフの間、四つの `get_public_status_page_*` ツールはそのステータスページについてエラーを返します。ステータスページのウェブサイト、RSS フィード、公開 JSON API には影響がなく、サインインが必要なステータスページのツール(`get_status_page`、`list_status_pages` など)は、そのページのプロジェクトでは引き続き動作します。

### サインイン(OAuth 2.1)

それ以外のツールは、呼び出し元が誰かを知る必要があります。認証情報を送らずにそれらを呼び出したクライアントは、サーバーの保護リソースメタデータを指す `WWW-Authenticate` ヘッダー付きの `401 Unauthorized` を受け取ります。これが、MCP クライアントがあなたをサインインさせるきっかけとなる合図です。`initialize`、`tools/list`、公開ツールがそれを求めることはありません。

サーバーは [MCP の認可仕様](https://modelcontextprotocol.io/specification/latest/basic/authorization) を実装しています:

- **フロー**: PKCE(`S256` のみ)付きの OAuth 2.1 authorization code。アクセストークンは `Authorization: Bearer` として送られます。
- **検出**: 保護リソースメタデータ(RFC 9728)と認可サーバーメタデータ(RFC 8414)。発行者とリソースはどちらも `https://<host>/mcp` です。
- **クライアントの識別**: Client ID Metadata Document(クライアント ID はサーバーが取得する `https` の URL)、または動的クライアント登録(RFC 7591)。管理者がクライアントを登録する必要はありません。
- **スコープ**: `get_`、`list_`、`count_` のツールには `mcp:read`。`mcp:write` は何かを変更するすべてのツールを加え、`mcp:read` を含みます。読み取り専用のトークンで書き込みツールを呼び出すと、`error="insufficient_scope"` 付きの `403` が返ります。
- **トークンの有効期間**: アクセストークンは 1 時間有効です。リフレッシュトークンは 30 日間有効で、使うたびに置き換えられます。すでに置き換えられたリフレッシュトークンを使うと、接続は終了します。
- **リソースインジケーター**(RFC 8707): トークンは `https://<host>/mcp` に対して発行され、ほかでは受け付けられません。
- **失効**(RFC 7009): どちらかのトークンを失効させると、接続は終了します。

### API キー

人の監視なしで動くエージェントは、次のいずれかのヘッダーで OneUptime の API キーを送ります:

- `x-api-key`: OneUptime の API キー
- `Authorization`: API キーを含む bearer トークン(例: `Bearer your-api-key-here`)

`Bearer` スキームは大文字と小文字を区別しません。API キーを含むリクエストがサインインを求められることはありません。

OneUptime Cloud では、API キーはプロジェクトが **Growth** 以上のプランにある間だけ使えます。それより下のプランでは、キーが必要なツールはすべてプランを示すメッセージとともに `402` を返し、エージェントには再試行しないよう伝えられます。削除されるものはありません。プロジェクトが Growth に戻れば、何も接続し直さずにキーはそのまま再び使えます。サインインで接続したクライアントは人として動作するため、引き続き動作します([プランを下回ったときの API キーと SCIM](/docs/api-reference/api-reference#プラン未満の-api-キーと-scim))。

## 使用できるエンドポイント

| エンドポイント | メソッド | 説明 |
| --- | --- | --- |
| `/mcp` | POST | ツール呼び出しなどの操作のための JSON-RPC リクエスト |
| `/mcp` | GET | SSE の `Accept` ヘッダーがなければ、サーバーの短い JSON の説明。あれば `405`。ステートレスなサーバーは独立した SSE ストリームを提供しないためです(仕様に従うクライアントはそれなしで続行します) |
| `/mcp` | DELETE | 何もしません。サーバーはステートレスなので、終了するセッションがありません |
| `/mcp/health` | GET | ヘルスチェック |
| `/mcp/tools` | GET | ツールの一覧(通常の REST) |

サインインする MCP クライアントは、下の OAuth エンドポイントも使います。クライアントは自分で見つけるため、ここではクライアントを書く人やプロキシを設定する人のために一覧にしています。

| エンドポイント | メソッド | 説明 |
| --- | --- | --- |
| `/mcp/.well-known/oauth-protected-resource` | GET | 保護リソースメタデータ(RFC 9728)。`/.well-known/oauth-protected-resource/mcp` にもあります |
| `/.well-known/oauth-authorization-server/mcp` | GET | 認可サーバーメタデータ(RFC 8414)。`/mcp/.well-known/oauth-authorization-server` にもあります |
| `/mcp/oauth/authorize` | GET | 認可エンドポイント: クライアントがサインインのためにブラウザーを送る先 |
| `/mcp/oauth/token` | POST | トークンエンドポイント: 認可コードまたはリフレッシュトークンを交換します |
| `/mcp/oauth/register` | POST | 動的クライアント登録(RFC 7591) |
| `/mcp/oauth/revoke` | POST | トークンの失効(RFC 7009) |

サーバーが動いていることを確認し、ツールを一覧表示するには:

```bash
curl https://oneuptime.com/mcp/health
curl https://oneuptime.com/mcp/tools
```

## Tools not available yet

This server does not offer the following tools of OneUptime's MCP server yet. They are not listed, and a client that calls one by name is told that nothing was done and which issue tracks what the tool waits on.

- **Data Observability**: `get_data_table_lineage`, whose route is not served yet ([issue 14516](https://github.com/OneUptime/oneuptime/issues/14516))
- **Setting things up**: `apply_setup_health_fix`, `set_up_paging`, `add_to_on_call_policy`, `invite_people`, `set_how_to_reach_me`, `add_monitors_to_status_page`, `who_is_told`, whose Ask AI setup actions are not ported yet ([issue 15674](https://github.com/OneUptime/oneuptime/issues/15674))
- **Data Security**: `query_data_security_proposals`, `draft_data_security_rule`, `scrub_data_security_finding`, `judge_data_security_finding`, `change_data_security_issue`, `set_data_store_owners`, `save_data_security_rule`, `respond_on_data_store`, `fix_data_security_issue_with_ai`, `decide_data_security_proposal`, whose Ask AI Data Security actions are not ported yet ([issue 14516](https://github.com/OneUptime/oneuptime/issues/14516))
- **AI and automation**: `watch_pull_request_in_production`, `get_pull_request_production_verdict`, which wait for an outside pull request's production watch ([issue 14464](https://github.com/OneUptime/oneuptime/issues/14464))

Every other tool this page names works.

## インシデント対応のためのツール

各種レコードのツールのほかに、サーバーにはインシデントやアラートへの対応のために作られたツールがあります:

- **`acknowledge_incident`** / **`resolve_incident`**: ダッシュボードのボタンと同じように、インシデントをプロジェクトの Acknowledged または Resolved の状態にします
- **`acknowledge_alert`** / **`resolve_alert`**: アラートについて同じことを行います
- **`add_incident_note`**: `visibility: "internal"`(インシデントを閲覧できる人のみ、既定)または `visibility: "public"`(ステータスページに投稿)でインシデントにメモを追加します。Markdown に対応しています
- **`add_alert_note`**: アラートに内部メモを追加します

典型的な流れ: `list_incidents` → `acknowledge_incident` → `list_logs` で調査 → `add_incident_note`(公開) → `resolve_incident`。

**`oneuptime_whoami`** ツールは、認証情報が属するプロジェクト(その ID と名前)を返します。サインインしたクライアントの場合は、誰としてサインインしているか、変更を加えられるかどうかも示します。エージェントが状況を把握するための最初の呼び出しに適しており、作成ツールは `projectId` を認証情報から取るため、エージェントがプロジェクト ID を渡す必要はありません。

**`get_setup_health`** ツールはプロジェクト内の設定ミスや不足（オンコールポリシーのないモニター、未検証の通知方法、切断されたプローブ、モニターのないステータスページなど）を確認し、各検出項目の推奨修正方法を返します。変更は行いません。 It answers a client that signed in, as the Setup health page answers a member of the project, and refuses an API key.

**`oneuptime_call_read_tool`** ツールは、`oneuptime_list_resources` で見つけた任意のプロジェクト読み取り専用ツール（`list_security_events`、`get_runbook`、`get_data_table_lineage` など）を、デフォルトの `core` ツールセットに直接含まれていない場合でも実行します。`tool` と任意の `arguments` オブジェクトを渡します。何も変更せず書き込みツールは拒否します。`core` 外の書き込みツールを呼び出すには `?toolsets=all` または該当ドメインのツールセットで接続してください。

**`get_data_table_freshness`** ツールは、Data Observability が監視しているテーブルのデータをエージェントが使う前に、そのテーブルが新しいかどうかを伝えます。テーブル自身のリズムに対して新しいか遅れているか、最後に変更された時刻、未解決のアラート、そのテーブルに書き込む各パイプラインの最新の実行結果です。`table` には `schema.table`、テーブル名のみ、または ID を渡します。何も変更しません。

**`get_data_table_lineage`** ツールは、エージェントがテーブルを変更したりそのデータを信頼したりする前に、Data Observability が監視しているテーブルが何から作られ、そこから何が作られているかを伝えます。遅れている、削除された、未解決のアラートがある、またはパイプラインが最後の実行に失敗した上流と下流のテーブルを近い順に、それぞれ何ステップ離れているかとともに示し、続いて残りのテーブル、外部からソースを読み込むパイプライン、その上に作られた BI ダッシュボードを示します。各方向に 3 ステップ、`depth` で最大 5 ステップたどります。`table` は `get_data_table_freshness` と同じように渡します。何も変更しません。

**`oneuptime_move_in_list`** ツールは、ダッシュボードでドラッグするのと同じように、インシデントの重大度、インシデントの状態、モニターのステータスなど、順序のあるリストの行を別の行の位置へ移動します。間にある行は 1 つずつずれ、番号が変わった行をそれぞれ返します。`resource`（`Incident Severity` など）、行の `id`、そして位置を取る相手の行の ID である `placeOfId` を渡します。行の番号をその `update_` ツールで書き込むと、その行だけが置かれ、すでにその番号を持つ行の隣に並びます。

## Tools for investigating

These tools find out what happened in your project, from its telemetry, its infrastructure, its incidents and alerts, its monitors and SLOs, and the people who were paged. They change nothing, so a read-only connection can use them too:

- **`lookup_context`**: the project's services, its metric names and the attributes its telemetry carries, so the other tools are called with exact names
- **`search_logs`** / **`log_histogram`**: the log lines that match, and how many there are of each severity over time
- **`get_trace`** / **`query_traces`**: one trace's spans as a tree, and how long operations take and how often they fail
- **`query_metrics`**: a metric over time, as one number or as one series for each value of an attribute
- **`baseline_anomaly`**: whether a metric is normal for this hour of the week, judged by its earlier weeks
- **`top_exceptions`**: the open exceptions seen most, when each was first and last seen, and where in the code it happened
- **`get_profile_hotspots`** / **`compare_profiles`** / **`get_profile_function`**: where a profiled service spends its CPU time or memory, what took more of it after a change, and one function's part of it
- **`recent_changes`**: deploys, changes in connected cloud accounts, new exceptions, monitors that went down or up, and maintenance, in one list, the newest first
- **`get_change_details`**: one change from `recent_changes`, by its `changeId`: its service, version, commit and environment, and for a deploy whose commit is in a repository connected to OneUptime on GitHub, GitLab, Forgejo or Gitea that you can read, the commits it shipped since the service's previous deploy, with their pull or merge requests and the files they touched
- **`query_feature_flag_impact`**: whether a variant of a feature flag your telemetry names (OpenTelemetry `feature_flag.*`) did worse than the flag's baseline: its span error rate, p99 latency, exceptions per span and RUM sessions with an error, the regressions first
- **`find_code_for_exception`**: for an exception from `top_exceptions`, the repository connected to OneUptime its code is in and the files and lines its stack trace names, each with whether `read_code_file` opens it
- **`search_code`** / **`read_code_file`**: the file paths of a repository connected to OneUptime that match a part of their name, and a file's lines, numbered, on its main branch, another branch or a commit, with values that look like secrets or personal data hidden
- **`query_incidents`** / **`query_alerts`**: the open ones, or the latest, with their state, severity and owners; or one of them in full, by its ID
- **`search_incidents`** / **`search_alerts`**: past ones that say what happened, in any words, the closest first
- **`get_incident_timeline`** / **`get_alert_timeline`**: what was done about one of them, when and by whom: its state changes, notes and feed
- **`get_ai_investigation`**: what OneUptime AI's investigation of one of them found: the root cause analysis it posted to the timeline, how its latest runs went, or why none has run yet
- **`query_monitors`**: the monitors with their status, what is broken first, or one of them with its owners and when its status last changed
- **`query_slos`**: the SLOs with how they did at their last evaluation, or one of them with its rules and its error budget policy
- **`query_on_call_policies`** / **`get_on_call_status`** / **`query_on_call_pages`**: whom each on-call policy pages, who is on call now, and the pages that were sent and who acknowledged them. Who was notified is each person's own to read, so signed in you see whether you were, and an API key is refused `query_on_call_pages`
- **`query_runbooks`**: the runbooks, or one of them with what each step does and how its latest runs went
- **`query_rum_applications`** / **`query_rum_web_vitals`**: the applications people use and whether data comes from each, and how quickly the pages of one show, against the time before
- **`query_ai_insights`**: the early warnings OneUptime AI found in the telemetry (new or spiking exceptions, error-log spikes, slower traces, drifting metrics), the latest first, with how each was triaged; or one of them with its evidence
- **`list_ai_insights`**: the same insights as the closed-loop toolset lists them: by severity, type and verdict too, with the AI runs that triaged and fixed each and a link to each, or one of them with its evidence
- **`list_auto_remediation_suggestions`**: the fixes OneUptime AI proposed for the incidents and alerts you can see, the latest first: each with its runbook or command plan, why AI proposed it, whether it ran and whether the fix held. By incident, alert, status or verification
- **`list_code_tasks`**: what people and OneUptime asked AI to do in the code of the repositories you can read, the latest first, as **Code** lists it: each request's state, its latest reply, its pull request and the lines it changed. In one repository, by state, title or number, or the pull requests' production reviews
- **`get_ai_outcomes`**: what OneUptime AI's work came to over the last twelve weeks, as **AI** > **Results** shows it: the pages it kept from waking people, the fixes production verified, the root causes people confirmed, what it did for Data Security and the leaks caught before they merged, week by week. With `part` and `outcome`, the records one of those numbers counts
- **`query_telemetry_resources`** / **`query_resource_telemetry`**: the infrastructure the project watches (hosts, clusters, Docker and Podman hosts, virtualization and storage, databases, network devices, serverless functions, IoT fleets and cloud resources) and when each was last seen, and one resource's metrics, log volume or operations
- **`query_containers`**: the containers of a Docker or Podman host: those that stopped reporting first, then the ones that use the most CPU or memory, or restart most
- **`search_security_events`** / **`security_event_summary`**: what was done, by whom and to what, and how many events there were of each class and severity. These two name addresses and people, which every other tool's answer leaves out

A tool reads what the API key or the person signed in may read in the dashboard, and nothing more. Its answer leaves out secrets, and personal data but for the security events', and links to the dashboard page that shows the same. To list them all, connect with `?toolsets=sre`.

The **`confirm_or_dismiss_insight`** tool does what the **Confirm** and **Dismiss** buttons of an insight do: `verdict: "Confirmed"` says the finding was worth raising, and `verdict: "Dismissed"` says it was not and closes the insight. Confirming a dismissed insight opens it again. Your answers tell OneUptime which of its findings help. It changes the insight, so a read-only connection cannot use it; to list it, connect with `?toolsets=closed-loop`.

The **`start_code_task`** tool asks AI to work in a repository, as the request box in **Code** does: `message` says what to investigate or fix, and an `incidentId`, `alertId` or `aiInsightId` gives it what you are looking at. It is held to what asking in **Code** is held to: the project's plan, permission to edit the repository, AI switched on in the project, the repository's connection, an LLM provider, the day's limits and a Runner online. The task starts from the repository's main branch, or from `baseBranch`, and opens a pull request when it changes code; `list_code_tasks` shows how it goes. It starts work, so a read-only connection cannot use it; to list it, connect with `?toolsets=closed-loop`.

The **`trigger_runbook`** tool starts a run of a runbook, as **Run** on its page does: `runbookId` names it, an `incidentId`, `alertId` or `scheduledMaintenanceId` links the run to what it is about, and `inputs` gives its steps their values. It is held to what starting a run in the dashboard is held to: permission to run runbooks, a grant whose labels reach the runbook, an incident, alert or maintenance event you can read, and for a private incident or alert, its owners. It starts work, so a read-only connection cannot use it; to list it, connect with `?toolsets=closed-loop` or `?toolsets=workflows`.

The **`trigger_workflow`** tool runs a workflow, as **Run Workflow** in its Builder does: `workflowId` names it, `data` gives its trigger what to run with, `isDryRun` runs it without the steps that change things, and `failOnUnresolvedReferences` stops it on a `{{...}}` reference that resolves to nothing. A workflow whose trigger acts on a record takes the record by its number, such as `INC-8`, or by its ID. It is held to what running a workflow in the dashboard is held to: permission to run workflows, a grant whose labels reach the workflow, and the permissions the workflow runs with. A workflow that is off runs only when a person starts it, as a test run, so an API key cannot start one. It starts work, so a read-only connection cannot use it; to list it, connect with `?toolsets=closed-loop` or `?toolsets=workflows`.

## 設定のためのツール

サーバーには AI に質問の設定アクションもあり、それぞれ 1 回の呼び出しで済みます。レコードを 1 件ずつ作るのではなく、設定したいものを設定します。どれも、同じ回答に対して AI に質問とガイド付きセットアップが作るのと同じレコードを、同じチェックのうえで作成します。

- **`set_up_website_monitoring`**: アドレスの Web サイトまたは API のモニター。アドレスが応答しないかエラーを返すとインシデントを開きます。あなたが所有者になり、すでにモニターがチェックしているアドレスには 2 つ目を作りません
- **`set_up_service_monitor`**: テレメトリを送信するサービスに対して、テレメトリのガイド付きセットアップが推奨するモニターの 1 つ。失敗したリクエスト、遅いリクエスト、処理されなかった例外、エラーログの急増を監視します。チーム向けのアラートを開き、サービスにすでにあるモニターは 2 つ目を作りません
- **`set_up_paging`**: まだ誰も呼び出していないプロジェクトで、最初のオンコールポリシー。新しいインシデントやアラートのたびに、あなたと、あなたが指定した人やチームを呼び出します
- **`add_to_on_call_policy`**: プロジェクトにあるオンコールポリシーへのメンバーやチームの追加。いずれかのレベルに追加するか、誰も確認しないときに呼び出す新しいレベルとして追加します。そのレベルですでに呼び出されている人は二重に追加しません。まだ参加していない招待済みの人は、招待されたアドレスで追加し、参加後に呼び出します。プロジェクトへの招待がないアドレスは追加しません
- **`invite_people`**: メールでのプロジェクトへの招待。それぞれにあなたの名前で招待メールが届き、すでにプロジェクトにいるアドレスは再び招待しません。参加するまでは呼び出さず、`add_to_on_call_policy` でそれより前にアドレスでオンコールポリシーに追加できます
- **`set_how_to_reach_me`**: 呼び出しがあなたに届く方法。たとえば、すぐに SMS、5 分後に電話です。私への連絡方法の設定を置き換え、確認済みの方法だけを使います。管理者があなたのために追加した SMS または通話の番号は、確認する前からサーバーがその番号に呼び出しを送る場合、ここでは確認済みとして扱われます
- **`publish_status_page`**: 指定したモニターを表示する公開ステータスページ
- **`add_monitors_to_status_page`**: プロジェクトにあるステータスページへのモニターの追加
- **`who_is_told`**: モニターがダウンしたときに誰に知らせるか、また誰かに届かなくなる原因。何も変更しません

これらは OAuth でサインインしたあなたとして動作するため、プロジェクトの API キーでは何かを作成する 8 つを使えません。クライアントはそれぞれの前にあなたに確認し、その回答で何が作成されたかを伝えます。権限、アドレス、プランの空きなど足りないものは、何かを作成する前に伝えられます。

## データセキュリティのツール

サーバーには [AI に質問 のデータセキュリティ操作](/docs/data-security/integrations#ai-に質問) もあり、それぞれ 1 回の呼び出しで使えます。どれも同じチェックの後、データセキュリティのボタンと同じ変更を、あなたとして、あなたの権限で行います。

- **`query_data_security_proposals`**: OneUptime AI が提案し、人を待っているもの。リスクの高いものから順に並びます。`which: "data-types"` を指定すると、見つけたもののスキャンがまだ探していないデータタイプを返します。それぞれの名前、カテゴリー、機密度、証明方法、含まれるデータストアとフィールドで、値は含みません。何も変更しません
- **`draft_data_security_rule`**: 「EU の個人データは EU 内にとどめる」のような文章から作成したデータ所在地・所有者・ラベルのルールと、今日一致するデータストア。何も変更しません
- **`scrub_data_security_finding`**: テレメトリ内の検出事項に **スクラブ**
- **`judge_data_security_finding`**: **確認**、または理由を添えて **機密ではない**、類似する検出事項にも同じ判断
- **`change_data_security_issue`**: **再オープン**、**割り当て**、**リスクを受容**、または **問題ではない**
- **`set_data_store_owners`**: データストアの所有者の追加または削除
- **`save_data_security_rule`**: `draft_data_security_rule` が作成したルール
- **`respond_on_data_store`**: **パブリックアクセスをブロック** など、データストアのクラウド接続を通じた対応操作
- **`fix_data_security_issue_with_ai`**: **AI で修正**、誰かがレビューしてマージするプルリクエスト
- **`decide_data_security_proposal`**: 提案を **承認** または **非表示**

AI に質問 は、このうちいくつかの前に、何が変わるか、何が動作しなくなるか、何にコストがかかるかを示すカードで、すべてのモードで人に確認します。データストアへの対応、**機密ではない**、**リスクを受容**、**問題ではない**、データストアの所有者の変更、ルールの保存、提案の判断、何かが読んでいるスクラブ、そして重大な問題で誰かを呼び出すプロジェクトでの **確認** です。このサーバーはそのカードを表示できないため、これらを拒否し、理由と変更を行う OneUptime のページを示します。カードなしで実行されることはありません。

作成・更新・削除のツールにも、OAuth でサインインしたクライアントか API キーかを問わず、権限にかかわらず同じことが当てはまります。これらの変更のいずれかを行う書き込みは、同じ文言で拒否され、同じページが示されます。`update_data_security_issue` は `status` を `Accepted` や `Not an issue` に設定せず、`update_data_store_finding` は `isSuppressed` をオンにせず、重大な問題で誰かを呼び出すプロジェクトでは `isConfirmed` もオンにしません。`create_residency_rule` はルールを保存しません。また、OneUptime AI がそのルールにかかわらず先に人に確認する変更も行いません。対象は、`disabledDataTypeIds` でオフにしたデータタイプ、`scanExclusions` でデータストアのスキャンから除外した場所、そして誰の承認もなく脅威を封じ込める、またはデータストアに対応するセキュリティプレイブックのステップです。また、`update_label` は、`Production` や `env: prod` など本番を示すラベルの名前を本番を示さない名前に変えず、`delete_label` もそのようなラベルを削除しません。このようなラベルは、付いているクラウドリソースを時間外スケジュールや確認なしで実行する AI ルールから守り、拒否の際には変更を行う **プロジェクト設定 → 基本 → ラベル** が示されます。

それ以外の書き込みはこれまでどおり行われます。たとえば、問題の再オープン・割り当て・解決、検出事項を再び機密とすること、ルールの名前の変更やオフへの切り替え、データタイプを再びオンにすること、その他のラベルの名前の変更や削除です。`oneuptime_describe_resource` はリソースのどの書き込みが拒否されるかを示し、エージェントには、拒否された書き込みを再試行せず、別の方法でも行わないよう伝えられます。

それ以外は OAuth でサインインしたあなたとして動作します。プロジェクトの API キーはこれらを使えず、何も変更しない 2 つだけを使います。セルフホストのサーバーでは、`MCP_READ_ONLY=true` で何も変更しないツールだけが残り、`MCP_ALLOW_DESTRUCTIVE=false` ではデータストアの所有者の削除が拒否されます。削除すると所有者が消えるためです。

## テレメトリを照会する

ログ、メトリクス、トレース(スパン)、例外、モニターログなどのテレメトリは、読み取り専用の `list_` と `count_` のツールとして提供されます(`list_logs`、`list_metrics`、`list_spans`、`list_exception_instances`、`list_monitor_logs` と、それぞれの `count_` の対)。テレメトリは OpenTelemetry で届くため、作成ツールはありません。

テレメトリは必ず時間範囲を指定して照会します。クエリのフィールドには値か、演算子オブジェクトを指定します:

```json
{
  "query": {
    "time": { "_type": "GreaterThan", "value": "2026-07-04T00:00:00.000Z" }
  },
  "sort": { "time": "DESC" },
  "limit": 50
}
```

演算子は `EqualTo`、`NotEqual`、`IsNull`、`NotNull`、`EqualToOrNull`、`GreaterThan`、`LessThan`、`GreaterThanOrEqual`、`LessThanOrEqual`、`InBetween`、`Search`、`Includes` です。並べ替えの値は `"ASC"` か `"DESC"` です。

`list_` と `count_` のツールはどのフィールドでも受け付けるため、ツールの一覧はクライアントが一度に読み込める大きさに収まります。リソースのフィールド、それぞれの意味、使える演算子を知るには、エージェントがリソースかそのツールのひとつ(`Incident` や `list_incidents` など)を指定して `oneuptime_describe_resource` を呼び出します。

インシデント、モニター、その他あらゆる種類のレコードの、ほかの `list_` ツールは、API と同じように並べ替えます。フィールドには方向を指定するか、値のないレコードを末尾に置くには `{ "direction": "DESC", "nulls": "LAST" }` を指定します。1 件のレコードへのリレーションは、`{ "incidentSeverity": { "order": "ASC" } }` のように、それが指すレコードのフィールドで並べ替えます。`oneuptime_describe_resource` はそうしたリレーションそれぞれに `sort` の印を付け、並べ替えに使えるフィールドを `sortBy` の下に示します。

## フィールドの選択とページング

`get_` と `list_` のツールは、フィールド名の配列 `select` を任意で受け取ります。既定では、重いもの(JSON、非常に長いテキスト、HTML の列)を除くすべての読み取り可能なフィールドが返り、重いものは `select` で指定する必要があります。状態、ステータス、重大度は、ID と並んで名前も返ります。インシデントの `currentIncidentState` は `{"_id": ..., "name": "Resolved", "isResolvedState": true}` のように返り、`incidentSeverity` は `name` とともに返ります。アラートの状態と重大度も同じように返り、モニターの `currentMonitorStatus` には稼働中かオフラインかが含まれます。そのため、エージェントは `list_incidents` だけで、どのインシデントがまだ解決していないか、それぞれの重大度がどれくらいかを答えられます。

一覧ツールは `limit`(既定 10、最大 100)と `skip` でページングし、一覧の応答はそれぞれ何を返したかを正確に示します:

```json
{
  "returnedCount": 10,
  "totalCount": 42,
  "skip": 0,
  "limit": 10,
  "hasMore": true,
  "data": ["..."]
}
```

## 使用例

### 日々の質問

```text
"What's the current status of all my monitors?"
"Show me incidents from the last 24 hours"
"List the teams in this project"
"Show me our on-call policies"
```

### モニターとインシデント

```text
"Create a new website monitor for https://example.com that checks every 5 minutes"
"Set up an API monitor for https://api.example.com/health with a 30-second timeout"
"Disable the monitor for staging.example.com while we're doing maintenance"
"Create a high-priority incident for the database outage affecting user authentication"
"Add a note to incident #123 saying 'Database connection restored, monitoring for stability'"
"Mark incident #456 as resolved"
```

### ステータスページ

```text
"Update our status page to show 'Investigating Payment Issues' for the payment service"
"Create a status page announcement about scheduled maintenance this weekend"
```

### 公開ステータスページへの問い合わせ(API キー不要)

これらは認証情報なしで、公開ステータスページのツールだけで動作します:

```text
"What's the current status of status.example.com?"
"Show me recent incidents from the OneUptime status page"
"Are there any maintenance events on status.acme.com?"
"Get the latest announcements from my public status page with ID abc123-..."
```

### 複数のステップを一度に

```text
"Create a scheduled maintenance window for Saturday 2-4 AM, disable all monitors for api.example.com during that time, and update the status page"
"Show me all monitors that have been down in the last hour, create incidents for any that don't already have one"
```

## API キーの権限

| エージェントがすること | **アクセス** で選ぶもの |
| --- | --- |
| 読み取るだけ | **閲覧者**、またはキーのページで読み取り権限を追加 |
| 作成・更新・削除も行う | **プロジェクト管理者**、またはキーのページでプロジェクト管理者のロールを追加 |

各キーには必要最小限の権限を与え、キーを定期的にローテーションし、環境ごとに別のキーを使い、各キーが何をしているかを OneUptime で確認してください。

## セルフホストでの設定

セルフホストのインスタンスでは、サインインは設定なしで動作します。これを変える設定は二つあります:

| 環境変数 | Helm の値 | 動作 |
| --- | --- | --- |
| `DISABLE_MCP_OAUTH` | `mcpOAuth.disabled` | `true` にするとサインインをオフにします。OAuth エンドポイントは提供されなくなり、MCP サーバーは API キーだけを受け付けます。削除されるものはなく、元に戻すと接続済みのクライアントは再び動作します。 |
| `DISABLE_MCP_OAUTH_CLIENT_ID_METADATA_DOCUMENTS` | `mcpOAuth.disableClientIdMetadataDocuments` | インターネットに到達できないインスタンスでは `true` にします。クライアントは OneUptime が取得する URL で自分を識別できますが、この設定ではクライアントが代わりにインスタンスに直接登録するため、外向きのリクエストは不要です。 |

OneUptime の前に独自のリバースプロキシを置いている場合は、`/mcp` と一緒に `/.well-known/oauth-protected-resource` と `/.well-known/oauth-authorization-server`(とその配下すべて)を OneUptime に転送してください。同梱の ingress はすでにそうしています。

サーバーはすべての OAuth の URL を `HOST` と `HTTP_PROTOCOL` の設定から組み立てるため、これらは利用者がインスタンスにアクセスするアドレスと一致している必要があります。

## トラブルシューティング

### サインインの問題

- **クライアントがサインインを求めてこない**: クライアントが MCP の認可に対応していないか、優先される API キーのヘッダーが設定されている可能性があります。代わりにサインインするには、そのヘッダーを削除してください。
- **認可ページで自分のプロジェクトがグレー表示になっている**: プロジェクト名の横に理由が表示されます。プロジェクトのプランに MCP クライアントの接続が含まれていない、プロジェクトで SSO が必須なのにこのブラウザーで SSO サインインしていない、またはあなたのチームがクライアントの接続をブロックされている、のいずれかです。
- **ツールが "read-only" として拒否される**: クライアントが読み取り専用として認可されています。接続し直して **読み取りと書き込み** を選んでください。
- **クライアントが動かなくなった**: 切断された、30 日間使われなかった、プロジェクトから削除された、またはプロジェクトの SSO サインインの期限が切れたかプロバイダーが無効化された、のいずれかです。接続し直してください。
- **セルフホスト - クライアントが認可サーバーを見つけられないと言う**: `HOST` と `HTTP_PROTOCOL` が公開アドレスと一致していること、プロキシが `/.well-known/oauth-*` のパスを転送していることを確認してください。

### 権限のエラー

API キー、またはサインインしたクライアントの場合はあなた自身のアカウントに、適切な権限が必要です。レコードの一覧には読み取り権限、作成と更新には書き込み権限、削除には削除権限が必要です。

### 接続の問題

OneUptime のアドレスが正しく到達可能か、API キーが有効か、ヘルスエンドポイントが応答するかを確認してください([使用できるエンドポイント](#使用できるエンドポイント) を参照)。

### 無効な API キー

- OneUptime の設定で API キーを確認します。余分な空白や文字がないようにしてください
- キーの有効期限が切れていないことを確認します
- OneUptime Cloud で、API キーには Growth プランが必要だという `402` が返る場合は、プロジェクトがそのプランを下回っています。**プロジェクト設定 → 請求と請求書 → 請求** でプロジェクトをアップグレードすれば、同じキーが再び使えます

### セッションのエラー

MCP サーバーはステートレスで、セッション ID の発行も追跡もしないため、どのリクエストもどのレプリカに対しても動作します。古いバージョンのサーバーから受け取った `mcp-session-id` ヘッダーを送るクライアントは、それを省略してかまいません。無視されます。サーバーがセッション ID を返すことを前提にした古いクライアント設定は更新してください。

## 使用できるリソース

| 分野 | 作成・取得・一覧・更新・削除・件数のツールがあるレコード |
| --- | --- |
| 監視 | Monitor, Monitor Status, Monitor Status Event |
| インシデント | Incident, Incident State, Incident Severity, Incident State Timeline, Incident Public Note, Incident Internal Note, Incident Alert, Postmortem Action Item, Postmortem Comment, Postmortem Status, Postmortem Version |
| アラート | Alert, Alert State, Alert Severity, Alert State Timeline, Alert Internal Note |
| ステータスページ | Status Page, Status Page Announcement |
| 定期メンテナンス | Maintenance Event, Scheduled Maintenance State, Scheduled Maintenance State Timeline |
| チームとオンコール | Team, On-Call Policy, On-Call Schedule |
| ラベル | Label |
| サービス・SLO・ホスト | Service, Service Level Objective, Host |
| ワークフローとランブック | Workflow, Runbook |
| セキュリティ | Security Case, Security Case Evidence, Security Case Note, Security Case Priority, Security Case Status, Security Case Task, Security Detection, Security Playbook |
| データセキュリティ | Data Store, Data Store Finding, Data Store Access Entry, Data Security Identity, Data Flow, Data Security Issue, Data Security Scan, Data Security Setting, Check Setting, Compliance Setting, Custom Data Type, Residency Rule |
| データオブザーバビリティ | Data Asset, Data Check, Data Observability Setting, Data Pipeline, Data Product, Data Reconciliation, BI Tool, BI Dashboard, Warehouse Job |
| クラウド | Cloud Budget, Cloud Cost Group, Cloud Cost Line Item, Cloud Cost Report, Cloud Cost View, Required Tag |

| 分野 | 一覧と件数のツールだけがあるテレメトリ |
| --- | --- |
| オブザーバビリティ | Log, Metric, Span, Exception Instance, Monitor Log |
| セキュリティ | Security Event, Threat Intel Indicator |
| 変更とコスト | Change Event, Kubernetes Cost Allocation |

ツールの名前はスネークケースです: `create_incident`、`get_incident`、`list_incidents`、`update_incident`、`delete_incident`、`count_incidents`。テレメトリなら `list_logs` や `count_spans` です。`create_incident` と `create_alert` は `ownerUsers` と `ownerTeams` も受け取ります。最初からレコードを所有するユーザーとチームの ID で、彼らには作成されたことが知らされます。

## 次のステップ

:::cards
- [AI に質問](/docs/ai/ask-ai): OneUptime の中でプロジェクトについて質問します。
- [OneUptime API リファレンス](/docs/api-reference/api-reference): すべてのツールの背後にある REST API です。
- [権限](/docs/permissions/index): ロール、チーム、API キーにできることです。
:::
