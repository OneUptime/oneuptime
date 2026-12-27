# Monitor de Podman

Um monitor de Podman acompanha os contêineres de um host Podman e avisa você quando um contêiner esquenta demais, fica sem memória ou não para de reiniciar. Ele lê as métricas que o agente Podman do OneUptime envia do host, então nada é sondado de fora: instale o agente e depois crie o monitor a partir de um modelo ou da sua própria consulta.

:::cards
- [Criar o monitor](#criar-um-monitor-de-podman): Seis passos no painel.
- [Modelos](#modelos-de-alerta-prontos): Seis alertas prontos, um incidente por contêiner.
- [Métricas](#métricas-coletadas): O que o agente coleta e o que cada métrica significa.
- [Logs](#logs-coletados): Os logs dos contêineres e o driver de log de que eles precisam.
:::

## Como funciona

O agente Podman do OneUptime é executado como contêiner no host. A cada 30 segundos, ele lê as estatísticas dos contêineres pelo socket de API compatível com Docker do Podman, acompanha os arquivos de log dos contêineres e envia os dois para o OneUptime via OTLP. Os primeiros dados de um host o registram no OneUptime.

Um monitor de Podman está vinculado a um host. A cada minuto, ele executa sua consulta sobre as métricas dos contêineres desse host e compara o resultado com seus critérios.

```mermaid title="De um host Podman ao incidente"
flowchart TB
    subgraph host["Seu host Podman"]
        direction LR
        containers["Contêineres"] --> agent["Agente Podman do OneUptime"]
    end
    agent -->|"métricas e logs via OTLP"| oneuptime["OneUptime"]
    oneuptime -->|"primeiros dados"| registered["Host Podman registrado"]
    oneuptime --> monitor["Monitor de Podman"]
    monitor -->|"a cada minuto"| criteria{"Critérios atendidos?"}
    criteria -->|"sim"| incident["Incidente<br/>ou alerta"]
    criteria -->|"não"| online["Monitor online"]
```

## Antes de começar

- **Instale o agente Podman** no host. O [guia do agente Podman](/docs/telemetry/podman-host) cobre a instalação, a atualização e a verificação. O agente precisa do socket de API do Podman em `/run/podman/podman.sock`.
- **Verifique se o host está registrado.** Ele aparece em **Produtos → Infraestrutura → Podman → Todos os hosts**, com o nome do `PODMAN_HOST_NAME` do agente, assim que chegam os primeiros dados.
- **Para os logs dos contêineres**, execute os contêineres com o driver de log `k8s-file`. Consulte [Requisito do driver de log](#requisito-do-driver-de-log).

## Criar um monitor de Podman

:::steps
### Começar um monitor novo

Acesse **Monitores** e clique em **Criar monitor**.

### Escolher Contêiner Podman

Em **Tipo de monitor**, clique em **Mais tipos de monitor** e escolha **Contêiner Podman** em **Infraestrutura**, ou digite `podman` na caixa de busca. Informe um **Nome** – ele é usado nos títulos de incidentes e alertas – e clique em **Próximo**.

### Escolher o host

Em **Podman Monitor Configuration**, escolha o host em **Host Podman**. Todo host que enviou dados está na lista. Depois da escolha, uma linha abaixo do campo diz se estão chegando dados. **Adicionar host Podman** abre passos de configuração com as suas chaves já preenchidas, que esperam os primeiros dados.

### Escolher o que monitorar

Um monitor novo começa com **Host Stopped Reporting**, em **Sobre o que alertar**. Para vigiar outra coisa:

- **Alterar** – escolha outro [modelo](#modelos-de-alerta-prontos). Ele define a métrica, a agregação, o intervalo de tempo e os limites, e substitui os critérios abaixo pelos dele. Você ainda pode mudar o **Intervalo de tempo**.
- **Custom Metric** (em **Mais campos**) – escolha uma métrica em **Podman Metric** e depois defina **Agregação** e **Intervalo de tempo**. **Nome do contêiner** e **Imagem do contêiner** a restringem a alguns contêineres.
- **Avançado** (em **Mais campos**) – monte você mesmo consultas e fórmulas em **Selecionar Métricas**. Use **Agrupar por** `resource.container.name` para avaliar cada contêiner separadamente.

### Revisar os critérios

Abra cada critério em **Critérios** e confira sua **Métrica**, **Agregação**, **Condição** e **Limite**. Um modelo os preenche. Com **Custom Metric** ou **Avançado**, o monitor começa com os [critérios padrão](#critérios-padrão), que só percebem uma métrica que não envia dados, então defina o seu próprio limite.

### Criar o monitor

Clique em **Criar monitor**. O OneUptime abre a página do monitor e o avalia a cada minuto. Os incidentes e alertas que ele gera também aparecem nas páginas **Incidentes** e **Alertas** do host.
:::

> [!TIP]
> Para configurar vários modelos de uma vez, abra o host em **Produtos → Infraestrutura → Podman** e vá para **Recomendações**. Escolha os modelos que quiser, escolha quem é acionado, e o OneUptime cria um monitor por modelo.

## Configurações do monitor

| Campo | Aba | O que faz |
| --- | --- | --- |
| **Host Podman** | Todas | Obrigatório. Restringe cada consulta ao `resource.host.name` do host. O OneUptime também adiciona `resource.container.runtime = podman` a cada consulta. |
| **Podman Metric** | Custom Metric | Uma métrica do catálogo do agente, agrupada em CPU, memória, rede, E/S de bloco e contêiner. |
| **Nome do contêiner** | Custom Metric, Avançado | Opcional. Correspondência exata com `resource.container.name`, por exemplo `my-container`. |
| **Imagem do contêiner** | Custom Metric, Avançado | Opcional. Correspondência exata com `resource.container.image.name`, por exemplo `nginx:latest`. |
| **Agregação** | Custom Metric | Como as amostras são combinadas: **Média**, **Máximo**, **Mínimo**, **Soma** ou **Contagem**. Começa na agregação usual da métrica. |
| **Intervalo de tempo** | Todas | A janela móvel que a consulta lê, de **Past 1 Minute** a **Past 365 Days**. Um monitor novo começa em **Past 1 Minute**; os modelos definem a sua. |
| **Selecionar Métricas** | Avançado | O construtor de consultas: **Métrica**, **Agregar por**, **Filtrar por atributos**, **Agrupar por**, além de **Adicionar métrica** e **Adicionar fórmula** para combinar consultas. |

## Modelos de alerta prontos

A lista de **Sobre o que alertar** oferece seis modelos. Cada um monta um monitor completo: uma consulta, um critério que dispara e outro que se recupera. Todos os modelos, exceto **Host Stopped Reporting**, agrupam a consulta por `resource.container.name`, então cada contêiner é avaliado separadamente e recebe seu próprio incidente e seu próprio alerta. Os limites são pontos de partida que você pode editar.

Um critério só dispara quando a condição vale em todos os minutos da sua janela, e se recupera 10% além do limite para que um valor oscilando na linha não fique mudando de estado.

| Modelo | Gravidade | Monitora | Dispara quando | Recupera quando |
| --- | --- | --- | --- | --- |
| Host Stopped Reporting | Crítico | `container.memory.percent`, Count sobre todos os contêineres do host, últimos 10 minutos | Nenhum dado durante toda a janela | Os dados voltam a chegar |
| High Container CPU Usage | Aviso | `container.cpu.utilization`, Avg por contêiner, últimos 5 minutos | Acima de 80 (% de um núcleo) | Em 72 ou menos |
| High Container Memory Usage | Aviso | `container.memory.percent`, Avg por contêiner, últimos 5 minutos | Acima de 85% | Em 76,5% ou menos |
| Container Restart Loop | Crítico | `container.restarts.increase`, Sum por contêiner, últimos 15 minutos | Mais de 3 reinícios na janela (Soma) | 2,7 ou menos |
| High Container Process Count | Aviso | `container.pids.count`, Max por contêiner, últimos 5 minutos | Acima de 2000 | Em 1800 ou menos |
| Container Restarted (Low Uptime) | Crítico | `container.uptime`, Min por contêiner, último 1 minuto | Abaixo de 120 segundos | Em 132 segundos ou mais |

**Gravidade** é o rótulo que o seletor mostra. O incidente e o alerta que um modelo cria começam com a gravidade de incidente e de alerta mais alta do seu projeto; altere-as nos critérios.

**Host Stopped Reporting** dispara quando nada chega do host por dez minutos: o host está fora do ar, ou o agente parou, perdeu a rota até o OneUptime ou teve o token revogado. Ele se resolve quando os dados voltam. Quando os dados param, os outros modelos não têm nada para comparar e mantêm o último status, então é este que avisa você. Um host sem outros contêineres continua enviando dados, porque o agente roda como um contêiner e envia os do seu próprio contêiner.

Os dois modelos de porcentagem usam **Média**: as métricas deles já são porcentagens por contêiner, então a média de um minuto é a leitura sustentada. A contagem de processos usa **Maximum**, em que uma única amostra acima do limite é o sinal.

> [!NOTE]
> `container.cpu.utilization` é o número que o `podman stats` imprime, em média no intervalo de 30 segundos do agente: 100% é um núcleo de CPU inteiro, não toda a cota de CPU do contêiner. Um contêiner com vários núcleos marca bem acima de 100 quando está saudável, então aumente o limite para esses.

> [!NOTE]
> `container.restarts` é um total acumulado mantido pelo Podman, até que um reinício manual ou um contêiner recriado o faça recomeçar do 0, então o agente também envia `container.restarts.increase` a cada amostra: os reinícios desde a amostra anterior dele daquele contêiner. **Container Restart Loop** soma esses valores, como no Docker, então conta cada reinício, por mais distantes que estejam as amostras, e um reinício manual não conta. Um agente mais antigo não envia `container.restarts.increase`: [atualize-o](/docs/telemetry/podman-host#atualizando-o-agente) primeiro. Um monitor criado a partir do modelo antes disso lê quanto `container.restarts` cresceu dentro de cada minuto, o que deixa passar cerca de metade dos reinícios de um loop: exclua-o e crie o modelo novamente.

> [!CAUTION]
> `container.uptime` só existe para contêineres em execução. Um contêiner que para e continua parado não envia dados, então **Container Restarted (Low Uptime)** pega reinícios e novas implantações, não um desligamento permanente. Um contêiner feito para rodar menos de dois minutos fica em estado de alerta durante toda a vida.

Não há modelo de limitação de CPU. As métricas de limitação que o agente coleta só crescem, e um alerta de "limitado alguma vez" dispararia uma vez e nunca se resolveria. As duas continuam sendo coletadas, então você pode mostrá-las em gráficos.

## Métricas coletadas

O agente usa o receptor `docker_stats` do OpenTelemetry apontado para o socket compatível com Docker do Podman, `/run/podman/podman.sock`, a cada 30 segundos. As métricas de cada contêiner trazem sua identidade como atributos de recurso: `resource.container.name`, `resource.container.image.name`, `resource.container.id`, `resource.container.runtime` (`podman`) e `resource.host.name`.

### CPU

| Métrica | Descrição |
| --- | --- |
| `container.cpu.utilization` | CPU usada pelo contêiner em cada intervalo de 30 segundos, em que 100% é um núcleo de CPU inteiro. |
| `container.cpu.usage.total` | Tempo de CPU usado desde que o contêiner iniciou, em nanossegundos. Um contador de toda a vida útil. |
| `container.cpu.throttling_data.throttled_time` | Nanossegundos em que o contêiner foi limitado pelo seu limite de CPU. Um contador de toda a vida útil. |
| `container.cpu.throttling_data.throttled_periods` | Períodos de limitação desde que o contêiner iniciou. Um contador de toda a vida útil. |

### Memória

| Métrica | Descrição |
| --- | --- |
| `container.memory.usage.total` | Memória em uso, em bytes. |
| `container.memory.usage.limit` | Limite de memória, em bytes. |
| `container.memory.percent` | Uso de memória como porcentagem do limite do contêiner, ou da memória do host quando o contêiner não tem limite. |

### Rede

| Métrica | Descrição |
| --- | --- |
| `container.network.io.usage.rx_bytes` | Bytes recebidos. Um contador de toda a vida útil. |
| `container.network.io.usage.tx_bytes` | Bytes enviados. Um contador de toda a vida útil. |

### E/S de bloco

| Métrica | Descrição |
| --- | --- |
| `container.blockio.io_service_bytes_recursive` | Bytes lidos e gravados em cada dispositivo de bloco desde que o contêiner iniciou, separados por `operation` (`read`, `write`). Um contador acumulado. A lista o oferece filtrado para leituras e para gravações. |

### Contêiner

| Métrica | Descrição |
| --- | --- |
| `container.uptime` | Segundos desde que o contêiner iniciou. Só contêineres em execução a informam. |
| `container.restarts` | Quantas vezes o contêiner reiniciou. Um total acumulado. |
| `container.restarts.increase` | Reinícios desde a amostra anterior do contêiner feita pelo agente, enviados a cada amostra. A soma deles numa janela são os reinícios dessa janela, então alerte com esta e não com o total acumulado. |
| `container.pids.count` | Tarefas no contêiner. O controlador pids do cgroup conta threads além de processos. |

`container.cpu.throttling_data.throttled_periods` não está na lista **Podman Metric**; consulte-a em **Avançado**.

## Critérios de monitoramento

Um critério compara uma das consultas ou fórmulas do monitor com um limite. Os critérios de um monitor de Podman não têm **Tipo de filtro**: cada regra verifica o valor da métrica, com estes campos.

| Campo | O que faz |
| --- | --- |
| **Métrica** | A consulta ou fórmula a verificar, pelo nome da variável. |
| **Agregação** | Como os valores da janela viram uma única resposta: **Média**, **Soma**, **Valor máximo**, **Valor mínimo**, **Todos os valores** (todos os valores precisam corresponder, na janela inteira) ou **Qualquer valor** (basta um). |
| **Condição** | **Maior que**, **Menor que**, **Maior ou igual a**, **Menor ou igual a**, **Igual a** ou **Diferente de** – ou uma condição de anomalia: **Anomalamente alto**, **Anomalamente baixo** ou **Anômalo**. **Sem dados** corresponde quando a consulta não retornou nada na janela, e **Com dados** quando retornou algo. **Previsão acima de** e **Previsão abaixo de** correspondem quando a tendência da métrica na janela tiver passado do limite ao fim de **Horizonte**. |
| **Limite** | O valor com que comparar. Uma lista de unidades fica ao lado quando a métrica tem unidade. Não aparece em condições de anomalia. |
| **Sensibilidade** | Só condições de anomalia. **Baixo** (4σ), **Médio** (3σ, o padrão) ou **Alto** (2σ). |
| **Janela de linha de base** | Só condições de anomalia. 14 dias (o padrão), 28, 60 ou 90 dias de histórico. |
| **Se não houver dados** | Em **Mais campos**. O que acontece quando a janela não tem amostras: **Ignore** (o padrão), **Treat As Zero** ou **Gatilho**. |

As condições de anomalia comparam cada valor com a mesma hora da semana na linha de base. Elas ficam em um estado "Learning", e não geram nada, até a janela de linha de base ter histórico suficiente. Este monitor filtra suas consultas por atributos, então cada consulta, e cada série de uma consulta agrupada, é comparada com o próprio histórico, até onde suas métricas são mantidas. Se isso for menos de duas semanas, uma soma, uma contagem ou uma consulta sobre um histograma permanece nesse estado para sempre, e todo o resto é comparado com todas as séries da métrica. Um percentil de um histograma sempre permanece nesse estado.

Cada critério também diz o que fazer quando corresponde: mudar o status do monitor, criar um alerta ou declarar um incidente. Os critérios são verificados de cima para baixo, e o primeiro que corresponde decide.

### Critérios padrão

Um monitor que você não cria a partir de um modelo começa com dois critérios:

| Ordem | Critério | Corresponde quando | Então |
| --- | --- | --- | --- |
| 1 | Verificar se _nome do monitor_ está offline | A primeira consulta não tem dados em toda a janela | Marca o monitor como **Offline** e declara o incidente "_nome do monitor_ está offline", que se resolve sozinho quando o monitor se recupera. |
| 2 | Verificar se _nome do monitor_ está online | A primeira consulta tem dados | Marca o monitor como **Operacional**. |

> [!IMPORTANT]
> Um valor de `0` é um dado, então uma métrica que costuma ser zero, como reinícios ou erros, não deixa o monitor offline. Para receber alertas sobre um valor, comece por um modelo ou adicione um critério com um limite. Quando nenhum dado chega e nenhum critério corresponde, o monitor mantém o status e os incidentes abertos continuam abertos: silêncio não é recuperação. O mesmo vale para um recurso que fica em silêncio enquanto outros enviam dados, até que ele volte a enviar, seja arquivado ou complete 24 horas em silêncio. O tempo em que o próprio OneUptime não recebia dados nunca conta como falta de dados: uma verificação cuja janela o inclui espera, como explica [Quando o OneUptime não recebe dados](/docs/monitor/when-oneuptime-is-not-receiving).

## Logs coletados

O agente também acompanha o arquivo `ctr.log` de cada contêiner e envia cada linha como um registro de log do OpenTelemetry com:

| Campo | Valor |
| --- | --- |
| `resource.host.name` | O host, de `PODMAN_HOST_NAME`. |
| `resource.container.id` | O ID completo do contêiner. |
| `resource.container.runtime` | Sempre `podman`. |
| `attributes["log.iostream"]` | `stdout` ou `stderr`. |
| `severityText` / `severityNumber` | Lidos do nível que a linha cita, onde houver um nível nela (`[ERROR]`, `app.INFO:`, `{"level":"warn"}`, `level=error`); o traceback de uma exceção é `ERROR`. Uma linha sem nível é `INFO` no `stdout`, e não tem severidade (Não especificado) no `stderr`. |
| `body` | A linha que o contêiner escreveu. Linhas que começam com espaço ou com um colchete de fechamento, como as linhas de um stack trace, são unidas à linha anterior. |
| `time` | O carimbo de data/hora do Podman para a linha. |

Os logs aparecem na página **Registros** do host e na página de cada contêiner.

### Requisito do driver de log

O agente lê os arquivos que o driver de log `k8s-file` do Podman grava, em `/var/lib/containers/storage/overlay-containers/*/userdata/ctr.log`. O Podman com root usa `journald` por padrão, que grava no journal do systemd, então não há arquivo para ler:

| Driver | O que o agente vê |
| --- | --- |
| `k8s-file` (ou `json-file`, que o Podman trata da mesma forma) | Todas as linhas. |
| `journald` | Nada: os logs ficam no journal do systemd. |
| `none` | Nada: os logs são descartados. |

As métricas não dependem do driver de log: um host cujos contêineres usam `journald` continua informando métricas; só a página **Registros** dele fica vazia.

Verifique o driver de um contêiner e o padrão do Podman:

```bash
podman inspect <container> --format '{{.HostConfig.LogConfig.Type}}'
podman info --format '{{.Host.LogDriver}}'
```

Mude para `k8s-file`. O Podman define o driver de log de um contêiner quando o contêiner é criado, então recrie cada contêiner depois da mudança – um reinício mantém o driver antigo.

:::tabs
@tab podman run
Inicie o contêiner com o driver:

```bash
podman run --log-driver k8s-file ... <image>
```

Para mudar um contêiner existente, remova-o e execute-o de novo:

```bash
podman rm -f <container>
podman run --log-driver k8s-file ... <image>
```
@tab Podman Compose
Defina o driver em cada serviço:

```yaml title="docker-compose.yml"
services:
  my-app:
    image: my-app:latest
    logging:
      driver: "k8s-file"
      options:
        max-size: "100m"
```

Depois recrie o serviço:

```bash
podman compose up -d --force-recreate <service>
```
@tab containers.conf
Torne `k8s-file` o padrão para todo contêiner criado depois, em `/etc/containers/containers.conf` (com root) ou `~/.config/containers/containers.conf` (sem root):

```toml title="containers.conf"
[containers]
log_driver = "k8s-file"
```

Depois remova e recrie cada contêiner.
:::

## Solução de problemas

:::details O host não aparece na lista Podman Host
Os hosts se registram sozinhos a partir dos dados do agente. Verifique se o contêiner do agente está em execução, se o socket de API do Podman está ativado e se o host aparece em **Produtos → Infraestrutura → Podman → Todos os hosts**. O [guia do agente Podman](/docs/telemetry/podman-host) traz as verificações a executar no host.
:::

:::details As métricas chegam, mas a página Registros está vazia
Quase certamente os contêineres estão usando `journald`. Mude para `k8s-file` os contêineres cujos logs você quer (consulte [Requisito do driver de log](#requisito-do-driver-de-log)) e recrie-os.
:::

:::details O agente registra "no files match the configured criteria"
O agente procura `/var/lib/containers/storage/overlay-containers/*/userdata/ctr.log` e não encontrou nada. Ou nenhum contêiner do host usa `k8s-file`, ou a montagem de `/var/lib/containers/storage` do agente está faltando ou vazia, ou o agente e os contêineres rodam em modos diferentes – contêineres sem root guardam o armazenamento em um lugar que o caminho com root não cobre, e vice-versa.
:::

:::details Os dados chegam com o nome de host errado
O OneUptime identifica um host por `resource.host.name`, que o agente obtém de `PODMAN_HOST_NAME`. Mudar `PODMAN_HOST_NAME` depois dos primeiros dados cria um segundo host em vez de renomear o primeiro, e um monitor continua vinculado ao nome com que foi criado.
:::

:::details Um alerta de CPU nunca dispara
Agrupe a consulta por `resource.container.name`, como faz o modelo **High Container CPU Usage**, para que cada contêiner seja avaliado separadamente. Uma média de todos os contêineres de um host ocupado é puxada para baixo pelos ociosos. Lembre-se de que 100% significa um núcleo inteiro, então um contêiner que pode usar vários núcleos precisa de um limite mais alto. Se a CPU de um contêiner for uma linha plana, qualquer que seja a carga, o host executa um agente antigo: [atualize-o](/docs/telemetry/podman-host#atualizando-o-agente).
:::

:::details O alerta de reinícios nunca dispara ou nunca se resolve
Um monitor que compara o próprio `container.restarts` com um limite, como faz um criado a partir de uma versão inicial do modelo de reinícios, dispara pelo histórico do contêiner e nunca se resolve: o total só cresce. Um criado a partir de **Container Restart Loop** antes de ele ler `container.restarts.increase` mede quanto o total cresceu dentro de cada minuto e deixa passar cerca de metade dos reinícios de um loop. Um agente mais antigo não envia `container.restarts.increase`: [atualize o agente](/docs/telemetry/podman-host#atualizando-o-agente), depois exclua o monitor e crie **Container Restart Loop** novamente.
:::

## Próximos passos

:::cards
- [Agente Podman](/docs/telemetry/podman-host): Instalar, atualizar e solucionar problemas do agente que este monitor lê.
- [Monitor de Docker](/docs/monitor/docker-monitor): O mesmo monitor para hosts Docker.
- [Visão geral dos incidentes](/docs/incidents/index): O que acontece depois que um critério declara um incidente.
- [Agendamentos de plantão](/docs/on-call/schedules): Decidir quem é acionado quando um contêiner falha.
:::
