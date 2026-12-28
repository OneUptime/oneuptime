# Eventos de segurança (SIEM)

O OneUptime guarda os eventos de segurança ao lado dos seus logs, traces e métricas, e dá a cada um a mesma forma, [OCSF](https://schema.ocsf.io/) (o Open Cybersecurity Schema Framework), seja qual for o formato em que chegou. Envie eventos de qualquer origem, pesquise-os e encontre os que importam com regras de detecção Sigma, inteligência de ameaças e monitores. O que eles encontram vira [casos](/docs/telemetry/security-cases) a tratar, e os playbooks respondem a eles.

:::cards
- [Enviar eventos](#enviar-eventos-de-segurança): Um POST HTTPS, uma saída do Fluent Bit ou uma conexão com um produto de segurança.
- [Pesquisar e correlacionar](#explorar-os-eventos-de-segurança): O explorador de eventos e o grafo de correlação.
- [Caçadas](#caçadas): Pesquisas salvas que são executadas em um agendamento e avisam pessoas quando encontram algo.
- [Regras de detecção](#regras-de-detecção): Regras Sigma que abrem casos e alertas.
- [Monitores](#monitores-de-eventos-de-segurança): Contagens em uma janela deslizante, com um status que se recupera.
:::

## Como funciona

```mermaid title="De uma origem de segurança a um alerta"
flowchart TB
    subgraph sources["Origens"]
        direction LR
        api["API de ingestão"] ~~~ connections["Conexões: Sentinel,<br/>CrowdStrike e outras"]
    end
    sources --> normalize["Normalizados em OCSF,<br/>marcados com threat intel"]
    normalize --> events["Eventos de segurança"]
    events --> rules["Regras de detecção<br/>(Sigma)"]
    events --> monitors["Monitores de eventos<br/>de segurança"]
    rules --> act["Casos, alertas<br/>e achados"]
    monitors --> act
```

Abra **Produtos → Eventos de segurança**, em **Segurança**. O menu dele tem uma seção para cada parte da segurança, e uma página própria para cada coisa nela:

| Página | Seção | Para que serve |
| --- | --- | --- |
| **Visão geral** | Visão geral | Como a segurança está configurada, o que precisa de alguém agora e com que rapidez os casos são tratados |
| **Casos abertos** | Casos de segurança | A fila: todo caso ainda não fechado, agrupado pelo assunto de cada um |
| **Atribuídos a mim** | Casos de segurança | Os casos abertos atribuídos a você |
| **Não atribuído** | Casos de segurança | Os casos abertos que ninguém assumiu |
| **Casos fechados** | Casos de segurança | Os casos fechados com um veredicto, os mais recentes primeiro |
| **Todos os casos** | Casos de segurança | Todo caso, aberto ou fechado |
| **Eventos** | Eventos | Pesquisar e filtrar todos os eventos, e abrir um para ver todos os campos dele |
| **Caçadas** | Eventos | Pesquisas salvas a partir de Eventos, abertas de novo com um clique ou executadas em um agendamento que avisa pessoas quando encontram algo |
| **Biblioteca de caçadas** | Eventos | Caçadas prontas para experimentar em Eventos ou adicionar às suas caçadas, cada uma com os eventos que lê e se eles chegam |
| **Campanhas** | Eventos | Cada endereço que enviou requisições de ataque, e se alguma de suas requisições passou |
| **Risco de entidades** | Eventos | Cada usuário, host e endereço, pontuado pelo que foi encontrado sobre ele nesta semana, os de maior risco primeiro |
| **Correlacionar** | Eventos | Um grafo dos eventos que compartilham um host, um usuário ou um endereço IP |
| **Regras de detecção** | Detections | Regras Sigma que rodam em uma programação e abrem casos |
| **Exceções de regra** | Detections | O que suas regras ignoram de propósito, como um scanner ou um teste planejado, cada um com quem o adicionou e por quê |
| **Listas de observação** | Detections | As listas com as quais suas regras comparam os eventos, como usuários VIP, hosts críticos, hashes de arquivos maliciosos conhecidos e os endereços de onde os administradores podem entrar |
| **Biblioteca de regras** | Detections | Regras de detecção prontas para adicionar, cada uma com os eventos que lê e se eles chegam, com as recomendadas marcadas |
| **Inteligência de ameaças** | Detections | Feeds STIX/TAXII de indicadores maliciosos conhecidos |
| **Cobertura ATT&CK** | Detections | As técnicas MITRE ATT&CK que as suas regras cobrem |
| **Playbooks** | Playbooks | Etapas que rodam nos casos, sozinhas ou manualmente |
| **Aprovações** | Playbooks | As etapas de playbook aguardando alguém aprovar ou rejeitar |
| **Execuções** | Playbooks | O que cada playbook fez, etapa por etapa |
| **Resposta automática** | Playbooks | As políticas que desafiam ou bloqueiam um endereço que ataca assim que a detecção é feita, cada uma com seu período de teste e suas salvaguardas |
| **Lista de bloqueio** | Playbooks | Os endereços que seu projeto bloqueia, até quando e onde cada bloqueio é aplicado |
| **Feeds da lista de bloqueio** | Playbooks | Os URLs secretos de onde seus firewalls e proxies leem a lista de bloqueio, e suas obtenções |
| **Entidades protegidas** | Playbooks | Os usuários, hosts e endereços aos quais nenhum playbook aplica contenção e que nenhum bloqueio afeta |
| **Configurações** | IA | Se o OneUptime AI classifica cada caso novo |
| **Conexões** | Connections | Seus logs, os produtos de segurança que o OneUptime consulta e os SIEMs para os quais ele envia |
| **Guia de configuração** | Connections | Trechos para enviar eventos, preenchidos com a sua chave de ingestão |
| **Prioridades de casos** | Configurações | Quão urgente é um caso: as prioridades do próprio projeto, a mais urgente primeiro |
| **Metas de resposta** | Configurações | Quão rápido um caso de cada prioridade deve ser assumido e contido |
| **Status de casos** | Configurações | As etapas por que um caso passa, e como conta um caso em cada uma |
| **Campos personalizados** | Configurações | Os campos que sua equipe preenche em cada caso, como a unidade de negócio a que ele se refere |
| **Modelos de notas** | Configurações | Texto pronto para as notas que sua equipe escreve em seus casos |
| **Numeração** | Configurações | O texto antes dos números de caso e o número que o próximo caso recebe |
| **Pontuação de risco** | Configurações | Se o risco de uma entidade abre um caso, com que risco, e quanto importa cada entidade |
| **Solicitações de apagamento** | Configurações | As pessoas apagadas a pedido, e o que cada apagamento mudou |

**Detecções**, **Playbooks**, **IA**, **Conexões** e **Configurações**, configuradas uma vez, ficam recolhidas até você abri-las. Novo na segurança? [Primeiros passos com a segurança](/docs/telemetry/security-getting-started) a configura em dois cliques.

## Antes de começar

Os dados de segurança só são lidos pelos papéis Proprietário do projeto e Administrador do projeto e pelos três papéis de segurança; os outros papéis não veem nada em Eventos de segurança. Veja [Papéis](/docs/permissions/reference#funções).

| Papel | O que pode fazer |
| --- | --- |
| Administrador de segurança | Tudo: eventos, casos, playbooks, regras de detecção, feeds de inteligência de ameaças e conexões |
| Membro de segurança | Ler eventos e inteligência de ameaças, tratar casos, executar playbooks e aprovar as etapas deles, bloquear endereços, e criar, alterar e excluir regras de detecção e feeds. Não pode configurar playbooks nem conexões, nem excluir dados de segurança. |
| Visualizador de segurança | Ler eventos, casos, playbooks, a lista de bloqueio, regras, feeds, indicadores e conexões |

## Enviar eventos de segurança

:::steps
### Crie uma chave de ingestão

Abra **Configurações do projeto → Telemetria e APM → Chaves de ingestão** e clique em **Criar chave de ingestão**. Os eventos de segurança usam as mesmas chaves que o resto da sua telemetria.

### Envie os seus eventos

Envie JSON para `/security-events/v1/ingest` com a chave em `x-oneuptime-token`:

:::tabs
@tab OCSF
```bash
curl -X POST "https://oneuptime.com/security-events/v1/ingest?format=ocsf" \
  -H "Content-Type: application/json" \
  -H "x-oneuptime-token: YOUR_INGESTION_TOKEN" \
  -H "x-oneuptime-service-name: my-security-source" \
  -d '{ "events": [ { "class_uid": 3002, "severity_id": 4, "status": "Failure", "message": "Failed logon for alice", "actor": { "user": { "name": "alice" } }, "src_endpoint": { "ip": "203.0.113.7", "hostname": "laptop-alice" } } ] }'
```
@tab Google UDM
```bash
curl -X POST "https://oneuptime.com/security-events/v1/ingest?format=udm" \
  -H "Content-Type: application/json" \
  -H "x-oneuptime-token: YOUR_INGESTION_TOKEN" \
  -d '{ "events": [ { "metadata": { "event_type": "USER_LOGIN" }, "principal": { "hostname": "laptop-alice", "user": { "userid": "alice" }, "ip": ["203.0.113.7"] }, "security_result": [{ "severity": "HIGH", "action": ["BLOCK"] }] } ] }'
```
@tab Generic JSON
```bash
curl -X POST "https://oneuptime.com/security-events/v1/ingest" \
  -H "Content-Type: application/json" \
  -H "x-oneuptime-token: YOUR_INGESTION_TOKEN" \
  -d '{ "events": [ { "severity": "high", "event_type": "ssh_brute_force", "message": "12 failed SSH logins in 60s", "username": "root", "hostname": "web-01", "src_ip": "203.0.113.7" } ] }'
```
:::

O endpoint responde `200` assim que os eventos entram na fila. Um evento enviado sem hora, como estes, é colocado no momento em que chega.

### Encontre-os em Eventos

Abra **Produtos → Eventos de segurança → Eventos**. Os eventos aparecem em poucos segundos, com gravidade, classe, usuário, host e endereços IP preenchidos.
:::

### Formatos

| `format` | O que ele lê | Também aceito |
| --- | --- | --- |
| `ocsf` | JSON de eventos OCSF (`class_uid`, `severity_id` e assim por diante) | Nenhum |
| `udm` | Eventos UDM do Google SecOps (Chronicle) (`metadata.event_type` e assim por diante) | `chronicle`, `google-secops` |
| `google-secops-alert` | Detecções e alertas do Google SecOps: webhooks de SOAR e o fluxo de detecções | `secops-alert`, `detection` |
| `crowdsec` | Alertas do CrowdSec, como o plugin de notificação `http` dele os envia (veja [CrowdSec](/docs/integrations/crowdsec)) | `crowdsec-alert` |
| `neuvector` | Payloads de webhook JSON e syslog do NeuVector (SUSE Security): ameaças em tempo de execução, incidentes, violações, relatórios de varredura de CVE e descobertas de conformidade (veja [NeuVector](/docs/integrations/neuvector)) | `neuvector-webhook` |
| `generic` | Qualquer outro JSON, lido por nomes de campo comuns | Nenhum |

Informe o formato com `?format=`, com o cabeçalho `x-oneuptime-security-event-format` ou com um campo `"format"` de nível superior. Se você o omitir, o formato de cada evento é descoberto separadamente, então um mesmo webhook pode misturar detecções com eventos brutos.

- O corpo pode ser um evento, um array de eventos ou `{ "events": [...] }`.
- Um lote pode ser comprimido com gzip e enviado com `Content-Encoding: gzip`: ele é lido como o mesmo lote sem compressão. A saída `http` do Fluent Bit comprime com `compress gzip`, o sink `http` do Vector com `compression = "gzip"`, e a saída `http` do Logstash com `http_compression => true`. Só JSON é lido quando comprimido: um corpo comprimido de qualquer outro tipo é recusado com `400`.
- O cabeçalho `x-oneuptime-service-name` nomeia o serviço de telemetria ao qual os eventos pertencem. Sem ele, pertencem ao serviço com o nome do produto ou do fornecedor do primeiro evento, ou a `Security Events`.
- Nada é descartado por não ter sido mapeado: cada campo da origem chega aos atributos do evento.

### Campos de JSON genérico

Um evento genérico é lido por nomes de campo comuns:

| Campo do evento | Lido do primeiro de |
| --- | --- |
| `message` | `message`, `msg`, `summary`, `description`, `title` |
| `severityName` | `severity`, `severity_name`, `level`, `priority`, `risk_level` |
| `time` | `timestamp`, `time`, `@timestamp`, `event_time`, `created_at` |
| `principalUser` | `user`, `username`, `user_name`, `account`, `actor` |
| `principalHost` | `host`, `hostname`, `computer`, `device`, `machine` |
| `principalIp` | `source_ip`, `src_ip`, `client_ip`, `ip` |
| `targetIp` | `destination_ip`, `dest_ip`, `dst_ip`, `target_ip` |
| `className` | `event_type`, `category`, `type`, `action` |
| `ruleName` | `rule`, `rule_name`, `signature`, `detection` |
| `productName` | `product`, `product_name`, `source`, `log_source` |
| `processName` | `process_name`, `process.name`, `proc.name`, `comm` |
| `processPath` | `process_path`, `Image`, `NewProcessName`, `exe`, `process.executable` |
| `processCommandLine` | `command_line`, `CommandLine`, `cmdline`, `process.command_line`, `proc.cmdline`, `process` |
| `parentProcessName` | `parent_process_name`, `process.parent.name`, `proc.pname` |
| `parentProcessPath` | `parent_process_path`, `ParentImage`, `ParentProcessName`, `process.parent.executable` |
| `parentProcessCommandLine` | `parent_command_line`, `ParentCommandLine`, `process.parent.command_line`, `proc.pcmdline` |

Uma palavra de gravidade vira um nível OCSF: `info` é lido como Informational, `warning` como Low, `error` como Medium, `alert` como Critical e `emergency` como Fatal.

### Encaminhe com o Fluent Bit

Para enviar logs de segurança que você já coleta, como os do auditd, do syslog ou do Falco, adicione ao Fluent Bit uma saída `http`:

```ini title="fluent-bit.conf"
[OUTPUT]
    Name             http
    Match            security.*
    Host             oneuptime.com
    Port             443
    tls              On
    URI              /security-events/v1/ingest
    Format           json
    compress         gzip
    Json_date_key    timestamp
    Json_date_format iso8601
    Header           x-oneuptime-token YOUR_INGESTION_TOKEN
    Header           x-oneuptime-service-name my-security-source
    Retry_Limit      5
```

A página **Guia de configuração**, em **Conexões**, tem esses trechos com o seu próprio host e a sua chave já preenchidos.

### Encontrar eventos de segurança nos seus logs

O cartão **Seus logs**, no topo de **Conexões**, transforma em uma origem os logs que você já envia ao OneUptime. Com **Encontrar eventos de segurança nos seus logs** ativado, os logs novos do projeto são lidos a cada minuto, e cada login SSH ou do Windows, comando sudo, registro de auditoria de uma nuvem, registro CEF ou LEEF de um produto de segurança, registro de um firewall Palo Alto Networks, FortiGate ou Cisco ASA, registro de auditoria do Kubernetes, ataque web e requisição de arquivo sensível que eles contêm é salvo como evento de segurança. Consulte [Primeiros passos com a segurança](/docs/telemetry/security-getting-started#encontrar-eventos-de-segurança-nos-seus-logs) para saber o que cada tipo cobre.

Cada tipo chega ao OneUptime como logs comuns:

| Tipo | Envie a partir de |
| --- | --- |
| Logins SSH, sudo | O journal ou o log de autenticação de uma máquina Linux, com o [OpenTelemetry Collector](/docs/telemetry/host-otel-collector) |
| Eventos do Windows | O receptor `windowseventlog` do coletor na máquina, ou um encaminhador que grava cada evento como JSON, como NXLog ou Winlogbeat. Um [host](/docs/telemetry/hosts) adicionado ao OneUptime também lê Sysmon, Microsoft Defender e PowerShell onde os tem |
| AWS CloudTrail | Uma trilha entregue ao CloudWatch Logs, lida pelo receptor `awscloudwatch` do coletor, ou, para uma conta conectada em **Nuvem**, [Logs de auditoria da nuvem](#ler-os-logs-de-auditoria-das-suas-contas-de-nuvem) |
| Logs de auditoria do Google Cloud | Um sink de logs para o Pub/Sub, lido pelo receptor `googlecloudpubsub` do coletor com `encoding: raw_text`, ou, para um projeto conectado em **Nuvem**, o [stream](/docs/telemetry/cloud-streaming-google-cloud) dele ou [Logs de auditoria da nuvem](#ler-os-logs-de-auditoria-das-suas-contas-de-nuvem) |
| Logs de atividade do Azure e do Entra ID | Uma configuração de diagnóstico que transmite para um Event Hub, lida pelo receptor `azureeventhub` do coletor com `format: raw`, ou para o hub de eventos do [stream](/docs/telemetry/cloud-streaming-azure) de uma assinatura conectada, ou, para o log de atividades de uma assinatura conectada em **Nuvem**, [Logs de auditoria da nuvem](#ler-os-logs-de-auditoria-das-suas-contas-de-nuvem) |
| Logs do Azure Key Vault, Storage e SQL | A configuração de diagnóstico de um recurso que transmite para um Event Hub, lida pelo receptor `azureeventhub` do coletor com `format: raw`, ou as configurações de diagnóstico do [stream](/docs/telemetry/cloud-streaming-azure) de uma assinatura conectada, com logs. Veja [Logs de auditoria próprios dos recursos do Azure](#logs-de-auditoria-próprios-dos-recursos-do-azure) |
| Trilha de auditoria do OpenStack | As notificações e o filtro de auditoria de uma nuvem enviados aos seus logs com `driver = log`, lidos pelo [perfil de logs](/docs/telemetry/openstack#quem-fez-o-quê) do agente |
| CEF, LEEF | O syslog do produto, retransmitido pelo [rsyslog](/docs/telemetry/syslog) |
| Palo Alto Networks, FortiGate, Cisco ASA | O próprio syslog do firewall, retransmitido pelo [rsyslog](/docs/telemetry/syslog) |
| Logs de auditoria do Kubernetes | O arquivo de log de auditoria do servidor de API, lido pelo receptor `filelog` do coletor |
| Ataques web | O log de acesso de um servidor web, ou o do próprio HAProxy, lido pelo receptor `filelog` do coletor |

Em **Seus logs**, cada tipo mostra quando foi encontrado pela última vez, e **Verificar uma linha de log** mostra no que uma linha que você cola se transforma, antes que chegue alguma. O OneUptime a lê como as varreduras leem os seus logs, com os seus [proxies confiáveis](#proxies-confiáveis) e as configurações dos seus logs de acesso, então indica o cliente que o evento armazenado vai indicar, e não salva nada.

Uma ameaça que um produto de segurança escreve nos seus logs, como uma detecção CEF ou LEEF ou uma ameaça do Palo Alto Networks, FortiGate ou Cisco ASA, abre um [caso](/docs/telemetry/security-cases) como o alerta de um produto conectado faz, e aumenta o risco do usuário, host ou endereço que ela cita. **Abrir casos a partir de**, em **Seus logs**, diz a partir de qual gravidade: **Alta e acima**, a menos que você escolha outra, ou **Nunca**. Os logins e as conexões bloqueadas do produto continuam sendo eventos, para as suas regras lerem.

Um registro que chega ao OneUptime por dois caminhos é salvo uma única vez: um login do Microsoft Entra ID lido pela conexão dele e exportado pelo Azure para os seus logs, um registro do CloudTrail nos seus logs e no log de auditoria de uma conta da AWS conectada, ou um registro de auditoria que o stream de uma conta de nuvem envia e que **Logs de auditoria da nuvem** também lê.

#### Logs de auditoria próprios dos recursos do Azure

Um Key Vault, uma conta de armazenamento e um banco de dados do Azure SQL mantêm, cada um, um log de auditoria próprio, que registra cada requisição. Só o que uma equipe de segurança examina vira um evento de segurança:

| Recurso | O que vira um evento de segurança |
| --- | --- |
| Key Vault (`AuditEvent`) | Uma requisição que o cofre recusou; um segredo entregue; um segredo, uma chave, um certificado ou o próprio cofre excluído, expurgado ou salvo em backup; a política de acesso dele alterada; e uma alteração no que ele guarda. Não o 401 que todo cliente do Azure SDK recebe na primeira chamada, feita sem token para descobrir o locatário: o Key Vault o registra na operação `Authentication` dele |
| Conta de armazenamento (`StorageRead`, `StorageWrite`, `StorageDelete`) | Uma requisição recusada por falta de permissão; uma atendida sem nenhuma credencial, exceto as páginas de um site estático e um preflight de CORS; a lista de acesso de um contêiner, compartilhamento, fila ou tabela alterada, ou um deles excluído por inteiro; e uma gravação ou exclusão feita com uma assinatura de acesso compartilhado (SAS). Não uma leitura bem-sucedida, nem mesmo uma feita com SAS |
| Azure SQL (`SQLSecurityAuditEvents`) | Um login com falha; um login em uma conexão nova, não a reutilização de uma conexão do pool; uma permissão concedida, negada ou revogada, um membro de uma função ou uma senha alterados, uma personificação, e um logon, um usuário ou uma função criados, alterados ou removidos; e uma ação cuja verificação de permissão falhou. Não um lote, que é a maior parte de uma auditoria |

As leituras bem-sucedidas de uma conta de armazenamento são a maior parte do que ela registra: uma SAS é como a maioria dos apps entrega arquivos aos navegadores. Elas ficam em Registros, inteiras, na aba **Registros** da conta: pesquise lá por `"type":"SAS"` para ver o que uma assinatura de acesso compartilhado leu. Cada evento nomeia o seu recurso pelo ID, e o de um serviço de armazenamento também a conta, então ele aparece na página **Eventos de segurança** desse recurso, e um registro que chega duas vezes é salvo uma única vez.

### Ler os logs de auditoria das suas contas de nuvem

Uma conta da AWS, um projeto do Google Cloud ou uma assinatura do Azure [conectados em **Nuvem**](/docs/telemetry/cloud-accounts) não precisam de nenhum pipeline de logs. Ative **Logs de auditoria da nuvem**, em **Seus dados do OneUptime** na página **Conexões**, e cada leitura da conta guarda o log de auditoria dela como eventos de segurança:

| Nuvem | O que é lido |
| --- | --- |
| AWS | Os eventos de gerenciamento do CloudTrail que mudam algo, em cada Região que a conta usa: logins no console, mudanças e chamadas que a AWS recusou |
| Google Cloud | O log de auditoria Admin Activity: mudanças nos recursos e em quem pode acessá-los, e chamadas que o Google recusou |
| Azure | O log de atividades: mudanças feitas na assinatura, operações que falharam, recusas do Azure Policy e alertas do Defender for Cloud |

- Cada registro é lido como **Seus logs** o lê de um pipeline, então as regras de CloudTrail, Google Cloud e Azure da biblioteca de regras correspondem a ele.
- Um evento recebe o horário em que é salvo, com o horário do próprio registro em `oneuptime.cloud.record_time`: um log de auditoria chega ao OneUptime com minutos de atraso, e uma regra lê os eventos pelo horário deles.
- A leitura da conta não traz mais nada: eventos de dados, logs Data Access e os logs do Microsoft Entra ID ainda precisam de **Seus logs** ou de uma [conexão](/docs/integrations/microsoft-entra-id).
- Cada evento nomeia os recursos de nuvem de que o seu registro trata pelos próprios IDs - um ARN, um ID de recurso do Azure, um nome de recurso do Google Cloud -, então ele aparece na página **Eventos de segurança** de cada um, e na de uma função serverless assim que a telemetria dela define `cloud.account.id` e `cloud.region`.

### As sondas do próprio OneUptime nos seus fluxos de rede

Ative **Fluxos de rede**, em **Seus dados do OneUptime** na página **Conexões**, e os fluxos que seus dispositivos de rede exportam são lidos em busca de varreduras de portas, varreduras de rede, tráfego com endereços maliciosos conhecidos e grandes transferências para fora. O trabalho de uma sonda parece ali uma varredura: consultar 40 dispositivos por SNMP alcança a porta 161 em 40 hosts a cada cinco minutos. Por isso o tráfego de uma das sondas do próprio OneUptime que é exatamente o que a sonda está configurada para fazer é posto de lado:

- os dispositivos de rede que ela consulta, com ping e por SNMP na porta deles;
- o intervalo de cada uma das descobertas dela, enquanto a varredura está em andamento;
- os hosts e as portas que os monitores dela verificam.

Ele é guardado como um evento informativo, `oneuptime-probe-traffic`, que nomeia a sonda, e nenhuma regra o lê. **Fluxos de rede** diz quantos foram postos de lado no último dia, com **Ver**. Qualquer outra coisa vinda do endereço de uma sonda é contada como o tráfego de qualquer um, e uma varredura além do trabalho da sonda é relatada, nomeando a sonda. Uma sonda é reconhecida pelo endereço de onde ela se apresenta e pelos endereços das suas próprias interfaces de rede, que ela lista sempre que se apresenta. Uma sonda personalizada sem a rede do host, como um pod do Kubernetes ou um contêiner em uma rede bridge do Docker, é reconhecida também pelos endereços do seu host, que `PROBE_HOST_IP_ADDRESSES` informa a ela: até tê-los, as consultas dela saem de um endereço pelo qual não é reconhecida e são relatadas como varreduras. Veja [O que uma sonda envia quando se comunica](/docs/probe/custom-probe#o-que-uma-sonda-envia-quando-se-comunica).

### Conecte um produto de segurança

**Conexões** consulta um produto de segurança por você e importa os registros novos dele como eventos de segurança. Uma conexão guarda as configurações do produto e uma credencial criptografada; um worker a consulta no intervalo que você define e pula os registros que já importou. Uma credencial salva só é enviada para o endereço para o qual foi informada: alterar o servidor, a região ou o locatário faz com que ela seja pedida novamente.

| Produto | Importa | Guia de configuração |
| --- | --- | --- |
| Google SecOps (Chronicle) | Detecções de regras, detecções selecionadas e alertas, como Detection Findings | [Google SecOps](/docs/integrations/google-secops) |
| Microsoft Sentinel | Incidentes, como Incident Findings | [Microsoft Sentinel](/docs/integrations/microsoft-sentinel) |
| Microsoft Defender XDR | Alertas, como Detection Findings | [Microsoft Defender XDR](/docs/integrations/microsoft-defender-xdr) |
| CrowdStrike Falcon | Alertas, como Detection Findings | [CrowdStrike Falcon](/docs/integrations/crowdstrike-falcon) |
| Splunk Enterprise Security | Notable events, ou qualquer pesquisa, como Detection Findings | [Splunk Enterprise Security](/docs/integrations/splunk) |
| Elastic Security | Alertas de detecção, como Detection Findings | [Elastic Security](/docs/integrations/elastic-security) |
| AWS Security Hub | Findings, como Detection e Compliance Findings | [AWS Security Hub](/docs/integrations/aws-security-hub) |
| Okta System Log | Eventos de login, MFA, contas e políticas | [Okta System Log](/docs/integrations/okta) |
| Microsoft Entra ID | Logins, mudanças de diretório e detecções de risco, se você quiser os logins em segundo plano e de aplicativos que falharam, e do log de auditoria do Microsoft 365 o encaminhamento de e-mail, os compartilhamentos e os veredictos de phishing | [Microsoft Entra ID](/docs/integrations/microsoft-entra-id) |
| Google Workspace | Logins, as detecções do próprio Google, mudanças de administração e acessos concedidos a aplicativos, e compartilhamentos no Drive | [Google Workspace](/docs/integrations/google-workspace) |
| Cloudflare | O que o firewall dela bloqueou, desafiou e registrou na borda, como HTTP Activity | [Cloudflare](/docs/integrations/cloudflare) |
| CrowdSec | Os alertas que o plugin de notificação dele envia, como Detection Findings, e o banimento dos endereços que você bloqueia | [CrowdSec](/docs/integrations/crowdsec) |
| NeuVector | Alertas de tempo de execução de contêineres e relatórios de varredura de CVE enviados por webhook JSON, além de quarentena de contêineres a partir de playbooks | [NeuVector](/docs/integrations/neuvector) |

- Os alertas do próprio produto no nível de **Abrir casos a partir de** ou acima (**Alta e acima**, a menos que você escolha outro nível, ou **Nunca**) abrem [casos](/docs/telemetry/security-cases), agrupados pelo usuário, host ou endereço de que tratam.
- Uma conexão lê os registros pelo momento em que o produto os criou, não pelo momento da atividade que descrevem. Uma regra de SIEM que roda de hora em hora cria detecções muito depois dos eventos correspondentes, e mesmo assim elas são importadas.
- A primeira consulta olha 24 horas para trás, então uma conexão nova mostra registros recentes na hora.
- Uma conexão do CrowdSec nunca é consultada: o CrowdSec envia cada alerta assim que o gera, pela notificação que **Enviar alertas**, na linha da conexão, fornece.
- **Testar conexão**, na linha da conexão, verifica o acesso ao produto e se os workers do próprio OneUptime estão rodando, sem importar nada. **Executar agora** consulta na hora.

## O que um evento contém

Cada evento é salvo com campos tipados e o payload de origem:

| Grupo | Campos |
| --- | --- |
| Classificação | `categoryName`, `className`, `activityName`, `statusName`, com os IDs OCSF deles (`categoryUid`, `classUid`) |
| Gravidade | `severityName`, um de Unknown, Informational, Low, Medium, High, Critical, Fatal ou Other, e `severityId` |
| Quem fez | `principalUser`, `principalHost`, `principalIp`, `principalProcess` |
| O que foi afetado | `targetUser`, `targetHost`, `targetIp`, `targetPort`, `targetResource` |
| O processo | `processName`, `processPath` e `processCommandLine`: em uma atividade de processo, o processo iniciado, aberto, injetado ou encerrado; nos demais casos, o processo que agiu. `parentProcessName`, `parentProcessPath` e `parentProcessCommandLine`: o processo que o iniciou |
| Origem | `productName`, `vendorName`, `ruleId`, `ruleName`, `eventUid` |
| Conteúdo | `message`, `mitreTactics`, `mitreTechniques` e `observables`: cada usuário, host, endereço IP, domínio e hash extraído do evento |
| Atributos | O payload de origem inteiro, achatado em chaves com pontos |

Os eventos armazenados antes do OneUptime 14.0.84 deixam vazios os campos de processo e nomeiam seu processo apenas como `principalProcess`, o processo que agiu. Eles não são preenchidos depois: mantêm o que tinham ao serem armazenados até o fim da retenção.

### Qual endereço um evento indica

Um evento indica o endereço de onde veio uma requisição somente quando o remetente da requisição não poderia tê-lo escrito. Esse endereço é verificado e se torna o **IP de origem** do evento: as regras de detecção o contam, a inteligência de ameaças o compara e o **Plano de resposta** de um caso oferece bloqueá-lo. Qualquer outro endereço que uma requisição indique é apenas declarado: o evento o guarda como **IP declarado**, e nada o conta nem o bloqueia.

- O endereço da própria conexão é verificado: o `network.peer.address` de um span de servidor, o primeiro campo de uma linha do log de acesso de um servidor web, ou o cliente que o HAProxy escreve primeiro nas próprias linhas. Ninguém pode escrevê-lo em uma requisição.
- Atrás de um proxy em que você confia, o endereço da conexão é o do proxy, e o cliente é o endereço que o proxy encaminhou em `X-Forwarded-For`. Cada proxy acrescenta o endereço de onde recebeu a conexão, então o OneUptime lê o cabeçalho a partir da direita e pega o primeiro endereço que não é um proxy em que você confia. O que um remetente escreve no cabeçalho fica à esquerda e continua sendo uma declaração.
- Um endereço que uma requisição indica sobre si mesma é declarado: `client.address`, que a instrumentação preenche a partir da esquerda do cabeçalho, o resto de `X-Forwarded-For` e `Forwarded`.

Um endereço declarado nunca é bloqueado a partir de um caso: qualquer um pode enviar `X-Forwarded-For: 192.0.2.44`, e um bloqueio cortaria quem quer que seja 192.0.2.44. Um evento com apenas um endereço declarado tem um **Plano de resposta** que pede que você encontre o verdadeiro nos logs do seu balanceador de carga ou firewall.

Um evento cujo cliente foi encaminhado por um proxy confiável diz por quais proxies ele passou, como **Encaminhado por**: na ordem em que `X-Forwarded-For` os lista, com o próprio endereço da conexão por último. Eles ficam em `oneuptime.request.forwarded_by`, e **Verificar uma linha de log** diz por que cada um é confiável.

Registre duas coisas nos spans de servidor do seu app para que os endereços dele sejam verificados: o endereço da própria conexão, `network.peer.address`, que as instrumentações HTTP do OpenTelemetry definem, e, atrás de um proxy, o cabeçalho `X-Forwarded-For`, que elas registram como `http.request.header.x-forwarded-for` assim que você o lista em `OTEL_INSTRUMENTATION_HTTP_CAPTURE_HEADERS_SERVER_REQUEST`. Um log de acesso JSON é lido da mesma forma: o campo de cliente dele, como `remote_addr`, é o endereço da conexão, e o campo `http_x_forwarded_for` é o cabeçalho.

#### Proxies confiáveis

O Eventos de segurança confia que um proxy diga quem foi o cliente dele quando o endereço dele é:

| Confiável | Por quê |
| --- | --- |
| Listado em **Proxies confiáveis** | Você o listou |
| Nos intervalos publicados de uma borda que você conectou, como [Cloudflare](/docs/integrations/cloudflare) | Enquanto a conexão existir |
| Um dos seus próprios balanceadores de carga de aplicação: os endereços públicos dele, os próprios endereços privados de um balanceador de carga da AWS, a sub-rede de um Azure Application Gateway, ou uma sub-rede somente proxy do Google Cloud a partir da qual só os seus Application Load Balancers se conectam | A menos que você desative **Seus balanceadores de carga** |
| Um dos front-ends do Google, atrás do seu Google Cloud Application Load Balancer | Com os seus balanceadores de carga, a menos que um balanceador de carga de proxy TCP ou SSL seu também se conecte a partir deles |
| Privado, de loopback ou link-local, como `10.0.0.5` | Enquanto **Endereços privados** estiver ativado |

Os endereços a partir dos quais se conecta um dos seus balanceadores de carga que trabalham no nível do TCP nunca são confiáveis, mesmo na lista: veja [Proxies que trabalham no nível do TCP](#proxies-que-trabalham-no-nível-do-tcp).

**Eventos de segurança → Conexões → Mais configurações** contém **Proxies confiáveis**, a lista que você escreve, e **Confiáveis automaticamente**, que mostra o resto e o porquê. Liste um proxy em **Proxies confiáveis**, um endereço ou intervalo por linha, quando nada mais confia nele: uma CDN que você não conectou, um balanceador de carga que chega ao seu app pela internet, um proxy reverso como o nginx em um servidor com endereço público na frente do seu app ou, enquanto **Endereços privados** estiver desativado, um proxy HTTP dentro da sua rede, como o seu ingress. Até você fazer isso, todo ataque por ele é atribuído ao proxy. Um intervalo mais amplo que o de um proxy, como `0.0.0.0/0`, é recusado: ele confiaria em todo endereço, então qualquer um poderia escolher o endereço ao qual um ataque é atribuído. Um Proprietário do projeto, um Administrador do projeto ou um Administrador de segurança edita a lista, e toda alteração fica no [log de auditoria](/docs/configuration/audit-logs) do projeto.

Os seus próprios balanceadores de carga de aplicação são os que as suas [contas de nuvem conectadas](/docs/telemetry/cloud-accounts) listam: AWS Application Load Balancers, AWS Classic Load Balancers cujos listeners são todos HTTP ou HTTPS, Google Cloud Application Load Balancers e Azure Application Gateways. Cada um acrescenta a `X-Forwarded-For` o cliente que encaminha, e cada um é confiável com base nos endereços a partir dos quais chega ao seu app, para que um ataque por ele nunca seja atribuído ao balanceador de carga:

- Os endereços públicos dele. Um balanceador de carga do Google Cloud acrescenta o próprio endereço depois do endereço do cliente, e um Application Gateway chega a um backend público a partir do próprio endereço.
- Os próprios endereços privados de um balanceador de carga da AWS, a partir dos quais ele chega ao seu app: as interfaces de rede dele nas sub-redes dele. Nada mais nessas sub-redes é confiável. O OneUptime os lê com `ec2:DescribeNetworkInterfaces`; se **Confiáveis automaticamente** disser que não foi possível ler os endereços privados de um balanceador de carga, execute novamente o comando de configuração da sua conexão AWS. Os novos endereços de um balanceador de carga passam a ser confiáveis depois da próxima leitura da conta de nuvem dele.
- A sub-rede de um Azure Application Gateway, que não pode conter nada além de Application Gateways, enquanto cada gateway nela encaminha HTTP. Um gateway com um listener TCP ou TLS repassa o que um cliente escreveu, então nem a sub-rede nem o endereço público dele são confiáveis.

**Seus balanceadores de carga**, em **Confiáveis automaticamente**, os lista, e um Proprietário do projeto, Administrador do projeto ou Administrador de segurança pode desativá-lo.

Atrás de um Application Load Balancer externo global do Google Cloud, ou de um clássico, as conexões do seu app vêm dos front-ends do Google, não do próprio endereço do balanceador de carga. Então, enquanto um projeto do Google Cloud conectado tiver um, o Eventos de segurança também confia nos intervalos dos front-ends: `35.191.0.0/16`, `130.211.0.0/22` e `2600:2d00:1:1::/64`, como as [regras de firewall do balanceamento de carga](https://cloud.google.com/load-balancing/docs/firewall-rules) do Google os listam. **Seus balanceadores de carga** os mostra na última linha da lista, com os balanceadores de carga que os trazem, e a opção dele também os desativa. Ninguém fora do Google se conecta a partir desses intervalos, e confiar neles nunca deixa ninguém indicar um cliente: uma requisição pelo balanceador de carga de outra pessoa termina o `X-Forwarded-For` dela com o endereço desse balanceador de carga, que não é seu, então o evento indica esse endereço. Mas os balanceadores de carga de proxy TCP e SSL do Google se conectam a partir dos mesmos intervalos e repassam uma requisição como o cliente a enviou, então enquanto um seu existir, ou nem todos os balanceadores de carga puderem ser listados, os intervalos não são confiáveis, e a linha diz por quê. Se um balanceador de carga assim estiver em um projeto do Google Cloud que você não conectou, conecte-o, ou desative **Seus balanceadores de carga**. Versões anteriores desta documentação diziam para listar `35.191.0.0/16` e `130.211.0.0/22` em **Proxies confiáveis**: enquanto um balanceador de carga de proxy TCP ou SSL seu se conectar a partir deles, eles não são confiáveis mesmo na lista, e **Proxies confiáveis** avisa sobre cada intervalo seu que os contém. Você pode tirá-los da lista: **Seus balanceadores de carga** confia neles quando é seguro.

Nada mais seu é confiável automaticamente: nem seus hosts, nós do Kubernetes, sondas ou máquinas virtuais, nem um gateway NAT, nem um Network, Gateway ou Azure Load Balancer. Eles não encaminham ninguém, ou repassam uma requisição como ela chegou, então o que roda neles poderia indicar qualquer cliente: uma requisição que um monitor envia com cabeçalhos próprios, um pod, um notebook atrás do gateway. Se um deles for o seu proxy, adicione-o a **Proxies confiáveis**. Um ingress do Kubernetes é confiável como o balanceador de carga que ele é: um ingress do GKE é um Google Cloud Application Load Balancer, um ingress do Application Gateway no AKS um Application Gateway, e um ingress do EKS da classe `alb` um AWS Application Load Balancer. Um controlador de ingress dentro do seu cluster encaminha a partir de um endereço privado, que é confiável enquanto **Endereços privados** estiver ativado; enquanto estiver desativado, liste os endereços dele.

Uma mudança em qualquer um deles entra em vigor em até um minuto, e um novo balanceador de carga passa a ser confiável em até cinco.

#### Proxies que trabalham no nível do TCP

Um proxy que trabalha no nível do TCP não acrescenta nada ao `X-Forwarded-For`: ele repassa o cabeçalho que o cliente escreveu, e o seu app vê a conexão vir do proxy. Se fosse confiável, deixaria um cliente escolher o endereço ao qual um ataque é atribuído, e fazer bloquear o endereço de outra pessoa. São exemplos um AWS Network Load Balancer sem preservação do IP do cliente, os proxy Network Load Balancers do Google Cloud, o HAProxy em `mode tcp`, o módulo `stream` do nginx e um Service do Kubernetes com `externalTrafficPolicy: Cluster`, que entrega ao seu ingress cada conexão a partir do endereço de um nó.

O OneUptime encontra os que as suas [contas de nuvem conectadas](/docs/telemetry/cloud-accounts) listam, e nunca confia nos endereços a partir dos quais eles se conectam, mesmo quando **Proxies confiáveis** os lista:

- Um proxy Network Load Balancer regional ou inter-regional do Google Cloud: a sub-rede somente proxy da região e da rede VPC dele, que todos os balanceadores de carga ali compartilham, pelo intervalo IPv4 dela e, quando a sub-rede é de pilha dupla, pelo intervalo IPv6 dela. Enquanto só os seus Application Load Balancers usam uma sub-rede somente proxy, nada mais pode estar nela, e ela é confiável como deles.
- Um proxy Network Load Balancer externo global ou clássico do Google Cloud: os front-ends do Google.
- Um AWS Network Load Balancer que não preserva o endereço do próprio cliente, a partir dos próprios endereços dele, um em cada uma das sub-redes dele, de modo que qualquer outra coisa sua nessas sub-redes que seja um proxy continua confiável: um com um grupo de destino de instâncias ou endereços IP, por TCP ou TLS, cuja preservação do IP do cliente está desativada (destinos IP a têm desativada a menos que você a ative); um de pilha dupla, que entrega um cliente IPv6 a destinos IPv4 a partir do próprio endereço; ou um cujos grupos de destino o OneUptime não conseguiu ler. Enquanto não for possível ler os próprios endereços dele, nenhuma das sub-redes dele é confiável.
- Um AWS Classic Load Balancer com um listener TCP ou SSL, a partir das sub-redes em que está.
- Um Azure Application Gateway com um listener TCP ou TLS: a sub-rede e o endereço público dele.

**Confiáveis automaticamente** os lista em **Não confiáveis, mesmo na lista**, cada um com o porquê. Atrás de um deles, mantenha o endereço do próprio cliente na conexão: ative a preservação do IP do cliente, ou coloque um Application Load Balancer na frente. Os balanceadores de carga da AWS são lidos com o inventário da sua conta de nuvem, então uma mudança aparece após a próxima leitura.

Para um proxy que o OneUptime não consegue ver, desative **Endereços privados**, em **Confiáveis automaticamente**. Desativado, um endereço privado só é confiável quando está em **Proxies confiáveis** ou é de um dos seus balanceadores de carga, então liste primeiro os seus proxies HTTP dentro da sua rede: até você fazer isso, todo ataque por um deles é atribuído a ele. Um projeto novo começa com **Endereços privados** desativado. Um projeto de antes continua confiando em endereços privados como antes: **Confiáveis automaticamente** diz o que isso arrisca, e a **Visão geral** do Eventos de segurança também, uma única vez, a quem pode alterá-lo, até que seja desativado ou alguém dispense o aviso. Um Proprietário do projeto, um Administrador do projeto ou um Administrador de segurança o altera, e toda alteração fica no log de auditoria do projeto.

Seja qual for a sua escolha, um endereço nunca é bloqueado automaticamente quando veio por um endereço privado que não está na lista nem é de um dos seus balanceadores de carga: a [resposta automática](/docs/telemetry/security-automatic-response) o deixa para uma pessoa, e a etapa **Bloquear endereço** de um playbook aguarda uma aprovação, mesmo uma com a aprovação desativada, nomeando o proxy pelo qual ele veio. O **Plano de resposta** de um caso diz isso ao lado do bloqueio do endereço: por qual proxy ele veio, por que o OneUptime não confia nesse proxy e como listá-lo. Uma pessoa que o bloqueia por ali decide por si mesma. Atrás de um proxy HTTP privado seu, liste-o em **Proxies confiáveis**, e a resposta automática age sobre o que ele encaminha.

#### Logs de acesso que terminam com X-Forwarded-For

Atrás de um balanceador de carga, muitos servidores web registram o endereço encaminhado por último, como faz o próprio formato `main` do nginx:

```nginx
log_format main '$remote_addr - $remote_user [$time_local] "$request" '
                '$status $body_bytes_sent "$http_referer" '
                '"$http_user_agent" "$http_x_forwarded_for"';
```

Uma linha nunca diz o que são os campos dela, então o último campo só é lido como `X-Forwarded-For` depois que você ativa **Logs terminam com X-Forwarded-For**, em **Logs de acesso** dentro de **Mais configurações**, e apenas:

- quando o primeiro campo da linha é um proxy em que você confia: uma linha de um cliente que chegou ao seu servidor web diretamente é desse cliente;
- no formato combined, com exatamente um campo entre aspas depois do user agent e nada depois dele;
- quando esse campo é `-` ou uma lista de endereços cujo último não tem porta.

Deixe desativado quando o seu formato termina com outro cabeçalho que contém um endereço, como `X-Real-IP`, ou quando o seu servidor web escreve cabeçalhos sem escapar as aspas deles, como faz o `morgan` do Express: o próprio user agent de uma requisição poderia então acrescentar um campo. Um log de acesso JSON não precisa de nenhuma opção, já que os campos dele têm nome.

#### O seu próprio formato de log

Se os seus servidores web põem o `X-Forwarded-For` em outro lugar que não o final, informe o formato deles: **Formato de log**, em **Logs de acesso** dentro de **Mais configurações**. Cole o seu `log_format` do nginx como o seu `nginx.conf` o escreve, ou comece de um conhecido, o `main` do nginx ou o `upstreaminfo` do ingress-nginx. Por exemplo, um formato que registra depois do cabeçalho quanto tempo cada requisição levou:

```nginx
log_format timed '$remote_addr - $remote_user [$time_local] "$request" '
                 '$status $body_bytes_sent "$http_referer" '
                 '"$http_user_agent" "$http_x_forwarded_for" $request_time';
```

Cada linha no seu formato é lida campo a campo: o endereço que se conectou, de `$remote_addr`, e o `X-Forwarded-For`, de `$http_x_forwarded_for`, onde quer que o formato o coloque. Ele é lido como qualquer `X-Forwarded-For`: apenas quando `$remote_addr` é um proxy confiável, e da direita. Nenhum outro campo é tomado por nenhum dos dois, e uma linha que não está no seu formato é lida como antes, com **Logs terminam com X-Forwarded-For** decidindo o último campo dela.

- O nginx escapa as aspas que um cliente envia, como `\x22`, então toda aspa em uma linha é uma do seu formato. Uma linha com mais aspas que o seu formato, como escreve um servidor que não as escapa (`escape=none`, o `morgan` do Express), não é uma linha do seu formato, e nada nela é lido como tal.
- **Formato de log** recusa um formato cujo `X-Forwarded-For` ou `$remote_addr` não possa ser distinguido dos campos ao lado, como um cabeçalho sem aspas entre dois campos que um cliente escreve, e diz para colocá-lo entre aspas, como `"$http_x_forwarded_for"`.
- O `upstreaminfo` do ingress-nginx não registra o `X-Forwarded-For`, então o cliente de cada linha é o seu `$remote_addr`. Se houver um Application Load Balancer ou outro proxy HTTP na frente dele, adicione `"$http_x_forwarded_for"` ao seu `log-format-upstream` para ler o cliente que ele encaminhou. Atrás de um Network Load Balancer, que repassa o cabeçalho que o cliente escreveu, não faça isso.
- Quando o nginx define o `$remote_addr` a partir do `X-Forwarded-For` por conta própria, com o módulo realip ou com o `use-forwarded-headers` do ingress-nginx, ele acredita em quem quer que `set_real_ip_from` ou `proxy-real-ip-cidr` indique, e o padrão do ingress-nginx indica todo mundo. Registre o endereço que realmente se conectou, `$realip_remote_addr`, ao lado de `$http_x_forwarded_for`: o Eventos de segurança então lê `$realip_remote_addr` como a conexão, `$remote_addr` apenas como uma declaração, e decide com os seus proxies confiáveis.

Um Proprietário do projeto, um Administrador do projeto ou um Administrador de segurança o informa, e toda alteração fica no log de auditoria do projeto.

#### Os logs do próprio HAProxy

As linhas de `option httplog` e `option httpslog` do HAProxy são lidas como o HAProxy as escreve, também atrás do cabeçalho syslog que o rsyslog acrescenta em `/var/log/haproxy.log`, e não precisam de **Formato de log**: um formato que você informou para os seus servidores web as deixa como estão. Cada evento nomeia o cliente, o que o HAProxy respondeu e a requisição, e guarda o frontend, o backend e o servidor em `haproxy.frontend_name`, `haproxy.backend_name` e `haproxy.server_name`.

- O HAProxy escreve o endereço que se conectou a ele. Atrás de um balanceador de carga, faça o HAProxy escrever o cliente em vez disso: aceite o protocolo PROXY do balanceador (`accept-proxy` na linha `bind` dele), ou defina o cliente a partir do `X-Forwarded-For` do balanceador com `http-request set-src`, só para as conexões do balanceador. Nada do que uma requisição carrega, como um cabeçalho que o HAProxy capturou, é lido como o cliente.
- O tamanho que o HAProxy registra conta os cabeçalhos, então um 200 para um arquivo com segredos, como `/.env`, não diz nada sobre o que foi enviado, e não vira evento. O log de acesso do servidor web atrás do HAProxy registra o tamanho do que ele enviou.

### Ocultado por uma regra de limpeza

Uma regra de endereço IP que apaga ou mascara seus logs ou traces oculta o endereço de onde veio um ataque antes que Eventos de segurança os leia. O evento é guardado mesmo assim, sem endereço, e onde quer que fosse nomear o endereço, diz que uma regra de mascaramento o ocultou:

- **IP de origem**, no painel do evento, nomeia a regra que o ocultou quando pode, como um link para as **Regras de mascaramento** dos logs ou dos traces. O filtro ao lado mostra cada evento cujo endereço foi ocultado por uma regra de mascaramento.
- **IP de destino** diz o mesmo quando uma regra ocultou para onde foi uma conexão: o destino de um firewall, ou para onde dados foram enviados. O filtro ao lado mostra cada evento cujo endereço de destino foi ocultado por uma regra de mascaramento.
- **O que aconteceu depois** diz que a requisição veio de um endereço ocultado por uma regra de mascaramento, e **Campanhas** agrupa essas requisições numa linha própria.
- Um caso cujos eventos perderam todos o endereço diz isso no seu **Plano de resposta**: em vez de bloquear o endereço, ele pede que você o encontre nos logs do seu balanceador de carga ou firewall e o bloqueie lá, com **Abrir regras de mascaramento**.
- **Visão geral** nomeia a regra que oculta os endereços que Eventos de segurança lê, também com **Abrir regras de mascaramento**.

Uma regra que aplica hash guarda o endereço para Eventos de segurança, então o evento o nomeia, a menos que seu token tenha mais de 30 dias ou tenha sido criado antes de os tokens terem uma chave: veja [Mascarar dados sensíveis](/docs/telemetry/drop-filters-and-scrub-rules#mascarar-dados-sensíveis). Para encontrar esses eventos, pesquise `@oneuptime.request.client_address_hidden:scrub-rule`. O que a regra deixou no lugar do endereço, como `[REDACTED]`, fica em `oneuptime.request.client_address_scrubbed`. Para um destino, pesquise `@oneuptime.target_address_hidden:scrub-rule`.

Uma regra de detecção que conta por endereço deve contar por `principalIp` ou `targetIp`, que nomeiam o endereço por trás do token de uma regra que aplica hash, como fazem as regras da biblioteca de regras. O campo de endereço próprio de um formato, como `openstack.audit.initiator_address` ou `asa.src_ip`, só guarda um endereço escrito no log, então fica vazio onde quer que uma regra de mascaramento tenha ocultado um.

Uma regra que apaga ou mascara um usuário o oculta da mesma forma: onde o evento nomearia o usuário, **Usuário de origem** ou **Usuário de destino** diz que uma regra de mascaramento o ocultou. Onde Eventos de segurança lê um usuário, uma regra que aplica hash guarda o usuário para ele: o `enduser.id` ou o `user.id` de uma requisição, o usuário de uma chamada de IA e o usuário que uma linha de log nomeia, como o principal de um log de auditoria da nuvem. Assim, o evento nomeia o usuário por trás do token, um caso sobre ele nomeia a conta, e um playbook pode agir sobre ela como sobre qualquer outro usuário. O que a regra deixou fica em `oneuptime.principal_user_hashed_as` ou em `oneuptime.target_user_hashed_as`, para você encontrar o usuário nos seus logs e traces, que guardam só o token. Um token sem usuário guardado, como um criado antes de os tokens terem uma chave, continua sendo o usuário do evento: as regras o contam como uma só conta, e nenhum playbook age sobre ele. Um caso em que todos os eventos tiveram o usuário ocultado diz isso no seu **Plano de resposta**: em vez de suspender a conta, ele pede que você a encontre nos logs do seu provedor de identidade ou do seu próprio app, com **Abrir regras de mascaramento**.

O painel do evento indica isso sob o usuário que ele nomeia em **Usuário de origem** e **Usuário de destino**: “Com hash nos seus registros como …”, ou “Com hash nos seus traços como …” para um usuário lido dos seus traces, em que … é o token. O token é um link que o procura nos seus logs ou traces, de um dia antes do evento a um dia depois, no campo de onde o usuário foi lido: o corpo de uma linha de log ou um dos seus atributos, ou um atributo de um span, como `user.id` ou o usuário de uma chamada de IA. Esse campo está em `oneuptime.principal_user_hashed_field` ou `oneuptime.target_user_hashed_field`. Um usuário apagado a pedido mostra **Apagada a pedido** em vez disso, e o evento mostra o token dele: veja [Apagar uma pessoa](#apagar-uma-pessoa).

## Explorar os eventos de segurança

**Eventos** é um explorador de telemetria como os de logs e traces: um gráfico dos eventos da janela por gravidade, uma barra lateral de facetas, a lista e um painel com cada campo e atributo do evento que você abrir. A janela, os filtros e a pesquisa ficam todos na URL, então uma visualização filtrada pode ser compartilhada e sobrevive a um recarregamento.

### Pesquisa

A barra de pesquisa fala a mesma linguagem dos outros exploradores de telemetria (veja [Sintaxe de pesquisa](/docs/telemetry/search-syntax)):

| Sintaxe | Significa | Exemplo |
| --- | --- | --- |
| texto livre | A mensagem o contém | `failed logon` |
| `"quoted phrase"` | Manter as palavras juntas | `"brute force"` |
| `<field>:<value>` | Um campo tipado | `severity:Critical` |
| `@<attribute>:<value>` | Um atributo de origem | `@threat.matched:true` |
| `-<filter>` | Isto não | `-severity:Informational` |
| `<field>:(a OR b)` | Qualquer um destes valores | `severity:(High OR Critical)` |
| `<field>:a*` | `*` é qualquer texto, `?` um caractere | `host:web-*` |
| `@<attribute>:*` | O atributo está presente | `@threat.indicator_id:*` |
| `@<attribute>:~text` | O atributo contém o texto | `@finding_info.title:~ransom` |
| `<field>:%<watchlist>%` | O campo está em uma [lista de observação](#listas-de-observação) | `user:%vip_users%` |

Um campo é um nome curto (`severity`, `class`, `category`, `activity`, `status`, `vendor`, `product`, `rule`, `user`, `host`, `ip`, `targetuser`, `targethost`, `targetip`, `processname`, `commandline`, `parentprocessname`, `observable`, `tactic`, `technique`, `requestoutcome`, `trace`, `session`) ou o nome próprio do campo, como `severityName` ou `principalHost`. Qualquer outro nome é lido como atributo de origem. `observable:<value>` encontra cada evento que menciona um valor, de qualquer lado da atividade em que ele estivesse.

### Facetas

A barra lateral conta os eventos da janela por **Origem**, **Gravidade**, **Resultado da solicitação**, **Classe de evento**, **Categoria**, **Atividade**, **Status**, **Fornecedor**, **Produto**, **Regra de detecção**, **Usuário de origem**, **Host de origem**, **Processo** e **Processo pai**. Clique em um valor para manter só os eventos dele, ou no sinal de menos ao lado para excluí-los. Clique de novo para desfazer. O gráfico e cada contagem descrevem exatamente os eventos da lista.

### O que aconteceu depois

Um evento lido de uma linha de log escrita dentro de uma requisição rastreada é acompanhado até essa requisição. O painel dele mostra até onde a requisição chegou (**Rejeitado**, **Chegou ao app**, **Com erro** ou **Chegou ao banco de dados**), quem a enviou, e leva ao trace, à exceção, ao replay da sessão e à própria linha de log. Uma linha de log, um trace e uma exceção que fazem parte de um ataque também dizem isso nas próprias páginas.

### Um arquivo sensível que seu site serviu

Uma requisição de um arquivo que guarda segredos, como `/.env`, `/.git/config`, `/.aws/credentials` ou uma cópia de `wp-config.php`, é um vazamento quando seu site a respondeu com o próprio arquivo: quem pediu fica com as senhas, as chaves e os tokens dele. Um app de página única responde a todo caminho que não tem com a própria página e um status 200, então um status 200 sozinho nunca diz isso. O OneUptime lê o que a resposta trouxe:

- Um tipo que não é de página web, como `text/plain` ou `application/octet-stream`: o próprio arquivo.
- Uma página web, ou JSON para um arquivo que não é JSON: a própria página do seu site.
- Nada nela: nada foi levado.
- Um tamanho e nenhum tipo, como registra o log de acesso de um servidor web: o próprio arquivo quando nenhum outro caminho teve esse tamanho e seu site responde 404 para os caminhos que não tem, e a própria página do seu site quando o mesmo tamanho respondeu a dois caminhos diferentes. Uma requisição sem nada ao lado, como o `/.env` isolado de um scanner, é julgada pelo que seu site respondeu no último dia. Quando nada permite saber, a requisição não vira evento.

Um arquivo servido é Crítico, e a regra **Sensitive file served** da biblioteca de regras abre um caso sobre ele, com etapas para tirar o arquivo do ar e fazer a rotação do que ele guarda. Cada uma dessas requisições também conta para **Scanning for sensitive files**, inclusive as de um app de página única. Uma página de administração que seu site serve, como a do WordPress, nunca é uma delas, e um `wp-config.php` que o WordPress executou é a própria página do seu site. Os eventos de firewall da Cloudflare não dizem o que sua origem enviou, então uma requisição que a Cloudflare deixou passar conta só para a varredura. O painel de um evento diz o que seu site enviou em **O que aconteceu depois**. Um projeto que ativou as regras recomendadas antes de **Sensitive file served** ser uma delas, e que executa todas as outras, a recebeu na atualização, e a **Visão geral** diz isso.

### Campaigns

**Campanhas** lista cada endereço que enviou requisições de ataque como uma única linha, com os tipos de ataque, as ferramentas e as requisições que enviou, e quantas passaram. Os endereços cujas requisições chegaram ao seu app vêm primeiro. Uma linha que sua lista de bloqueio já contém diz até quando ela está bloqueada ou desafiada, e nomeia o intervalo ou a rede que a contém.

Para bloquear vários atacantes de uma vez, selecione as linhas deles e clique em **Bloquear endereços**. Uma única caixa de diálogo lista cada endereço que ela bloqueia e cada um que ela deixa de fora, com o motivo: já bloqueado, um dos seus ou um protegido, um que um usuário conectado usou nos últimos 30 dias, ou um que o OneUptime não conseguiu verificar. Ela bloqueia por 24 horas, a menos que você escolha outra duração, ou desafia com **Desafio em vez disso**, e cada bloqueio vai para a sua [lista de bloqueio](/docs/telemetry/security-cases#lista-de-bloqueio) como seu.

**Agrupar por rede** coloca os endereços de uma mesma rede em uma única linha: pelo seu ASN quando os eventos da sua conexão da [Cloudflare](/docs/integrations/cloudflare) informam um e, caso contrário, pelo seu /24 no IPv4 ou pelo seu /48 no IPv6. A linha de um ASN lista os intervalos de onde seus endereços enviaram. **Desafiar esta rede** diz o que vai fazer, onde e por quanto tempo antes de fazer: 24 horas, a menos que você escolha outra duração, e o próximo degrau da escada para uma rede já desafiada antes. A Cloudflare guarda um intervalo na sua lista de desafio, e um ASN como uma IP Access Rule, que todo plano tem. **Ver requisições**, na linha de uma rede, abre em **Eventos** as requisições que ela enviou: as de um ASN pelo ASN que os eventos da Cloudflare dele trazem, e as de um intervalo como uma pesquisa pelos endereços dele, por exemplo `ip:203.0.113.*`, que você pode alterar.

- Uma rede que contém um endereço que um usuário conectado usou nos últimos 30 dias, ou um dos seus, nunca é desafiada, e a caixa de diálogo diz quem ou o quê.
- Um intervalo mais amplo que um /24 (um /48 no IPv6), e um ASN inteiro, exigem um Administrador de segurança, um Administrador do projeto ou um Proprietário do projeto. A linha de um ASN também oferece cada um dos seus intervalos, que qualquer pessoa que possa bloquear pode desafiar.
- Quando o OneUptime não consegue saber quem usa uma rede, porque ela é um ASN inteiro ou porque uma regra de mascaramento oculta os endereços dos clientes, somente um Administrador de segurança, um Administrador do projeto ou um Proprietário do projeto pode desafiá-la, depois de marcar que está ciente disso.
- Nada é bloqueado nem desafiado enquanto Eventos de segurança estiver desativado no servidor.

### Correlacionar

**Correlacionar** desenha os eventos em torno de um host, um usuário ou um endereço IP: as classes de evento deles em torno do que você pesquisou, marcadas pela pior gravidade, e os outros valores vistos nos mesmos eventos no anel externo. Clique em uma classe para listar os eventos dela, ou em um valor para correlacionar a partir dele. Cada observable no painel de um evento em **Eventos** abre **Correlacionar** sobre ele.

## Caçadas

Uma caçada é uma pesquisa sobre seus eventos de segurança salva com um nome: o texto da barra de pesquisa, os filtros da barra lateral e até quando ela olha para trás. Abra-a de novo com um clique, execute-a em um agendamento que avisa pessoas quando ela encontra algo, e guarde em um caso os eventos que ela encontra.

### Salvar uma pesquisa como caçada

Em **Eventos**, pesquise e filtre até a lista mostrar o que você procura, depois abra **Caçadas** na barra de ferramentas e escolha **Salvar como caçada**. Dê um nome a ela, escolha se ela é executada em um agendamento, e a página dela se abre. **Eventos → Caçadas** lista as caçadas do projeto, cada uma com sua pesquisa, a frequência com que é executada, quem ela avisa e o que sua última execução encontrou; **Criar: Caçada** ali recebe a pesquisa como você a digitaria em **Eventos**. Um projeto guarda até 200 caçadas. Uma pesquisa pode ler uma [lista de observação](#listas-de-observação), como `user:%vip_users%` faz, e uma caçada que lê uma lista que o projeto não tem é recusada ao salvar.

A página de uma caçada é a pesquisa dela, aberta no explorador de eventos. Mude ali a pesquisa ou os filtros, e o cabeçalho da caçada oferece **Salvar alterações** e **Descartar alterações**. **Editar** muda o nome, a pesquisa, até quando ela olha para trás, o agendamento e quem ela avisa, e **Excluir caçada** fica no menu dela. A partir de Membro de segurança é possível salvar, alterar e excluir caçadas, e um Visualizador de segurança pode abri-las.

Uma caçada salva com filtros da barra lateral de Eventos os mostra em **Editar** sob **Filtros**, como Eventos os desenha, cada um com um x para removê-lo. Adicione filtros na página da caçada, pela barra lateral.

### Comece pela biblioteca de caçadas

**Eventos → Biblioteca de caçadas** lista caçadas prontas para o que as equipes de segurança mais procuram, como entradas com falha, PowerShell codificado, a conta root da AWS e shells abertos em pods do Kubernetes. Cada uma mostra o que encontra, sua pesquisa como você a digitaria em **Eventos** e se os eventos que ela lê chegam, como a **Biblioteca de regras** faz com suas regras. Restrinja-as por **Categoria de caçada**, **Dados** e **Status**, ou pesquise-as.

**Experimente** abre a pesquisa em **Eventos**, na janela da caçada, e não salva nada. **Adicionar** a salva na hora como uma das caçadas do projeto, com nome e descrição no seu idioma e sem agendamento, como toda caçada nova. Depois ela diz **Adicionado**, e **Abrir** a abre, onde você pode dar a ela um agendamento.

### Executar uma caçada em um agendamento

| Agendamento | É executada |
| --- | --- |
| **Não agendada** | Só quando você a abre |
| **A cada hora**, **A cada 6 horas**, **Todos os dias**, **Toda semana** | Sozinha, com essa frequência |

Uma caçada agendada avisa as pessoas e equipes que você escolhe em **Notificar**: pelo menos uma, e no máximo 50 no total. Cada execução:

- lê os eventos que chegaram depois da execução anterior, até dois minutos atrás, não importa quando aconteceram, então cada evento é pesquisado uma vez, até um que chega atrasado. A primeira execução lê a partir do momento em que o agendamento foi definido ou a pesquisa foi alterada pela última vez, e depois de uma interrupção uma execução recupera no máximo um dia a mais que seu intervalo. Um evento que chega mais de um dia depois de acontecer é guardado e pode ser pesquisado, mas nenhuma execução o conta.
- conta os eventos que sua pesquisa encontra ali, exatamente como **Eventos** os listaria, lendo só o que a pessoa com quem ela é executada pode ler.
- quando encontra eventos, avisa as pessoas que a caçada nomeia, e os membros das equipes que ela nomeia, que podem ler caçadas e eventos de segurança.

Uma execução não abre nenhum caso nem dispara nenhum alerta: escreva o que deve abrir casos como uma [regra de detecção](#regras-de-detecção). Uma execução cuja pesquisa demora demais, ou que não consegue ler os eventos, diz o porquê na caçada e é tentada de novo dentro de uma hora, a partir de onde parou.

Uma caçada agendada é executada com a pessoa que por último definiu seu agendamento, alterou sua pesquisa ou a salvou com **Editar**. Uma chave de API não pode definir um agendamento. Quando essa pessoa sai do projeto ou não pode mais ler eventos de segurança, a caçada avisa: abra **Editar** e salve-a para executá-la com sua conta.

### Histórico de execuções

Cada execução agendada é guardada por 90 dias. **Histórico de execuções**, no fim da linha que diz o que as execuções de uma caçada encontraram, as lista da mais recente para a mais antiga: quando cada uma foi executada e quando chegaram os eventos que pesquisou, depois quantos encontrou, com **Mostrá-los** para abrir exatamente esses eventos na página da caçada; que não encontrou nada; ou por que não pôde ser executada. Quem pode abrir uma caçada pode ler as execuções dela.

### Quem é avisado

A notificação **Uma caçada encontrou eventos de segurança** nomeia a caçada e sua pesquisa, quantos eventos sua execução encontrou e quando chegaram, no seu fuso horário e no formato da hora que você escolheu no [seu perfil](/docs/introduction/your-account#editar-seus-dados), e leva à página da caçada exatamente nesses eventos: o filtro **Chegados** sobre o dia anterior a eles, que você pode tirar para ver todo o resto desse período; nenhuma palavra dos eventos está nela. Todos a recebem por e-mail e push, e escolhem seus canais em **Configurações do usuário → Configurações de notificação**. Como outros e-mails de rotina, ela pode ser retida em um [resumo de e-mails](/docs/emails/notification-rollup).

Para publicar no Slack, no Microsoft Teams, no Mattermost ou no Matrix o que as caçadas encontram, adicione uma regra a **Regras de caçadas** em **Produtos → Eventos de segurança → Espaço de trabalho → Slack** (ou **Microsoft Teams**, **Mattermost** ou **Matrix**), abaixo das regras que publicam os [casos de segurança](/docs/telemetry/security-cases#publique-em-canais-do-slack-do-microsoft-teams-do-mattermost-e-do-matrix). Uma regra nomeia os canais em que publicar (e, no Microsoft Teams, os chats) e, se você quiser, as caçadas a que se aplica, por **Nome da caçada**: um nome que é o seu texto, o contém, começa ou termina com ele. Cada vez que uma execução agendada encontra eventos, ela publica a caçada, sua pesquisa, quantos eventos e quando, com um link para eles, e nenhuma das palavras próprias de um evento. Uma regra de caçadas é configurada por uma função que pode configurar playbooks de segurança, como Proprietário do projeto, Administrador do projeto ou Administrador de segurança.

### Guardar eventos em um caso

Selecione eventos em **Eventos** ou na página de uma caçada e escolha **Ações em massa → Adicionar ao caso**, ou abra um evento e escolha **Adicionar ao caso**. Escolha um caso aberto pelo número ou pelo título. Vão até 100 eventos por vez.

O OneUptime lê cada evento de novo como você e o guarda como era na página **Evidências** do caso, então o caso continua mostrando-o depois que a retenção do evento termina. Um evento que você não pode ler não é guardado, e um que o caso já guarda fica como está. Um evento encontrado a partir de uma caçada nomeia a caçada, e **Ver evento** o abre como foi guardado.

As caçadas têm a mesma API REST que o resto do OneUptime, em `/security-hunt`, e `POST /security-case-evidence/add-events` guarda eventos em um caso. As execuções de uma caçada são lidas em `/security-hunt-run`. Veja a [referência da API](/docs/api-reference/api-reference).

## Regras de detecção

Uma regra de detecção é uma regra [Sigma](https://sigmahq.io/), um formato YAML aberto para descrever atividade suspeita, que o OneUptime roda em uma programação sobre os seus eventos, ou sobre cada evento assim que ele chega. Quando corresponde, ela abre um [caso](/docs/telemetry/security-cases) ou entra em um já aberto, abre um alerta, opcionalmente um incidente, e grava um Detection Finding de volta nos eventos. A **Biblioteca de regras** tem regras prontas para começar.

```mermaid title="Como uma regra de detecção dispara"
flowchart TB
    tick["A cada minuto: regras<br/>cujo intervalo venceu"] --> query["Eventos desde a<br/>última execução"]
    query --> count["Contados por valor do<br/>campo de agrupamento"]
    count --> check{"A contagem atinge<br/>o limite?"}
    check -->|"Sim"| fire["Um caso, um alerta,<br/>um incidente opcional<br/>e um Detection Finding"]
    check -->|"Não"| wait["Nada, até a<br/>próxima execução"]
```

### Crie uma regra

:::steps
1. Abra **Produtos → Eventos de segurança → Detecções → Regras de detecção** e clique em **Criar: Regra de detecção**.
2. Em **Regra Sigma**, cole o YAML da regra em **Regra Sigma (YAML)**. Ele é analisado ao salvar, então um erro aparece no formulário.
3. O **Nome** é preenchido com o `title` da regra: escreva por cima para chamá-la de outro jeito. Uma regra nova roda; **Habilitado** fica no formulário de edição dela.
4. Em **Ao corresponder**, deixe **Abrir um caso ao corresponder** ativado para agrupar as correspondências dela em casos, pelo valor pelo qual a regra agrupa.
5. Em **Alertas e incidentes**, escolha o que mais uma correspondência gera: **Criar um alerta** (o padrão), **Declarar um incidente**, **Ambos** ou **Nenhum**, com uma **Severidade do alerta** ou uma **Severidade do incidente** opcionais.
6. **Mais campos** guarda a **Descrição**, **Gravar Detection Finding ao corresponder** (ativado), **Executar em tempo real** (desativado), como as correspondências são contadas e as **Etapas de resposta**: o que fazer quando a regra abre um caso, cada etapa sob a parte que você escolher do Plano de resposta do caso, no máximo 10. Arraste uma etapa pela alça, ou use **Mover para cima** e **Mover para baixo**: o plano do caso mostra as etapas de cada parte na ordem que você der a elas. Veja [Configurações de avaliação](#configurações-de-avaliação).
:::

Uma primeira regra, que corresponde a logins com falha vindos de fora de `10.x.x.x`:

```yaml title="failed-logon-burst.yml"
title: Failed logon burst
description: Repeated authentication failures from one source.
level: high
tags:
  - attack.t1110
  - attack.ta0006
detection:
  selection:
    className: Authentication
    statusName: Failure
  filter_internal:
    principalIp|startswith: '10.'
  condition: selection and not filter_internal
```

### O que uma regra pode dizer

O OneUptime roda o núcleo booleano do Sigma:

- As seleções são mapas de campos (cada campo precisa corresponder; uma lista de valores corresponde a qualquer um deles) ou listas de palavras-chave, que correspondem em qualquer parte da mensagem.
- As condições combinam seleções com `and`, `or`, `not` e parênteses, ou com `1 of selection_*`, `all of selection_*`, `any of them` e `all of them`.
- Modificadores de campo: `contains`, `startswith`, `endswith`, `all`, `re`, `cased`, `gt`, `gte`, `lt`, `lte`, `cidr`, `exists`, `windash` e `expand`, que lê uma [lista de observação](#listas-de-observação). O texto é comparado sem diferenciar maiúsculas, a menos que você acrescente `cased`. Um campo que contém vários valores, como `observables`, corresponde quando algum deles corresponde.
- Um campo é um campo tipado (`principalUser`), uma grafia Sigma comum de um deles (`CommandLine`, `src_ip`, `Hostname`) ou qualquer chave de atributo, escrita como está no evento (`threat.matched`).
- `Image` e `CommandLine` leem o processo de que o evento trata, o que foi iniciado na inicialização de um processo (`processPath`, `processCommandLine`), e `ParentImage` e `ParentCommandLine` o processo que o iniciou (`parentProcessPath`, `parentProcessCommandLine`). `principalProcess` é o processo que agiu, que em uma inicialização é o processo pai.
- `level` define a gravidade: `informational`, `low`, `medium`, `high` ou `critical`, e `medium` quando falta. Os IDs ATT&CK em `tags` (`attack.t1110`, `attack.ta0006`) preenchem os campos MITRE do achado.

Agregações como `| count() by principalIp > 5` são recusadas ao salvar: use uma [regra de correlação](#regras-de-correlação), ou **Campo de agrupamento** e **Limite de correspondências**. `logsource` é apenas informativo e não restringe nada: coloque esse filtro em uma seleção, como `className: Authentication`. Um `timeframe` é ignorado, porque o intervalo da regra define a janela dela.

### Regras de correlação

Uma [correlação do Sigma](https://sigmahq.io/docs/meta/correlations.html) dispara com vários eventos juntos, e não com um só. Cole-a em **Regra Sigma (YAML)** com as regras que ela lê, como documentos YAML separados por `---`, ou cite regras que o projeto já tem pelo `name` ou pelo `id` do Sigma. A **Biblioteca de regras** tem algumas prontas, como logins com falha seguidos de um bem-sucedido.

| Tipo | Dispara quando | Exibido como |
| --- | --- | --- |
| `event_count` | Um grupo atinge um número de eventos dentro do `timespan` | Contagem de eventos |
| `value_count` | Um grupo mostra um número de valores diferentes de um campo dentro do `timespan` | Valores distintos |
| `temporal` | Todas as regras correspondem para o mesmo grupo dentro do `timespan`, em qualquer ordem | Eventos juntos |
| `temporal_ordered` | As regras correspondem na ordem delas para o mesmo grupo dentro do `timespan` | Sequence |
| `new_value` | Um grupo mostra um valor de um campo que não mostrou dentro do `timespan` | First seen |

```yaml title="failed-then-success.yml"
title: Failed sign-ins, then a success from the same address
level: high
correlation:
  type: temporal_ordered
  rules:
    - failed_sign_ins
    - successful_sign_in
  group-by:
    - principalIp
  timespan: 10m
---
title: Five failed sign-ins
name: failed_sign_ins
correlation:
  type: event_count
  rules:
    - failed_sign_in
  group-by:
    - principalIp
  timespan: 10m
  condition:
    gte: 5
---
title: Failed sign-in
name: failed_sign_in
detection:
  selection:
    className: Authentication
    statusName: Failure
  condition: selection
---
title: Successful sign-in
name: successful_sign_in
detection:
  selection:
    className: Authentication
    statusName: Success
  condition: selection
```

- Um grupo é o valor dos campos de `group-by`, como um endereço. As contagens são móveis: uma rajada que duas execuções dividem ainda é contada inteira dentro do seu `timespan`, que é de no máximo 24 horas.
- `new_value` é um tipo próprio do OneUptime, já que o Sigma não tem uma correlação de "visto pela primeira vez": ele compara com até 30 dias de histórico. `value_sum`, `value_avg`, `value_percentile` e `value_median` são recusados ao salvar.
- A coluna **Tipo** de **Regras de detecção** nomeia o tipo de cada regra, e o formulário diz em uma frase o que a regra procura.

### Configurações de avaliação

| Campo | O que faz |
| --- | --- |
| **Intervalo de avaliação (minutos)** | Com que frequência a regra roda: minutos inteiros, de 1 a 1440. O formulário de uma regra nova começa em 5. Em tempo real, a duração das janelas que uma regra que conta lê. |
| **Executar em tempo real** | Desativado em uma regra nova. Ativado, a regra verifica cada evento assim que ele chega, em vez de a cada intervalo; veja [Regras em tempo real](#regras-em-tempo-real). |
| **Campo de agrupamento** | Opcional. As correspondências que compartilham o valor deste campo, como `principalHost`, são contadas, alertadas e deduplicadas juntas: um alerta por host em vez de centenas. |
| **Campo de contagem distinta** | Opcional. Conta os valores diferentes deste campo em vez dos eventos correspondentes. Valores vazios não contam. |
| **Limite de correspondências** | Um grupo só dispara quando a contagem dele atinge este número dentro de uma janela do intervalo da regra: de 1 a 1000000, e 1 dispara em qualquer correspondência. |

O agrupamento e a contagem distinta aceitam os mesmos nomes de campo que a regra. Com eles, o limite diz "tantos, da mesma coisa, em uma janela", sem um monitor por cima:

| Objetivo | Group By Field | Distinct Count Field | Limite |
| --- | --- | --- | --- |
| Alertar em qualquer correspondência | Vazio | Vazio | 1 |
| Um alerta por host | `principalHost` | Vazio | 1 |
| Força bruta: 5 logins com falha de um IP | `principalIp` | Vazio | 5 |
| Password spraying: um IP falhando em 5 contas diferentes | `principalIp` | `principalUser` | 5 |
| Varredura de portas: um IP alcançando 20 portas diferentes | `principalIp` | `targetPort` | 20 |

Uma regra com um **Campo de agrupamento** que precisa de mais de um evento em um grupo, por um limite acima de 1 ou um **Campo de contagem distinta**, deixa de fora os eventos que não têm valor para o campo dela: contados, todos se somariam como um único valor, cada login com falha sem endereço como um único endereço IP. Uma regra que dispara a cada evento continua disparando para eles. **Regras de detecção** diz, abaixo do nome de uma regra, quantos dos eventos correspondentes do último dia ela não conseguiu contar, e a linha abre o porquê: quantos não tinham valor e quantos deles uma regra de mascaramento ocultou, com **Abrir regras de mascaramento**. Uma regra que não conseguiu contar nada do que encontrou não pode disparar, e o **Status** dela diz **Requer atenção**. **Executar em eventos passados** diz o mesmo para o período que lê.

### Quando uma regra roda

O OneUptime verifica a cada minuto quais regras habilitadas já passaram do intervalo desde a última execução. Cada execução lê os eventos que chegaram ao OneUptime entre a execução anterior e dois minutos atrás, não importa quando aconteceram, e depois avança. Os dois minutos dão tempo aos eventos que ainda estão sendo gravados:

- Uma regra que conta e uma correlação contam em janelas do tamanho do intervalo, uma após a outra no relógio: com um intervalo de 10 minutos, falhas às 09:58 e às 10:01 caem em janelas diferentes e são contadas separadamente, então deixe folga ao escolher um limite.
- Depois de uma lacuna, como uma queda do worker ou uma regra reativada, a próxima execução cobre a lacuna inteira, até as últimas 24 horas.
- Enquanto eventos que chegaram esperam para ser guardados, por exemplo enquanto o ClickHouse não aceita novos dados, as regras leem só o que chegou antes do mais antigo deles e continuam dali quando ele é guardado, então nenhum se perde. Elas esperam até uma hora por um servidor atrasado enquanto outro guarda, e até um dia enquanto nenhum faz isso. Depois disso elas continuam, e o **Último erro** da regra diz durante um dia qual período não foi lido por completo. As verificações de threat intel, as caçadas, o encaminhamento e as verificações dos seus logs, traces e fluxos de rede esperam da mesma forma.
- Uma execução que falha, como uma que demora demais ou não consegue gravar um caso, um alerta ou um incidente, deixa a regra onde estava: seu **Status** diz **Falha na execução**, e ela é tentada de novo no próximo intervalo, ou em até uma hora se o intervalo for mais longo. A execução que funciona lê tudo o que chegou desde a última que funcionou, por mais distante que seja, um dia de cada vez. Cada correspondência abre seu caso, seu alerta e seu incidente uma só vez, por mais que a execução seja refeita. O que ainda não puder ser gravado depois de três ou mais execuções é abandonado para que a regra siga em frente, e o **Último erro** dela diz por um dia o que falta.
- Um evento que chega atrasado é lido mesmo assim, uma vez, pela execução seguinte, e contado na janela em que aconteceu: um grupo dispara quando a janela dele atinge a contagem, e no máximo uma vez por janela. Um que chega mais de um dia depois de acontecer é salvo e pode ser pesquisado, mas as execuções da regra não o leem; **Executar em eventos passados** o lê. Isso é de propósito, para que uma carga de histórico não abra alertas sobre o passado: quando algum chegou tão atrasado nos últimos 7 dias, um aviso acima das regras diz quantos, de quais fontes e quando aconteceram, e abre **Executar em eventos passados** nesse período.
- Cada grupo que atinge o limite vira um Detection Finding, até 10.000 por execução. Alertas, incidentes e casos abrem para os 100 com as contagens mais altas; o restante compartilha um caso sobre a regra, e o **Último erro** da regra diz quantos grupos corresponderam.

### Regras em tempo real

Qualquer regra, exceto uma com o modificador `re`, pode rodar em tempo real em vez de no seu intervalo: ative **Executar em tempo real**, em **Mais campos** da etapa **Ao corresponder**. Cada evento que o OneUptime recebe, de qualquer fonte, é então verificado pela regra assim que chega:

- Uma regra que dispara com um só evento, com um **Limite de correspondências** de 1 e sem **Campo de contagem distinta**, abre seu caso, seu alerta e seu achado em segundos a cada correspondência, e não tem intervalo.
- Uma regra que conta e uma correlação contam nas janelas que a programação delas lê: uma após a outra no relógio, cada uma do tamanho do **Intervalo de avaliação (minutos)**. Um grupo dispara no momento em que a janela dele atinge a contagem, mesmo quando o evento que a completa chega atrasado, e no máximo uma vez por janela, então uma rajada que continua dispara de novo na seguinte. O `timespan` de uma correlação continua deslizando entre as janelas.
- Um projeto roda no máximo 50 regras em tempo real, já que cada evento é verificado por cada uma.
- Em **Regras de detecção**, o **Status** de uma regra em tempo real diz **Tempo real**, e a coluna de intervalo também, depois do intervalo numa regra que conta. Uma verificação que falha, ou não consegue gravar o que encontrou, aparece no **Último erro** dela, como a de uma execução, e é refeita por cerca de 40 minutos.
- Ao ser ativada, a regra lê primeiro o que chegou desde a última execução, então nada fica entre a programação e o tempo real. Ao ser desativada, ela volta ao seu intervalo, a partir de dois minutos antes.
- Desabilitada e habilitada de novo, uma regra em tempo real lê primeiro o tempo em que ficou desligada, até as últimas 24 horas, como faz uma regra programada.
- Exceções e listas de observação valem para ela como para qualquer regra, e **Executar em eventos passados** a lê como qualquer outra.

### Gravidade

O `level` de uma regra é a gravidade dos achados dela: `informational`, `low`, `medium`, `high` e `critical` viram Informational, Low, Medium, High e Critical. Os alertas e incidentes dela recebem uma das severidades do seu projeto, nesta ordem:

1. A **Severidade do alerta** (ou **Severidade do incidente**) da regra, quando definida.
2. A sua severidade com o nome do nível, como High, sem diferenciar maiúsculas.
3. Por posição: as regras `critical` e `high` recebem a sua severidade mais alta, as outras a mais baixa.

> [!TIP]
> Dê às suas severidades de alerta os nomes dos níveis do Sigma (Critical, High, Medium, Low, Informational), e cada regra cai na certa sem uma configuração por regra.

### Alertas e achados

Cada grupo que dispara abre um alerta com o título `[Detection] <rule name> — <group value>`, ou `[Detection] <rule name>` para uma regra sem campo de agrupamento. Enquanto ele está aberto, mais correspondências desse grupo não abrem outro. Uma regra só vê correspondências e não consegue saber que um ataque parou, então os alertas dela ficam abertos até alguém resolvê-los.

Um Detection Finding é um evento de segurança da classe `Detection Finding` (classe OCSF 2004) do produto `OneUptime Detections`, com as tags MITRE da regra, o valor do grupo em primeiro lugar em `observables` e estes atributos:

| Atributo | Valor |
| --- | --- |
| `oneuptime.detection.rule_id` | O ID da regra que disparou |
| `oneuptime.detection.rule_name` | O nome da regra |
| `oneuptime.detection.match_count` | Quantos eventos estão por trás do achado |
| `oneuptime.detection.distinct_count` | Quantos valores diferentes estão por trás dele, para uma regra com contagem distinta |
| `oneuptime.detection.group_value` | O valor do grupo, para uma regra com campo de agrupamento |
| `oneuptime.detection.sigma_id` | O `id` próprio da regra Sigma |

Os achados são eventos comuns: pesquise-os em **Eventos** e faça pivô sobre eles em **Correlacionar**. Para testar uma regra nova em silêncio, desative todas as ações menos o achado até confiar nela.

### Exceções

Uma exceção é algo que uma regra ignora porque você já espera, como um scanner de vulnerabilidades, um job de backup noturno ou um teste de invasão planejado. Ela silencia a regra para essa única coisa sem desativá-la, e as outras correspondências da regra continuam disparando. Toda exceção fica listada em **Produtos → Eventos de segurança → Detecções → Exceções de regra**: adicione uma ali com **Adicionar: Exceção de regra**, com **Adicionar exceção** na linha de uma regra, ou com **Adicionar exceção** na linha de uma detecção de um caso, que já começa com a regra da detecção e aquilo para o que ela disparou.

| O que a regra ignora | Com o que corresponde |
| --- | --- |
| **Uma entidade** | Um usuário, host ou endereço IP, onde quer que um evento o cite: como quem agiu (`principalUser`, `principalHost`, `principalIp`), como quem sofreu a ação (`targetUser`, `targetHost`, `targetIp`), ou entre seus `observables` |
| **Um valor** | O valor de um campo, com o campo nomeado como uma regra o nomeia: `processName`, `principalUser` ou uma chave de atributo como `http.user_agent` |
| **Uma janela de tempo** | Todo evento de **Começa em** até **Termina em**, com no máximo 30 dias de diferença |

- Os valores correspondem sem diferenciar maiúsculas e minúsculas, e `*` representa qualquer sequência de caracteres: `svc-*` ignora toda conta de serviço, e `*.lab.example.com` todo host de um domínio. Um endereço IP pode ser um intervalo, como `10.20.0.0/16`. Um valor feito só de `*` é recusado: para parar uma regra, desative-a.
- Os eventos do próprio log de auditoria do OneUptime nomeiam uma chave de API do projeto em `principalUser` como `api-key:` seguido do ID dela, então duas chaves com o mesmo nome são dois atores, e nenhum playbook oferece uma chave como um usuário a suspender. O nome da chave continua na mensagem do evento e em `audit.api_key_name`. Uma exceção para o nome de uma chave, como usuário ou como valor de `principalUser`, ainda ignora toda chave com esse nome, e uma para `api-key:` seguido do ID da chave ignora só essa chave.
- Cada exceção diz o porquê em seu **Motivo**, que todos que leem a lista veem, e guarda quem a adicionou e quando. Uma entidade ou um valor pode ter uma data em **Expira em**, depois da qual a regra volta a vê-lo; uma janela de tempo termina sozinha.
- **Status** diz em que ponto cada uma está: **Ativo**, **Programado** para uma janela que ainda não começou, **Expirado** ou **Encerrado**. Sob o nome de uma regra em **Regras de detecção**, uma linha conta suas exceções ativas, e **Ver exceções** na linha da regra abre a lista filtrada por ela.
- Os eventos ignorados são descartados antes que a regra conte qualquer coisa, então nunca contam para seu **Limite de correspondências** e não abrem caso, alerta, incidente nem achado. As exceções valem para toda execução da regra, correlações incluídas, e para **Executar em eventos passados**, mas nunca para um ataque de teste, que verifica se os eventos chegam.
- Uma regra tem no máximo 100 exceções. Quem pode editar regras de detecção as adiciona, altera e remove, toda função de Security pode lê-las, e cada alteração fica no log de auditoria do projeto.

### Listas de observação

Uma lista de observação é uma lista que sua equipe mantém uma única vez e que qualquer regra pode ler, como usuários VIP, hosts críticos, hashes de arquivos maliciosos conhecidos ou os endereços de onde os administradores podem entrar. Toda lista fica em **Produtos → Eventos de segurança → Detecções → Listas de observação**: crie uma ali com **Criar: Lista de observação**, que pede o nome dela e o que ela contém, ou adicione uma comum em **Comece com uma lista comum**. A página de uma lista mostra seus valores, e **Usar esta lista** dá uma seleção que lê a lista, para copiar em uma regra, e a pesquisa que a lê em **Eventos** ou em uma caçada.

Uma regra lê uma lista com `expand` e o nome da lista entre sinais `%`. Esta regra dispara quando um administrador entra a partir de um endereço que não está na lista permitida:

```yaml title="admin-sign-in-from-outside.yml"
title: Admin sign-in from outside the allowed addresses
detection:
  admin_sign_in:
    className: Authentication
    principalUser|expand: '%admins%'
  allowed:
    principalIp|expand: '%admin_addresses%'
  condition: admin_sign_in and not allowed
level: high
```

- Uma lista contém usuários, hosts, endereços IP, hashes de arquivos, domínios, URLs, processos ou outros valores, escolhidos ao criá-la. Um valor corresponde sem diferenciar maiúsculas e minúsculas, e `*` representa qualquer sequência de caracteres: `svc-*` corresponde a toda conta de serviço. Uma lista de endereços IP também aceita intervalos, como `10.20.0.0/16`, e uma lista de hashes de arquivos aceita hashes MD5, SHA-1, SHA-256 e SHA-512.
- Adicione valores um a um com **Adicionar: Valor**, ou vários de uma vez com **Importar valores**: cole-os, ou escolha um arquivo `.txt` ou `.csv`, um valor por linha, com uma nota opcional depois de uma vírgula. **Adicionar à lista** mantém os valores que já estão nela, e **Substituir a lista** remove os que a importação não tem.
- Um valor pode ter um **Expira em**: a partir daí nenhuma regra, monitor, caçada ou pesquisa o lê, e o OneUptime o tira da lista em até um minuto. Se ficar em branco, ele fica até alguém removê-lo.
- **Exportar valores** baixa os valores de uma lista em um arquivo CSV com as colunas `value`, `note` e `expires`, que **Importar valores** lê de volta. Um arquivo cuja primeira linha nomeia essas colunas dá a cada valor sua nota e quando ele expira: uma data como `2026-12-31`, ou uma data e hora em UTC.
- Uma lista pode ser lida de um arquivo em um endereço https, de novo **A cada hora**, **A cada 6 horas** ou **Todos os dias**: escolha **Um arquivo em um endereço** em **Mais campos** ao criá-la. Cada leitura deixa a lista como o arquivo está, lido como uma importação o lê. Uma leitura que falha não muda nenhum valor e a página da lista diz por quê, e **Ler agora** a lê na hora.
- Em vez de manter valores, uma lista de endereços IP, hashes de arquivos, domínios ou URLs pode seguir um feed de inteligência de ameaças: seus valores são então os indicadores ativos do feed do tipo da lista, mantidos atualizados à medida que o feed é lido.
- `expand` é usado sozinho, porque os valores da lista dizem como correspondem. Um campo que contém vários valores, como `observables`, corresponde quando algum deles está na lista. **Lida por** nomeia as regras, os monitores Security Events e as caçadas que leem cada lista, e abaixo do YAML de uma regra seu formulário nomeia as listas que a regra lê.
- Uma regra nomeia uma lista sem diferenciar maiúsculas e minúsculas. Uma regra, um monitor ou uma caçada que nomeia uma lista que o projeto não tem é recusado ao salvar, e uma lista que algum deles lê não pode ser renomeada nem excluída até que nada a leia.
- Uma mudança em uma lista chega a toda regra que a lê na próxima execução da regra. As regras de correlação e **Executar em eventos passados** também leem listas.
- Um monitor Eventos de segurança lê listas no seu **Filtrar por listas de observação**, e uma pesquisa em **Eventos** ou em uma caçada lê uma como `user:%vip_users%`. Um sinal de menos na frente, como em `-ip:%admin_addresses%`, mantém os eventos cujo campo não está na lista.
- Uma lista tem no máximo 5.000 valores, dos quais no máximo 100 com `*` e 100 intervalos, e um projeto tem no máximo 200 listas: para uma lista mais longa, siga um feed de inteligência de ameaças. Quem pode criar, editar ou excluir regras de detecção pode fazer o mesmo com as listas, e quem pode editar regras de detecção adiciona, altera e remove seus valores. Toda função de Security pode lê-las, e cada alteração fica no log de auditoria do projeto.

### Executar em eventos passados

**Executar em eventos passados** mostra o que uma regra teria encontrado se estivesse rodando, sem abrir, enviar nem gravar nada. Ele fica na linha de uma regra, para a regra como está salva, e sob **Regra Sigma (YAML)** no formulário da regra, para a regra como está ali, antes de você salvá-la. Escolha **Últimas 24 horas**, **Últimos 7 dias** ou **Últimos 30 dias**.

- Uma regra é contada como suas execuções a contam: em janelas tão longas quanto seu **Intervalo de avaliação (minutos)**, e um grupo dispara numa janela quando sua contagem ali atinge o **Limite de correspondências**. Uma correlação é lida sobre o período inteiro, e lista os grupos com que teria correspondido, cada um com o que aconteceu.
- A resposta diz quantas vezes a regra teria disparado, quantas vezes por dia, para quantos usuários, hosts ou endereços, e quantos eventos corresponderam. Os 50 grupos que mais dispararam são listados, cada um com seus eventos e quando disparou pela última vez.
- As exceções de uma regra salva se aplicam, e a resposta diz quantos eventos elas ignoraram e quantos disparos evitaram. Uma regra que não teria disparado diz o quão perto chegou: quantos eventos corresponderam, e o limite que nenhum grupo atingiu numa janela.
- Uma regra que dispararia mais de 20 vezes por dia dispara mais do que uma pessoa consegue examinar, e a resposta diz isso, com formas de deixá-la mais silenciosa.
- Ele lê só as fontes que você pode ler. Uma execução que leva mais de 45 segundos é interrompida e diz isso: escolha um período mais curto.

## Monitores de eventos de segurança

Um monitor de eventos de segurança conta os eventos que correspondem aos filtros dele em uma janela deslizante e aplica à contagem os critérios habituais de monitor: muda o status do monitor, abre alertas ou incidentes e aciona o plantão. Crie um em **Monitores → Criar monitor**, com **Eventos de segurança** como tipo; ele aparece lá junto com seus outros monitores.

O formulário dele mostra **Monitor events that include this text**, **Monitor Security Events for (time)**, **Event Severity** e **Classe de evento**. **Filtrar por serviço**, **Filtrar por atributos** e **Filtrar por listas de observação** ficam em **Mais campos**, cujo cabeçalho mostra os que um monitor usa. **Filtrar por listas de observação** mantém os eventos cujo campo está, ou não está, em uma das suas [listas de observação](#listas-de-observação). Os critérios dele verificam **Quantidade de eventos de segurança**.

Um evento conta a partir de quando chega, por todo o tempo da janela, mesmo que tenha ocorrido antes. Um que chega mais de um dia depois de ocorrer não é contado. Uma conexão importa de uma vez os eventos de vários minutos a cada consulta: para alertar sobre uma quantidade de eventos, ou quando nenhum chega, escolha uma janela pelo menos tão longa quanto o intervalo dela.

| | Regra de detecção | Monitor de eventos de segurança |
| --- | --- | --- |
| Corresponde a | Uma regra Sigma | Filtros de gravidade, classe, mensagem, serviço, atributos e listas de observação |
| Janela | Uma depois da outra, uma por execução | Deslizante: dos últimos 5 segundos às últimas 24 horas |
| Conta por grupo | Sim, com **Campo de agrupamento** | Não: uma única contagem para tudo o que corresponde |
| Abre | Alertas, incidentes e achados | Um status, alertas e incidentes |
| Se recupera | Não: os alertas ficam abertos até serem resolvidos | Sim: o status volta quando a contagem volta |

Escreva a detecção em si como uma regra, com o limite dela. Use um monitor quando quiser uma janela deslizante, um status que se recupera sozinho, uma página de status ou políticas de plantão diferentes por critério.

### Vigie as suas detecções

Os achados são eventos, então um monitor pode vigiar as próprias regras:

- Tempestades: um monitor sobre a classe `Detection Finding`, contando cada achado. Vinte regras diferentes disparando em uma hora são um sinal que nenhuma regra sozinha consegue ver.
- Mudanças de ritmo: filtre pelo `oneuptime.detection.rule_id` de uma regra. Uma regra que dispara toda semana e de repente cinquenta vezes por hora pede outra resposta.
- Silêncio: achados que caem a zero, quando você normalmente vê alguns, costumam significar que uma origem parou de enviar. Use um critério que verifique uma contagem abaixo de um número.

A ação **Criar monitor** na linha de uma regra abre um monitor novo já configurado assim: a classe `Detection Finding`, o ID da regra (nunca o nome dela, que uma renomeação mudaria) e a última hora. Um monitor assim conta achados, um por grupo por execução, não os eventos por trás deles. Para exigir um número de eventos antes que qualquer coisa dispare, use o **Limite de correspondências** da regra.

## Inteligência de ameaças

**Inteligência de ameaças** assina feeds STIX/TAXII de endereços IP, domínios, URLs, endereços de e-mail e hashes de arquivos maliciosos conhecidos. Os eventos que mencionam um deles são marcados na chegada com atributos `threat.*`, pelos quais regras e monitores podem filtrar, e a cada minuto os eventos recentes são comparados com os feeds, abrindo alertas e achados como uma regra faz. Veja [Inteligência de ameaças](/docs/telemetry/threat-intelligence).

## Retenção e cobrança

Os eventos de segurança são cobrados por GB ingerido, como o resto da sua telemetria, e mantidos pela sua retenção de telemetria: a **Retenção Padrão (Dias)** do projeto, em **Configurações do projeto → Telemetria e APM → Retenção de dados**, ou uma retenção definida no serviço de telemetria ao qual pertencem. Quando a retenção de um evento termina, ele é excluído.

Tudo em Eventos de segurança que lê eventos passados lê só os eventos ainda mantidos, e diz quando precisaria de mais:

- Uma regra **Visto pela primeira vez** cujo intervalo é maior do que o tempo em que os eventos são mantidos decide que um valor é novo pelos dias mantidos: com um intervalo de 30 dias e 15 dias mantidos, seus alertas e casos dizem `First awsRegion in 15 days`, e um valor visto pela última vez há 20 dias é tomado como novo. Sua linha mostra **Requer atenção**, e **Ver erro** diz o que mudar. O formulário da regra e os detalhes de uma regra na biblioteca de regras dizem isso antes de ela ser salva ou adicionada. Uma contagem ou uma sequência cuja janela é maior do que o tempo em que os eventos são mantidos conta só esses.
- **Executar em eventos passados** em um período que começa antes dos eventos mantidos diz que os eventos de segurança são mantidos por 15 dias, então olhou 15 dias para trás, e o que não encontrou vale só para esses dias. Um evento que aconteceu antes mas chegou atrasado continua mantido, e continua sendo lido. Uma regra **Visto pela primeira vez** diz quanto dos 30 dias antes do período pôde ver.
- Uma caçada cujo **Intervalo de tempo** é maior do que o tempo em que os eventos são mantidos não encontra nada mais antigo, e seu formulário diz isso.

**Configurações do projeto → Telemetria e APM → Retenção de dados** lista as regras ativas que olham mais para trás do que sua **Retenção Padrão (Dias)**. Para cobri-las, mantenha os eventos por mais tempo, com **Alterar retenção** sob uma regra, ou encurte o intervalo de uma regra para o que é mantido. O OneUptime mantém 15 dias, a menos que você mude, porque a retenção define quanto sua telemetria custa e por quanto tempo os dados pessoais dos eventos, como endereços e nomes de usuário, são mantidos. Uma nova retenção vale para os eventos que chegam a partir de então, então as regras veem mais para trás conforme esses eventos envelhecem.

## Apagar uma pessoa

Quando alguém pedir que você apague os dados dele, por exemplo nos termos do artigo 17 do RGPD, apague a pessoa em **Eventos de segurança → Configurações → Solicitações de apagamento**. Selecione **Apagar pessoa** e informe o ID de usuário ou o endereço de e-mail como os seus logs o continham antes de sua regra de limpeza Hash ocultá-lo, ou o token que um evento mostra no lugar dele. Um endereço de e-mail também é apagado em minúsculas. Adicione sua própria referência em **Referência**, como o número do ticket da solicitação, nunca o nome da pessoa.

O que a solicitação faz:

- Em até um minuto, a pessoa deixa de ser nomeada. A partir daí, o cofre de usuários recusa os tokens dela, então nenhum evento, caso ou playbook a nomeia de novo, mesmo quando um evento posterior traz o mesmo token: esse evento mantém o token como seu usuário, como qualquer token sem usuário guardado. Guardar um token que volta nomearia a pessoa de novo, que é justamente o que ela pediu para você parar.
- Em poucos minutos, exclui as entradas do cofre sobre ela e coloca o token de volta no lugar dela nos eventos que a nomeavam pelo cofre: **Usuário de origem**, **Usuário de destino**, os observáveis e os atributos. Faz o mesmo nos Detection Findings que uma regra de detecção ou um feed de inteligência de ameaças escreveu sobre ela, em sua mensagem, seus observáveis e seus atributos, e marca cada um desses achados com `oneuptime.finding_user_erased`. Remove-a dos títulos, entidades e eventos guardados de casos e detecções, e do risco de entidades, também onde uma correlação a une a outro valor, como `alice@example.com / 203.0.113.7`.
- As impressões digitais do que a nomeava também mudam. Uma regra de detecção ou um feed de inteligência de ameaças calcula a impressão digital do valor pelo qual agrupa, como um usuário, com uma chave do seu projeto, para que ninguém consiga deduzir uma impressão digital a partir de um palpite. As impressões digitais da pessoa, no ID de evento de um Detection Finding, nas detecções e nos alertas e incidentes que uma detecção abriu, passam a ser as do token: a impressão digital que uma regra calcula na próxima vez que corresponder a ela, então um alerta aberto continua agrupando essas correspondências. Isso inclui uma correlação que não escreve Detection Findings nem abre casos: o apagamento lê os valores dela nos títulos dos alertas e incidentes que ela abriu e no risco das outras entidades do grupo dela, e mantém apenas os valores que as impressões digitais comprovam.
- Quando um feed de inteligência de ameaças lista o endereço de e-mail da pessoa, nada do que o OneUptime escreveu sobre a correspondência aponta mais para o indicador do feed. No Detection Finding, nos eventos que corresponderam ao feed, na detecção e no caso, e no alerta ou incidente que a correspondência abriu, o ID do indicador passa a ser `[INDICATOR:…]`, uma impressão digital do token, e o nome e a confiança do indicador são removidos: `(email-addr, confidence 80)` passa a ser `(email-addr)`. Em um feed pequeno cujos poucos endereços têm cada um a sua própria confiança, a confiança sozinha poderia apontar de volta para um endereço, e uma faixa dela também, então nenhuma é mantida. Pelo mesmo motivo, o Detection Finding e a detecção recebem a gravidade que uma correspondência com um indicador sem confiança tem, **Médio**, qualquer que seja a que a confiança do indicador lhes deu. O feed e o tipo do indicador ficam. Os eventos também perdem o endereço que correspondeu ao feed, `threat.indicator_value`, que recebe o token.
- O que essa confiança decidia é calculado de novo como se o indicador não tivesse nenhuma, onde ninguém o definiu à mão. Um caso que a correspondência abriu recebe a prioridade mais urgente que as detecções dele dão agora, a prioridade com que as pessoas foram avisadas sobre ele nunca é mais urgente que essa, e as metas de resposta dele ainda não cumpridas nem perdidas se movem como uma mudança de prioridade as move. Um alerta ou incidente que a correspondência abriu recebe a gravidade que uma correspondência sem confiança recebe, a linha que o anunciou diz essa, e os lembretes dele e os prazos de SLA de um incidente acompanham. Ninguém é acionado nem avisado de novo: nenhuma política de plantão é executada e nada é publicado. Uma linha na linha do tempo do caso, ou no feed do alerta ou do incidente, diz que o valor foi calculado de novo por um apagamento, nunca qual era. Um caso que uma pessoa abriu, ou cuja prioridade uma pessoa, um playbook ou o OneUptime AI alterou, mantém a prioridade, e um alerta ou incidente cuja gravidade foi alterada, ou não é a que a confiança deu, mantém a gravidade.
- Uma execução de playbook ou uma ação da OneUptime AI que aguarda aprovação para agir sobre ela é retirada, e diz por quê.

Cada solicitação mostra seu status, **Na fila**, **Apagando**, **Apagada** ou **Falhou**, e o que mudou: as entradas do cofre excluídas, os eventos e casos que deixaram de nomeá-la e as propostas retiradas. Enquanto mostra **Apagando**, uma linha abaixo do status diz até onde chegou: retirar a pessoa de casos e eventos, aguardar que essas mudanças sejam aplicadas, ler os Detection Findings (qual passada e até o horário de qual achado), quando começa a verificação final e a própria verificação final. O apagamento começa dois minutos após o registro da solicitação, quando nenhum servidor do OneUptime nomeia mais a pessoa, e uma solicitação mostra **Apagada** só quando cada mudança foi aplicada e uma última leitura dos Detection Findings do projeto não encontra mais nada para mudar. Essa leitura espera até que nenhuma detecção que leu o nome da pessoa ainda possa estar em execução, então uma solicitação costuma mostrar **Apagada** cerca de 15 minutos após o registro. Um projeto com mais eventos ou Detection Findings do que uma execução consegue ler é lido ao longo de várias execuções, e cada uma continua de onde a anterior parou. Uma solicitação que falha é tentada de novo; após cinco tentativas, mostra **Falhou** com o motivo, e os proprietários do projeto recebem um e-mail. A pessoa continua sem ser nomeada, e registrar a solicitação de novo a tenta outra vez.

O que deixa:

- O que as pessoas escreveram: notas, notas de encerramento, tarefas, evidências, campos personalizados e o que a OneUptime AI escreveu sobre um caso.
- Eventos que nomeavam a pessoa porque seus logs, ou um produto que você conectou, a continham em claro, e os próprios logs e traces, que contêm apenas o token.
- Notificações já enviadas, os títulos e as descrições de incidentes e alertas que uma detecção abriu (exceto o ID do indicador e a confiança de um feed de inteligência de ameaças), a atividade de um caso, exportações, backups e o log de auditoria.
- A prioridade de um caso, ou a gravidade de um alerta ou incidente, que foi definida à mão, como acima. E a gravidade de um episódio ao qual o alerta ou incidente se juntou: a gravidade de um episódio só sobe com a dos membros dele, e fica como está.
- Os próprios indicadores de um feed de inteligência de ameaças. O feed continua listando o endereço, e seus indicadores ficam como o feed os tem. Qual feed correspondeu, o tipo do indicador e quando também ficam, então um feed que lista um único endereço de e-mail, ou cada um dos seus poucos endereços em um momento diferente, ainda pode apontar para a pessoa.
- O risco que uma correlação somou às outras entidades do grupo dela, quando a correlação também agrupa por um valor que não carrega risco, como um processo, e não abre nenhum alerta, incidente ou caso. Nada do que resta diz qual era esse valor, então a impressão digital do grupo fica como estava.
- Em um OneUptime auto-hospedado cujo `ENCRYPTION_SECRET` mudou, os tokens criados antes da mudança: apague cada um pelo token que um evento mostra.

A solicitação guarda quem a registrou e quando, sua referência e os tokens da pessoa, com os quais o cofre continua a recusá-la. O ID de usuário ou endereço de e-mail, e os nomes com que o apagamento encontra a pessoa, são armazenados criptografados, onde nenhuma página, exportação ou API pode lê-los, e são apagados quando o apagamento termina; o ClickHouse só recebe os tokens. As solicitações não podem ser editadas nem excluídas: são o seu registro do apagamento.

Proprietários do projeto, Administradores do projeto, Administradores de segurança e qualquer pessoa com Create Security Erasure Request, como seu encarregado de proteção de dados, podem registrar uma solicitação, pela página ou por `/security-user-erasure-request` da API. Todas as funções de segurança podem lê-las.

## Solução de problemas

:::details Os eventos não aparecem
Confira a chave em `x-oneuptime-token` e o caminho, `/security-events/v1/ingest`. Depois confira a janela em **Eventos**, o último dia a menos que você a mude: um evento é colocado no próprio horário, então um com um timestamp mais antigo fica de fora.
:::

:::details Uma regra nunca corresponde
Confira o **Status** dela: com **Desabilitado** a regra não é executada, e com **Falha na execução**, **Ver erro** na linha dela mostra o motivo. Abra um evento com o qual você esperava que ela correspondesse e compare-o com a regra, campo a campo: um valor simples precisa ser igual ao campo inteiro, então use `contains` ou `*` para uma parte. Um atributo é nomeado como está no evento (`threat.matched`, não `attributes.threat.matched`). Com um limite acima de 1, as correspondências precisam cair em uma única execução, ou em uma única janela numa regra em tempo real.
:::

:::details Não dá para ativar Executar em tempo real
A regra lê uma expressão regular, nela mesma ou numa regra que a correlação dela lê, e o formulário diz isso: use `contains`, `startswith` ou `endswith` no lugar de `re`. Um projeto roda no máximo 50 regras em tempo real: desative em outra regra primeiro.
:::

:::details Uma regra em tempo real que conta disparou uma só vez numa rajada longa
Ela dispara no momento em que um grupo atinge a contagem numa janela, e no máximo uma vez por janela: os eventos seguintes na mesma janela não formam uma nova detecção. Se a rajada continua, a janela seguinte dispara de novo. Pela programação, ela também teria disparado uma vez nessa janela, minutos depois.
:::

:::details Uma regra correspondeu, mas nenhum alerta abriu
**Alertas e incidentes** está em **Declarar um incidente** ou **Nenhum**, ou ainda há um alerta aberto para a mesma regra e o mesmo valor de grupo, e as correspondências seguintes entram nele. Um projeto precisa de pelo menos uma severidade de alerta para que as regras abram alertas.
:::

:::details Uma regra abre alertas demais
Cada valor do **Campo de agrupamento** recebe o próprio alerta: agrupe por algo mais amplo, aumente o limite ou acrescente uma contagem distinta. Se o que importa é o ritmo e não cada correspondência, escolha **Nenhum** em **Alertas e incidentes** e coloque um monitor sobre os achados da regra.
:::

:::details Uma regra dispara com algo que você espera
Adicione uma exceção para isso em vez de desativar a regra: **Adicionar exceção** na linha da detecção no caso já começa com a regra e aquilo para o que ela disparou. Para mudar a própria regra, **Executar em eventos passados** sob o YAML dela mostra o que a mudança teria encontrado antes de você salvar.
:::

:::details Uma exceção não ignora o que deveria
Verifique seu **Status** em **Exceções de regra**: uma exceção com status **Expirado** não ignora nada, e uma janela de tempo só ignora os eventos entre seus dois horários. Uma entidade é procurada como quem agiu, como quem sofreu a ação e entre os `observables` do evento; para ignorar um valor de outro campo, adicione uma exceção **Um valor** que nomeie esse campo. Sem `*`, um valor precisa ser igual ao campo inteiro: `svc-*` ignora `svc-backup`, e `svc-` não.
:::

:::details Uma regra que lê uma lista de observação não corresponde
Abra a lista e confira seus valores: um valor sem `*` precisa ser igual ao campo inteiro, sem diferenciar maiúsculas e minúsculas, e uma lista que segue um feed de inteligência de ameaças contém só os indicadores ativos do feed do seu tipo. Confira se a regra lê o campo que seus eventos preenchem: **Usar esta lista** começa pelo campo em que uma lista do seu tipo costuma estar. Uma mudança em uma lista chega a uma regra na próxima execução dela.
:::

:::details Uma lista de observação não pode ser renomeada nem excluída
Regras, monitores ou caçadas ainda a leem pelo nome, e a mensagem os nomeia. Mude o nome neles, ou tire a lista deles, e depois renomeie ou exclua a lista.
:::

:::details Uma lista lida de um endereço mostra um erro
A página dela diz por quê em **Lida de um endereço**, com o que o endereço respondeu, e a lista mantém os valores da última leitura que funcionou. O endereço deve começar com `https`, responder pela internet sem login e baixar um arquivo de texto ou CSV de no máximo 4 MB, não uma página web. Corrija-o em **Editar** e depois escolha **Ler agora**.
:::

:::details Executar uma regra em eventos passados não encontra nada
Ele lê só o período que você escolhe e as fontes que você pode ler. Quando houve eventos correspondentes mas nenhum grupo atingiu o **Limite de correspondências** numa janela, a resposta diz quantos corresponderam: baixe o limite, ou conte sobre um **Intervalo de avaliação (minutos)** mais longo.
:::

## Próximos passos

:::cards
- [Inteligência de ameaças](/docs/telemetry/threat-intelligence): Compare os seus eventos com feeds STIX/TAXII.
- [Casos de segurança e playbooks](/docs/telemetry/security-cases): Trate o que as suas regras encontram, e responda com playbooks.
- [Google SecOps](/docs/integrations/google-secops): Traga as detecções e os eventos do Chronicle.
- [Sintaxe de pesquisa](/docs/telemetry/search-syntax): Tudo o que a barra de pesquisa entende.
- [Referência de permissões](/docs/permissions/reference): Os papéis de segurança, e o que cada um pode fazer.
:::
