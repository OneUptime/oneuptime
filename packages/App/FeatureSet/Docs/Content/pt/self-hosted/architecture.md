# Arquitetura

Uma instalação auto-hospedada do OneUptime é um punhado de contêineres: um ingress por onde entra cada requisição, uma imagem de aplicação que faz o trabalho, sondas que executam as verificações dos seus monitores e os armazenamentos de dados. Esta página mostra como eles se encaixam, o que cada um faz e quais conexões atravessam a sua rede.

```mermaid title="Uma instalação auto-hospedada do OneUptime"
flowchart TB
    People["Pessoas e<br/>navegadores"]
    Senders["Emissores de<br/>telemetria:<br/>OpenTelemetry,<br/>Fluent Bit,<br/>syslog, agentes"]
    Targets["O que você<br/>monitora:<br/>interno e público"]
    subgraph Install["Sua rede"]
        direction TB
        Ingress["Ingress<br/>(Nginx, TLS)"]
        App["Aplicação<br/>dashboards,<br/>páginas de status,<br/>API, ingestão,<br/>tarefas em<br/>segundo plano"]
        Runner["Runner global"]
        Probe["Sondas"]
        subgraph Data["Armazenamentos de dados"]
            direction LR
            Postgres[("PostgreSQL<br/>configuração,<br/>estado e filas")]
            ClickHouse[("ClickHouse<br/>logs, métricas,<br/>traces")]
            Valkey[("Valkey<br/>(opcional)<br/>cache, contadores<br/>e bloqueios")]
        end
    end
    People -->|"HTTPS"| Ingress
    Senders -->|"OTLP, HTTPS"| Ingress
    Ingress --> App
    Runner -->|"assumir<br/>tarefas,<br/>enviar<br/>resultados"| App
    Probe -->|"buscar<br/>trabalho,<br/>enviar<br/>resultados"| App
    Probe -->|"HTTP, TCP, ping,<br/>DNS, SNMP"| Targets
    App --> Postgres
    App --> ClickHouse
    App --> Valkey
    Targets ~~~ Probe
```

## O que isto mostra

- As pessoas chegam ao OneUptime pelo **ingress**, que termina o TLS e encaminha cada requisição para a aplicação: o Dashboard, as páginas de status, a API e cada endpoint de ingestão para onde a telemetria é enviada.
- A **aplicação** guarda o seu estado e as filas das suas tarefas em segundo plano no PostgreSQL, e a telemetria no ClickHouse. O seu cache, os seus contadores e os seus bloqueios ficam no Valkey (o fork com licença BSD do Redis 7.2) onde há um em execução, que então também transmite as atualizações ao vivo. O chart do Helm executa um. O Docker Compose só faz isso se você o ativar, e caso contrário a própria aplicação os guarda.
- As **sondas** podem rodar dentro do seu cluster (recomendado) e/ou em outro ponto da sua rede. Elas podem monitorar:
  - Serviços internos/privados atrás do seu firewall.
  - Recursos externos/públicos na internet.
- Os resultados das sondas são enviados para a aplicação, enfileirados no PostgreSQL e processados pelas tarefas em segundo plano para os seus armazenamentos de dados. Uma sonda em outro ponto da sua rede chega à aplicação pelo ingress, na sua URL do OneUptime.
- A telemetria (métricas, traces, logs e mais) é ingerida pela mesma aplicação e armazenada no ClickHouse.

> [!NOTE]
> Se você usa PostgreSQL, Valkey (ou Redis) ou ClickHouse externos em vez dos incluídos, a aplicação se conecta aos seus endpoints externos. O fluxo lógico continua o mesmo.

## Os componentes

| Componente | Serviço do Docker Compose | Chart do Helm | O que faz |
| --- | --- | --- | --- |
| Ingress | `ingress` | `nginx` | Termina o TLS, atende o seu nome de host e os domínios das suas páginas de status e encaminha cada requisição para a aplicação. |
| Aplicação | `app` | `app` | O Dashboard, as páginas de status, os endpoints de API e de ingestão e, a menos que você os separe, as tarefas em segundo plano. |
| Worker | Parte de `app` | `worker` (desligado por padrão) | As tarefas em segundo plano, em pods próprios, para que o processamento pesado das filas nunca concorra com as requisições à API. |
| Critical worker | Parte de `app` | `criticalWorker` (ligado a partir do perfil de escala medium) | Os acionamentos e os escalonamentos de plantão, os resultados das sondas, as avaliações dos monitores de telemetria e os acompanhamentos dos novos incidentes, em pods próprios, para que uma enxurrada de telemetria não possa deixá-los lentos. |
| Telemetry writer | Parte de `app` | `telemetryWriter` (desligado por padrão) | Uma camada de tamanho fixo que faz cada inserção no ClickHouse, para que as inserções continuem limitadas por mais que os workers escalem. |
| Sonda | `probe-1` | `probes` | Executa as verificações dos monitores e envia os resultados de volta. Cada sonda incluída é uma sonda global que todos os projetos podem usar. |
| Browser runner | `browser-runner` | `browserRunner` de cada uma das `probes` | Os navegadores em que uma sonda executa os monitores sintéticos dela, ao lado da sonda. Só essa sonda o alcança. |
| Runner global | `global-runner` | `globalRunner` | Um [Runner global](/docs/runbooks/agents#runners-globais): executa as etapas JavaScript de todos os projetos que não escolhem um Runner próprio, cada uma em um sandbox que só alcança a internet, e as correções de código da OneUptime AI em todo repositório de código que não escolhe nenhum. Tem a sua própria chave e nada mais do servidor. Os passos Bash, SSH e kubectl rodam em [Runners](/docs/runbooks/agents) que você instala onde eles devem rodar. |
| PostgreSQL | `postgres` | `postgresql`, ou `postgresOperator.cnpg` | Projetos, monitores, incidentes, usuários e todas as outras configurações e estados. As filas das tarefas em segundo plano. |
| ClickHouse | `clickhouse` | `clickhouse`, ou `clickhouseOperator.altinity` | Logs, métricas, traces, exceções, perfis e logs de monitores. |
| Valkey | `valkey` | `valkey`, desativado por padrão | O cache, os contadores, os bloqueios e o estado de curta duração, como os recibos de push pendentes, onde há um em execução. Mais de uma réplica da aplicação precisa dele. |
| ClamAV | `clamav` | `clamav` (desligado por padrão) | Verifica se há malware nos arquivos que as pessoas enviam antes de serem armazenados. Só é executado quando você o ativa: `COMPOSE_PROFILES=clamav` com o Docker Compose, `clamav.enabled` com o Helm. |
| SIP Voice Gateway | `sip-voice-gateway` | `sipVoiceGateway` (desligado por padrão) | Faz as chamadas telefônicas do OneUptime pelo seu próprio sistema telefônico SIP, com a fala gerada no servidor, para uma instalação que não consegue alcançar um provedor de telefonia (veja [SMS e chamadas em rede isolada](/docs/self-hosted/air-gapped-sms-and-calls)). Só é executado quando você o ativa: `COMPOSE_PROFILES=sip-voice-gateway` com o Docker Compose, `sipVoiceGateway.enabled` com o Helm. |

Todos os papéis da aplicação são a mesma imagem: o Docker Compose os executa em um único contêiner `app`, e o chart do Helm pode executar o worker e o telemetry writer como deployments próprios. Para dimensionar cada camada, veja [Dimensionamento e planejamento de capacidade](/docs/installation/sizing).

## As tarefas em segundo plano

A maior parte do que o OneUptime faz por conta própria roda como tarefas em segundo plano, por filas no PostgreSQL: os acionamentos e os escalonamentos de plantão, as verificações de heartbeat, as notificações aos assinantes, os resultados das sondas, os workflows, os runbooks e os alertas que o OneUptime envia aos administradores mestres sobre ele mesmo.

Um servidor processa as filas, a menos que rode com `DISABLE_QUEUE_WORKERS=true`:

- **Docker Compose:** o contêiner `app` as processa. Com o perfil `worker` do `docker-compose.scale.yml`, defina `DISABLE_QUEUE_WORKERS=true`, e os contêineres `worker` as processam no lugar dele.
- **Kubernetes:** os pods `app` as processam. Com `worker.enabled`, o chart define `DISABLE_QUEUE_WORKERS=true` nos pods `app`, e os pods `<release>-worker` as processam no lugar deles.

`WORKER_QUEUES` nomeia as filas de que um servidor pega tarefas, para que as tarefas que acionam pessoas rodem separadas da telemetria em massa. A partir do perfil de escala medium, o chart executa pods `<release>-critical-worker`, que pegam sozinhos os acionamentos e os escalonamentos de plantão, os resultados das sondas, as avaliações dos monitores de telemetria e os acompanhamentos de novos incidentes (`WORKER_QUEUES=critical`), e os pods `app` e `worker` deixam essas filas para eles (`WORKER_QUEUES=-critical`): uma enxurrada de telemetria então não consegue atrasar os acionamentos. No Docker Compose, o perfil `critical-worker` do `docker-compose.scale.yml` faz o mesmo.

Na Enterprise Edition, **Admin Dashboard > Integridade do OneUptime > Filas em segundo plano** mostra quantos workers pegam as tarefas de cada fila, e a versão que cada um executa.

### Quando nenhum servidor processa as filas

Quando nenhum servidor pega tarefas de uma fila, as tarefas dela esperam e nenhuma roda, mas a fila parece calma: de cada tarefa agendada só uma execução espera ali, a próxima, então quase nada conta como esperando. O topo da **Integridade do OneUptime**, o `npm run doctor` e o `HelmChart/Public/diagnose.sh` nomeiam essas filas, como algo a corrigir quando os acionamentos de plantão ou as notificações estão entre elas. Eles também dizem quando as tarefas agendadas de uma fila estão mais de cinco minutos atrasadas embora um worker esteja conectado, e quando as próprias verificações do OneUptime, que enviam aos administradores mestres os alertas e os e-mails de capacidade deles, não rodam há 15 minutos.

Para que um servidor volte a processar as filas:

- **Docker Compose:** defina `DISABLE_QUEUE_WORKERS=false` no `config.env`, para que o contêiner `app` as processe. Ou mantenha os contêineres `worker`: coloque `COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml` e `COMPOSE_PROFILES=worker` no `config.env`, para que o `npm start` e o `npm run update` os mantenham. Depois execute `npm start`. Se os contêineres `worker` rodam, leia o log deles com `npm run logs -- worker`.
- **Kubernetes:** veja por que os pods de worker não pegam tarefas:

  ```bash
  kubectl get pods -l app=<release>-worker
  kubectl logs deploy/<release>-worker
  ```

  Pods que reiniciam sem parar muitas vezes estão com pouca memória: aumente `worker.resources` e depois execute `helm upgrade`.

Quando as filas são as que `WORKER_QUEUES=-critical` deixa para os workers críticos (`WorkerCritical`, `MonitorIngest`, `TelemetryMonitorEvaluation` e `RecordCreatedFollowUp`), a correção nomeia os workers críticos. No Docker Compose, verifique se o `COMPOSE_PROFILES` nomeia `critical-worker`, execute `npm start` e leia o log deles com `npm run logs -- critical-worker`: as tarefas dessas filas dizem ali por que falham. No Kubernetes, veja da mesma forma por que os pods `<release>-critical-worker` não pegam tarefas, e no log deles por que as tarefas dessas filas falham; aumente `criticalWorker.resources` para pods que reiniciam sem parar. Quando os workers críticos ficam para trás, a Integridade do OneUptime nomeia `CRITICAL_WORKER_REPLICAS` no Docker Compose, e `criticalWorker.keda.maxReplicas` ou `criticalWorker.replicaCount` no Kubernetes.

O OneUptime conta os workers no PostgreSQL, onde cada um informa a cada 30 segundos que pega tarefas de uma fila. Quando isso não pode ser lido, o OneUptime diz isso em vez de dizer que as filas estão saudáveis: o topo da **Integridade do OneUptime**, o `npm run doctor` e o `HelmChart/Public/diagnose.sh` nomeiam **Workers das filas** como uma verificação que não pôde rodar, e a página Filas em segundo plano mostra os workers delas como desconhecidos.

### Quando uma tarefa agendada para ou continua falhando

O OneUptime roda umas 240 tarefas agendadas nessas filas: os escalonamentos de plantão, as verificações de heartbeat, a retenção, a renovação de certificados e, na Enterprise Edition, os backups. Cada execução registra no PostgreSQL quando começou, quanto tempo levou e como terminou, quer você envie ou não a telemetria do próprio OneUptime para algum lugar. **Admin Dashboard > Integridade do OneUptime > Tarefas agendadas** lista cada tarefa, em todas as edições, com o agendamento dela, a última execução, como ela terminou e quantas execuções seguidas falharam.

O topo da **Integridade do OneUptime**, o `npm run doctor` e o `HelmChart/Public/diagnose.sh` nomeiam:

- uma tarefa que não começou durante três dos seus intervalos: a próxima execução dela pode não ter sido enfileirada. Uma tarefa em uma fila que nenhum servidor processa fica para a descoberta dessa fila, acima.
- uma tarefa cujas três últimas execuções falharam ou estouraram o tempo, com o último erro dela. Uma execução que falha não roda de novo: a próxima execução agendada da tarefa é a nova tentativa.
- uma tarefa cujas três últimas execuções foram puladas porque a execução anterior ainda estava em andamento: uma execução leva mais tempo do que o agendamento da tarefa permite, então a tarefa roda com menos frequência do que o agendamento diz.

Uma tarefa que não começou, ou que continua falhando, é algo a corrigir quando é uma tarefa de plantão, de escalonamento ou de heartbeat, e merece uma olhada nos outros casos. Uma tarefa que é pulada merece uma olhada. Uma tarefa que o despachante dela só roda quando há trabalho, como uma tarefa de notificação de proprietários, nunca é apontada como parada: o despachante dela, sim. Em uma instalação nova, uma tarefa sem nenhuma execução registrada só é nomeada depois que três dos seus intervalos se passaram.

Uma tarefa que parou volta a rodar assim que a próxima execução dela é enfileirada: cada servidor que processa as filas enfileira, ao iniciar, a próxima execução de cada tarefa, e enfileira de novo uma execução que sumiu em poucos segundos depois da hora dela. Ele registra cada execução que não conseguiu enfileirar como um erro, com `Could not queue the run of`. Para ver por que uma tarefa falha, procure o nome dela no log desses servidores:

- **Docker Compose:** `npm run logs -- app`, ou `npm run logs -- worker` quando os contêineres `worker` processam as filas.
- **Kubernetes:** `kubectl logs deploy/<release>-app`, ou `kubectl logs deploy/<release>-worker` quando `worker.enabled` está definido.

### Quando as tarefas em segundo plano continuam falhando

Cada tarefa em segundo plano que falha de vez, depois da última tentativa, é guardada no PostgreSQL pela fila dela, com os dados dela, o último erro e as últimas linhas que ela registrou, ambos sem os segredos. Uma fila guarda as suas 100 últimas tarefas com falha, `MonitorIngest` e `TelemetryMonitorEvaluation` as 50 últimas, e o registro de auditoria mais, como descrito abaixo. Uma execução que para no limite de tempo e retorna dentro da sua tolerância não é uma falha.

**Admin Dashboard > Integridade do OneUptime > Filas em segundo plano** lista, em todas as edições, as tarefas em segundo plano que falharam na última hora: quantas vezes cada uma falhou nos últimos 15 minutos e na hora, quando falhou pela primeira e pela última vez, e por que falhou pela última vez. Só contam as tarefas com falha que a fila guarda. Quando 10 ou mais tarefas de uma fila falharam nos últimos 15 minutos, o topo da **Integridade do OneUptime**, o `npm run doctor` e o `HelmChart/Public/diagnose.sh` nomeiam essa fila, a tarefa que falhou por último e o erro dela, como algo que merece uma olhada. Na Enterprise Edition, **Admin Dashboard > Integridade do OneUptime > Filas em segundo plano** mostra essa fila como com falha, e uma fila com menos falhas na última hora com quantas foram. As tarefas com falha que uma fila guarda, por mais antigas que sejam, não a deixam mais vermelha.

Para ver por que as tarefas falham, leia o erro que a lista mostra, e depois o log dos servidores que processam as filas, com os comandos acima: cada falha é registrada como `Queue job failed`, com o nome da tarefa. Corrija o que o erro nomeia, muitas vezes um servidor de e-mail, um webhook ou outro serviço que recusa o OneUptime. Quando as tarefas param de falhar, as contagens caem conforme a hora passa.

Depois de corrigir, rode de novo as tarefas que falharam. Cada tarefa da lista tem **Tentar novamente**, que roda mais uma vez cada tarefa com falha dela, e **Descartar**, que as remove com os dados delas depois que você confirma. Os dois agem em todas as tarefas com falha dela que a fila guarda, por mais antigas que sejam. Na Enterprise Edition, **Ver falhas** ao lado de uma fila em **Filas em segundo plano** mostra as tarefas com falha dela, com **Tentar todas de novo** e **Descartar todas**. Só um administrador mestre pode usá-los, e **Admin Dashboard > Integridade do OneUptime > Log de integridade** registra cada uso: quem, qual fila e tarefa, e quantas tarefas. Você não precisa mais do painel das filas (`ENABLE_QUEUE_DASHBOARD`) para isso.

### Quando as entradas do registro de auditoria não puderam ser armazenadas

Um worker armazena cada entrada do registro de auditoria no ClickHouse. Quando o ClickHouse recusa a inserção, a tarefa que guarda a entrada é tentada de novo por cerca de um dia. Uma tarefa que ainda falha é guardada com as tarefas com falha do registro de auditoria, as 10.000 mais recentes, por mais antigas que sejam: reinícios, implantações e novos workers não as removem mais. As entradas dela não são armazenadas em nenhum outro lugar.

Enquanto o registro de auditoria guarda alguma, o topo da **Integridade do OneUptime** e o `npm run doctor` dizem isso, com pelo menos quantas entradas: cada tarefa guarda uma entrada ou mais. Quando o ClickHouse voltar a aceitar inserções, por exemplo quando o disco dele tiver espaço, escolha **Tentar novamente** abaixo dessa descoberta, na primeira página da **Integridade do OneUptime**. Cada tarefa roda mais uma vez, e as entradas dela aparecem no registro de auditoria quando um worker as armazena, com a hora em que são armazenadas. Na Enterprise Edition, **Tentar todas de novo** nas falhas da fila `AuditLogWrite` em **Filas em segundo plano** também faz isso. **Descartar** remove as entradas de vez. Só um administrador mestre pode fazer qualquer um dos dois, e **Admin Dashboard > Integridade do OneUptime > Log de integridade** registra cada uso.

### Quando um processo continua reiniciando

Cada processo de servidor do OneUptime (o app, e o worker, a ingestão e o telemetry writer onde rodam separados) informa ao Valkey a cada 10 segundos: a versão dele, a memória dele e por quanto tempo o event loop dele ficou bloqueado. **Admin Dashboard > Integridade do OneUptime > Processos** os lista, em todas as edições, com como cada execução das últimas 24 horas terminou: parou, terminou sem um desligamento limpo, travou, ou falhou ao iniciar, com a primeira linha do erro. Uma inicialização que falhou continua listada por um dia, para que você ainda possa ler o motivo depois de corrigi-lo.

O topo da **Integridade do OneUptime**, o `npm run doctor` e o `HelmChart/Public/diagnose.sh` dizem quando:

- um contêiner ou pod reiniciou 3 vezes ou mais em uma hora depois de execuções que terminaram sem um desligamento limpo, travaram ou falharam ao iniciar. A partir de 10 vezes, é algo a corrigir. Uma atualização gradual, um aumento de escala e `docker compose restart` não contam: eles param cada processo de forma limpa, ou iniciam pods novos;
- um processo usou mais de 90% do limite de memória do contêiner dele em cada um dos três últimos relatórios ou, se é de uma versão mais antiga, que roda Node.js, mais de 90% do heap;
- o event loop de um processo ficou bloqueado por um segundo ou mais em cada um dos três últimos relatórios;
- nenhum processo de um papel informou nada há algum tempo, e os últimos não pararam de forma limpa.

Uma execução que terminou sem um desligamento limpo foi encerrada à força: na maioria das vezes por falta de memória, às vezes por uma verificação de integridade que falhou ou por um nó perdido. Quando ela usou por último 90% ou mais da memória, o OneUptime diz que ela provavelmente ficou sem memória. Para dar mais memória a um processo:

- **Docker Compose:** Os contêineres do OneUptime não têm limite de memória, então dê mais memória ao servidor. Em um servidor pequeno, ative em vez disso o perfil de pouca RAM: defina `ONEUPTIME_COMPOSE_OVERLAY=low-ram` e `SERVER_PRODUCTS=monitoring-and-status-pages` no `config.env` e depois execute `npm start`. Com esse perfil, cada contêiner tem um limite de memória: para aumentar o do aplicativo, defina `mem_limit` em `app` no `docker-compose.override.yml` e depois execute `npm start`. Leia o que um contêiner registrou antes de parar com `docker compose logs app`.
- **Kubernetes:** aumente `app.resources.limits.memory` nos seus values (o mesmo em `worker`, `telemetryWriter` ou `ingest` para esses pods) e depois execute `helm upgrade`. Leia o que um pod registrou antes do último reinício com `kubectl logs --previous <pod>`.

Com o Valkey fora do ar, a página não consegue listar os processos, e a Integridade do OneUptime os lista entre as verificações que não pôde executar.

### Quando partes do OneUptime executam versões ou configurações diferentes

Depois de uma atualização, uma parte do OneUptime que não a acompanhou continua executando a versão antiga: um pod novo que não consegue baixar a imagem deixa o antigo atendendo, um worker fixado em uma tag mais antiga, um contêiner que não foi recriado, uma sonda global ou um Runner que você mesmo iniciou. **Admin Dashboard > Integridade do OneUptime > Versões** lista, em todas as edições, a versão, o build e a edição deste servidor, cada processo de servidor, cada sonda global e as réplicas dela, cada Runner global, e a versão que o PostgreSQL, o ClickHouse e o Valkey informam. Uma parte em uma versão diferente da do servidor é marcada, com como atualizá-la.

**Admin Dashboard > Integridade do OneUptime > Sondas globais** lista juntos as sondas globais e os Runners globais, em todas as edições: se cada um está conectado, a versão dele comparada à do servidor e quando foi visto pela última vez. A linha de uma sonda global também diz quando ela está atrasada, quantas das réplicas dela informam, quantas delas estão com problemas, o quanto estão ocupadas, quantos resultados descartaram e o autoscaler que as executa. As descobertas da Integridade do OneUptime que nomeiam uma sonda ou um Runner ficam na linha dele, e cada uma abre a visão geral, onde está a correção. Enquanto Runbooks e Código estão ambos desativados, nenhum trabalho roda em um Runner, então nenhum é listado.

**Admin Dashboard > Integridade do OneUptime > Sondas globais** lista, em todas as edições, em **Réplicas das sondas**, cada réplica de cada sonda conectada que informou nos últimos 5 minutos, com o que ela informou: a versão, quando informou pela última vez, o que está errado com ela e desde quando roda, quantas verificações, verificações de navegador sintéticas e consultas a dispositivos de rede ela executa ao mesmo tempo, do máximo permitido, os resultados esperando para ser enviados e os que descartou desde que iniciou, a sua maior parada, a memória, e se consegue fazer ping e executar um navegador. O número de que trata uma descoberta da Integridade do OneUptime é marcado: em vermelho onde resultados ou verificações se perderam, em âmbar nos outros casos. A Integridade do OneUptime lê primeiro as réplicas de cada sonda global conectada, depois as das sondas personalizadas que informaram por último, até 200 sondas no total, para que as descobertas de uma sonda global nunca fiquem de fora quando muitas sondas personalizadas estão conectadas.

Cada processo de servidor também informa o que lê das próprias configurações. O topo da **Integridade do OneUptime**, o `npm run doctor` e o `HelmChart/Public/diagnose.sh` dizem quando:

- processos de servidor executaram versões diferentes lado a lado por mais de 10 minutos, nomeando os papéis e os hosts em cada versão. Uma atualização gradual substitui os pods em minutos e não é informada;
- uma configuração que todos os processos precisam compartilhar difere entre eles por mais de 10 minutos: `ENCRYPTION_SECRET`, `ONEUPTIME_SECRET`, `DATABASE_NAME`, `CLICKHOUSE_DATABASE`, `HOST` e `HTTP_PROTOCOL`, e `SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY` entre os processos de app, de ingestão e de worker. A descoberta nomeia a configuração e os processos de cada lado, nunca um valor. Cada processo compara uma impressão digital com chave, nunca o valor nem um hash simples dele, e as impressões digitais nunca saem do servidor;
- `NODE_TLS_REJECT_UNAUTHORIZED=0`, ou um `ENCRYPTION_SECRET` de fábrica, está definido em alguns processos e não em outros, nomeando-os, seja qual for o processo que responde;
- uma configuração tem um valor inválido em algum processo, nomeando os papéis que usam o padrão dela no lugar, como `DATABASE_MAX_OPEN_CONNECTIONS (worker)`;
- uma sonda global conectada executa uma versão a uma versão menor ou mais de distância da do servidor, depois que a versão do servidor já roda há 10 minutos, ou as réplicas dela executaram versões diferentes lado a lado por 10 minutos. Versões de pré-lançamento e de teste do servidor não são comparadas.

Para levar todas as partes à mesma versão e às mesmas configurações:

- **Docker Compose:** defina cada configuração uma vez no `config.env`, tire-a de qualquer `docker-compose.override.yml` que a defina para um só serviço e execute `npm start`. Ele recria cada contêiner na versão que o `config.env` nomeia (`APP_TAG`). O `npm run update` também atualiza as sondas e o Runner que o Docker Compose executa.
- **Kubernetes:** defina cada configuração uma vez para todos os componentes nos seus values, não no `extraEnv` de um componente, e execute `helm upgrade`. Quando os pods novos não substituem os antigos, `kubectl rollout status deployment/<name>` e `kubectl describe pod <pod>` mostram por quê. Pods que guardaram um valor antigo de um Secret que você alterou pegam o novo quando reiniciam: `kubectl rollout restart deployment/<name>`.
- **Uma sonda ou um Runner que você mesmo iniciou:** baixe `oneuptime/probe:<release>` ou `oneuptime/runner:<release>` para a versão do servidor, e inicie-o de novo.

## Conexões que saem da sua rede

Cinco conexões são feitas, a menos que você mude uma configuração:

- Uma vez por dia, a aplicação pergunta à API do GitHub (`api.github.com`) se saiu uma versão mais nova. Ela também lê os avisos de segurança que o OneUptime publicou, para que os seus administradores master sejam informados quando um deles afetar a versão que você executa ([Verificações de atualização e segurança](/docs/self-hosted/update-checks)). Para desligar isso, defina `updateCheck.disabled: true` no chart do Helm, ou `DISABLE_UPDATE_CHECK=true` no `config.env` com o Docker Compose.
- Uma vez por dia, a aplicação informa a `oneuptime.com` o endereço da sua instalação e a versão que ela executa, para que o OneUptime saiba quais instalações ainda executam uma versão com uma falha de segurança. Nada sobre seus usuários, projetos ou dados de monitoramento é enviado. Para desligar isso, defina `instanceCheckIn.disabled: true` no chart do Helm, ou `DISABLE_INSTANCE_CHECK_IN=true` no `config.env` com o Docker Compose.
- Cadastrar-se com “Notifique-me sobre patches de segurança e novas versões” marcado, como vem de início, envia para `oneuptime.com` o nome e o e-mail da pessoa, a empresa e o telefone que ela informou, e o endereço e a versão da sua instalação. Desmarque essa opção em uma rede sem acesso à internet. Com a chamada diária acima desativada, o formulário não oferece mais essa opção e nada é enviado.
- No Kubernetes, as sondas recorrem aos resolvedores públicos `8.8.8.8` e `1.1.1.1` depois do DNS do seu próprio cluster. Defina `dnsConfig.nameservers` como `[]` para manter todas as consultas no seu próprio DNS.
- Cada sonda pergunta a google.com, facebook.com, microsoft.com, youtube.com e apple.com se ainda alcança a internet: ao iniciar, a cada dez minutos e depois de uma verificação com falha de um endereço público ([Quando uma sonda perde o acesso à internet](/docs/probe/custom-probe#quando-uma-sonda-perde-o-acesso-à-internet)). Para desligar isso, defina `probes.<name>.internetAccessCheckEnabled: false` no chart do Helm, ou `GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED=false` no `config.env` com o Docker Compose.

Todo o resto só se conecta para fora quando você o ativa, e cada um tem uma página que indica os endereços exatos a liberar:

| Conexão de saída | Usada para | Onde ler mais |
| --- | --- | --- |
| E-mail (SMTP, ou a API do SendGrid) | Notificações e convites | [SMTP](/docs/emails/smtp) |
| Twilio | SMS e chamadas telefônicas | [Integração com o Twilio](/docs/self-hosted/twilio-integration) |
| O relay de push do OneUptime, o Expo ou o servidor de push de um celular sem Google | Notificações push móveis | [Notificações push](/docs/self-hosted/push-notifications) |
| Slack e Microsoft Teams | Notificações e ações no workspace | [Integração com o Slack](/docs/self-hosted/slack-integration) |
| Um provedor de LLM, como OpenAI, Anthropic, Microsoft Foundry ou um modelo que você mesmo executa | OneUptime AI | [Provedores de LLM](/docs/ai/llm-provider) |
| `oneuptime.com` | Ativar uma licença Enterprise online | [Edição Enterprise](/docs/self-hosted/enterprise) |
| Let's Encrypt | Certificados que o OneUptime pede por conta própria: para o endereço da sua instalação com `PROVISION_SSL=true` (`ssl.provision` no chart do Helm) e para os domínios próprios das páginas de status | [Certificados das páginas de status](/docs/status-pages/branding-and-domains#certificados-ssl) |
| O emissor de um certificado, no endereço que o certificado indica | Perguntar se ele revogou o certificado de um endereço `https` que um dos seus monitores verifica | [Monitor de certificado SSL](/docs/monitor/ssl-certificate-monitor) |
| Atualizações das assinaturas do ClamAV, de `database.clamav.net` | Verificação de malware dos arquivos que as pessoas enviam, quando você ativa o ClamAV incluído no OneUptime | [Verificação de malware](/docs/forms/sharing-and-security#verificação-de-malware) |
| A URL de heartbeat que você define, como a de um monitor de requisições recebidas no OneUptime Cloud | Avisar alguém fora do OneUptime quando ele, os bancos de dados dele ou os workers dele param | [Monitorar o OneUptime de fora](/docs/installation/docker-compose#monitorar-o-oneuptime-de-fora) |

As conexões no sentido contrário – o SendGrid entregando e-mails recebidos, o Slack e o Microsoft Teams chamando de volta – exigem que o ingress seja acessível pela internet. Quais endereços privados a aplicação e as sondas podem alcançar é você quem decide: veja [Acesso à rede privada](/docs/self-hosted/private-network-access).

O logotipo do OneUptime vai dentro de cada e-mail que o OneUptime envia, então ele aparece até em uma rede sem acesso à internet, e abrir um e-mail não pede nada a nenhum outro host. Um logotipo que você mesmo envia também vai dentro do e-mail: o seu próprio logotipo quando é um PNG, JPEG ou GIF, e o logotipo de uma página de status quando é um PNG, JPEG, GIF, WebP ou SVG, que o OneUptime transforma em uma imagem do tamanho do cabeçalho do e-mail. Qualquer outra imagem que você envia é mostrada a partir da sua URL do OneUptime, que quem lê esses e-mails precisa conseguir acessar, e o mesmo vale para o logotipo SVG de uma página de status cujas palavras são texto, e não formas.

## Próximos passos

:::cards
- [Docker Compose](/docs/installation/docker-compose): Instale todos os componentes em uma única máquina.
- [Dimensionamento e planejamento de capacidade](/docs/installation/sizing): Quanta CPU, memória e disco cada camada precisa.
- [Sondas personalizadas](/docs/probe/custom-probe): Execute uma sonda dentro de outra rede.
- [Edição Enterprise](/docs/self-hosted/enterprise): O que as imagens Enterprise acrescentam e como funciona o licenciamento.
:::
