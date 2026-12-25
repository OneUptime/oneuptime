# 本機開發

在您自己的電腦上從原始碼執行 OneUptime，以便開發它。開發環境會用您簽出的程式碼建置每個服務。要看到變更的效果，請重新建置該變更所屬服務的映像。

若要執行已發布的版本，請使用 [Docker Compose](/docs/installation/docker-compose)。

## 開發環境的運作方式

`npm run dev` 會先準備您簽出的程式碼，然後啟動 `Scripts/Dev/docker-compose.dev.yml` 中定義的服務堆疊：

```mermaid title="npm run dev 做了什麼"
flowchart TB
    Dev["npm run dev"] --> Mode["把 config.env 切換為開發模式"]
    Mode --> Prep["準備工具和 Dockerfile"]
    Prep --> Build["建置缺少的映像"]
    Build --> Run["啟動容器"]
    Src["您的原始碼"] -.->|"複製到"| Build
    Run --> Change["變更後重新建置對應的映像"]
```

| 階段 | 發生了什麼 |
| --- | --- |
| 切換到開發模式 | 在 `config.env` 中設定 `ENVIRONMENT=development`。 |
| 準備 | 詢問您的 sudo 密碼，安裝缺少的工具（Git、curl、Node.js、Docker、gomplate、ts-node），在目前的分支上執行 `git pull`，把 `config.example.env` 中的新設定加入 `config.env`，並把每個 `Dockerfile.tpl` 轉換成 `Dockerfile`。 |
| 建置 | 從原始碼為每個還沒有映像的服務建置映像。第一次建置需要一些時間。 |
| 執行 | 啟動容器。每個容器執行建置其映像時所用的程式碼。 |
| 變更之後 | 不會自動重新載入任何內容：請依照 [修改程式碼](#修改程式碼) 的說明，重新建置您變更的服務的映像。 |

如果存放庫中有 `ee/` 資料夾，App 會從中載入 Enterprise Edition。在 `config.env` 中設定 `ONEUPTIME_EDITION=community` 即可改為執行 Community Edition。

## 開始之前

| 您需要 | 說明 |
| --- | --- |
| **Docker** | macOS 和 Windows 上使用 Docker Desktop，Linux 上使用附 Docker Compose v2 外掛的 Docker Engine。 |
| **Node.js 26 或更新版本，以及 npm** | 存放庫的 `package.json` 要求的版本，也是 CI 使用的版本。 |
| **Git** | 用來複製存放庫。 |
| **sudo 權限** | `npm run dev` 在安裝任何東西之前都會詢問您的密碼。 |
| **連接埠 80 和 443 未被占用** | 服務堆疊在 `http://localhost`（連接埠 80）上提供 OneUptime，並在連接埠 443 上提供 HTTPS。 |

## 啟動開發環境

:::steps
### 複製存放庫

```bash
git clone https://github.com/OneUptime/oneuptime.git
cd oneuptime
```

### 建立 config.env

```bash
cp config.example.env config.env
```

範例值可以直接用於開發。您可以修改它們，但並非必要。

### 啟動服務堆疊

```bash
npm run dev
```

它會詢問您的 sudo 密碼，接著建置映像並在背景啟動容器。用 `docker logs -f oneuptime-app-1` 查看 App 的啟動過程。

### 開啟 OneUptime

開啟 App 啟動時寫入其日誌的註冊連結（位於以 `Create the admin account at` 開頭的那一行），然後註冊。只有帶有 `config.env` 中設定權杖的連結才能建立第一個帳號。第一個帳號會成為主管理員，可以在 `http://localhost/admin` 開啟 Admin Dashboard。
:::

## 修改程式碼

容器執行的是建置其映像時所用的程式碼，因此儲存檔案本身還不會改變任何東西。請重新建置您的變更所屬的映像，並重新啟動它的容器：

| 您變更了 | 位置 | 指令 |
| --- | --- | --- |
| 伺服器 | `rust/`, `ee/Rust/` | `npm run build --services=app && npm run dev --services=app` |
| 儀表板或狀態頁面 | `packages/App/FeatureSet/`, `packages/Common/` | `npm run build --services=app && npm run dev --services=app` |
| 本文件 | `packages/App/FeatureSet/Docs/Content/` | `npm run build --services=app && npm run dev --services=app` |
| 首頁 | `packages/Home/` | `npm run build --services=home && npm run dev --services=home` |

其他服務請使用 `Scripts/Dev/docker-compose.dev.yml` 中的名稱，例如 `probe-1`。只有 `test-server` 會在您儲存時接收變更：它的原始碼掛載在它的容器中。

在開啟提取要求之前，請在您的電腦上、容器之外檢查您的變更。為此只需安裝一次相依套件：在存放庫根目錄執行 `npm install`（用於 ESLint），然後執行 `npm run install-modules`，它會刪除並重新安裝每個套件的 `node_modules`，需要一些時間。

:::steps
### 編譯您修改的部分

在您修改過的每個套件中執行編譯器，例如 App：

```bash
cd packages/App
npm run compile
```

### 只對您的檔案執行 lint

在存放庫根目錄對您的分支修改過的檔案執行 lint，並修正 ESLint 能修正的問題：

```bash
npm run fix-lint:changed
```

它會取出與 `origin/main` 不同的每個檔案，無論是否已提交，並依這些檔案所屬的 TypeScript 專案分別執行一次 ESLint：對多個套件的檔案只執行一次 `npx eslint` 會耗盡記憶體。要以同樣的方式對其他檔案執行 lint，請在 `--` 之後列出它們：

```bash
node Scripts/Lint/LintByProject.js --fix -- packages/App/path/to/File.ts
```

不要使用 `npm run lint` 和 `npm run fix-lint`：它們會對整個存放庫執行 lint。

### 執行涵蓋您變更的測試

在套件目錄中，只執行相關的測試檔案，而不是整個測試套件：

```bash
cd packages/App
npx jest Tests/path/to/YourChange.test.ts
```
:::

### 建置 Rust 伺服器

伺服器以 Rust 撰寫：它的 crate 位於 `rust/`，Enterprise Edition 的 crate 位於 `ee/Rust/`。開發環境會在 Linux 容器（`rust/Dockerfile.app`）中用您簽出的程式碼建置它，在 macOS 上也一樣。

若要在容器之外用 `cargo` 建置它，請使用 Linux。在 Debian 或 Ubuntu 上，安裝 `build-essential`、`pkg-config` 和 `libssl-dev`，並用 rustup 安裝 Rust，rustup 會從 `rust/rust-toolchain.toml` 讀取版本。在 macOS 上，請在 Linux 虛擬機器或 Linux 容器中執行 `cargo`：在 macOS 上原生執行 `cargo build` 目前還無法運作（[#14564](https://github.com/OneUptime/oneuptime/issues/14564)）。

```bash
cd rust
cargo build -p oneuptime
```

### 資料庫遷移

存放庫中的 [Database migrations](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/Docs/migrations/README.md) 說明如何撰寫遷移，以及前一個版本需要什麼才能繼續運作。簡而言之：

| 資料庫 | 如何新增遷移 |
| --- | --- |
| PostgreSQL | 在 `rust/` 中執行 `cargo run --bin oneuptime -- generate schema-unpack`，並變更它寫出的結構描述。用 `generate schema-pack` 把它收回，然後執行 `generate all`，兩者的執行方式相同。把陳述式寫入 `rust/crates/ou-db-pg/migrations/<timestamp>-<Name>.sql`，並在 `rust/crates/ou-db-pg/src/release.rs` 的 `rust_schema_migrations()` 中列出該檔案：在列入那裡之前，它不會執行。 |
| ClickHouse | 參照既有的項目，在 `rust/crates/ou-db-ch/src/schema.rs` 的 `BUILTIN_CLICKHOUSE_MIGRATIONS` 中新增一個項目。 |

## 參考

### 命令

在存放庫根目錄執行這些命令。

| 工作 | 命令 |
| --- | --- |
| 啟動服務堆疊，或套用對 `config.env` 的變更 | `npm run dev` |
| 查看對單一服務（例如 `app`）的變更 | `npm run build --services=app && npm run dev --services=app` |
| 相依套件變更後重新建置所有映像 | `npm run build`，然後 `npm run dev` |
| 從頭重新建置映像 | `npm run force-build-dev`，然後 `npm run dev` |
| 列出執行中的容器 | `docker ps` |
| 追蹤某個服務的日誌 | `docker logs -f oneuptime-app-1` |
| 停止服務堆疊並移除其容器 | `npm run down` |

`npm run down` 會保留您的資料：PostgreSQL 和 ClickHouse 的磁碟區不會被刪除。

### 連接埠

開發環境會公開資料儲存，方便您用自己的工具連線。密碼在 `config.env` 中。

| 服務 | 位址 | 登入方式 |
| --- | --- | --- |
| OneUptime | `http://localhost` | 您建立的帳號 |
| PostgreSQL | `localhost:5400` | 使用者 `postgres`，資料庫 `oneuptimedb`，密碼 `DATABASE_PASSWORD` |
| ClickHouse | `localhost:8189`（HTTP），`localhost:9034`（原生） | 使用者 `default`，資料庫 `oneuptime`，密碼 `CLICKHOUSE_PASSWORD` |
| Valkey | `localhost:6310` | 密碼 `VALKEY_PASSWORD` |

## 疑難排解

:::details npm run dev 停在 git pull
`npm run dev` 在建置之前會在目前的分支上執行 `git pull`。如果分支沒有上游，或 pull 會覆寫您尚未提交的變更，Git 會拒絕執行。請為分支設定上游（例如用 `git push -u origin <branch>` 推送它），或提交您的工作，然後再次執行 `npm run dev`。
:::

:::details npm run dev 在安裝工具時停止
請自行安裝該工具，例如 gomplate 或 ts-node，然後再次執行 `npm run dev`：它會略過所有已安裝的工具。
:::

:::details 變更相依套件後某個服務失敗
映像中仍然是舊的相依套件。用 `npm run build` 重新建置映像，然後用 `npm run dev` 再次啟動服務堆疊。如果還是不行，就用 `npm run force-build-dev` 從頭重新建置。
:::

:::details 連接埠 80 或 443 已被占用
您電腦上的另一個程式（通常是本機 Web 伺服器）占用了該連接埠。停止它，然後再次執行 `npm run dev`。
:::

## 後續步驟

:::cards
- [自行託管架構](/docs/self-hosted/architecture): 您剛啟動的服務如何協同運作。
- [Docker Compose](/docs/installation/docker-compose): 在伺服器上執行已發布的版本。
- [API 參考](/docs/api-reference/api-reference): 呼叫您本機執行個體的 API。
:::
