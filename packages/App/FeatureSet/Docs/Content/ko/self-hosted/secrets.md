# 시크릿

자체 호스팅한 OneUptime은 저장한 자격 증명을 하나의 키, `ENCRYPTION_SECRET`으로 암호화해 보관합니다. 이 키의 사본을 백업과 함께 보관하세요. 이 키 없이 복원한 백업에서는 백업에 든 모든 자격 증명이 빈 값으로 읽힙니다. 이 페이지는 설치에 있는 모든 시크릿과 각 시크릿이 보호하는 것, 바꾸면 무엇이 깨지는지, 바꾸는 방법을 설명합니다.

:::cards
- [ENCRYPTION_SECRET](#encryption_secret): 보호하는 것과 설정하는 곳.
- [OneUptime이 키를 확인하는 방법](#oneuptime이-키를-확인하는-방법): 시작할 때마다 읽는, 데이터베이스의 확인용 텍스트.
- [맞지 않을 때](#encryption_secret이-데이터베이스와-맞지-않을-때): 데이터를 쓸 때 사용한 값으로 되돌립니다.
- [ENCRYPTION_SECRET 교체하기](#encryption_secret-교체하기): Docker Compose에서는 명령 하나, Kubernetes에서는 Job 하나.
- [그 밖의 시크릿](#그-밖의-시크릿): 클러스터 키, 프로브 키와 Runner 키, 데이터 저장소 비밀번호, VAPID 키와 Let's Encrypt 키.
:::

## ENCRYPTION_SECRET

`ENCRYPTION_SECRET`은 OneUptime이 저장하는 모든 자격 증명을 암호화합니다. 서버의 SMTP, Twilio, 이메일 공급자 설정, 싱글 사인온 클라이언트 시크릿, 모니터 시크릿, 워크플로 변수, 연동 토큰, 그리고 OneUptime이 Let's Encrypt에서 받는 인증서의 개인 키입니다. 또한 모든 비밀번호 해시의 키이며, 모든 API 키, 프로브 키, Runner 키, 에이전트 키, 수집 키를 조회할 때 쓰는 해시의 키이기도 합니다.

| 설치 | 설정하는 곳 |
| --- | --- |
| Docker Compose | `config.env`의 `ENCRYPTION_SECRET`. 새로 설치하면 `npm start`가 임의의 값을 넣습니다. |
| Kubernetes | Helm 값의 `encryptionSecret`, 또는 차트가 만드는 `<release>-secrets` Secret의 `encryption-secret` 키, 또는 직접 만든 Secret이라면 `externalSecrets.encryptionSecret`. |

자격 증명을 저장하는 설치에서는 값만 고쳐서 바꾸지 마세요. 그러면 모든 자격 증명이 빈 값으로 읽힙니다. 대신 [교체하세요](#encryption_secret-교체하기).

## OneUptime이 키를 확인하는 방법

데이터베이스에는 OneUptime이 처음 시작할 때 `ENCRYPTION_SECRET`으로 암호화한 확인용 텍스트가 보관됩니다. OneUptime은 시작할 때마다 이 텍스트를 한 번 복호화해 읽습니다:

- **복호화되면**: 알릴 것이 없습니다.
- **복호화되지 않으면**: OneUptime이 시작하지 않으므로 잘못된 키로 쓰이는 것이 없습니다. `OFF`를 제외한 모든 `LOG_LEVEL`에서 로그가 한 줄로 그 이유를 알려 주며, `npm run doctor`와 `diagnose.sh`도 알려 줍니다.

이 확인이 생기기 전의 릴리스를 실행한 설치에는 아직 확인용 텍스트가 없습니다. 그런 설치는 처음 시작할 때 대신 저장된 자격 증명의 표본을 읽고, 그 모두가 `ENCRYPTION_SECRET`으로 복호화될 때만 확인용 텍스트를 씁니다. 복호화되지 않으면 Admin Dashboard의 **OneUptime 상태** 페이지와 로그가 `ENCRYPTION_SECRET`이 그 키가 아니라고 알려 주며, OneUptime은 그래도 시작합니다.

`npm run restore`는 무엇이든 바꾸기 전에 같은 방식으로 백업을 확인하며, 엔터프라이즈 에디션의 복원은 다른 `ENCRYPTION_SECRET`으로 만든 백업을 복원하기 전에 확인란을 선택하게 합니다.

## ENCRYPTION_SECRET이 데이터베이스와 맞지 않을 때

OneUptime은 다음과 같이 알립니다:

> ENCRYPTION_SECRET가 이 데이터베이스를 암호화한 키가 아닙니다. 저장된 자격 증명이 비어 있는 것으로 읽히고, 비밀번호 로그인이 실패하며, API 키, 프로브 키, 수집 키가 일치하지 않습니다.

데이터를 쓴 뒤에 `ENCRYPTION_SECRET`이 바뀌면 이렇게 됩니다. 새 `config.env`를 가지고 새 서버로 옮긴 경우, 백업을 다른 설치에 복원한 경우, Helm을 다시 설치해 새 `<release>-secrets` Secret이 만들어진 경우, 또는 오타가 난 경우입니다.

:::steps
### 데이터를 쓸 때 사용한 값 찾기

`config.env`의 백업, 시크릿 저장소, 또는 데이터를 쓴 릴리스의 Secret에서 찾으세요:

```bash
kubectl get secret <release>-secrets -n <namespace> -o jsonpath='{.data.encryption-secret}' | base64 -d
```

[독립 실행 빠른 시작](/docs/installation/docker-compose#독립-실행-빠른-시작-클론-없음-nodejs-없음)에서는 `.env`에서 `ENCRYPTION_SECRET`을 설정했다면 그 `.env`의 백업을, 아니면 `oneuptime-secrets.tar`를 확인하세요. 이 파일은 빠른 시작이 키를 보관하는 `server-secrets` 볼륨의 [백업](/docs/installation/docker-compose#빠른-시작-백업)입니다. 다음 명령으로 백업에서 키를 출력할 수 있습니다:

```bash
tar -x -O -f oneuptime-secrets.tar oneuptime-secrets/ENCRYPTION_SECRET
```

### ENCRYPTION_SECRET을 그 값으로 되돌리기

Docker Compose에서는 그 값을 `config.env`에 넣고 `npm start`를 실행하세요. Kubernetes에서는 `encryptionSecret`(또는 차트에 넘겨준 Secret)을 그 값으로 설정하고 `helm upgrade`를 실행하세요. `ENCRYPTION_SECRET_FILE`이 파일을 지정하면 OneUptime은 대신 그 파일에서 키를 읽으며, 시작할 때만 읽습니다. 그 값을 그 파일이나 파일을 가져오는 시크릿 저장소에 넣은 다음 OneUptime을 다시 시작하세요(`npm start` 또는 `kubectl rollout restart deployment -n <namespace>`).

독립 실행 빠른 시작에서는 그 값을 `compose.quickstart.yml` 옆의 `.env`에 `ENCRYPTION_SECRET`으로 넣고 `docker compose -f compose.quickstart.yml up -d --force-recreate app ingress`를 실행하세요. `init-secrets`가 OneUptime이 시작되기 전에 그 값을 `server-secrets` 볼륨에 씁니다.
:::

그 값이 없으면 저장된 자격 증명을 다시 읽을 수 없습니다. 그래도 지금 있는 키로 OneUptime을 시작하려면 `ALLOW_ENCRYPTION_SECRET_MISMATCH=true`를 설정하세요. Docker Compose에서는 `config.env`에, Kubernetes에서는 차트의 `extraEnv`에 설정합니다:

```yaml title="values.yaml"
extraEnv:
  - name: ALLOW_ENCRYPTION_SECRET_MISMATCH
    value: "true"
```

독립 실행 빠른 시작에서는 `compose.quickstart.yml` 옆의 `.env`에 `ALLOW_ENCRYPTION_SECRET_MISMATCH=true`를 설정한 다음 `docker compose -f compose.quickstart.yml up -d`를 실행하세요.

그러면 OneUptime은 시작하고, 시작할 때마다 키가 맞지 않는다고 알리며, 그때부터 쓰는 것은 지금 있는 키로 암호화합니다. 저장된 자격 증명을 하나하나 다시 입력하고, API 키, 프로브 키, 수집 키를 새로 만드세요. `ENCRYPTION_SECRET`이 올바르게 되면 이 설정을 빼세요. 두 키로 암호화된 값이 섞여 있으면 어느 한쪽보다 복구하기 어렵습니다. 데이터를 쓸 때 사용한 키를 완전히 잃어버렸다면, 대신 의도적인 단계 하나로 마무리하세요. OneUptime이 가진 키를 데이터베이스의 키로 만드는 단계입니다. 이 단계는 `adopt`를 입력하라고 요청하고, 그 키로 데이터베이스의 키 검사 값을 써서 OneUptime이 다시 시작할 때마다 그 키를 확인하게 하며, 그 키로 아직 복호화되지 않는 저장된 값을 테이블, 열, 행별로 나열합니다. 이것이 다시 입력해야 할 자격 증명입니다. 그런 다음 이 설정을 빼면 **OneUptime 상태**의 **암호화 시크릿** 발견 사항이 사라집니다:

:::tabs
@tab Docker Compose
OneUptime을 설치한 폴더에서 먼저 무엇이 나열되는지 확인한 다음, 키를 데이터베이스의 키로 만드세요:

```bash
npm run adopt-encryption-secret
npm run adopt-encryption-secret -- --apply
```

그런 다음 `config.env`에서 `ALLOW_ENCRYPTION_SECRET_MISMATCH`를 빼고 `npm start`를 실행하세요.
@tab Kubernetes
그 발견 사항에서 **ENCRYPTION_SECRET 채택**을 누르세요. 큰 데이터베이스에서는 목록이 20초 후에 멈출 수 있습니다. 앱 파드에서 시험 실행을 하면 모든 값을 나열하고 아무것도 바꾸지 않습니다:

```bash
kubectl exec deploy/<release>-app -n <namespace> -- oneuptime adopt-encryption-secret --database-only
```

그런 다음 `extraEnv`에서 `ALLOW_ENCRYPTION_SECRET_MISMATCH`를 빼고 `helm upgrade`를 실행하세요.
:::

독립 실행 빠른 시작에서는 그 발견 사항에서 **ENCRYPTION_SECRET 채택**을 누른 다음, `compose.quickstart.yml` 옆의 `.env`에서 `ALLOW_ENCRYPTION_SECRET_MISMATCH`를 빼고 `docker compose -f compose.quickstart.yml up -d`를 실행하세요.

## ENCRYPTION_SECRET 교체하기

`ENCRYPTION_SECRET`이 아직 `config.example.env`에 들어 있는 자리 표시자 그대로이거나 유출되었을 수 있다면 교체하세요. 교체는 새 키를 `ENCRYPTION_SECRET`으로, 이전 키를 `ENCRYPTION_SECRET_PREVIOUS`로 두고 OneUptime을 실행한 다음, 저장된 모든 값을 새 키로 다시 암호화합니다:

- `ENCRYPTION_SECRET_PREVIOUS`가 설정되어 있는 동안 OneUptime은 어느 키로 암호화된 것이든 읽고, 쓸 때는 새 키만 사용합니다. 그래서 교체하는 내내 계속 실행되며, 그사이 다시 시작된 파드도 모든 것을 읽습니다.
- 저장된 각 자격 증명은 테이블별로, 작은 배치 단위로, 그것을 쓴 키로 복호화된 뒤 다시 암호화됩니다. 프로브, Runner, 에이전트, 수집, 모니터, 워크플로 키의 조회용 해시는 키 자체로부터 다시 만들어지므로 이 키들은 계속 작동합니다.
- 비밀번호, API 키, 마스터 API 키, SCIM 베어러 토큰, 차단 목록 피드 시크릿은 텍스트로는 보관되지 않고 키로 만든 해시로만 보관되므로 다시 암호화할 수 없습니다. `ENCRYPTION_SECRET_PREVIOUS`가 설정되어 있는 동안에는 각각 계속 작동하며, 처음 사용될 때 새 키로 다시 해시됩니다.
- 로그인 토큰은 `ENCRYPTION_SECRET`으로 서명되므로 모든 사용자가 로그아웃되며, 모든 2단계 인증 백업 코드도 작동하지 않게 됩니다. 사용자는 다시 로그인하고 백업 코드를 새로 만들어야 합니다. 이미 보낸 비밀번호 재설정 링크와 확인 링크도 작동하지 않게 됩니다.
- 예외, 보안 탐지, 그리고 비공개 인시던트와 경고가 여는 에피소드는 `ENCRYPTION_SECRET`으로 만든 지문으로 묶입니다. 교체 후에 들어오는 것은 이전 그룹에 합쳐지지 않고 새 그룹을 시작합니다. 최종 사용자의 세션 리플레이를 검색하면 교체 전에 기록된 세션은 `ENCRYPTION_SECRET_PREVIOUS`가 설정되어 있는 동안에만 나옵니다. 사용자별 삭제 요청은 그 사람의 키 중 어느 것을 지정하든 교체 전과 후의 세션을 모두 삭제합니다.
- 교체 전에 만든 백업은 이전 키로만 복원됩니다. 이전 키를 그 백업과 함께 보관하세요.

시험 실행은 아무것도 바꾸지 않습니다. 암호화된 값이 든 행을 세고, 그중 일부가 이전 키로 복호화되는지 확인하며, 아직 다시 해시되지 않은 API 키와 SCIM 토큰, 그리고 그 뒤로 로그인하지 않은 사용자 수를 나열합니다. 어떤 이유로든 도중에 멈춘 교체는 같은 방법으로 다시 실행하면 이어서 진행됩니다. 이미 다시 암호화한 것은 새 키로 읽히므로 그대로 둡니다.

:::tabs
@tab Docker Compose
:::steps
### 교체가 하는 일 확인하기

OneUptime을 설치한 폴더에서 실행하세요:

```bash
npm run rotate-encryption-secret
```

`ENCRYPTION_SECRET`이 데이터베이스를 암호화한 키가 아니면 아무것도 바꾸지 않고 멈춥니다.

### 명령 하나로 교체하기

```bash
npm run rotate-encryption-secret -- --apply
```

시작하기 전에 확인을 묻습니다. 그런 다음 `config.env`의 복사본을 같은 폴더에 만들고, `ENCRYPTION_SECRET`에 새 임의의 값을, `ENCRYPTION_SECRET_PREVIOUS`에 이전 값을 넣은 뒤, 두 키로 OneUptime을 다시 시작하고 저장된 모든 값을 새 키로 다시 암호화합니다.

When `ENCRYPTION_SECRET` is read from a file (`ENCRYPTION_SECRET_FILE`), `npm run rotate-encryption-secret -- --apply` changes nothing and prints the steps to rotate it without putting either key in `config.env`: copy the current key into a second secret file, mount it for the app, set `ENCRYPTION_SECRET_PREVIOUS_FILE` in `config.env` to its path, put a new key (`openssl rand -hex 32`) in the file `ENCRYPTION_SECRET_FILE` names, then run `npm run rotate-encryption-secret -- --apply` again. When the rotation has no API keys or SCIM tokens left to hash again, remove `ENCRYPTION_SECRET_PREVIOUS_FILE` from `config.env`, remove the old key file, and run `npm start`.

### config.env에서 이전 키 빼기

가끔 `npm run rotate-encryption-secret`을 다시 실행하세요. 다시 해시할 API 키나 SCIM 토큰이 더 이상 나열되지 않거나 나열된 것을 새로 만들었다면, `config.env`에서 `ENCRYPTION_SECRET_PREVIOUS`를 빼고 `npm start`를 실행하세요. 그때까지 로그인하지 않은 사용자는 비밀번호를 재설정한 뒤 로그인합니다. 교체가 끝날 때까지 OneUptime은 이전 키 없이는 시작하지 않습니다. 이전 키를 다시 넣고 교체를 다시 실행하세요.
:::
@tab Kubernetes
:::steps
### 이전 키를 Secret에 보관하기

릴리스가 사용하는 값을 별도의 Secret에 복사하세요. 차트가 만든 Secret을 쓴다면:

```bash
kubectl create secret generic oneuptime-encryption-secret-previous -n <namespace> \
  --from-literal=encryption-secret="$(kubectl get secret <release>-secrets -n <namespace> -o jsonpath='{.data.encryption-secret}' | base64 -d)"
```

With the key in a file that `ENCRYPTION_SECRET_FILE` names (for example, mounted from a Secrets Store CSI volume), you do not need to copy the old key into a Kubernetes Secret: store the old key in a second file in the same secret store (such as `/mnt/secrets/encryption-secret-previous`) and point `encryptionSecretRotation.previousSecret.file` at it in the next step.

### 두 키로 파드 실행하기

새 키(`encryptionSecret`, 또는 `externalSecrets.encryptionSecret`이 가리키는 Secret)를 설정하고, 이전 키를 지정한 다음 업그레이드하세요:

```yaml title="values.yaml"
encryptionSecret: <the new key, from openssl rand -hex 32>
encryptionSecretRotation:
  previousSecret:
    existingSecret:
      name: oneuptime-encryption-secret-previous
      passwordKey: encryption-secret
```

모든 파드가 새 릴리스를 실행할 때까지 기다리세요. 아직 이전 키만으로 실행되는 파드가 쓰는 값은 교체가 다시 찾아야 합니다.

With the key in a file, which wins over `encryptionSecret`, leave `encryptionSecret` as it is: point `encryptionSecretRotation.previousSecret.file` at the mounted file holding the old key (which sets `ENCRYPTION_SECRET_PREVIOUS_FILE`, keeping the old key out of Kubernetes Secrets), upgrade, and wait for every pod to run the new release. Then put the new key in the file's secret store, and restart the pods, which read the file only as they start: `kubectl rollout restart deployment -n <namespace>`. The rotation Job mounts the same chart-wide volumes and reads both files:

```yaml title="values.yaml"
encryptionSecretRotation:
  previousSecret:
    file: /mnt/secrets/encryption-secret-previous
```

### 교체 Job 실행하기

`encryptionSecretRotation.runJob: true`로 한 번 더 업그레이드하세요. `<release>-rotate-encryption-secret-<revision>` Job이 저장된 모든 값을 새 키로 다시 암호화합니다. Job의 로그는 무엇을 했는지 알려 주고, 아직 다시 해시되지 않은 API 키와 SCIM 토큰을 나열합니다:

```bash
kubectl logs job/<release>-rotate-encryption-secret-<revision> -n <namespace>
```

실패하면 다시 업그레이드해 Job을 다시 실행하세요. 멈춘 곳부터 이어서 진행합니다.

### 릴리스에서 이전 키 빼기

Job의 로그나 이후 실행의 로그에 다시 해시할 API 키나 SCIM 토큰이 더 이상 나열되지 않으면, `runJob`을 다시 `false`로 설정하고 `encryptionSecretRotation.previousSecret`을 비운 다음 업그레이드하세요. 교체가 끝날 때까지 파드는 이전 키 없이는 시작하지 않습니다.
:::
:::

## 그 밖의 시크릿

아래 시크릿은 모두 OneUptime이 저장하는 것을 암호화하지 않으므로, 각각 설정만 바꿔서 변경할 수 있습니다. 다만 각 항목에 적힌 대가가 따릅니다.

`ONEUPTIME_SECRET`이나 `REGISTER_PROBE_KEY`가 설정되지 않았거나 아직 OneUptime 저장소에 들어 있는 값이거나, 데이터 저장소 비밀번호가 아직 그런 값인 동안에는 Admin Dashboard의 **OneUptime 상태** 페이지가 이를 알려 줍니다. 설정의 이름만 알려 주고 값은 절대 알려 주지 않습니다.

### ONEUPTIME_SECRET

OneUptime의 서비스들이 서로에게 제시하는 클러스터 키입니다. Docker Compose에서는 `config.env`에 새 값을 설정하고 `npm start`를 실행하세요. 모든 컨테이너가 새 값으로 다시 만들어집니다. Kubernetes에서는 `oneuptimeSecret`(또는 `externalSecrets.oneuptimeSecret`)을 설정하고 업그레이드하세요. 모든 파드가 새 릴리스를 실행할 때까지 이전 파드와 새 파드 사이의 호출은 거부됩니다.

### REGISTER_PROBE_KEY

프로브가 글로벌 프로브로 등록할 때 제시하는 키입니다. 이미 등록된 프로브는 계속 작동합니다. 설치 밖에서 실행하는 프로브는 그때부터 새 값으로 등록하므로 그곳에도 설정하세요. Docker Compose에서는 `config.env`에 설정하고 `npm start`를 실행하고, Kubernetes에서는 `registerProbeKey`(또는 `externalSecrets.registerProbeKey`)를 설정하고 업그레이드하세요.

### 프로브 키와 Runner 키

함께 제공되는 글로벌 프로브와 Runner는 `GLOBAL_PROBE_1_KEY`, `GLOBAL_PROBE_2_KEY`, `GLOBAL_RUNNER_KEY`를 제시하고, 시작할 때마다 이 키로 다시 등록합니다. `config.env`에 새 값을 설정하고 `npm start`를 실행하면 모니터링이 끊기지 않고 바뀝니다. 프로젝트에 추가한 프로브나 Runner에는 OneUptime이 만든 키가 있습니다. 프로브 페이지의 **프로브 키 재설정** 버튼이나 Runner 페이지의 **런북 에이전트 키 재설정** 버튼으로 새 키를 만든 다음, 그 키를 프로브나 Runner에 넘겨주세요. `ENCRYPTION_SECRET`을 교체해도 이 키들은 모두 계속 작동합니다.

### 데이터 저장소 비밀번호

`DATABASE_PASSWORD`는 PostgreSQL의 비밀번호이며, PostgreSQL은 데이터베이스를 만들 때만 이 값을 받습니다. 먼저 PostgreSQL에서 비밀번호를 바꾸고(`ALTER USER`), 같은 값을 `config.env`에 설정한 다음 `npm start`를 실행하세요. Docker Compose가 실행하는 ClickHouse와 Valkey는 시작할 때마다 `CLICKHOUSE_PASSWORD`와 `VALKEY_PASSWORD`를 받으므로, `config.env`에 새 값을 넣고 `npm start`를 실행하면 충분하며 ClickHouse의 데이터도 그대로 남습니다. OneUptime이 실행하지 않는 데이터 저장소는 먼저 그것을 관리하는 곳에서 새 비밀번호를 설정한 다음, OneUptime의 설정이나 Helm 값에 설정하세요.

### VAPID 키

`VAPID_PUBLIC_KEY`와 `VAPID_PRIVATE_KEY`(차트의 `vapid` 값)는 브라우저 푸시 알림에 서명합니다. 새 키 쌍으로 바꾸면 이전 키로 구독한 모든 브라우저가 알림을 받지 못하게 되므로, 사용자가 브라우저 알림을 다시 켜야 합니다. 두 키를 함께 설정한 다음 `npm start`를 실행하거나 업그레이드하세요.

### Let's Encrypt 계정 키

`LETS_ENCRYPT_ACCOUNT_KEY`(차트의 `letsEncrypt.accountKey` 또는 `letsEncrypt.existingSecret`)는 OneUptime이 사용자 지정 도메인의 인증서를 주문할 때 쓰는 계정입니다. 비워 두면 OneUptime이 키를 만들어 `ENCRYPTION_SECRET`으로 암호화해 저장합니다. 새 키는 새 계정입니다. 이미 발급된 인증서는 계속 작동하며, 갱신은 새 계정으로 주문합니다.
