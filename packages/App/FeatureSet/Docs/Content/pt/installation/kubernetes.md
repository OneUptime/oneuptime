# Kubernetes e Helm

Execute o OneUptime no seu próprio cluster Kubernetes com o chart do Helm. O seu servidor OneUptime serve esta página ele mesmo, por isso ela abre sem acesso à internet e descreve o chart da versão que você executa. Cada valor que o chart aceita está na documentação do próprio chart, no [Artifact Hub](https://artifacthub.io/packages/helm/oneuptime/oneuptime).

:::cards
- [Instalar o chart](#instalar-o-chart): Um arquivo de valores e dois comandos.
- [Fazer backup dos seus dados](#fazer-backup-dos-seus-dados): PostgreSQL e ClickHouse, num armazenamento fora do cluster.
- [Guardar as suas chaves](#guardar-as-suas-chaves): Aquilo sem o qual os seus backups não podem ser lidos.
- [Monitorar o OneUptime de fora](#monitorar-o-oneuptime-de-fora): Saiba quando ele para, a partir de outro lugar.
:::

## Instalar o chart

Crie um `values.yaml` com o nome de domínio ou o endereço IP que as pessoas vão usar, sem `http://`:

```yaml title="values.yaml"
host: oneuptime.example.com
```

Depois instale o chart:

```bash
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install my-oneuptime oneuptime/oneuptime -f values.yaml
```

**Funcionou quando** `kubectl get pods` mostra todos os pods `Running` e o endereço abre o OneUptime. O [Guia de auto-hospedagem](/docs/installation/self-hosting-guide) continua a partir daí: HTTPS, a conta de administração e o e-mail, os SMS e as chamadas.

Para verificar de dentro do cluster, execute `helm test my-oneuptime --logs`. Ele pergunta ao OneUptime o que há de errado com ele, como um banco de dados que ele não alcança ou uma migração que falhou, e mostra cada problema com a sua correção. As etapas de configuração que um servidor novo ainda tem em aberto, como o e-mail e o HTTPS, são listadas e não o fazem falhar.

### Criar a conta de administração

A primeira conta de um servidor novo passa a ser o administrador principal dele, e só o link de cadastro que contém o token de configuração do servidor pode criá-la. O chart guarda o token no Secret `my-oneuptime-secrets`, e o `helm install` mostra o comando que mostra o link:

```bash
echo "http://oneuptime.example.com/accounts/register?setup=$(kubectl get secret my-oneuptime-secrets -o jsonpath='{.data.setup-token}' | base64 -d)"
```

Para que o OneUptime crie a conta ao iniciar, sem navegador, coloque a senha dela em um Secret e indique esse Secret no `values.yaml`:

```bash
kubectl create secret generic oneuptime-first-admin --from-literal=password='<15 to 100 characters>'
```

```yaml title="values.yaml"
firstAdmin:
  email: you@example.com
  existingSecret:
    name: oneuptime-first-admin
```

Quando o servidor já tem uma conta, nenhum dos dois é usado, e você pode apagar esse Secret. Para que o cadastro fique desligado desde a primeira inicialização, de modo que só pessoas convidadas para um projeto possam criar uma conta, defina também `disableSignup: true`. O OneUptime lê isso uma vez, enquanto o servidor é novo: daí em diante, quem decide é **Permitir cadastro** em **Configurações > Autenticação** no Admin Dashboard.

## Fazer backup dos seus dados

O OneUptime guarda os seus dados nos volumes persistentes do cluster: o PostgreSQL contém os seus projetos, monitores, incidentes, páginas de status e usuários, e o ClickHouse os seus logs, traces e métricas. Faça backup dos dois num armazenamento fora do cluster, de uma destas formas:

- **Os backups agendados da Enterprise Edition.** Configure-os no Admin Dashboard, em **Configurações > Backups**. Veja [Backups](/docs/installation/backups).
- **Os backups dos volumes persistentes do seu provedor de nuvem**, como snapshots agendados dos discos do PostgreSQL e do ClickHouse.
- **Os backups por snapshot de volume do CloudNativePG**, quando o PostgreSQL roda no operador CloudNativePG. Ative-os no `values.yaml` e depois aplique a mudança:

```yaml title="values.yaml"
postgresOperator:
  cnpg:
    enabled: true
    backup:
      enabled: true
      schedule: "0 0 3 * * *"
```

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

Com este agendamento, o backup do PostgreSQL é feito todos os dias às 03:00. O CloudNativePG não apaga os snapshots de volume antigos, por isso apague você mesmo os que já não precisa.

### Avisar o OneUptime sobre os seus backups

OneUptime cannot see your snapshots unless they tell it. Have your backup tool run this command each time a backup finishes, with `failed` in place of `succeeded` for one that failed:

```bash
kubectl exec deploy/my-oneuptime-app -- node scripts/backup-check-in.js succeeded
```

The command runs in the OneUptime app pod, which holds the cluster key, and tells OneUptime that a backup finished just then. Run it wherever `kubectl` reaches your cluster.

The command can also say how big the backup was, with `--size-bytes`, and when it finished, with `--finished-at`, such as `--finished-at 2026-12-04T03:00:00Z`. Without `--finished-at`, OneUptime takes the time the command runs.

O item Backups da página **Configuração do servidor** do Admin Dashboard mostra então quando o último backup terminou. Ele avisa quando o último falhou e mostra os seus backups como desatualizados quando nenhum termina há 7 dias.

Com os backups do CloudNativePG ligados, o chart avisa o OneUptime por você: a cada hora, um pequeno CronJob informa como foi o mais recente. Para desligar isso, defina `postgresOperator.cnpg.backup.reportToOneUptime.enabled: false`.

Com o Velero, adicione um hook pós-backup ao seu Schedule. O Velero o executa no pod do app do OneUptime, que tem a chave do cluster, depois de fazer o backup desse pod. Ele diz ao OneUptime que um backup rodou, mas não se cada parte dele funcionou:

```yaml title="velero-schedule.yaml"
apiVersion: velero.io/v1
kind: Schedule
metadata:
  name: oneuptime
  namespace: velero
spec:
  schedule: "0 3 * * *"
  template:
    includedNamespaces:
      - default # OneUptime's namespace
    hooks:
      resources:
        - name: tell-oneuptime
          labelSelector:
            matchLabels:
              app: my-oneuptime-app
          post:
            - exec:
                container: my-oneuptime-app
                command:
                  - node
                  - /usr/src/app/scripts/backup-check-in.js
                  - succeeded
                onError: Continue
```

With any other tool, end the script that runs your backups with the command, so that a failed backup says so too:

```bash
if <your backup command>; then outcome=succeeded; else outcome=failed; fi
kubectl exec deploy/my-oneuptime-app -- node scripts/backup-check-in.js "$outcome"
```

If your backups cannot run the command, click **This server is backed up** on the Backups item instead, and OneUptime takes your word for it.

## Guardar as suas chaves

O que o OneUptime cifra só pode ser lido com o `encryptionSecret` com que foi cifrado. Defina você mesmo `oneuptimeSecret` e `encryptionSecret` no `values.yaml`, para que nenhuma atualização os substitua, e guarde uma cópia com os seus backups, fora do cluster:

```yaml title="values.yaml"
oneuptimeSecret: <random string>
encryptionSecret: <random string>
```

## Monitorar o OneUptime de fora

O OneUptime avisa os seus administradores principais quando o e-mail, as sondas ou os bancos de dados dele falham, mas avisa de dentro. Quando o cluster, o PostgreSQL, o Valkey ou os pods de worker param, nada dentro dele consegue avisar ninguém. Por isso, monitore-o também de outro lugar: do OneUptime Cloud, de um segundo OneUptime ou de qualquer serviço de disponibilidade.

Envie um heartbeat: uma requisição que o OneUptime envia a cada minuto enquanto está bem, ou seja, enquanto o PostgreSQL, o ClickHouse e o Valkey respondem e um servidor assume os seus jobs em segundo plano. No OneUptime Cloud ou em outro OneUptime, [crie um monitor de requisições recebidas](/docs/monitor/incoming-request-monitor#criar-um-monitor-de-requisições-recebidas) que fique offline quando nenhuma requisição chegar, como em [Alertar quando os pings param](/docs/monitor/incoming-request-monitor#marcar-como-offline-se-não-houver-heartbeat-em-10-minutos-um-interruptor-de-homem-morto). Coloque a URL de heartbeat dele no `values.yaml` e depois aplique a mudança:

```yaml title="values.yaml"
selfMonitoring:
  heartbeatUrl: https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
```

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

Cada requisição é um POST da versão do OneUptime, e nada mais. O topo de **Integridade do OneUptime** no Admin Dashboard mostra quando a última foi enviada e o que a URL respondeu.

Aponte também um monitor HTTP para `https://<host>/status/health`. Ele responde `200` enquanto nada em **Integridade do OneUptime** precisar de correção, e `503` enquanto algo precisar, ou enquanto o OneUptime não souber dizer. Ele não exige login, então não diz mais do que `ok`, `degraded` ou `unknown`. `/status/database`, `/status/global-cache` e `/status/analytics-database` respondem `200` enquanto o PostgreSQL, o Valkey e o ClickHouse respondem.

## Próximos passos

:::cards
- [Guia de auto-hospedagem](/docs/installation/self-hosting-guide): De um cluster vazio a um servidor que avisa você.
- [Atualização](/docs/installation/upgrading): Faça backup antes de cada atualização.
- [Backups](/docs/installation/backups): Os backups agendados da Enterprise Edition.
:::
