# 로컬 개발

소스 코드로 OneUptime을 자신의 컴퓨터에서 실행해 개발 작업을 합니다. 개발 스택은 체크아웃한 코드로 모든 서비스를 빌드합니다. 변경 사항을 보려면 그것이 속한 서비스의 이미지를 다시 빌드하세요.

릴리스된 버전을 실행하려면 [Docker Compose](/docs/installation/docker-compose)를 사용하세요.

## 개발 스택의 작동 방식

`npm run dev`는 체크아웃을 준비한 다음 `Scripts/Dev/docker-compose.dev.yml`에 정의된 스택을 시작합니다.

```mermaid title="npm run dev가 하는 일"
flowchart TB
    Dev["npm run dev"] --> Mode["config.env를 개발 모드로 전환"]
    Mode --> Prep["도구와 Dockerfile 준비"]
    Prep --> Build["없는 이미지 빌드"]
    Build --> Run["컨테이너 시작"]
    Src["내 소스 코드"] -.->|"복사 대상"| Build
    Run --> Change["변경 후 해당 이미지 다시 빌드"]
```

| 단계 | 하는 일 |
| --- | --- |
| 개발 모드로 전환 | `config.env`에 `ENVIRONMENT=development`를 설정합니다. |
| 준비 | sudo 비밀번호를 묻고, 없는 도구(Git, curl, Node.js, Docker, gomplate, ts-node)를 설치하고, 현재 브랜치에서 `git pull`을 실행하고, `config.example.env`의 새 설정을 `config.env`에 추가하고, 모든 `Dockerfile.tpl`로 `Dockerfile`을 만듭니다. |
| 빌드 | 아직 이미지가 없는 서비스마다 소스에서 이미지를 빌드합니다. 첫 빌드는 시간이 걸립니다. |
| 실행 | 컨테이너를 시작합니다. 각 컨테이너는 이미지를 빌드할 때 쓰인 코드를 실행합니다. |
| 변경 후 | 저절로 다시 로드되는 것은 없습니다. [코드 작업하기](#코드-작업하기)에서 설명하는 대로 변경한 서비스의 이미지를 다시 빌드하세요. |

저장소에 `ee/` 폴더가 있으면 App은 그곳에서 Enterprise Edition을 불러옵니다. 대신 Community Edition을 실행하려면 `config.env`에 `ONEUPTIME_EDITION=community`를 설정하세요.

## 시작하기 전에

| 필요한 것 | 참고 |
| --- | --- |
| **Docker** | macOS와 Windows에서는 Docker Desktop, Linux에서는 Docker Compose v2 플러그인이 있는 Docker Engine. |
| **Node.js 26 이상과 npm** | 저장소의 `package.json`이 요구하는 버전이며, CI도 이 버전을 사용합니다. |
| **Git** | 저장소를 클론하는 데 씁니다. |
| **sudo 권한** | `npm run dev`는 무언가를 설치하기 전에 비밀번호를 묻습니다. |
| **비어 있는 포트 80과 443** | 스택은 `http://localhost`(포트 80)에서 OneUptime을 제공하고, 포트 443에서 HTTPS를 제공합니다. |

## 개발 스택 시작하기

:::steps
### 저장소 클론하기

```bash
git clone https://github.com/OneUptime/oneuptime.git
cd oneuptime
```

### config.env 만들기

```bash
cp config.example.env config.env
```

예제 값은 개발용으로 그대로 사용할 수 있습니다. 바꿔도 되지만 꼭 바꿀 필요는 없습니다.

### 스택 시작하기

```bash
npm run dev
```

sudo 비밀번호를 물은 뒤 이미지를 빌드하고 컨테이너를 백그라운드에서 시작합니다. App이 시작되는 과정은 `docker logs -f oneuptime-app-1`로 확인하세요.

### OneUptime 열기

App이 시작하면서 로그에 쓰는 가입 링크를 `Create the admin account at`으로 시작하는 줄에서 찾아 열고 가입하세요. `config.env`의 설정 토큰이 담긴 링크로만 첫 번째 계정을 만들 수 있습니다. 첫 번째 계정이 마스터 관리자가 되며, `http://localhost/admin`에서 Admin Dashboard를 열 수 있습니다.
:::

## 코드 작업하기

컨테이너는 이미지를 빌드할 때 쓰인 코드를 실행하므로, 파일을 저장하는 것만으로는 아직 아무것도 바뀌지 않습니다. 변경 사항이 속한 이미지를 다시 빌드하고 그 컨테이너를 새로 시작하세요:

| 변경한 것 | 위치 | 명령 |
| --- | --- | --- |
| 서버 | `rust/`, `ee/Rust/` | `npm run build --services=app && npm run dev --services=app` |
| 대시보드나 상태 페이지 | `packages/App/FeatureSet/`, `packages/Common/` | `npm run build --services=app && npm run dev --services=app` |
| 이 문서 | `packages/App/FeatureSet/Docs/Content/` | `npm run build --services=app && npm run dev --services=app` |
| 홈페이지 | `packages/Home/` | `npm run build --services=home && npm run dev --services=home` |

다른 서비스는 `probe-1`처럼 `Scripts/Dev/docker-compose.dev.yml`에 있는 이름으로 지정하세요. 저장하는 즉시 변경 사항을 반영하는 것은 `test-server`뿐입니다. 그 소스 코드가 컨테이너에 마운트되어 있기 때문입니다.

풀 리퀘스트를 열기 전에 컨테이너 밖, 즉 내 컴퓨터에서 변경 사항을 확인하세요. 이를 위한 의존성은 한 번만 설치하면 됩니다. 저장소 루트에서 `npm install`을 실행하고(ESLint용), 이어서 `npm run install-modules`를 실행합니다. 이 명령은 모든 패키지의 `node_modules`를 지우고 다시 설치하므로 시간이 걸립니다.

:::steps
### 변경한 부분 컴파일하기

변경한 패키지마다 컴파일러를 실행합니다. 예를 들어 App의 경우:

```bash
cd packages/App
npm run compile
```

### 내 파일만 린트하기

저장소 루트에서 브랜치가 변경한 파일을 린트하고, ESLint가 고칠 수 있는 것은 고칩니다.

```bash
npm run fix-lint:changed
```

`origin/main`과 다른 파일을 커밋 여부와 관계없이 모두 가져와, 그 파일이 속한 TypeScript 프로젝트마다 ESLint를 한 번씩 실행합니다. 여러 패키지의 파일에 `npx eslint`를 한 번에 실행하면 메모리가 부족해집니다. 다른 파일을 같은 방식으로 린트하려면 `--` 뒤에 지정합니다.

```bash
node Scripts/Lint/LintByProject.js --fix -- packages/App/path/to/File.ts
```

`npm run lint`와 `npm run fix-lint`는 피하세요. 저장소 전체를 린트합니다.

### 변경에 해당하는 테스트 실행하기

패키지에서 전체 스위트 대신 관련 테스트 파일을 실행합니다.

```bash
cd packages/App
npx jest Tests/path/to/YourChange.test.ts
```
:::

### Rust 서버 빌드하기

서버는 Rust로 작성되어 있습니다. 크레이트는 `rust/`에, Enterprise Edition의 크레이트는 `ee/Rust/`에 있습니다. 개발 스택은 체크아웃한 코드로 Linux 컨테이너(`rust/Dockerfile.app`)에서 서버를 빌드하며, macOS에서도 마찬가지입니다.

컨테이너 밖에서 `cargo`로 빌드하려면 Linux를 사용하세요. Debian이나 Ubuntu에서는 `build-essential`, `pkg-config`, `libssl-dev`를 설치하고, rustup으로 Rust를 설치하세요. rustup은 `rust/rust-toolchain.toml`에서 버전을 가져옵니다. macOS에서는 Linux VM이나 Linux 컨테이너에서 `cargo`를 실행하세요. macOS에서 네이티브 `cargo build`는 아직 동작하지 않습니다([#14564](https://github.com/OneUptime/oneuptime/issues/14564)).

```bash
cd rust
cargo build -p oneuptime
```

### 데이터베이스 마이그레이션

저장소의 [Database migrations](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/Docs/migrations/README.md)에 마이그레이션을 작성하는 방법과, 바로 앞 릴리스가 계속 작동하는 데 필요한 것이 나와 있습니다. 요약하면 다음과 같습니다:

| 데이터베이스 | 마이그레이션 추가 방법 |
| --- | --- |
| PostgreSQL | `rust/`에서 `cargo run --bin oneuptime -- generate schema-unpack`을 실행하고, 명령이 써 낸 스키마를 변경합니다. `generate schema-pack`으로 다시 가져온 다음 `generate all`을 실행하며, 둘 다 같은 방법으로 실행합니다. 문을 `rust/crates/ou-db-pg/migrations/<timestamp>-<Name>.sql`에 작성하고, `rust/crates/ou-db-pg/src/release.rs`의 `rust_schema_migrations()`에 파일을 등록하세요. 등록하기 전에는 실행되지 않습니다. |
| ClickHouse | 기존 항목을 따라 `rust/crates/ou-db-ch/src/schema.rs`의 `BUILTIN_CLICKHOUSE_MIGRATIONS`에 항목을 추가합니다. |

## 참고 자료

### 명령

저장소 루트에서 실행하세요.

| 작업 | 명령 |
| --- | --- |
| 스택 시작, 또는 `config.env` 변경 적용 | `npm run dev` |
| `app` 같은 한 서비스의 변경 사항 보기 | `npm run build --services=app && npm run dev --services=app` |
| 의존성 변경 후 모든 이미지 다시 빌드 | `npm run build` 다음 `npm run dev` |
| 이미지를 처음부터 다시 빌드 | `npm run force-build-dev` 다음 `npm run dev` |
| 실행 중인 컨테이너 목록 보기 | `docker ps` |
| 한 서비스의 로그 따라가기 | `docker logs -f oneuptime-app-1` |
| 스택을 중지하고 컨테이너 제거 | `npm run down` |

`npm run down`은 데이터를 유지합니다. PostgreSQL과 ClickHouse 볼륨은 그대로 남습니다.

### 포트

개발 스택은 데이터 저장소를 공개하므로 자신의 도구로 연결할 수 있습니다. 비밀번호는 `config.env`에 있습니다.

| 서비스 | 주소 | 로그인 정보 |
| --- | --- | --- |
| OneUptime | `http://localhost` | 직접 만든 계정 |
| PostgreSQL | `localhost:5400` | 사용자 `postgres`, 데이터베이스 `oneuptimedb`, 비밀번호 `DATABASE_PASSWORD` |
| ClickHouse | `localhost:8189`(HTTP), `localhost:9034`(네이티브) | 사용자 `default`, 데이터베이스 `oneuptime`, 비밀번호 `CLICKHOUSE_PASSWORD` |
| Valkey | `localhost:6310` | 비밀번호 `VALKEY_PASSWORD` |

## 문제 해결

:::details npm run dev가 git pull에서 멈춤
`npm run dev`는 빌드 전에 현재 브랜치에서 `git pull`을 실행합니다. 업스트림이 없는 브랜치이거나 pull이 커밋하지 않은 변경 사항을 덮어쓰게 되면 Git이 거부합니다. 브랜치의 업스트림을 설정하거나(예: `git push -u origin <branch>`로 푸시) 작업을 커밋한 뒤 `npm run dev`를 다시 실행하세요.
:::

:::details npm run dev가 도구 설치 중에 멈춤
해당 도구(예: gomplate나 ts-node)를 직접 설치하고 `npm run dev`를 다시 실행하세요. 이미 설치된 도구는 모두 건너뜁니다.
:::

:::details 의존성을 변경한 뒤 서비스가 실패함
이미지에 아직 이전 의존성이 들어 있습니다. `npm run build`로 다시 빌드한 다음 `npm run dev`로 스택을 다시 시작하세요. 그래도 안 되면 `npm run force-build-dev`로 처음부터 다시 빌드합니다.
:::

:::details 포트 80 또는 443이 이미 사용 중
컴퓨터의 다른 프로그램(흔히 로컬 웹 서버)이 해당 포트를 쓰고 있습니다. 그 프로그램을 중지한 뒤 `npm run dev`를 다시 실행하세요.
:::

## 다음 단계

:::cards
- [자체 호스팅 아키텍처](/docs/self-hosted/architecture): 방금 시작한 서비스가 어떻게 맞물리는지 알아봅니다.
- [Docker Compose](/docs/installation/docker-compose): 릴리스된 버전을 서버에서 실행합니다.
- [API 참조](/docs/api-reference/api-reference): 로컬 인스턴스의 API를 호출합니다.
:::
