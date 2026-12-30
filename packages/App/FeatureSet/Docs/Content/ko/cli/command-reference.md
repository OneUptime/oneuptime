# 명령 참조

`oneuptime` CLI의 모든 명령과 그 인수, 옵션, 기본값입니다. 어떤 명령에든 `--help`를 붙이면 같은 내용을 터미널에서 볼 수 있습니다.

:::cards
- [전역 옵션](#전역-옵션): 모든 명령이 받는 옵션.
- [로그인과 컨텍스트](#로그인과-컨텍스트): login과 context 명령.
- [리소스 명령](#리소스-명령): 모든 리소스의 작업, 필드, 동작.
- [기타 명령](#기타-명령): deploy, dbt upload, dsym upload, data-checks apply, whoami, resources, version, help.
:::

## 명령 구성

```mermaid title="oneuptime CLI의 명령"
flowchart LR
    O["oneuptime"] --> L["login"]
    O --> C["context"]
    C --> C1["list<br/>use<br/>current<br/>delete"]
    O --> R["incident, monitor<br/>등 모든 리소스"]
    R --> R1["list<br/>get<br/>create<br/>update<br/>delete<br/>count<br/>count-by-group<br/>fields"]
    R --> R2["acknowledge<br/>resolve<br/>start<br/>end<br/>add-note"]
    O --> D["dbt"]
    D --> D1["upload"]
    O --> S["dsym"]
    S --> S1["upload"]
    O --> U["deploy<br/>whoami<br/>resources<br/>version<br/>help"]
```

## 전역 옵션

| 옵션 | 하는 일 | 기본값 |
| --- | --- | --- |
| `--api-key <key>` | 이 명령에 쓸 API 키 | `ONEUPTIME_API_KEY`, 그다음 컨텍스트의 키 |
| `--url <url>` | 이 명령에 쓸 OneUptime 주소 | `ONEUPTIME_URL`, 그다음 컨텍스트의 URL |
| `--context <name>` | 이 명령에 쓸 저장된 컨텍스트 | 현재 컨텍스트 |
| `-o, --output <format>` | `json`, `table`, `wide` 또는 `yaml` | 터미널에서는 `table`, 파이프에서는 `json` |
| `--json` | `-o json`과 같습니다 | |
| `-q, --quiet` | 리소스 ID만 한 줄에 하나씩 출력합니다 | |
| `--no-color` | 색 없이 출력합니다 | 색 있음(`NO_COLOR`가 설정되지 않은 경우) |
| `-V, --version` | CLI 버전을 출력합니다 | |
| `-h, --help` | 명령의 도움말을 보여 줍니다 | |

옵션은 명령 앞이나 뒤에 씁니다. `oneuptime --context staging incident list`와 `oneuptime incident list --context staging`은 같은 일을 합니다.

모든 명령이 `-o`와 `--json`을 받으므로 아래 표에서는 생략합니다. `delete`처럼 응답이 문장인 명령은 `-o json`이나 `--json`으로 JSON을 요청하지 않는 한 문장을 출력합니다. [출력 형식](/docs/cli/output-formats#json)을 참조하세요.

## 로그인과 컨텍스트

### `oneuptime login`

API 키와 주소를 검증하여 컨텍스트로 저장하고 현재 컨텍스트로 설정합니다. [로그인](/docs/cli/authentication#로그인)을 참조하세요.

```bash
oneuptime login [api-key] [instance-url] [--context-name <name>] [--api-key-stdin] [--skip-verify]
```

| 인수 또는 옵션 | 필수 | 설명 | 기본값 |
| --- | --- | --- | --- |
| `[api-key]` | 아니요 | 프로젝트의 API 키(생략 시 입력 요청) | |
| `[instance-url]` | 아니요 | OneUptime 주소(예: `https://oneuptime.com`) | |
| `--context-name <name>` | 아니요 | 컨텍스트를 저장할 이름 | `default` |
| `--api-key-stdin` | 아니요 | 표준 입력에서 API 키를 읽습니다 | |
| `--skip-verify` | 아니요 | OneUptime에서 검증하지 않고 자격 증명을 저장합니다 | |

### `oneuptime context list`

저장된 컨텍스트를 나열합니다. `*`는 현재 컨텍스트를 표시합니다. API 키는 나열되지 않으며, JSON에는 각 컨텍스트의 `name`, `apiUrl`, `isCurrent`가 나옵니다.

```bash
oneuptime context list
```

### `oneuptime context use`

저장된 컨텍스트를 현재 컨텍스트로 만듭니다.

```bash
oneuptime context use <name>
```

| 인수 | 필수 | 설명 |
| --- | --- | --- |
| `<name>` | 예 | 저장된 컨텍스트의 이름 |

### `oneuptime context current`

현재 컨텍스트의 이름과 URL, 그리고 앞 4글자와 뒤 4글자만 남기고 가린 API 키를 보여 줍니다.

```bash
oneuptime context current
```

### `oneuptime context delete`

저장된 컨텍스트를 삭제합니다. 그것이 현재 컨텍스트였다면 남은 것 중 첫 번째 컨텍스트가 현재 컨텍스트가 됩니다.

```bash
oneuptime context delete <name>
```

| 인수 | 필수 | 설명 |
| --- | --- | --- |
| `<name>` | 예 | 저장된 컨텍스트의 이름 |

## 리소스 명령

`<resource>`는 [리소스](#리소스) 표에 있는 레코드 종류의 명령입니다(예: `incident`, `monitor`). 리소스에는 API가 받는 작업이 있으며 대부분은 일곱 가지 모두이고, 그 리소스의 작업은 `oneuptime <resource> --help`가 나열합니다. 예시는 [리소스 작업](/docs/cli/resource-operations)을 참조하세요.

### `oneuptime <resource> list`

레코드를 최신순으로 나열합니다. 레이블은 대신 이름순으로 나열되며, 번호가 붙은 레이블이 먼저 옵니다(`2. Team`이 `10. Owner`보다 앞). 끌어서 순서를 정하는 레코드(인시던트 상태 등)는 그 순서대로 나열됩니다.

```bash
oneuptime <resource> list [--query <json>] [--limit <n>] [--skip <n>] [--sort <json>] [--fields <names>] [--all]
```

| 옵션 | 하는 일 | 기본값 |
| --- | --- | --- |
| `--query <json>` | JSON으로 쓴 필터 | 키가 읽을 수 있는 모든 레코드 |
| `--limit <n>` | 반환할 레코드의 최대 수, 최대 10,000 | `10` |
| `--skip <n>` | 먼저 건너뛸 레코드의 수 | `0` |
| `--sort <json>` | JSON으로 쓴 순서: `{"<field>":"ASC"}` 또는 `{"<field>":"DESC"}` | 최신순 |
| `--fields <names>` | 반환할 필드. 쉼표로 구분하며, 관련 레코드의 필드는 `currentIncidentState.name`처럼 점 뒤에 씁니다 | 키가 읽을 수 있는 모든 필드 |
| `--all` | 일치하는 모든 레코드를 한 번에 100개씩, 최대 100,000개까지 `--limit`과 `--skip` 대신 가져옵니다. 레코드 전용: 텔레메트리에는 `--all`이 없습니다 | |

### `oneuptime <resource> get`

레코드 하나를 읽습니다.

```bash
oneuptime <resource> get <id> [--fields <names>]
```

| 인수 또는 옵션 | 필수 | 설명 |
| --- | --- | --- |
| `<id>` | 예 | 레코드의 ID(UUID) |
| `--fields <names>` | 아니요 | 반환할 필드. 쉼표로 구분합니다. 기본값: 키가 읽을 수 있는 모든 필드 |

### `oneuptime <resource> create`

레코드를 만들고 출력합니다.

```bash
oneuptime <resource> create [--<field> <value>]... [--data <json>] [--file <path>]
```

| 옵션 | 필수 | 설명 |
| --- | --- | --- |
| `--<field> <value>` | 만들기에 필수인 필드 | 필드의 값: `--title <text>`, `--incident-severity-id <id>`, `--labels <ids>`. `oneuptime <resource> create --help`가 나열합니다. 레코드 전용 |
| `--data <json>` | 아니요 | JSON으로 된 레코드 |
| `--file <path>` | 아니요 | 레코드가 든 JSON 파일. `--data`와 함께 주면 파일이 쓰입니다 |

플래그는 `--data`나 `--file` 위에 적용됩니다. 사용자 ID로 사람을 지정하는 필드에는 이메일 주소로 지정하는 플래그도 있습니다. `--user-email`은 `--user-id`와 짝을 이룹니다.

### `oneuptime <resource> update`

준 필드를 바꿉니다.

```bash
oneuptime <resource> update <id> [--<field> <value>]... [--data <json>] [--file <path>]
```

| 인수 또는 옵션 | 필수 | 설명 |
| --- | --- | --- |
| `<id>` | 예 | 레코드의 ID |
| `--<field> <value>` | 아니요 | 바꿀 필드: `oneuptime <resource> update --help`가 나열합니다. 레코드 전용 |
| `--data <json>` | 아니요 | JSON으로 된 바꿀 필드 |
| `--file <path>` | 아니요 | 바꿀 필드가 든 JSON 파일. `--data`와 함께 주면 파일이 쓰입니다 |

### `oneuptime <resource> delete`

레코드를 삭제합니다. 터미널에서는 확인을 요청하며 비대화형 모드에서는 `--force` 또는 `-y`가 필요합니다.

```bash
oneuptime <resource> delete <id> [--force] [-y, --yes] [--workflows-run-as <value>] [--workflows-run-as-custom-role-id <id>]
```

| 인수 또는 옵션 | 필수 | 설명 |
| --- | --- | --- |
| `<id>` | 예 | 레코드의 ID |
| `--force` | 아니요 | 확인 건너뛰기(비대화형 모드에서 필수) |
| `-y, --yes` | 아니요 | 확인 건너뛰기(`--force`의 별칭) |
| `--workflows-run-as <value>` | 아니요 | 사용자 지정 역할만: 역할을 삭제한 뒤 그 역할로 실행되던 워크플로를 무엇으로 실행할지, `Default` 또는 `CustomRole`. 워크플로가 실행에 쓰는 역할은 이 플래그를 줄 때만 삭제됩니다 |
| `--workflows-run-as-custom-role-id <id>` | 아니요 | 사용자 지정 역할만: `--workflows-run-as CustomRole`과 함께, 워크플로를 실행할 다른 사용자 지정 역할 |

### `oneuptime <resource> count`

레코드 개수를 세어 숫자를 출력합니다.

```bash
oneuptime <resource> count [--query <json>]
```

| 옵션 | 필수 | 설명 |
| --- | --- | --- |
| `--query <json>` | 아니요 | JSON으로 쓴 필터. 없으면 키가 읽을 수 있는 모든 레코드 |

### `oneuptime <resource> count-by-group`

하나에서 세 개 필드의 값별로 레코드 개수를 세어, 값마다 개수를 한 줄씩 많은 순서대로 최대 1,000줄까지 출력합니다.

```bash
oneuptime <resource> count-by-group --group-by <fields> [--query <json>]
```

| 옵션 | 필수 | 설명 |
| --- | --- | --- |
| `--group-by <fields>` | 예 | 쉼표로 구분한 필드 하나에서 세 개(예: `currentIncidentStateId`). 리소스를 묶을 수 있는 필드는 `oneuptime <resource> count-by-group --help`가 나열합니다 |
| `--query <json>` | 아니요 | JSON으로 쓴 필터. 없으면 키가 읽을 수 있는 모든 레코드 |

### `oneuptime <resource> fields`

리소스의 필드를 나열합니다. 용도, 형식, 만들기에 필수인지 여부, 그것을 설정하는 플래그를 보여 줍니다. API 키도 요청도 없이 CLI 자체에서 읽습니다.

```bash
oneuptime <resource> fields
```

### `oneuptime <resource> acknowledge`

인시던트, 경고 또는 그 에피소드를 대시보드 버튼처럼 프로젝트의 인지됨 상태로 옮깁니다. 이미 인지됨이거나 그보다 뒤의 상태인 레코드는 그대로 둡니다.

```bash
oneuptime <resource> acknowledge <id>
```

| 인수 | 필수 | 설명 |
| --- | --- | --- |
| `<id>` | 예 | 레코드의 ID |

### `oneuptime <resource> resolve`

인시던트, 경고 또는 그 에피소드를 프로젝트의 해결됨 상태로 옮깁니다.

```bash
oneuptime <resource> resolve <id>
```

| 인수 | 필수 | 설명 |
| --- | --- | --- |
| `<id>` | 예 | 레코드의 ID |

### `oneuptime <resource> start`

유지 관리 이벤트를 프로젝트의 진행 중 상태로 옮깁니다.

```bash
oneuptime <resource> start <id>
```

| 인수 | 필수 | 설명 |
| --- | --- | --- |
| `<id>` | 예 | 이벤트의 ID |

### `oneuptime <resource> end`

유지 관리 이벤트를 프로젝트의 종료됨 상태로 옮깁니다.

```bash
oneuptime <resource> end <id>
```

| 인수 | 필수 | 설명 |
| --- | --- | --- |
| `<id>` | 예 | 이벤트의 ID |

### `oneuptime <resource> add-note`

인시던트, 경고, 그 에피소드 또는 유지 관리 이벤트에 메모를 추가합니다.

```bash
oneuptime <resource> add-note <id> --note <markdown> [--public]
```

| 인수 또는 옵션 | 필수 | 설명 |
| --- | --- | --- |
| `<id>` | 예 | 레코드의 ID |
| `--note <markdown>` | 예 | Markdown으로 된 메모 |
| `--public` | 아니요 | 레코드의 상태 페이지에 메모를 올리고 구독자에게 알립니다. 인시던트, 그 에피소드, 예정된 유지 관리 전용 |

### `oneuptime <resource> breakdown`

`cloud-cost` 전용. 기간 동안 클라우드에 든 비용을 **클라우드 → 지출 → 비용**처럼 나누고, 각 줄 옆에 이전 기간을 함께 보여 줍니다. 서비스, 리전, 계정, 리소스, 앱 플랫폼 환경, 앱, 태그 값 또는 비용 보기의 그룹별입니다. 키가 비용을 읽을 수 있는 대로 읽습니다. [보고서와 내보내기](/docs/telemetry/cloud-costs#보고서와-내보내기)를 참고하세요.

```bash
oneuptime <resource> breakdown [--by <dimension>] [--tag-key <key>] [--view <id>] [--period <period>] [--start-date <date>] [--end-date <date>] [--account <id...>] [--currency <code>] [--basis <basis>] [--no-compare] [--csv]
```

| 옵션 | 필수 | 설명 | 기본값 |
| --- | --- | --- | --- |
| `--by <dimension>` | 아니요 | 지출을 나눌 기준: `service`, `region`, `account`, `resource`, `environment`, `app`, `tag` 또는 `group` | `service` |
| `--tag-key <key>` | `--by tag`와 함께 | 그 값으로 지출을 나눌 태그(예: `team`) | |
| `--view <id>` | `--by group`과 함께 | 그 그룹으로 지출을 나눌 비용 보기 | |
| `--period <period>` | 아니요 | 읽을 날짜: `this-month`, `last-month`, `last-week` 또는 `last-30-days`, UTC 달력 기준 | `this-month` |
| `--start-date <date>` | 아니요 | 첫날(예: `2026-11-01`), `--period` 대신 | |
| `--end-date <date>` | 아니요 | 마지막 날(예: `2026-11-30`), `--start-date`와 함께 | |
| `--account <id...>` | 아니요 | 이 클라우드 계정의 비용만. 여러 개는 반복해서 지정합니다 | 모든 계정 |
| `--currency <code>` | 아니요 | 통화(예: `USD`) | 대부분의 계정이 청구되는 통화 |
| `--basis <basis>` | 아니요 | 비용 기준: `billed`, `amortized` 또는 `net` | 프로젝트의 기준 |
| `--no-compare` | 아니요 | 이전 기간을 뺍니다 | |
| `--csv` | 아니요 | 비용 페이지의 **CSV 다운로드**가 주는 CSV를 출력합니다 | |

### `oneuptime <resource> export`

`cloud-cost` 전용. 기간의 모든 비용을 FOCUS를 읽는 재무 도구를 위해 FOCUS 1.2 파일로 내보냅니다. 한 번에 최대 93일입니다. [FOCUS](/docs/telemetry/cloud-costs#focus)를 참고하세요.

```bash
oneuptime <resource> export [--period <period>] [--start-date <date>] [--end-date <date>] [--account <id...>] [--file <path>]
```

| 옵션 | 필수 | 설명 | 기본값 |
| --- | --- | --- | --- |
| `--period <period>` | 아니요 | 내보낼 날짜: `this-month`, `last-month`, `last-week` 또는 `last-30-days` | `last-month` |
| `--start-date <date>` | 아니요 | 첫날(예: `2026-10-01`), `--period` 대신 | |
| `--end-date <date>` | 아니요 | 마지막 날(예: `2026-12-31`), `--start-date`와 함께 | |
| `--account <id...>` | 아니요 | 이 클라우드 계정의 비용만. 여러 개는 반복해서 지정합니다 | 모든 계정 |
| `--file <path>` | 아니요 | 파일을 여기에 씁니다 | 표준 출력 |

### 리소스

OneUptime API의 모든 리소스는 명령이며, API가 받는 작업, `fields`, 그리고 동작이 있는 레코드라면 그 동작을 가집니다.

{{CLI_RESOURCE_COMMANDS}}

CLI는 OneUptime과 함께 릴리스되므로 `oneuptime resources`는 설치한 버전의 명령을 나열합니다.

### API 요청

각 작업은 API에 보내는 요청 하나이며, 키는 `APIKey` 헤더에 담깁니다. `<path>`는 `oneuptime resources`가 알려 주는 리소스의 API 경로입니다. `incident`는 `/incident`, `on-call-policy`는 `/on-call-duty-policy`입니다.

| 작업 | 요청 | 본문 |
| --- | --- | --- |
| `list` | `POST /api/<path>/get-list` | `query`, `select`, `skip`, `limit`, `sort` |
| `get` | `POST /api/<path>/<id>/get-item` | `select` |
| `create` | `POST /api/<path>` | `{"data": ...}` |
| `update` | `PUT /api/<path>/<id>/` | `{"data": ...}` |
| `delete` | `DELETE /api/<path>/<id>/` | 없음, 또는 `--workflows-run-as`를 주면 `miscDataProps` |
| `count` | `POST /api/<path>/count` | `query` |
| `count-by-group` | `POST /api/<path>/count-by-group` | `query`, `groupBy` |

동작은 프로젝트의 상태와 레코드를 읽은 다음, 대시보드 버튼처럼 레코드의 상태 타임라인에 행을 만듭니다. 인시던트에 대한 `acknowledge`는 `incident-state-timeline`을 만듭니다. `add-note`는 `incident-internal-note`를 만들고, `--public`을 붙이면 `incident-public-note`를 만듭니다. 이메일 플래그는 먼저 그 주소를 가진 프로젝트의 팀 구성원을 나열합니다. 키가 읽을 수 없는 필드를 OneUptime이 거부하면, 목록이나 읽기는 그 필드를 빼고 다시 요청합니다.

## 기타 명령

### `oneuptime deploy`

파이프라인에서 배포나 다른 변경을 기록합니다. 기록된 변경은 서비스의 차트에 표시되고, OneUptime AI가 인시던트를 조사할 때 읽습니다. 쓰기에는 API 키가 아니라 텔레메트리 수집 키를 사용합니다. [배포 및 변경 사항](/docs/telemetry/change-events)을 참조하세요.

```bash
oneuptime deploy [--service <name>] [--service-version <version>] [--previous-version <version>] [--commit <sha>] [--repository <url>] [--branch <name>] [--pull-request <number>] [--environment <name>] [--title <title>] [--description <text>] [--type <type>] [--time <time>] [--attribute <key=value...>] [--ingestion-key <key>]
```

| 옵션 | 필수 | 설명 | 기본값 |
| --- | --- | --- | --- |
| `--service <name>` | 아니요 | 배포된 서비스 | 프로젝트 전체의 변경 |
| `--service-version <version>` | 아니요 | 배포된 버전 | |
| `--previous-version <version>` | 아니요 | 대체된 버전 | |
| `--commit <sha>` | 아니요 | 배포된 커밋 | |
| `--repository <url>` | 아니요 | 커밋이 있는 저장소 | |
| `--branch <name>` | 아니요 | 배포된 브랜치 | |
| `--pull-request <number>` | 아니요 | 배포된 풀 리퀘스트 | |
| `--environment <name>` | 아니요 | 배포 대상 환경 | |
| `--title <title>` | 아니요 | 변경의 제목. 배포가 아닌 다른 종류의 변경에는 필요합니다 | `Deploy <version>` |
| `--description <text>` | 아니요 | 변경의 세부 정보 | |
| `--type <type>` | 아니요 | 변경의 종류(예: `config-change`, `rollback`) | `deployment` |
| `--time <time>` | 아니요 | 발생한 시각(예: `2026-10-19T10:00:00Z`) | 지금 |
| `--attribute <key=value...>` | 아니요 | 추가 속성. `key=value` 형식으로 하나 이상 | |
| `--ingestion-key <key>` | 아니요 | 프로젝트의 텔레메트리 수집 키 | `ONEUPTIME_TELEMETRY_INGESTION_KEY` |

### `oneuptime dbt upload`

빌드 후 CI나 dbt Cloud 작업에서 dbt 프로젝트의 아티팩트를 데이터 관측 가능성으로 보냅니다. 프로젝트의 모델은 그 모델이 만드는 테이블에 계보와 함께 표시되고, 테스트는 OneUptime의 점검 옆에 표시되며 경고를 발생시킬 수 있고, 각 빌드는 프로젝트 파이프라인의 실행이 됩니다. dbt의 대상 폴더에서 `manifest.json`과 `run_results.json`을 읽고, 데이터 관측 가능성이 읽는 부분만 보냅니다. 쓰기에는 API 키가 아니라 텔레메트리 수집 키를 사용합니다. 대시보드의 데이터 관측 가능성 문서 페이지에 CI 작업에서 사용하는 예가 있습니다.

```bash
oneuptime dbt upload [--target-path <dir>] [--manifest <file>] [--run-results <file>] [--project <name>] [--ingestion-key <key>]
```

| 옵션 | 필수 | 설명 | 기본값 |
| --- | --- | --- | --- |
| `--target-path <dir>` | 아니요 | dbt가 아티팩트를 쓴 폴더 | `target` |
| `--manifest <file>` | 아니요 | 보낼 매니페스트 | 대상 폴더의 `manifest.json` |
| `--run-results <file>` | 아니요 | 보낼 실행 결과 | 대상 폴더의 `run_results.json` |
| `--project <name>` | 아니요 | dbt 프로젝트 이름. 매니페스트를 보내지 않을 때만 필요합니다 | 매니페스트의 프로젝트 |
| `--ingestion-key <key>` | 아니요 | 프로젝트의 텔레메트리 수집 키 | `ONEUPTIME_TELEMETRY_INGESTION_KEY` |

### `oneuptime dsym upload`

빌드 후 CI나 Xcode 빌드 단계에서 iOS 앱의 dSYM을 보내, **예외**에 표시되는 크래시와 앱 멈춤의 프레임에 함수 이름이 붙고 릴리스가 바뀌어도 함수별로 그룹화되게 합니다. 각 dSYM은 사용자의 컴퓨터에서 읽습니다. `.dSYM` 번들, 아카이브의 `dSYMs` 폴더처럼 dSYM이 들어 있는 폴더, App Store Connect가 제공하는 형태의 dSYM zip 파일, 또는 dSYM의 DWARF 파일을 읽습니다. 각 바이너리의 UUID, 아키텍처, 함수 이름만 보내며, 쓰기에는 API 키가 아니라 텔레메트리 수집 키를 사용합니다. 함수가 제거된 바이너리는 경고와 함께 제외됩니다. OneUptime이 바빠서 기다리라고 하면 요청받은 만큼, 최대 1분까지 기다린 뒤 다시 보내며, 다섯 번째 시도에서도 받아들여지지 않으면 실패합니다. [dSYM 업로드하기](/docs/rum/mobile-setup#dsym-업로드하기)를 참조하세요.

```bash
oneuptime dsym upload <paths...> [--app <name>] [--ingestion-key <key>]
```

| 옵션 | 필수 | 설명 | 기본값 |
| --- | --- | --- | --- |
| `--app <name>` | 아니요 | dSYM이 속한 앱. 앱의 `service.name`으로 지정하며, dSYM과 함께 보관됩니다 | |
| `--ingestion-key <key>` | 아니요 | 프로젝트의 텔레메트리 수집 키 | `ONEUPTIME_TELEMETRY_INGESTION_KEY` |

### `oneuptime data-checks apply`

프로젝트의 데이터 검사를 YAML 파일과 일치시켜, 검사를 저장소에 보관하고 코드처럼 리뷰할 수 있게 합니다. 파일의 어디에든 실수가 있으면 아무것도 적용하지 않고 오류와 함께 종료합니다. 파일 형식은 [검사 및 대사](/docs/data-observability/checks)에 있습니다.

```bash
oneuptime data-checks apply <file> [--dry-run] [--prune]
```

| 옵션 | 필수 | 설명 | 기본값 |
| --- | --- | --- | --- |
| `--dry-run` | 아니요 | 무엇이 바뀔지 알려 주고, 아무것도 바꾸지 않습니다 | 꺼짐 |
| `--prune` | 아니요 | 이전 apply가 만들었지만 파일에 더 이상 나오지 않는 검사를 삭제합니다 | 꺼짐 |

### `oneuptime whoami`

다음 명령이 사용할 URL과 API 키(키는 가려짐), 그리고 그 값을 가져온 컨텍스트를 보여 줍니다. `--check`가 없으면 OneUptime을 호출하지 않습니다. [CLI가 사용할 값 확인](/docs/cli/authentication#cli가-사용할-값-확인)을 참조하세요.

```bash
oneuptime whoami [--check]
```

| 옵션 | 필수 | 설명 |
| --- | --- | --- |
| `--check` | 아니요 | OneUptime에 키를 받아들이는지 묻고, 키의 프로젝트, 사용 중인 OneUptime 버전과 CLI 버전을 보여 줍니다 |

### `oneuptime resources`

CLI에 명령이 있는 모든 레코드 종류를 명령, 단수형과 복수형 이름, 유형, API 경로, 그리고 합계와 함께 나열합니다. JSON에는 각각의 `name`, `singularName`, `pluralName`, `modelType`, `apiPath`, `operations`, `actions`가 나옵니다.

```bash
oneuptime resources [--type <type>] [--search <term>]
```

| 옵션 | 필수 | 설명 | 기본값 |
| --- | --- | --- | --- |
| `--type <type>` | 아니요 | 레코드는 `database`, 텔레메트리는 `analytics` | 둘 다 |
| `--search <term>` | 아니요 | 명령 이름, 단수/복수 이름 또는 API 경로로 리소스를 필터링합니다 | |

### `oneuptime doctor`

CLI 자격 증명, 서버 연결성, CLI 및 서버 버전 일치, 인증을 점검하고, 마스터 API 키를 사용하면 서버 자체 검사가 찾은 것, 즉 Admin Dashboard의 OneUptime 상태가 나열하는 발견 사항을 `/api/admin/health/doctor`에서 가져와 점검합니다.

```bash
oneuptime doctor [--json]
oneuptime doctor --compose [folder] [--logs] [--since <duration>] [--reference <reference>] [--all] [--fix] [--yes] [--bundle]
oneuptime doctor --kubernetes [-n <namespace>] [-r <release>] [--kube-context <context>] [--logs] [--since <duration>] [--component <component>] [--all]
```

`server-health` 검사는 PostgreSQL이 응답하지 않는 것처럼 서버가 고쳐야 할 발견 사항을 나열하면 실패하며, 이때 명령은 코드 1로 종료됩니다. 발견 사항이 살펴볼 만한 것일 뿐이거나 서버의 검사 중 하나를 실행할 수 없었으면 경고하고, 서버가 아무 문제도 찾지 못했을 때만 통과합니다. 각 발견 사항은 해결 방법과 함께 그 검사 아래에 출력됩니다. 다른 API 키를 사용하면 이 검사를 건너뜁니다.

`--json`을 사용하면 `server-health` 검사에 `findings` 목록이 들어가며, 각 항목에는 서버의 고정된 `id`(`postgres`나 `setup-email` 등), `level`(`fix` 또는 `warn`), `title`, `sentence`, `fix`, `link`(고치는 곳인 Admin Dashboard 페이지나 가이드)가 있습니다. 실행할 수 없었던 검사의 `unchecked` 목록도 들어가며, 각 항목에는 `check`, `title`, `sentence`가 있습니다.

`--compose`나 `--kubernetes`를 사용하면 API 키 없이 설치 자체를 확인합니다. `--compose`는 Docker Compose로 OneUptime을 설치한 폴더(지정한 폴더 또는 현재 폴더)에서 `npm run doctor`의 검사를 실행합니다. 그 폴더 자체의 검사이므로 언제나 그곳에 설치된 릴리스의 검사입니다. 이 검사는 `npm run doctor`와 마찬가지로 `PATH`에 있는 `node`로 실행합니다. `--kubernetes`는 Windows를 포함해 `kubectl`이 있는 어느 컴퓨터에서나 bash, jq, curl 없이 `kubectl`이 닿는 Helm 릴리스를 확인합니다. 각 파드와 파드가 시작되지 않거나 계속 다시 시작되는 이유, 파드가 실행되는 노드, 업그레이드의 migrate Job, PersistentVolumeClaim, 자동 확장, 차트가 값에서 찾은 것, app 파드 안에서 물어본 OneUptime이 스스로 잘못되었다고 말하는 것, 그리고 사람들이 여는 주소가 사용자의 컴퓨터에서 신뢰하는 인증서로 이 OneUptime에 닿는지를 확인합니다. 이 경우 `--context`는 `--kube-context`처럼 kubectl 컨텍스트를 지정합니다. 데이터베이스를 각 파드 안에서 확인하고, 리소스 사용량과 ingress를 확인하고, 지원 번들을 작성하는 일은 여전히 `diagnose.sh`가 합니다.

두 방식 모두 발견한 것을 가장 심각한 것부터 출력하며, 각 발견 사항을 `npm run doctor`와 `diagnose.sh`가 붙이는 id로 고치는 방법과 함께 보여 주고, OneUptime이 스스로 잘못되었다고 말하는 것도 같은 문구로 보여 줍니다. `--json`을 사용하면 둘 다 실행 결과를 `Scripts/Install/DoctorReport.schema.json`이 설명하는 한 가지 형태의 JSON 문서 하나로 출력하며, 그 `tool`은 `--compose`이면 `npm-run-doctor`, `--kubernetes`이면 `oneuptime-doctor`입니다. `-q`를 사용하면 모두 정상일 때는 아무것도 출력하지 않고, 그렇지 않으면 확인이 필요한 것만 출력합니다. 둘 다 고칠 것이 없으면 `0`, 있으면 `1`로 종료합니다. `--compose`는 `npm run doctor`처럼 doctor 자체를 실행하거나 끝까지 마칠 수 없었을 때만 `2`로 종료합니다. 받지 않는 옵션, OneUptime이 설치되지 않은 폴더, 작성하지 못한 지원 번들, 자체 오류가 그런 경우입니다. 실행할 수 없었던 OneUptime 자체 검사는 거기에 나열되지만 종료 코드를 바꾸지 않습니다. `--kubernetes`는 `diagnose.sh`처럼 고칠 것은 없지만 검사 중 하나를 실행할 수 없었거나 아무 검사도 실행할 수 없었을 때 `2`로 종료합니다. 받지 않는 옵션이 주어졌거나, `kubectl`이 없거나, 클러스터에 닿을 수 없거나, OneUptime이 실행되는 네임스페이스를 알아낼 수 없거나, 검사에 필요한 권한을 Kubernetes가 주지 않았거나, 검사에 필요한 것을 `kubectl`이 읽지 못했거나, `--component`가 OneUptime이 실행하지 않는 구성 요소를 가리키거나, OneUptime 자체 검사 중 하나를 실행할 수 없었던 경우입니다.

| 옵션 | 필수 | 설명 | 기본값 |
| --- | --- | --- | --- |
| `--compose [folder]` | 아니요 | 이 폴더에 Docker Compose로 설치된 OneUptime을 `npm run doctor`의 검사로 확인 | 현재 폴더 |
| `--kubernetes` | 아니요 | `kubectl`이 닿는 OneUptime Helm 릴리스 확인 | |
| `-n, --namespace <namespace>` | 아니요 | `--kubernetes`와 함께: OneUptime이 실행되는 네임스페이스 | `appname=oneuptime` 레이블이 붙은 파드의 네임스페이스 |
| `-r, --release <release>` | 아니요 | `--kubernetes`와 함께: Helm 릴리스 | app 파드의 레이블에서 읽음 |
| `--kube-context <context>` | 아니요 | `--kubernetes`와 함께: 사용할 kubectl 컨텍스트 | 현재 컨텍스트 |
| `--component <component>` | 아니요 | `--kubernetes`와 함께: `app`이나 `nginx` 같은 이 구성 요소의 로그만 읽기 | 모든 구성 요소 |
| `--all` | 아니요 | 통과한 검사도 나열 | |
| `--logs` | 아니요 | 각 구성 요소가 기록한 오류 표시 | |
| `--since <duration>` | 아니요 | `--logs`와 함께: `30m`, `6h`, `2d`처럼 얼마나 이전부터 읽을지 | `1h` |
| `--reference <reference>` | 아니요 | `--compose`와 함께: 오류 메시지가 알려 준 참조를 언급하는 로그 줄 표시 | |
| `--fix` | 아니요 | `--compose`와 함께: 할 수 있는 각 수정을 제안하고, 예라고 답하면 수정 | |
| `--yes` | 아니요 | `--fix`와 함께: 제안하는 모든 수정을 묻지 않고 수행 | |
| `--bundle` | 아니요 | `--compose`와 함께: 지원 요청에 첨부할 아카이브 하나도 작성. Kubernetes에서는 `diagnose.sh --bundle`이 작성 | |

### `oneuptime logs`

서비스, 심각도, 시간 범위 및 텍스트 검색 필터로 애플리케이션 로그를 조회하고 실시간 추적합니다.

```bash
oneuptime logs [--service <name>] [--severity <level>] [--since <duration>] [--search <text>] [--limit <n>] [-f, --follow] [--interval <seconds>]
```

| 옵션 | 필수 | 설명 | 기본값 |
| --- | --- | --- | --- |
| `--service <name>` | 아니요 | 서비스 이름 또는 UUID로 필터링 | |
| `--severity <level>` | 아니요 | 심각도로 필터링: `Trace`, `Debug`, `Information`, `Warning`, `Error` 또는 `Fatal` | |
| `--since <duration>` | 아니요 | `15m`, `1h`, `24h`, `7d` 같은 상대 기간 또는 ISO 타임스탬프 | `1h` |
| `--search <text>` | 아니요 | 이 텍스트가 포함된 로그 본문 필터링 | |
| `--limit <n>` | 아니요 | 쿼리당 최대 로그 항목 수 | `50` |
| `-f, --follow` | 아니요 | 중단될 때까지 새 로그를 계속 폴링 | |
| `--interval <seconds>` | 아니요 | `--follow` 활성화 시 초 단위 폴링 간격. 새 로그가 없는 폴링마다 대기 시간이 두 배로 늘어나며(최대 30초), 새 로그가 도착하면 이 간격으로 돌아갑니다 | `2` |

### `oneuptime completion`

`bash`, `zsh`, `fish` 또는 `powershell`용 셸 자동 완성 스크립트를 생성합니다. The script completes the commands, a resource's subcommands, each command's flags, the formats `-o` takes and the shells. After `--context`, `context use` and `context delete` it offers the contexts saved in `~/.oneuptime/config.json`, read as you complete with `jq`, or with `node` where there is no `jq`, so a context saved after you loaded the script is offered too.

```bash
oneuptime completion <shell>
```

| 인수 | 필수 | 설명 |
| --- | --- | --- |
| `<shell>` | 예 | 대상 셸: `bash`, `zsh`, `fish` 또는 `powershell` |

Load the script in your shell's startup file:

| Shell | Line to add |
| --- | --- |
| bash (`~/.bashrc`) | `eval "$(oneuptime completion bash)"` |
| zsh (`~/.zshrc`) | `eval "$(oneuptime completion zsh)"` |
| fish (`~/.config/fish/config.fish`) | `oneuptime completion fish \| source` |
| PowerShell (`$PROFILE`) | `oneuptime completion powershell \| Out-String \| Invoke-Expression` |

### `oneuptime version`

`oneuptime --version`처럼 CLI 버전을 출력합니다.

```bash
oneuptime version
```

### `oneuptime help`

CLI나 명령의 도움말을 보여 줍니다.

```bash
oneuptime help [command]
```

## 환경 변수

| 변수 | 하는 일 |
| --- | --- |
| `ONEUPTIME_API_KEY` | `--api-key` 플래그가 주지 않을 때의 API 키 |
| `ONEUPTIME_URL` | `--url` 플래그가 주지 않을 때의 OneUptime 주소 |
| `ONEUPTIME_TELEMETRY_INGESTION_KEY` | `--ingestion-key` 플래그가 주지 않을 때 `oneuptime deploy`, `oneuptime dbt upload`, `oneuptime dsym upload`가 쓰기에 사용하는 텔레메트리 수집 키 |
| `NO_COLOR` | 아무 값이나 설정하면 색이 꺼집니다 |

## 파일

| 파일 | 담는 것 |
| --- | --- |
| `~/.oneuptime/config.json` | 저장된 컨텍스트, 그 API 키, 현재 컨텍스트 |

## 종료 코드

| 코드 | 의미 |
| --- | --- |
| `0` | 성공했습니다 |
| `1` | 실패했습니다: OneUptime이 요청을 거부했거나 명령이 잘못되었습니다 |
| `2` | 쓸 수 있는 API 키가 없습니다: 없거나, 잘못되었거나, 플랜 미만입니다 |
| `3` | 찾을 수 없습니다: OneUptime이 `404`로 응답했습니다 |

예시는 [종료 코드](/docs/cli/scripting#종료-코드)를 참조하세요.

## 다음 단계

:::cards
- [CLI 개요](/docs/cli/index): CLI를 설치하고 첫 명령을 실행합니다.
- [리소스 작업](/docs/cli/resource-operations): 각 작업의 예.
- [스크립팅 및 CI/CD](/docs/cli/scripting): 스크립트와 파이프라인에서의 CLI.
:::
