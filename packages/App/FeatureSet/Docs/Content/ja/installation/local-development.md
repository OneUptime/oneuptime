# ローカル開発

OneUptime をソースコードから自分のコンピューターで実行し、開発に取り組みます。開発スタックは、チェックアウトしたコードからすべてのサービスをビルドします。変更を確認するには、その変更が属するサービスのイメージをもう一度ビルドします。

リリース済みのバージョンを実行する場合は、[Docker Compose](/docs/installation/docker-compose) を使用してください。

## 開発スタックの仕組み

`npm run dev` はチェックアウトを準備してから、`Scripts/Dev/docker-compose.dev.yml` で定義されたスタックを起動します。

```mermaid title="npm run dev の処理"
flowchart TB
    Dev["npm run dev"] --> Mode["config.env を開発モードに切り替え"]
    Mode --> Prep["ツールと Dockerfile を準備"]
    Prep --> Build["足りないイメージをビルド"]
    Build --> Run["コンテナーを起動"]
    Src["あなたのソースコード"] -.->|"コピー先"| Build
    Run --> Change["変更したら、そのイメージを再ビルド"]
```

| 段階 | 処理内容 |
| --- | --- |
| 開発モードへの切り替え | `config.env` に `ENVIRONMENT=development` を設定します。 |
| 準備 | sudo パスワードを尋ね、不足しているツール (Git、curl、Node.js、Docker、gomplate、ts-node) をインストールし、現在のブランチで `git pull` を実行し、`config.example.env` の新しい設定を `config.env` に追加して、すべての `Dockerfile.tpl` から `Dockerfile` を生成します。 |
| ビルド | まだイメージのないサービスごとに、ソースからイメージをビルドします。最初のビルドには時間がかかります。 |
| 実行 | コンテナーを起動します。それぞれのコンテナーは、イメージのビルドに使われたコードを実行します。 |
| 変更したあと | 自動でリロードされるものはありません。[コードに取り組む](#コードに取り組む) の説明に従って、変更したサービスのイメージをもう一度ビルドします。 |

リポジトリに `ee/` フォルダーがある場合、App はそこから Enterprise Edition を読み込みます。代わりに Community Edition を実行するには、`config.env` に `ONEUPTIME_EDITION=community` を設定します。

## 始める前に

| 必要なもの | 補足 |
| --- | --- |
| **Docker** | macOS と Windows では Docker Desktop、Linux では Docker Compose v2 プラグイン付きの Docker Engine。 |
| **Node.js 26 以降と npm** | リポジトリの `package.json` が求めるバージョンで、CI でも使われています。 |
| **Git** | リポジトリのクローンに使います。 |
| **sudo 権限** | `npm run dev` は何かをインストールする前にパスワードを尋ねます。 |
| **空いているポート 80 と 443** | スタックは `http://localhost` (ポート 80) で OneUptime を提供し、ポート 443 で HTTPS を提供します。 |

## 開発スタックを起動する

:::steps
### リポジトリをクローンする

```bash
git clone https://github.com/OneUptime/oneuptime.git
cd oneuptime
```

### config.env を作成する

```bash
cp config.example.env config.env
```

サンプルの値は開発用にそのまま使えます。変更してもかまいませんが、必須ではありません。

### スタックを起動する

```bash
npm run dev
```

sudo パスワードを尋ねたあと、イメージをビルドしてコンテナーをバックグラウンドで起動します。App の起動は `docker logs -f oneuptime-app-1` で確認できます。

### OneUptime を開く

App が起動時にログに書き出すサインアップリンク（`Create the admin account at` で始まる行にあります）を開いてサインアップします。最初のアカウントを作成できるのは、`config.env` のセットアップトークンを含むリンクだけです。最初のアカウントがマスター管理者になり、`http://localhost/admin` で Admin Dashboard を開けます。
:::

## コードに取り組む

コンテナーは、イメージのビルドに使われたコードを実行するため、ファイルを保存しただけではまだ何も変わりません。変更が属するイメージをもう一度ビルドし、そのコンテナーを起動し直します:

| 変更したもの | 場所 | コマンド |
| --- | --- | --- |
| サーバー | `rust/`, `ee/Rust/` | `npm run build --services=app && npm run dev --services=app` |
| ダッシュボードやステータスページ | `packages/App/FeatureSet/`, `packages/Common/` | `npm run build --services=app && npm run dev --services=app` |
| このドキュメント | `packages/App/FeatureSet/Docs/Content/` | `npm run build --services=app && npm run dev --services=app` |
| ホームページ | `packages/Home/` | `npm run build --services=home && npm run dev --services=home` |

ほかのサービスは、`probe-1` のように、`Scripts/Dev/docker-compose.dev.yml` にある名前で指定します。保存するだけで変更を取り込むのは `test-server` だけです。そのソースコードはコンテナーにマウントされています。

プルリクエストを作成する前に、コンテナーの外、つまり自分のコンピューター上で変更を確認します。そのための依存関係は一度だけインストールします。リポジトリのルートで `npm install` を実行し (ESLint 用)、次に `npm run install-modules` を実行します。これはすべてのパッケージの `node_modules` を削除して再インストールするため、時間がかかります。

:::steps
### 変更した部分をコンパイルする

変更したパッケージごとにコンパイラーを実行します。たとえば App の場合:

```bash
cd packages/App
npm run compile
```

### 自分のファイルだけを lint する

リポジトリのルートから、ブランチで変更したファイルを lint し、ESLint で直せるものを直します。

```bash
npm run fix-lint:changed
```

`origin/main` と異なるファイルを、コミット済みかどうかにかかわらずすべて取り出し、ファイルが属する TypeScript プロジェクトごとに ESLint を実行します。複数のパッケージのファイルに一度に `npx eslint` を実行すると、メモリが足りなくなります。ほかのファイルを同じ方法で lint するには、`--` の後に指定します。

```bash
node Scripts/Lint/LintByProject.js --fix -- packages/App/path/to/File.ts
```

`npm run lint` と `npm run fix-lint` は使わないでください。リポジトリ全体を lint します。

### 変更に関係するテストを実行する

パッケージのディレクトリで、スイート全体ではなく関係するテストファイルを実行します。

```bash
cd packages/App
npx jest Tests/path/to/YourChange.test.ts
```
:::

### Rust サーバーをビルドする

サーバーは Rust で書かれています。クレートは `rust/` に、Enterprise Edition のクレートは `ee/Rust/` にあります。開発スタックは、チェックアウトしたコードから Linux コンテナー (`rust/Dockerfile.app`) の中でサーバーをビルドします。macOS でも同じです。

コンテナーの外で `cargo` を使ってビルドするには、Linux を使ってください。Debian または Ubuntu では、`build-essential`、`pkg-config`、`libssl-dev` をインストールし、rustup で Rust をインストールします。rustup はバージョンを `rust/rust-toolchain.toml` から読み取ります。macOS では、Linux の VM または Linux コンテナーで `cargo` を実行してください。macOS でのネイティブな `cargo build` はまだ動作しません ([#14564](https://github.com/OneUptime/oneuptime/issues/14564))。

```bash
cd rust
cargo build -p oneuptime
```

### データベースのマイグレーション

リポジトリの [Database migrations](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/Docs/migrations/README.md) に、マイグレーションの書き方と、ひとつ前のリリースが動き続けるために必要なことがあります。要点は次のとおりです:

| データベース | マイグレーションの追加方法 |
| --- | --- |
| PostgreSQL | `rust/` で `cargo run --bin oneuptime -- generate schema-unpack` を実行し、書き出されたスキーマを変更します。`generate schema-pack` で取り込み直し、次に `generate all` を、どちらも同じ方法で実行します。ステートメントを `rust/crates/ou-db-pg/migrations/<timestamp>-<Name>.sql` に書き、そのファイルを `rust/crates/ou-db-pg/src/release.rs` の `rust_schema_migrations()` に登録します。登録するまで実行されません。 |
| ClickHouse | 既存のものにならい、`rust/crates/ou-db-ch/src/schema.rs` の `BUILTIN_CLICKHOUSE_MIGRATIONS` に項目を追加します。 |

## リファレンス

### コマンド

これらはリポジトリのルートで実行します。

| 目的 | コマンド |
| --- | --- |
| スタックを起動する、または `config.env` の変更を反映する | `npm run dev` |
| `app` など、1 つのサービスの変更を確認する | `npm run build --services=app && npm run dev --services=app` |
| 依存関係を変更したあとにすべてのイメージを再ビルドする | `npm run build` のあと `npm run dev` |
| イメージを一から再ビルドする | `npm run force-build-dev` のあと `npm run dev` |
| 実行中のコンテナーを一覧表示する | `docker ps` |
| 1 つのサービスのログを追う | `docker logs -f oneuptime-app-1` |
| スタックを停止してコンテナーを削除する | `npm run down` |

`npm run down` はデータを残します。PostgreSQL と ClickHouse のボリュームは削除されません。

### ポート

開発スタックはデータストアを公開するため、自分のツールで接続できます。パスワードは `config.env` にあります。

| サービス | アドレス | サインイン情報 |
| --- | --- | --- |
| OneUptime | `http://localhost` | 作成したアカウント |
| PostgreSQL | `localhost:5400` | ユーザー `postgres`、データベース `oneuptimedb`、パスワード `DATABASE_PASSWORD` |
| ClickHouse | `localhost:8189` (HTTP)、`localhost:9034` (ネイティブ) | ユーザー `default`、データベース `oneuptime`、パスワード `CLICKHOUSE_PASSWORD` |
| Valkey | `localhost:6310` | パスワード `VALKEY_PASSWORD` |

## トラブルシューティング

:::details npm run dev が git pull で止まる
`npm run dev` はビルドの前に現在のブランチで `git pull` を実行します。アップストリームのないブランチや、pull によってコミットしていない変更が上書きされる場合、Git は実行を拒否します。ブランチのアップストリームを設定する (たとえば `git push -u origin <branch>` でプッシュする) か、作業をコミットしてから、もう一度 `npm run dev` を実行してください。
:::

:::details npm run dev がツールのインストール中に止まる
そのツール (たとえば gomplate や ts-node) を自分でインストールし、もう一度 `npm run dev` を実行してください。インストール済みのツールはすべてスキップされます。
:::

:::details 依存関係を変更したあとにサービスが失敗する
イメージにはまだ古い依存関係が入っています。`npm run build` で再ビルドしてから、`npm run dev` でスタックを再起動してください。それでも解決しない場合は、`npm run force-build-dev` で一から再ビルドします。
:::

:::details ポート 80 または 443 がすでに使われている
コンピューター上の別のプログラム (多くはローカルの Web サーバー) がそのポートを使っています。そのプログラムを停止してから、もう一度 `npm run dev` を実行してください。
:::

## 次のステップ

:::cards
- [セルフホストのアーキテクチャ](/docs/self-hosted/architecture): 起動したサービスがどのように連携するか。
- [Docker Compose](/docs/installation/docker-compose): リリース済みのバージョンをサーバーで実行します。
- [API リファレンス](/docs/api-reference/api-reference): ローカルインスタンスの API を呼び出します。
:::
