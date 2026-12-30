# Kubernetes e Helm

Execute o OneUptime no seu próprio cluster Kubernetes com o chart do Helm. O seu servidor OneUptime serve esta página ele mesmo, por isso ela abre sem acesso à internet e descreve o chart da versão que você executa. Cada valor que o chart aceita está na documentação do próprio chart, no [Artifact Hub](https://artifacthub.io/packages/helm/oneuptime/oneuptime).

:::cards
- [Instalar o chart](#instalar-o-chart): Um arquivo de valores e dois comandos.
- [Fazer backup dos seus dados](#fazer-backup-dos-seus-dados): PostgreSQL e ClickHouse, num armazenamento fora do cluster.
- [Guardar as suas chaves](#guardar-as-suas-chaves): Aquilo sem o qual os seus backups não podem ser lidos.
- [Monitorar o OneUptime de fora](#monitorar-o-oneuptime-de-fora): Saiba quando ele para, a partir de outro lugar.
- [Solução de problemas](#solução-de-problemas): o diagnose.sh, os logs dos pods, a Integridade do OneUptime e o que verificar primeiro.
:::

## Instalar o chart

Crie um `values.yaml` com o nome de domínio ou o endereço IP que as pessoas vão usar, sem `http://`, e o tamanho a executar:

```yaml title="values.yaml"
host: oneuptime.example.com
# One team: small.
# Production: medium.
scale: small
```

`scale` dimensiona cada pod e cada volume. `small` executa um pod de cada serviço, para uma equipe ou um teste. `medium` executa dois de cada, com escalonamento automático, para produção. Com `scale: auto`, o chart escolhe entre os dois a partir dos nós do seu cluster. [Dimensionamento e planejamento de capacidade](/docs/installation/sizing) diz quanta telemetria cada um guarda. Sem `scale`, cada serviço executa um pod com pouca CPU e memória, e as notas da instalação dizem o que isso deixa de fora. Ou deixe um script ler o seu cluster e escrever `values.yaml` para você: veja [Ou deixe o configure.sh escrevê-lo](#ou-deixe-o-configuresh-escrevê-lo).

Depois instale o chart:

```bash
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install my-oneuptime oneuptime/oneuptime -f values.yaml
```

**Funcionou quando** `kubectl get pods` mostra todos os pods `Running` e o endereço abre o OneUptime. O [Guia de auto-hospedagem](/docs/installation/self-hosting-guide) continua a partir daí: HTTPS, a conta de administração e o e-mail, os SMS e as chamadas.

Para verificar de dentro do cluster, execute `helm test my-oneuptime --logs`. Ele pergunta ao OneUptime o que há de errado com ele, como um banco de dados que ele não alcança ou uma migração que falhou, e mostra cada problema com a sua correção. As etapas de configuração que um servidor novo ainda tem em aberto, como o e-mail e o HTTPS, são listadas e não o fazem falhar.

### Ou deixe o configure.sh escrevê-lo

O `configure.sh` lê o seu cluster, faz as mesmas perguntas que o instalador do Docker Compose e escreve um `values.yaml` comentado para o chart:

```bash
curl -fsSLO https://helm-chart.oneuptime.com/configure.sh
bash configure.sh
```

Ele pergunta o endereço que as pessoas vão abrir; como elas chegam ao OneUptime (o próprio balanceador de carga do chart, o seu controlador de ingress, o seu Gateway ou uma porta em cada nó); onde o HTTPS termina (no gateway do chart com um certificado da Let's Encrypt, no seu controlador de ingress, Gateway ou proxy, ou em nenhum lugar); o tamanho; bancos de dados próprios, se houver; e se alguma ferramenta de GitOps instala o chart. Cada pergunta oferece a resposta adequada ao cluster lido.

Ele lê o cluster do contexto atual do `kubectl` com `kubectl get` e não altera nada lá:

- os nós, para ver em qual nuvem eles rodam e o que `scale: auto` escolheria a partir deles;
- se um Service do tipo `LoadBalancer` recebe um endereço lá: os balanceadores de carga de uma nuvem, MetalLB ou Cilium;
- as classes de ingress, os Gateways e os ClusterIssuers do cert-manager;
- as StorageClasses: quando nenhuma é a padrão, ele avisa e oferece as que existem;
- o nível de Pod Security do namespace e se o cluster é OpenShift ou GKE Autopilot;
- se o KEDA ou o CloudNativePG já está rodando lá;
- para o que o endereço resolve.

Os valores que ele escreve indicam em uma palavra cada como as pessoas chegam ao OneUptime e onde o TLS termina, `exposure` e `tls`, com um comentário em cada configuração. Ele os verifica contra o chart com `helm template` e depois imprime o comando `helm upgrade --install` que instala o OneUptime com eles. Ele não pede nenhuma senha e não escreve nenhuma em arquivo. Bancos de dados próprios e uma ferramenta de GitOps que renderize o chart com `helm template` precisam de Secrets, e para esses casos ele escreve `oneuptime-secrets.sh`, os comandos `kubectl create secret` para executar uma vez antes da primeira instalação.

Para executá-lo sem perguntas, em CI por exemplo, defina `ONEUPTIME_HOST` e qualquer outra resposta como variável; `bash configure.sh --help` lista todas elas:

```bash
ONEUPTIME_HOST=oneuptime.example.com ONEUPTIME_EXPOSURE=ingress \
  ONEUPTIME_TLS=external ONEUPTIME_SCALE=medium bash configure.sh
```

Ele precisa de `kubectl` e `helm`, e de bash 3.2 ou posterior, o `/bin/bash` do macOS. Sem um cluster acessível, ele escreve os valores apenas a partir das suas respostas.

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

### Verificar a sua instalação

Quando algo não funciona, execute o `diagnose.sh` em um computador cujo `kubectl` alcança o cluster. Ele verifica uma instalação feita com o Helm como o doctor verifica o Docker Compose: cada pod e por que um deles não inicia, uma atualização que está travada, o PostgreSQL, o ClickHouse e o Valkey, o que o OneUptime diz que está errado com ele mesmo, o endereço que as pessoas abrem e o certificado dele, e o ingress. Ele só lê, e termina com o que encontrou, do mais grave ao menos grave, cada item com a sua correção. Todo OneUptime serve o script da própria versão:

```bash
curl -fsSL http://oneuptime.example.com/install/diagnose -o diagnose.sh
bash diagnose.sh
```

Ele mesmo encontra o release e o namespace dele; informe-os com `--namespace` e `--release` quando ele não conseguir. Enquanto o OneUptime não responde, baixe o script de `https://oneuptime.com/install/diagnose`, o da versão mais recente, que também verifica as versões anteriores. Ele sai com `1` quando algo precisa ser corrigido, e com `2` quando não conseguiu executar uma verificação.

### Verificar sem bash

Em um computador sem bash, inclusive no Windows, a [CLI do OneUptime](/docs/cli/index) verifica o release só com o `kubectl`:

```bash
oneuptime doctor --kubernetes
```

Ela encontra o release e o namespace dele como o `diagnose.sh` faz, e aceita `--namespace`, `--release`, `--context`, `--logs` e `--json` como ele. Ela verifica o que dá errado primeiro, com os ids que o `diagnose.sh` dá às descobertas dele e os mesmos códigos de saída: cada pod e por que um deles não inicia, os nós, o Job de migração de uma atualização, os volumes, o escalonamento automático, o que o chart encontrou nos seus values, o que o OneUptime diz que está errado com ele mesmo e o endereço que as pessoas abrem, a partir do seu computador. O `diagnose.sh` também verifica os bancos de dados de dentro dos pods deles, o uso de recursos e o ingress, e gera o pacote de suporte.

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

Com este agendamento, o backup do PostgreSQL é feito todos os dias às 03:00. O CloudNativePG não apaga os snapshots de volume antigos, por isso apague você mesmo os que já não precisa. [Recuperação de desastres](/docs/installation/disaster-recovery) diz quanto cada forma pode perder, e como ensaiar uma restauração.

### Avisar o OneUptime sobre os seus backups

O OneUptime não consegue ver os seus snapshots a menos que eles o avisem. Faça a sua ferramenta de backup executar este comando sempre que um backup terminar, com `failed` no lugar de `succeeded` para um que falhou:

```bash
kubectl exec deploy/my-oneuptime-app -- oneuptime backup-check-in succeeded
```

O comando roda no pod do app do OneUptime, que tem a chave do cluster, e avisa o OneUptime de que um backup acabou de terminar. Execute-o em qualquer lugar onde o `kubectl` alcance o seu cluster.

O comando também pode dizer o tamanho do backup, com `--size-bytes`, e quando ele terminou, com `--finished-at`, como `--finished-at 2026-12-04T03:00:00Z`. Sem `--finished-at`, o OneUptime usa a hora em que o comando roda.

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
                  - /usr/local/bin/oneuptime
                  - backup-check-in
                  - succeeded
                onError: Continue
```

Com qualquer outra ferramenta, termine com o comando o script que executa os seus backups, para que um backup que falhou também diga isso:

```bash
if <your backup command>; then outcome=succeeded; else outcome=failed; fi
kubectl exec deploy/my-oneuptime-app -- oneuptime backup-check-in "$outcome"
```

Se os seus backups não puderem executar o comando, clique em **Este servidor tem backup** no item Backups, e o OneUptime acredita na sua palavra.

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

Se o projeto do monitor [exige um segredo em toda requisição](/docs/monitor/incoming-request-monitor#exigir-um-segredo-em-toda-requisição), ou se outro serviço pede um token bearer, defina também esse segredo. Cada requisição então o leva, como `Authorization: Bearer`, e nenhum outro endereço o recebe:

```yaml title="values.yaml"
selfMonitoring:
  heartbeatUrl: https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
  heartbeatSecret: YOUR_SECRET
```

Sem segredo, ou com um errado, um projeto assim responde `401`, e **Integridade do OneUptime** avisa.

A URL contém a chave do monitor, então o chart a guarda num Secret, como guarda o segredo, e os pods do OneUptime leem os dois ali. Para usar um Secret seu no lugar, coloque nele a URL sob a chave `heartbeatUrl` e o segredo, se houver, sob `heartbeatSecret`. Depois informe apenas esse Secret:

```yaml title="values.yaml"
selfMonitoring:
  existingSecret:
    name: oneuptime-heartbeat
```

Aponte também um monitor HTTP para `https://<host>/status/health`. Ele responde `200` enquanto nada em **Integridade do OneUptime** precisar de correção, e `503` enquanto algo precisar, ou enquanto o OneUptime não souber dizer. Ele não exige login, então não diz mais do que `ok`, `degraded` ou `unknown`. `/status/database`, `/status/global-cache` e `/status/analytics-database` respondem `200` enquanto o PostgreSQL, o Valkey e o ClickHouse respondem.

## Solução de problemas

Comece pelo [`diagnose.sh`](#verificar-a-sua-instalação), em um computador cujo `kubectl` alcança o cluster. Ele verifica os pods, os bancos de dados, os volumes, o ingress e o endereço que as pessoas abrem, e depois imprime o que o OneUptime diz que está errado com ele mesmo, cada item com a sua correção e um link para o seu guia:

```bash
bash diagnose.sh
```

O Admin Dashboard lista as mesmas descobertas no topo da **Integridade do OneUptime**, e [Integridade do OneUptime](/docs/self-hosted/oneuptime-health) explica cada uma, com os comandos que a confirmam e a corrigem. `helm test my-oneuptime --logs` pede essas descobertas ao OneUptime de dentro do cluster, sem nada para baixar.

Para ver também os erros que cada pod do OneUptime registrou na última hora, cada linha com o seu pod e a sua hora, acrescente `--logs`. `--since` lê mais para trás, e `--component` lê os pods de um só componente, como os do nginx:

```bash
bash diagnose.sh --logs
bash diagnose.sh --logs --since 6h --component nginx
```

Ele lê cada réplica e cada contêiner, os contêineres de inicialização também, e, para um contêiner que reiniciou, a execução anterior ao reinício, cujo log diz por que ele parou. Cada componente mostra os seus últimos 10 erros e quantos houve. Sem o script, o `kubectl` lê os mesmos logs, já que todo pod do OneUptime tem o rótulo `appname=oneuptime`:

```bash
kubectl logs -l appname=oneuptime --all-containers --prefix --timestamps --since=1h --tail=-1 --ignore-errors | grep -iwE 'error|fatal|exception|panic|failed|unhandled'
```

Com um rótulo, o `kubectl logs` lê só as últimas 10 linhas de cada log, a menos que `--tail=-1` diga outra coisa, e para no primeiro pod que ainda está iniciando, a menos que `--ignore-errors` diga outra coisa.

### O que o chart avisa

`helm install` e `helm upgrade` terminam com os avisos do chart sobre os seus valores: e-mail recebido que é recusado, configurações que não chegam mais ao cache, uma segunda entrada que contorna o seu controlador de ingress, escalonamento automático que não consegue funcionar, e mais. Eles se perdem em um log de CI, e o Argo CD e o Flux nunca os mostram. O chart também os renderiza no ConfigMap `<release>-chart-findings`, que os pods do app montam: a **Integridade do OneUptime** lista cada aviso com a sua correção, e o `diagnose.sh` os imprime antes de qualquer outra coisa.

```bash
kubectl get configmap my-oneuptime-chart-findings -o yaml
```

Altere nos seus valores do Helm o valor que cada aviso nomeia e execute `helm upgrade`, ou sincronize a aplicação no Argo CD: um aviso some assim que o chart renderiza sem ele. Quando a **Integridade do OneUptime** diz que não conseguiu lê-los, execute `helm upgrade` ou sincronize de novo, para que o chart grave o ConfigMap de novo.

### Os pods não ficam prontos

```bash
kubectl get pods
kubectl describe pod <pod>
kubectl logs <pod> --previous --tail=200
```

- **Pending:** nenhum nó tem a CPU ou a memória que o pod pede, ou o volume claim dele não está vinculado. `kubectl describe pod` diz qual dos dois.
- **Running, mas não pronto:** ao iniciar, cada pod do app, dos workers, do gravador de telemetria e da ingestão espera até que o PostgreSQL responda, para que o Kubernetes não o reinicie. O log dele diz por que ele espera, como uma senha que o banco de dados recusa. Corrija nos seus valores do Helm o que a linha nomeia e depois execute `helm upgrade`. Nenhum pod espera pelo ClickHouse ou pelo Valkey: quando um deles não responde, o log do pod e **OneUptime Health** dizem isso. Depois de uma atualização, os novos pods também esperam as migrações da versão: veja [O Job de migração falhou](#o-job-de-migração-falhou).
- **CrashLoopBackOff:** o log da execução anterior ao último reinício diz por que ele parou, e o `diagnose.sh` nomeia o contêiner, como a última execução dele terminou e a primeira linha de erro do log dessa execução. `OOMKilled` no `kubectl describe pod` significa que ele precisa de mais memória: aumente `resources.limits.memory` na seção dele dos seus valores do Helm e depois execute `helm upgrade`.
- **ImagePullBackOff:** o cluster não consegue baixar a imagem. Verifique se os nós dele alcançam o registry.

O que os pods do app esperam, no log deles:

```bash
kubectl logs deployment/my-oneuptime-app | grep "Waiting for"
```

### O Job de migração falhou

Com o padrão do chart, `migrate.hook: false`, o `helm upgrade` retorna na hora: o Job de migração aplica em segundo plano as migrações de banco de dados da nova versão, e os novos pods esperam por elas, sem ficar prontos, enquanto os pods antigos continuam atendendo. Com `migrate.hook: true`, o `helm upgrade` espera o Job, e falha quando ele falha. O `diagnose.sh` diz quando o Job falhou, com o fim do log dele, ou quando ele roda há mais de 15 minutos. Leia o log dele:

```bash
kubectl get jobs -l app=my-oneuptime-migrate
kubectl logs -l app=my-oneuptime-migrate --prefix --tail=-1
```

Corrija o que o log nomeia e depois execute as migrações de novo, como mostra [Executar as migrações de novo](/docs/installation/upgrading#executar-as-migrações-de-novo).

### O endereço não abre, ou o certificado dele não é confiável

O `diagnose.sh` consulta o endereço que as pessoas abrem, de dentro do cluster e do seu computador, e diz o que encontrou. Depois, veja o que fica na frente do OneUptime:

```bash
kubectl get ingress,service
kubectl describe certificate -A
```

Com o seu próprio controlador de ingress (`ingress.enabled`), verifique se o Ingress tem um endereço e se o host dele é o seu `host`. Com o cert-manager, `kubectl describe certificate` diz por que um certificado não foi emitido ou renovado. [Ativar o HTTPS](/docs/installation/self-hosting-guide#ativar-o-https) cobre cada forma.

### Um volume está cheio

```bash
kubectl get pvc
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- df -h /var/lib/postgresql/data
kubectl exec my-oneuptime-clickhouse-shard0-0 -c clickhouse -- df -h /var/lib/clickhouse
```

Aumente o tamanho do volume nos seus valores do Helm, `postgresql.primary.persistence.size` ou `clickhouse.persistence.size`, e depois execute `helm upgrade`: o chart aumenta o claim no lugar quando a storage class dele permite. A limpeza automática, na página **ClickHouse** da Integridade do OneUptime, impede que o disco do ClickHouse encha.

### As tarefas em segundo plano não rodam

Os pods `app` rodam as tarefas em segundo plano, a menos que `worker.enabled` as mova para pods `my-oneuptime-worker`. Enquanto nenhum pod pega as tarefas de uma fila, os acionamentos e as notificações esperam:

```bash
kubectl get pods -l app=my-oneuptime-worker
kubectl logs deploy/my-oneuptime-worker --tail=200
```

[Quando nenhum servidor processa as filas](/docs/self-hosted/architecture#quando-nenhum-servidor-processa-as-filas) diz como fazer com que elas voltem a ser processadas.

### As atualizações ao vivo não chegam ao navegador

As páginas se atualizam sozinhas por um WebSocket para `/realtime/socket`, ou por long-polling onde um WebSocket não consegue abrir. O gateway do chart repassa os dois, e mantém as requisições de long-polling de cada página em um mesmo pod do app. Atrás do seu próprio controlador de ingress, verifique se:

- o Ingress aponta para o gateway, como acontece a menos que você defina `ingress.serviceName`;
- o controlador repassa os cabeçalhos `Upgrade` e `Connection`: o ingress-nginx e o Traefik fazem isso por padrão;
- o controlador mantém uma conexão aberta por mais de um minuto. Com `ingress.className: nginx`, o chart define timeouts de 300 segundos. Para outro controlador, defina os timeouts de leitura e de envio dele acima de 60 segundos em `ingress.annotations` e depois execute `helm upgrade`.

O topo da **Integridade do OneUptime** testa as atualizações ao vivo a partir do seu navegador, e diz o que as interrompeu.

## Próximos passos

:::cards
- [Guia de auto-hospedagem](/docs/installation/self-hosting-guide): De um cluster vazio a um servidor que avisa você.
- [Atualização](/docs/installation/upgrading): Faça backup antes de cada atualização.
- [Backups](/docs/installation/backups): Os backups agendados da Enterprise Edition.
- [Mover o OneUptime](/docs/installation/move): Do Docker Compose ou de outro cluster, com os seus dados e as suas chaves.
:::
