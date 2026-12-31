# Sondas personalizadas

Uma sonda personalizada é um pequeno agente que você executa dentro da sua própria rede. Ela verifica os monitores aos quais você a adiciona, como sites internos, APIs e servidores atrás do seu firewall, e envia os resultados ao OneUptime. Ela só abre conexões de saída, por HTTPS, então nada na sua rede precisa aceitar conexões vindas da internet. Para escolher entre uma sonda, um agente, um coletor e um Runner, veja [Qual devo usar?](/docs/introduction/which-one#sonda-agente-coletor-ou-runner).

:::cards
- [Como funciona](#como-funciona): O que a sonda faz e como o OneUptime sabe que ela está rodando.
- [Instalar uma sonda](#instalar-uma-sonda): Criá-la no OneUptime, executá-la com Docker, Docker Compose ou Kubernetes e adicioná-la a monitores.
- [Variáveis de ambiente](#variáveis-de-ambiente): Cada configuração que a sonda lê, com seu valor padrão.
- [Diagnosticar uma sonda desconectada](#diagnosticar-uma-sonda-desconectada): Descobrir onde param as requisições da sonda ao OneUptime.
:::

## Como funciona

```mermaid title="O que uma sonda personalizada faz"
sequenceDiagram
    participant P as Sonda personalizada
    participant O as OneUptime
    P->>O: Estou rodando<br/>(a cada minuto)
    P->>O: Quais dos meus monitores<br/>estão na hora?
    O-->>P: Os monitores a verificar
    Note over P: Verifica cada um<br/>na sua rede
    P->>O: Enviar os resultados
    Note over O: Atualiza o status, abre<br/>incidentes ou alertas
```

- **A sonda se conecta para fora.** Cada requisição vai da sonda para `ONEUPTIME_URL` por HTTPS. Nada precisa alcançar a sonda de fora da sua rede.
- **Ela verifica só os próprios monitores.** A sonda pede ao OneUptime os monitores aos quais foi adicionada, verifica cada um quando chega a hora e devolve o resultado. O OneUptime decide pelos resultados se o status de um monitor muda.
- **O OneUptime acompanha se ela está rodando.** Cada requisição da sonda conta como sinal de vida, e a sonda envia pelo menos uma por minuto. Depois de cerca de três minutos sem nenhuma, a sonda mostra **Desconectado** e seus proprietários são avisados. Uma sonda sem proprietários avisa os Proprietários do projeto. Para ser acionado como em qualquer interrupção, com um único incidente até ela voltar, adicione um [monitor de status de sondas](/docs/monitor/probe-status-monitor): **Monitorar esta sonda**, na página da sonda, cria um.

## Antes de começar

- **O plano Growth, no OneUptime Cloud.** Criar uma sonda exige esse plano. Uma instalação auto-hospedada não tem limites de plano.
- **Permissão para criar sondas.** Os Proprietários do projeto, Administradores do projeto e Membros do projeto têm, assim como qualquer pessoa cuja função permita criar sondas.
- **Uma máquina na rede que você quer monitorar.** Ela precisa de Docker, Docker Compose ou Kubernetes, de uma rota até os serviços que a sonda vai verificar e de HTTPS de saída para `ONEUPTIME_URL`. O HTTPS de saída para a internet é opcional: veja [Quando uma sonda perde o acesso à internet](#quando-uma-sonda-perde-o-acesso-à-internet).

## Instalar uma sonda

:::steps
### Criar a sonda

Abra **Monitores → Configurações → Sondas** e clique em **Criar: Sonda**. Dê a ela um **Nome** e uma **Descrição**: ambos são obrigatórios. **Mais campos** contém o **Logotipo da sonda**, **Adicionar aos novos monitores**, que faz cada novo monitor começar com esta sonda selecionada, e os **Rótulos**.

Em um OneUptime auto-hospedado, um administrador mestre pode criar em vez disso uma sonda global, que todo projeto pode usar, no Admin Dashboard em **Configurações > Sondas globais**. Ali, **Adicionar aos novos monitores**, em **Mais campos**, começa ativado: os novos monitores começam com a sonda selecionada, exceto em um projeto que desativou **Adicionar sondas globais aos novos monitores** nesta página. Para colocar a sonda nos monitores que já existem, escolha **Adicionar aos monitores existentes** no menu dela, que diz quantos monitores são antes de adicionar a sonda. Ela é adicionada a todo monitor que uma sonda verifica, mas não nesses projetos, e não a um monitor feito para um dispositivo de rede, que mantém a sonda do dispositivo. Um monitor do qual alguém tirou a sonda a recebe de volta.

### Copiar o ID e a chave

A sonda precisa do seu ID e da sua chave para se conectar. Para copiá-los, abra o menu da sonda na tabela **Sondas personalizadas** e escolha **Mostrar ID e chave**. Qualquer pessoa que vê a tabela pode copiar o ID de uma sonda; a chave só é mostrada aos Proprietários do projeto e Administradores do projeto, que veem **Mostrar ID e chave** onde os demais veem **Mostrar ID**.

Os Proprietários do projeto e Administradores do projeto também podem clicar na sonda: o cartão **Set up your Custom Probe** da página dela mostra o comando Docker com o ID e a chave já preenchidos.

### Executar a sonda

Execute-a na máquina escolhida, com o ID e a chave da sonda. Se você hospeda o OneUptime por conta própria, defina `ONEUPTIME_URL` com a URL da sua instalação em vez de `https://oneuptime.com`.

Cada instância do OneUptime fornece o script de instalação da própria versão: o comando abaixo o baixa de `https://oneuptime.com`, então em uma instância auto-hospedada substitua esse endereço pela sua URL. O script de instalação é salvo primeiro como `install.sh`, para que você possa lê-lo antes de executá-lo.

:::tabs
@tab Docker
```bash
docker run --name oneuptime-probe --network host --restart unless-stopped \
  -e PROBE_KEY=<probe-key> \
  -e PROBE_ID=<probe-id> \
  -e ONEUPTIME_URL=https://oneuptime.com \
  -e PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false \
  -d oneuptime/probe:{{PROBE_IMAGE_TAG}}
```
@tab Docker Compose
```yaml title="docker-compose.yml"
services:
  oneuptime-probe:
    image: oneuptime/probe:{{PROBE_IMAGE_TAG}}
    container_name: oneuptime-probe
    environment:
      - PROBE_KEY=<probe-key>
      - PROBE_ID=<probe-id>
      - ONEUPTIME_URL=https://oneuptime.com
      - PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false
    network_mode: host
    restart: unless-stopped
```

Depois inicie-a com `docker compose up -d`.
@tab Kubernetes
Coloque a chave da sonda em um Secret primeiro, para que o Deployment não a contenha:

```bash
kubectl create secret generic oneuptime-probe --from-literal=PROBE_KEY=<probe-key>
```

```yaml title="oneuptime-probe.yaml"
apiVersion: apps/v1
kind: Deployment
metadata:
  name: oneuptime-probe
spec:
  selector:
    matchLabels:
      app: oneuptime-probe
  template:
    metadata:
      labels:
        app: oneuptime-probe
    spec:
      enableServiceLinks: false
      containers:
        - name: oneuptime-probe
          image: oneuptime/probe:{{PROBE_IMAGE_TAG}}
          env:
            - name: PROBE_KEY
              valueFrom:
                secretKeyRef:
                  name: oneuptime-probe
                  key: PROBE_KEY
            - name: PROBE_ID
              value: "<probe-id>"
            - name: ONEUPTIME_URL
              value: "https://oneuptime.com"
            - name: PROBE_HOST_IP_ADDRESSES
              valueFrom:
                fieldRef:
                  fieldPath: status.hostIPs
          resources:
            requests:
              memory: 512Mi
            limits:
              memory: 2Gi
          livenessProbe:
            httpGet:
              path: /status/live
              port: 3874
            initialDelaySeconds: 30
            periodSeconds: 15
          readinessProbe:
            httpGet:
              path: /status/ready
              port: 3874
            periodSeconds: 10
```

Depois aplique-a com `kubectl apply -f oneuptime-probe.yaml`.
@tab install.sh
```bash
curl -fsSL https://oneuptime.com/install/probe -o install.sh
ONEUPTIME_URL=https://oneuptime.com \
  PROBE_ID=<probe-id> \
  PROBE_KEY=<probe-key> \
  bash install.sh
```
:::

A rede do host (`--network host`, `network_mode: host`) permite que a sonda use a própria rede do host, IPv6 incluído. Leia [Monitorar destinos IPv6](#monitorar-destinos-ipv6) antes de executá-la sem a rede do host.

Cada configuração inicia a sonda de novo depois que ela falha e depois que o host dela reinicia: o Docker e o Docker Compose com a política de reinício `unless-stopped`, que o script de instalação também define, e o Kubernetes com o Deployment dela. Uma sonda iniciada com um comando mais antigo, sem `--restart`, continua parada depois de um reboot: dê a ela a política com `docker update --restart unless-stopped oneuptime-probe`.

Cada configuração inicia a sonda a partir da imagem da versão que este OneUptime executa, `oneuptime/probe:{{PROBE_IMAGE_TAG}}`, como fazem o script de instalação e o comando na página da sonda, para que a sonda execute toda verificação que o OneUptime entrega a ela. Esta documentação nomeia a versão do OneUptime que a serve: em um OneUptime auto-hospedado, abra-a ali, ou copie o comando da página da sonda.

Sem a rede do host, como no Deployment do Kubernetes acima ou com Docker em uma rede bridge, as verificações da sonda saem da máquina pelo endereço do próprio host, que a sonda não consegue ver de dentro do seu contêiner. `PROBE_HOST_IP_ADDRESSES` informa esse endereço a ela, para que [Eventos de segurança](/docs/telemetry/security-events) reconheça as consultas, descobertas e verificações de monitores da sonda como trabalho dela. O Deployment do Kubernetes o define a partir de `status.hostIPs`, que contém os dois endereços de um nó dual-stack; no Kubernetes anterior à 1.29, use `status.hostIP`. Em uma rede bridge do Docker, informe você mesmo o endereço do host, por exemplo `-e PROBE_HOST_IP_ADDRESSES=192.168.1.20`.

O Deployment do Kubernetes também define `enableServiceLinks: false`. Caso contrário, o Kubernetes dá à sonda uma variável para cada Service do namespace dela, e um chamado `redis`, `database` ou `clickhouse` dá a ela um valor como `REDIS_PORT=tcp://10.96.12.7:6379` com o nome de uma configuração do OneUptime: a sonda o ignora e diz isso no log dela. O Kubernetes reinicia a sonda quando `/status/live` para de responder, e a considera pronta assim que `/status/ready` diz que ela se conectou ao OneUptime.

Isso executa todos os tipos de monitor, menos os sintéticos. Para eles, a sonda precisa de um `browser-runner` ao lado dela, que o script de instalação também inicia: veja [Executar monitores sintéticos](#executar-monitores-sintéticos).

### Verificar se ela se conecta

Em um ou dois minutos, o **Status** da sonda na tabela **Sondas personalizadas** mostra **Conectado**. Se continuar mostrando **Desconectado**, o log da sonda diz por quê: veja [Diagnosticar uma sonda desconectada](#diagnosticar-uma-sonda-desconectada).

### Verificar um monitor a partir da sonda

Uma sonda só verifica os monitores aos quais foi adicionada. Um novo monitor escolhe suas sondas na etapa **Sondas e intervalo** de **Criar monitor**. Para um monitor que já existe, abra-o e vá em **Configuração → Sondas e intervalo**. A página tem três cartões:

- **Intervalo de monitoramento**: com que frequência cada uma das sondas do monitor o verifica. Escolha um intervalo e ele é salvo na hora. Monitores sintéticos, Custom Code e de certificado SSL são oferecidos a cada 5 minutos ou mais; um que já está num intervalo menor, ou num agendamento definido pela API, mantém esse valor e o mostra na lista.
- **Sondas**: clique em **Adicionar sonda** e escolha sua sonda personalizada. Para que uma sonda pare de verificar este monitor, desative-a com **Editar** no menu da linha, ou exclua a linha.
- **Concordância de sondas**: quantas sondas do monitor precisam ver o mesmo resultado antes que seu status mude, digitado na frase "Alterar o status deste monitor quando ... sondas concordarem". Deixe a caixa vazia para todas. Só participam as sondas ativadas e conectadas, então um número maior também significa todas. Uma sonda que há 15 minutos ou mais não consegue verificar este monitor, como uma sem navegador com um monitor sintético, não participa até verificar o monitor de novo. O número é salvo quando você sai da caixa ou pressiona **Enter**.

Os monitores que as sondas não verificam (Manual, Requisição recebida, E-mail recebido, Servidor, Dispositivo de rede e os monitores de telemetria) não têm a página Sondas e intervalo.
:::

> [!TIP]
> Uma sonda que deve verificar endereços privados, como `http://10.0.0.5/health`, precisa de `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true`. As sondas recusam endereços privados até que você os permita: veja [Acesso à rede privada](/docs/self-hosted/private-network-access). Se você não precisar de coleta passiva de Syslog ou fluxos nas portas do host, defina `PROBE_SYSLOG_RECEIVER_ENABLED=false` e `PROBE_NETFLOW_RECEIVER_ENABLED=false` (ou use o script `/install/probe` do seu servidor, que os desativa por padrão).

## Executar monitores sintéticos

A sonda não tem navegadores próprios. Os [monitores sintéticos](/docs/monitor/synthetic-monitor) são executados em um segundo contêiner ao lado dela, o `browser-runner` (`oneuptime/browser-runner`), que contém o Chromium e o Firefox. Sem ele, a sonda verifica todos os outros tipos de monitor, mas um monitor sintético que nenhuma outra sonda verifica não é verificado de forma alguma: a página dele diz isso, e os proprietários são avisados uma vez. O script de instalação inicia um `browser-runner` ao lado da sonda. Nos outros métodos, configure a sonda assim:

:::tabs
@tab Docker
Inicie o `browser-runner`:

```bash
docker run --name oneuptime-browser-runner --network host --restart unless-stopped \
  --user 65532:65532 \
  -v oneuptime-browser-runner-key:/run/oneuptime-browser-runner \
  -d oneuptime/browser-runner:{{PROBE_IMAGE_TAG}}
```

Depois remova a sonda com `docker rm -f oneuptime-probe` e execute-a de novo com três linhas a mais:

```bash
docker run --name oneuptime-probe --network host --restart unless-stopped \
  -v oneuptime-browser-runner-key:/run/oneuptime-browser-runner:ro \
  -e PROBE_BROWSER_RUNNER_URL=http://127.0.0.1:4100 \
  -e PROBE_BROWSER_RUNNER_KEY_FILE=/run/oneuptime-browser-runner/key \
  -e PROBE_KEY=<probe-key> \
  -e PROBE_ID=<probe-id> \
  -e ONEUPTIME_URL=https://oneuptime.com \
  -e PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false \
  -d oneuptime/probe:{{PROBE_IMAGE_TAG}}
```
@tab Docker Compose
```yaml title="docker-compose.yml"
services:
  oneuptime-probe:
    image: oneuptime/probe:{{PROBE_IMAGE_TAG}}
    container_name: oneuptime-probe
    environment:
      - PROBE_KEY=<probe-key>
      - PROBE_ID=<probe-id>
      - ONEUPTIME_URL=https://oneuptime.com
      - PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false
      - PROBE_BROWSER_RUNNER_URL=http://127.0.0.1:4100
      - PROBE_BROWSER_RUNNER_KEY_FILE=/run/oneuptime-browser-runner/key
    volumes:
      - browser-runner-key:/run/oneuptime-browser-runner:ro
    network_mode: host
    restart: unless-stopped

  browser-runner:
    image: oneuptime/browser-runner:{{PROBE_IMAGE_TAG}}
    user: "65532:65532"
    volumes:
      - browser-runner-key:/run/oneuptime-browser-runner
    network_mode: host
    restart: unless-stopped

volumes:
  browser-runner-key:
```

Depois inicie os dois com `docker compose up -d`.
@tab Kubernetes
Adicione o `browser-runner` ao pod da sonda em `oneuptime-probe.yaml`, e estas linhas ao contêiner da própria sonda:

```yaml title="oneuptime-probe.yaml"
spec:
  template:
    spec:
      containers:
        - name: oneuptime-probe
          env:
            - name: PROBE_BROWSER_RUNNER_URL
              value: "http://127.0.0.1:4100"
            - name: PROBE_BROWSER_RUNNER_KEY_FILE
              value: "/run/oneuptime-browser-runner/key"
          volumeMounts:
            - name: browser-runner-key
              mountPath: /run/oneuptime-browser-runner
              readOnly: true
        - name: browser-runner
          image: oneuptime/browser-runner:{{PROBE_IMAGE_TAG}}
          securityContext:
            runAsUser: 65532
            runAsGroup: 65532
          resources:
            requests:
              memory: 256Mi
            limits:
              memory: 2Gi
          volumeMounts:
            - name: browser-runner-key
              mountPath: /run/oneuptime-browser-runner
      volumes:
        - name: browser-runner-key
          emptyDir:
            medium: Memory
```

Depois aplique-o com `kubectl apply -f oneuptime-probe.yaml`. Com seu limite de memória de 2Gi, o `browser-runner` executa uma verificação sintética por vez: [Monitor sintético](/docs/monitor/synthetic-monitor#limites) diz o que é preciso para rodar mais ao mesmo tempo.
@tab install.sh
O script de instalação inicia os dois. Para uma sonda instalada antes do OneUptime 18.8, execute `install.sh` novamente com o mesmo ID e a mesma chave: ele adiciona o `browser-runner` e mantém as configurações no `.env` da sonda.
:::

O `browser-runner` escuta apenas em `127.0.0.1` e só aceita uma verificação com a chave que ele grava na pasta compartilhada a cada início, então só a sonda o usa. Ele é executado com o usuário da sonda, `65532`, para que a sonda possa ler a chave.

Se outro programa usa a porta 4100, como em um servidor que executa o próprio OneUptime, defina `PORT` do `browser-runner` como uma porta livre, e a mesma porta em `PROBE_BROWSER_RUNNER_URL`. O script de instalação aceita `PROBE_BROWSER_RUNNER_PORT`. Se a sonda sai [por um proxy](#conectar-através-de-um-proxy), dê ao `browser-runner` os mesmos `HTTP_PROXY_URL`, `HTTPS_PROXY_URL` e `NO_PROXY`: os navegadores dele também saem pelo proxy.

:::details Uma segunda sonda global com Docker Compose
O Docker Compose inicia um `browser-runner`, para a `probe-1`. Se você também executa a `probe-2` de `docker-compose.base.yml`, dê a ela um próprio em `docker-compose.override.yml` e depois execute `npm start`:

```yaml title="docker-compose.override.yml"
services:
  probe-2:
    image: oneuptime/probe:${APP_TAG}
    extends:
      file: ./docker-compose.base.yml
      service: probe-2
    environment:
      PROBE_BROWSER_RUNNER_URL: http://127.0.0.1:4101
      PROBE_BROWSER_RUNNER_KEY_FILE: /run/oneuptime-browser-runner/key
    volumes:
      - browser-runner-2-key:/run/oneuptime-browser-runner

  browser-runner-2:
    image: oneuptime/browser-runner:${APP_TAG}
    extends:
      file: ./docker-compose.base.yml
      service: browser-runner
    environment:
      PORT: 4101
    volumes:
      - browser-runner-2-key:/run/oneuptime-browser-runner

volumes:
  browser-runner-2-key:
```
:::

## O que uma sonda precisa para fazer ping

A imagem da sonda roda como o usuário `65532`, não como root. O Docker, e o Kubernetes com a maioria dos runtimes de contêiner, dá a um contêiner a capability `NET_RAW`, e a imagem a repassa ao `ping`, à descoberta de rede e às capturas de pacotes. Uma sonda iniciada com um dos comandos acima não precisa de mais nada.

Uma sonda que não consegue fazer ping informa isso na página dela, em **Autoverificações**, com o motivo. Ela precisa de uma destas coisas:

- **A capability `NET_RAW`.** Adicione-a com `--cap-add NET_RAW` no Docker, `cap_add` no Docker Compose ou `securityContext.capabilities.add` no Kubernetes. Com uma versão do Docker anterior à 26, deixe `no-new-privileges` de fora: essa opção nega a capability a qualquer usuário que não seja root.
- **Um `net.ipv4.ping_group_range` que inclua o usuário dela.** Com rede do host, vale o valor do host: `sudo sysctl -w net.ipv4.ping_group_range="0 2147483647"`. No Kubernetes, defina-o em `securityContext.sysctls` do pod da sonda. Isso basta para monitores de Ping e IP e para a descoberta, não para capturas de pacotes.

Um receptor em uma porta abaixo de 1024, como UDP 162 para traps SNMP, precisa do mesmo modo da capability `NET_BIND_SERVICE`, ou de um `net.ipv4.ip_unprivileged_port_start` que não seja maior que a porta.

## Atualizar uma sonda

Uma sonda executa a versão da imagem a partir da qual foi iniciada. Para atualizá-la, inicie-a de novo com o mesmo ID e a mesma chave de sonda a partir da imagem da versão que o OneUptime executa, `oneuptime/probe:{{PROBE_IMAGE_TAG}}`. A imagem `oneuptime/probe:release` é sempre a versão mais nova, que pode ser mais nova que um OneUptime auto-hospedado.

A sonda de um servidor que segue o canal estável pode executar `oneuptime/probe:stable`, a versão estável mais nova, em vez disso: veja [Canais de versão](/docs/installation/upgrading#canais-de-versão).

O [`browser-runner`](#executar-monitores-sintéticos) ao lado de uma sonda vem da mesma versão: atualize `oneuptime/browser-runner` junto com a sonda, da mesma forma. O `update.sh` atualiza os dois.

:::tabs
@tab Docker
```bash
docker pull oneuptime/probe:{{PROBE_IMAGE_TAG}}
docker rm -f oneuptime-probe
```

Depois, execute de novo o comando de [Executar a sonda](#executar-a-sonda).
@tab Docker Compose

Defina a `image` da sonda no `docker-compose.yml` como `oneuptime/probe:{{PROBE_IMAGE_TAG}}` e depois:

```bash
docker compose pull oneuptime-probe
docker compose up -d oneuptime-probe
```
@tab Kubernetes
```bash
kubectl set image deployment/oneuptime-probe oneuptime-probe=oneuptime/probe:{{PROBE_IMAGE_TAG}}
```

Escreva a mesma imagem em `oneuptime-probe.yaml`, para que aplicar o arquivo de novo a mantenha.
@tab install.sh
```bash
./oneuptime-probe/update.sh
```

O `update.sh` fica na pasta da sonda, `./oneuptime-probe`, a menos que você defina `ONEUPTIME_PROBE_DIR`. Ele pergunta ao OneUptime qual versão ele executa, inicia a sonda a partir da imagem dessa versão e grava a versão no `.env` da sonda. Quando o OneUptime não pode ser alcançado, ele não muda nada e diz isso. Para uma sonda instalada antes de o script de instalação gravar o `update.sh`, execute `install.sh` de novo com o mesmo ID e a mesma chave.

Para manter a sonda na versão do OneUptime sem que ninguém execute `update.sh`, defina `ONEUPTIME_PROBE_DAILY_UPDATE=true` ao executar `install.sh`: ele adiciona `update.sh` ao crontab do usuário que o executa, uma vez por dia.
:::

A página da sonda mostra a versão que ela executa, em **Status da sonda**. Uma sonda anterior à 17.1.0 não consegue gerar os códigos de um [segredo de código de uso único](/docs/monitor/monitor-secrets#entrar-com-um-código-de-uso-único): a página dela diz isso, assim como o formulário de um monitor que ela verifica. O mesmo vale para uma sonda antiga demais para enviar o corpo da requisição de um monitor de API que seja um array JSON, um único valor ou texto, ou para pedir a [resposta LDAP](/docs/monitor/port-monitor#servidores-de-diretório) que um monitor de porta exige.

Uma sonda em uma versão posterior à do OneUptime, como uma iniciada a partir de `oneuptime/probe:release` antes de um OneUptime auto-hospedado ser atualizado para ela, também diz isso na página dela, com a imagem da versão do OneUptime a partir da qual iniciá-la.

Quando uma sonda fica uma versão principal ou mais atrás do OneUptime, seus proprietários são avisados uma vez, com o que falta a ela e um link para esta seção; uma sonda sem proprietários avisa os Proprietários do projeto. Eles só são avisados de novo quando ela fica atrás de uma versão principal posterior, ou quando volta a ficar atrás depois de ser atualizada. Cada pessoa escolhe como fica sabendo com **Sonda uma versão principal atrás**, em **Configurações do usuário → Configurações de notificação**: de início, por e-mail. Uma sonda atrás apenas em versões secundárias mostra isso na sua página, e ninguém é avisado.

## O que uma sonda envia quando se comunica

Toda solicitação que a sonda envia leva o ID e a chave dela, a versão que ela executa e o que ela sabe fazer, e uma vez por minuto ela se comunica com os endereços pelos quais se conhece e o que deu errado nela desde a última comunicação. Nada mais sobre a sua rede é enviado, além dos resultados das verificações dela e do que os avisos e erros dela dizem.

Cada solicitação também informa a sonda e a versão dela no cabeçalho `User-Agent`, como `OneUptime-Probe/19.0.0`. Um firewall na frente de um OneUptime auto-hospedado pode deixar as sondas passarem por esse nome: veja [Deixe sondas, agentes e a CLI passarem por um firewall](/docs/installation/docker-compose#deixe-sondas-agentes-e-a-cli-passarem-por-um-firewall).

| Campo | Enviado | O que o OneUptime faz com ele |
| --- | --- | --- |
| `probeVersion` | Em cada solicitação | Guarda a versão que a sonda executa. A página dela e **Sondas personalizadas** mostram quando ela é mais antiga que o OneUptime, e seus proprietários são avisados uma vez quando ela fica uma versão principal atrás. |
| `probeCapabilities` | Em cada solicitação | Entrega à sonda só o trabalho que ela sabe fazer. Uma verificação que precisa de uma sonda mais nova falha, com uma frase dizendo para atualizá-la. |
| `probeInterfaceAddresses` | Uma vez por minuto | Guarda os endereços das interfaces de rede da sonda, e os que `PROBE_HOST_IP_ADDRESSES` informa a ela. [Eventos de segurança](/docs/telemetry/security-events) reconhece por eles as consultas, descobertas e verificações de monitores da própria sonda nos seus fluxos de rede, e a lista de bloqueio nunca os bloqueia. Endereços de loopback, link-local e multicast ficam de fora. |
| `recentProblems` | Com uma comunicação, quando há algo novo | Guarda por 24 horas, só no Valkey, os avisos e erros que a sonda registrou (no máximo os 50 últimos), cada vez que ela não conseguiu alcançar o OneUptime, e as configurações que ela imprimiu na inicialização, enviadas uma vez e depois a cada hora. Chaves e senhas ficam ocultas, como no log dela. A página dela os mostra em **Problemas recentes** e **Configurações de inicialização** aos Proprietários do projeto e Administradores do projeto. Não é enviado quando a sonda foi iniciada com `PROBE_SEND_RECENT_LOGS=false`. |

O OneUptime também guarda o endereço a partir do qual a sonda se comunica, como ele o vê: o NAT da sua rede, quando houver. A página da sonda mostra os dois em **Status da sonda**, como **Endereço de comunicação** e **Endereços das interfaces**, a quem pode ler a sonda, e nenhum dos dois para uma sonda que ainda não se comunicou.

O que uma sonda diz dos próprios endereços é a palavra dela, e qualquer um que tenha a sua chave poderia informar qualquer endereço. Por isso Eventos de segurança nunca deixa tráfego de lado só pelo endereço: cada host e cada porta alcançados também precisam ser dos que a sonda deve alcançar, e tudo o que vai além é relatado, nomeando a sonda.

## Conectar através de um proxy

Se a sonda precisa passar por um proxy para alcançar o OneUptime ou os sites que verifica, informe o endereço do proxy:

| Variável | O que faz |
| --- | --- |
| `HTTPS_PROXY_URL` | O proxy para endereços HTTPS, entre eles o próprio OneUptime e a maioria dos sites. |
| `HTTP_PROXY_URL` | O proxy para endereços HTTP simples. |
| `NO_PROXY` | Hosts que a sonda alcança diretamente, separados por vírgulas. |

Escreva o endereço de um proxy como `http://proxy.example.com:8080`, ou `http://username:password@proxy.example.com:8080` quando ele pedir usuário e senha. A maioria dos proxies atende os dois tipos de endereço, então defina as duas variáveis com a mesma URL.

:::tabs
@tab Docker
```bash
docker run --name oneuptime-probe --network host --restart unless-stopped \
  -e PROBE_KEY=<probe-key> \
  -e PROBE_ID=<probe-id> \
  -e ONEUPTIME_URL=https://oneuptime.com \
  -e PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false \
  -e HTTP_PROXY_URL=http://proxy.example.com:8080 \
  -e HTTPS_PROXY_URL=http://proxy.example.com:8080 \
  -e NO_PROXY=localhost,.internal.example.com \
  -d oneuptime/probe:{{PROBE_IMAGE_TAG}}
```
@tab Docker Compose
```yaml title="docker-compose.yml"
services:
  oneuptime-probe:
    image: oneuptime/probe:{{PROBE_IMAGE_TAG}}
    container_name: oneuptime-probe
    environment:
      - PROBE_KEY=<probe-key>
      - PROBE_ID=<probe-id>
      - ONEUPTIME_URL=https://oneuptime.com
      - PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false
      - HTTP_PROXY_URL=http://proxy.example.com:8080
      - HTTPS_PROXY_URL=http://proxy.example.com:8080
      - NO_PROXY=localhost,.internal.example.com
    network_mode: host
    restart: unless-stopped
```
@tab Kubernetes
```yaml title="oneuptime-probe.yaml"
apiVersion: apps/v1
kind: Deployment
metadata:
  name: oneuptime-probe
spec:
  selector:
    matchLabels:
      app: oneuptime-probe
  template:
    metadata:
      labels:
        app: oneuptime-probe
    spec:
      enableServiceLinks: false
      containers:
        - name: oneuptime-probe
          image: oneuptime/probe:{{PROBE_IMAGE_TAG}}
          env:
            - name: PROBE_KEY
              valueFrom:
                secretKeyRef:
                  name: oneuptime-probe
                  key: PROBE_KEY
            - name: PROBE_ID
              value: "<probe-id>"
            - name: ONEUPTIME_URL
              value: "https://oneuptime.com"
            - name: HTTP_PROXY_URL
              value: "http://proxy.example.com:8080"
            - name: HTTPS_PROXY_URL
              value: "http://proxy.example.com:8080"
            - name: NO_PROXY
              value: "localhost,.internal.example.com"
            - name: PROBE_HOST_IP_ADDRESSES
              valueFrom:
                fieldRef:
                  fieldPath: status.hostIPs
          resources:
            requests:
              memory: 512Mi
            limits:
              memory: 2Gi
          livenessProbe:
            httpGet:
              path: /status/live
              port: 3874
            initialDelaySeconds: 30
            periodSeconds: 15
          readinessProbe:
            httpGet:
              path: /status/ready
              port: 3874
            periodSeconds: 10
```
:::

O que passa pelo proxy:

- **As próprias requisições da sonda ao OneUptime.**
- **As verificações HTTP dos monitores**: monitores Website, API, Página de status externa, de certificado SSL, sintéticos e de domínio. Os monitores de certificado SSL e sintéticos usam `HTTPS_PROXY_URL`, ou `HTTP_PROXY_URL` quando só essa está definida. As requisições dos monitores Custom Code vão diretamente, sem o proxy.
- **Não as outras verificações.** Ping, Port, DNS, SNMP e as demais verificações que não são HTTP se conectam diretamente.

Uma entrada de `NO_PROXY` é um nome de host (`api.internal`), um domínio com um ponto inicial ou `*.` para todo nome abaixo dele (`.internal.example.com`), qualquer um deles com uma `:port`, um endereço (`10.0.0.5`, `fd00::5`), uma faixa de endereços (`10.0.0.0/8`, `fd00::/8`), ou `*` para tudo. Uma faixa corresponde a um monitor cuja URL contém um endereço dentro dela, não a um nome de host que resolve para dentro dela: liste esses nomes também. Todo monitor lê a lista da mesma forma, e a sonda registra um aviso na inicialização para cada entrada que não consegue ler, que ela ignora. Os nomes em minúsculas `http_proxy`, `https_proxy` e `no_proxy`, e `HTTP_PROXY` e `HTTPS_PROXY`, também funcionam.

## Monitorar destinos IPv6

Uma sonda só consegue monitorar um destino IPv6 se a rede da própria sonda tiver IPv6:

- **Docker com `--network host`, ou Compose com `network_mode: host`** (as configurações acima): a sonda compartilha a rede do host, então tem IPv6 exatamente quando o host tem.
- **Uma rede bridge do Docker** (o que você obtém sem a rede do host): sem IPv6, a menos que o IPv6 esteja ativado para essa rede (veja abaixo).
- **Kubernetes**: os pods só têm IPv6 num cluster dual-stack ou somente IPv6.

Para verificar, faça ping num endereço IPv6 público de dentro da sonda:

:::tabs
@tab Docker
```bash
docker exec oneuptime-probe ping -6 -c 1 2001:4860:4860::8888
```
@tab Kubernetes
```bash
kubectl exec deploy/oneuptime-probe -- ping -6 -c 1 2001:4860:4860::8888
```
:::

`1 received` significa que a sonda consegue alcançar destinos IPv6. Se a sonda não tem IPv6 utilizável, o `ping` falha na hora e o erro diz por quê:

| Erro | O que significa |
| --- | --- |
| `Network is unreachable` | A rede da sonda não tem rota IPv6: uma rede bridge do Docker sem IPv6, um cluster Kubernetes somente IPv4 ou um host sem conectividade IPv6. |
| `Cannot assign requested address` | O IPv6 está desativado no namespace de rede da sonda. Verifique `net.ipv6.conf.all.disable_ipv6` e `net.ipv6.conf.lo.disable_ipv6`: em [um contêiner que compartilha a rede da sonda](#testar-de-dentro-da-sonda), `cat /proc/sys/net/ipv6/conf/all/disable_ipv6` imprime `1` quando está desativado. Com a rede do host, essas são as configurações do host. |
| `Address family not supported by protocol` | O kernel foi iniciado com `ipv6.disable=1`, então a máquina não tem IPv6 nenhum. Remova isso da linha de comando do kernel e reinicie, ou execute a sonda em outra máquina. |

Em cada caso nada foi enviado ao destino, então a sonda não consegue saber se ele está no ar. A verificação falha mesmo assim, mas o motivo da falha de um monitor Ping aponta a sonda em vez de dizer que o destino não respondeu:

```text
This probe cannot send IPv6 traffic (ping6: connect: Cannot assign requested address), so 2001:db8::1 was never contacted. The probe has no usable IPv6 address or route; this says nothing about whether 2001:db8::1 is up. Monitor IPv6 destinations from a probe that has IPv6 connectivity.
```

O caminho de rede registrado com a falha diz `Traceroute could not run: this probe cannot send IPv6 traffic (...)`. Corrija a rede da sonda ou mova o monitor para uma sonda que tenha IPv6.

### IPv6 sem a rede do host

Se você não pode usar a rede do host, conecte a sonda a uma rede Docker com IPv6 ativado. O próprio host continua precisando de IPv6.

```bash
docker network create --ipv6 oneuptime-probe-ipv6
docker run --name oneuptime-probe --network oneuptime-probe-ipv6 --restart unless-stopped -e PROBE_KEY=<probe-key> -e PROBE_ID=<probe-id> -e ONEUPTIME_URL=https://oneuptime.com -d oneuptime/probe:{{PROBE_IMAGE_TAG}}
```

O Docker Engine 27 e posteriores escolhem uma sub-rede IPv6 para a rede e mascaram o IPv6 de saída da sonda atrás do endereço do host. Versões mais antigas precisam de uma sub-rede IPv6 explícita (por exemplo `docker network create --ipv6 --subnet fd00:0:0:1::/64 oneuptime-probe-ipv6`) e de `"ip6tables": true` com `"experimental": true` em `/etc/docker/daemon.json`. Com Docker Compose, remova `network_mode: host` e defina `enable_ipv6: true` na rede da sonda.

## Consultas de nomes NetBIOS nas varreduras de descoberta

Uma [varredura de descoberta de rede](/docs/monitor/network-device-monitor) com **Consultar nomes do Windows (NetBIOS)** ativado envia da sonda consultas de nome NetBIOS (NBSTAT) a cada host que não tem nome de sistema SNMP. Para as varreduras que usam isso, permita este tráfego:

- **Quais hosts são consultados:** todos os hosts descobertos que não têm nome de sistema SNMP, e só em endereços privados (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`) ou de NAT de nível de operadora (`100.64.0.0/10`). Endereços públicos nunca são consultados. Primeiro são consultados os hosts que também não têm nome de DNS reverso (PTR) e depois os que têm.
- **Saída:** UDP de uma porta de origem efêmera (aleatória, alta) da sonda para a porta UDP 137 desses hosts. As configurações de proxy acima não se aplicam a ele.
- **Entrada:** as respostas, da porta UDP 137 de cada host de volta para essa porta efêmera. Um firewall com estado as permite automaticamente. Sem elas, os hosts continuam sendo nomeados pelo endereço IP.

A consulta não precisa de nenhuma capability extra do contêiner e funciona a partir da rede de pods do Kubernetes. Ela consulta no máximo 2.000 hosts por varredura (`PROBE_DISCOVERY_NETBIOS_MAX_HOSTS` eleva isso para 4.000), envia mais uma consulta a cada host que não respondeu, espaça as consultas a cerca de 100 por segundo e para num limite de tempo dimensionado para esse trabalho - cerca de 54 segundos para uma consulta completa de 2.000 hosts, e nunca mais de dois minutos. Sondas globais nunca enviam consultas NetBIOS, diga o que disser a varredura, então execute a partir de uma sonda personalizada as varreduras que precisam de nomes NetBIOS. A opção vem ativada nas novas varreduras. Consultas NBSTAT para muitos hosts podem disparar regras de detecção de intrusão, então desative-a nas varreduras de redes onde isso importa, ou avise antes sua equipe de segurança.

## Variáveis de ambiente

A sonda lê suas configurações do próprio ambiente ao iniciar: altere uma e reinicie a sonda. Um número que a sonda não consegue ler, ou fora da faixa que uma variável aceita, é ignorado e o valor padrão é usado; os limites de captura de pacotes são trazidos para dentro da faixa em vez disso.

### Obrigatórias

| Variável | O que é |
| --- | --- |
| `PROBE_KEY` | A chave da sonda, de **Mostrar ID e chave**. Sem ela, a sonda para ao iniciar. |
| `PROBE_ID` | O ID da sonda, de **Mostrar ID e chave**. Sem ele, a sonda para ao iniciar. |
| `ONEUPTIME_URL` | Onde fica o OneUptime: `https://oneuptime.com`, ou a URL da sua própria instalação. Sem ela, a sonda para ao iniciar. |

### Verificação de monitores

| Variável | Padrão | O que faz |
| --- | --- | --- |
| `PROBE_MONITORING_WORKERS` | `10` | Quantos lotes de monitores a sonda verifica ao mesmo tempo. |
| `PROBE_MONITOR_FETCH_LIMIT` | `50` | Quantos monitores há em um lote. |
| `PROBE_MONITOR_RETRY_LIMIT` | `3` | Novas tentativas depois da primeira tentativa de uma verificação que falhou, usadas quando uma etapa não define o próprio número, ou seja, até 4 tentativas. `0` desativa as novas tentativas. |
| `PROBE_MONITOR_CHECK_TIMEOUT_IN_MS` | `900000` | Prazo para verificar um monitor. Uma verificação que não terminou até lá falhou, e o monitor é verificado de novo no próximo ciclo. O padrão aumenta quando o tempo limite dos scripts sintéticos é elevado, para que um script nunca seja interrompido. |
| `PROBE_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS` | `60000` | Tempo limite dos scripts de monitores sintéticos, em milissegundos. |
| `PROBE_BROWSER_RUNNER_URL` | nenhum | Onde o `browser-runner` da sonda responde, por exemplo `http://127.0.0.1:4100`. Sem essa variável, a sonda não executa monitores sintéticos. Veja [Executar monitores sintéticos](#executar-monitores-sintéticos). |
| `PROBE_BROWSER_RUNNER_KEY_FILE` | nenhum | O arquivo em que o `browser-runner` grava a chave dele. A sonda envia a chave com cada verificação. |
| `PROBE_BROWSER_RUNNER_KEY` | nenhum | A própria chave, para uma sonda e um `browser-runner` que não compartilham uma pasta: defina a mesma nos dois. |
| `PROBE_SYNTHETIC_MONITOR_CHROMIUM_SANDBOX_ENABLED` | `false` | Uma configuração do `browser-runner`: defina-a lá como `true` para executar o Chromium, nos monitores sintéticos, dentro do seu próprio sandbox. Ative-a só quando o contêiner dele rodar com um perfil seccomp que permita o sandbox, como o do Playwright: sem um, o Chromium não consegue iniciar. Enquanto estiver desativada, o `browser-runner` registra um aviso ao iniciar. |
| `PROBE_SYNTHETIC_MONITOR_MAX_QUEUE_SIZE` | `16` | Número máximo de execuções de monitores sintéticos aguardando uma vaga de navegador nesta sonda antes de parar de buscar mais, mínimo 1. O padrão é quatro vezes a concorrência sintética da sonda (no mínimo 4). |
| `PROBE_CUSTOM_CODE_MONITOR_SCRIPT_TIMEOUT_IN_MS` | `60000` | Tempo limite dos scripts de monitores Custom Code, em milissegundos. |
| `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS` | `false` | Defina como `true` para que os monitores Website, API, Página de status externa e Custom Code desta sonda possam alcançar endereços privados. Veja [Acesso à rede privada](/docs/self-hosted/private-network-access). |
| `PROBE_CERTIFICATE_REVOCATION_CHECK_ENABLED` | `true` | Os monitores Certificado SSL, Website e API desta sonda perguntam ao emissor de um certificado se ele revogou o certificado, como os navegadores fazem. Defina como `false` para parar de perguntar, por exemplo em uma sonda sem acesso à internet. Um emissor que a sonda não consegue alcançar nunca é tomado como uma revogação: a sonda espera alguns segundos por cada respondedor que não consegue alcançar, mais ou menos uma vez a cada 5 minutos. Veja [Monitor de certificado SSL](/docs/monitor/ssl-certificate-monitor). |
| `PROBE_CRL_CACHE_MAX_MB` | `64` | Memória, em megabytes, em que esta sonda guarda as listas de revogação de certificados (CRL), mínimo 1. Cada CRL é guardada até a próxima atualização do seu emissor, no máximo uma hora, e depois só é baixada de novo se tiver mudado. Se as CRL que seus monitores usam não couberem, a sonda baixa algumas delas antes da hora e registra um aviso no máximo uma vez por hora. |
| `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` | `25` | Quantos dispositivos de rede a sonda consulta ao mesmo tempo. Aumente-a para uma sonda que consulta muitos dispositivos. |
| `PROBE_MAX_CONCURRENT_TRACEROUTES` | `8` | Número máximo de traceroutes que a sonda executa ao mesmo tempo após verificações falhas de monitores de rede, de 1 a 64. |
| `PROBE_HOLD_RESULTS_WHEN_OFFLINE` | `true` | Defina como `false` para reportar toda verificação com falha de um endereço público enquanto a sonda está sem o acesso à internet que tinha, em vez de segurar o resultado até a sonda voltar. Veja [Quando uma sonda perde o acesso à internet](#quando-uma-sonda-perde-o-acesso-à-internet). |
| `PROBE_INTERNET_ACCESS_CHECK_ENABLED` | `true` | Defina como `false` em uma rede sem acesso à internet: a sonda deixa de perguntar a qualquer site na internet se está online e reporta toda verificação com falha como ela é. Veja [Quando uma sonda perde o acesso à internet](#quando-uma-sonda-perde-o-acesso-à-internet). |

Os limites dentro dos quais um monitor sintético roda (quantos ao mesmo tempo, sua memória e seu disco) estão na página [Monitor sintético](/docs/monitor/synthetic-monitor).

### Comunicação com o OneUptime

| Variável | Padrão | O que faz |
| --- | --- | --- |
| `HTTP_PROXY_URL`, `HTTPS_PROXY_URL`, `NO_PROXY` | nenhum | As configurações de proxy: veja [Conectar através de um proxy](#conectar-através-de-um-proxy). |
| `PROBE_API_REQUEST_TIMEOUT_IN_MS` | `45000` | Prazo de cada requisição que a sonda envia ao OneUptime. |
| `PROBE_API_SLOW_REQUEST_THRESHOLD_IN_MS` | `10000` | Registrar um aviso para as requisições ao OneUptime mais lentas que isso. |
| `PROBE_HOST_IP_ADDRESSES` | nenhum | Os endereços IP do host, separados por vírgulas, para uma sonda sem a rede do host: listados ao lado dos da sonda cada vez que ela se comunica. Veja [Executar a sonda](#executar-a-sonda). |
| `PROBE_INGEST_BATCH_SIZE` | `50` | Número máximo de resultados de verificação agrupados pela sonda em uma solicitação em lote para o OneUptime, de 1 a 200. |
| `PROBE_INGEST_FLUSH_INTERVAL_MS` | `300` | Espera máxima em milissegundos antes de a sonda enviar um lote parcial de resultados, de 0 a 10000. |
| `PROBE_INGEST_MAX_QUEUE_SIZE` | `2000` | Número máximo de resultados não enviados mantidos em memória na sonda enquanto o OneUptime está ocupado ou inacessível, de 1 a 50000. Em conjunto, ocupam no máximo 256 MB. |
| `PROBE_NETWORK_DEVICE_INGEST_BATCH_SIZE` | `25` | Número máximo de resultados de sondagem de dispositivos de rede agrupados pela sonda em uma solicitação em lote para o OneUptime, de 1 a 100. |
| `PROBE_NETWORK_DEVICE_INGEST_FLUSH_INTERVAL_MS` | `500` | Espera máxima em milissegundos antes de a sonda enviar um lote parcial de resultados de dispositivos de rede, de 0 a 10000. |
| `PROBE_NETWORK_DEVICE_INGEST_MAX_QUEUE_SIZE` | `1000` | Número máximo de resultados de dispositivos de rede não enviados mantidos em memória na sonda enquanto o OneUptime está ocupado, de 1 a 20000. Em conjunto, ocupam no máximo 256 MB. |
| `PROBE_SEND_RECENT_LOGS` | `true` | Defina como `false` para não enviar com as comunicações nenhum dos avisos e erros que a sonda registra, as vezes em que ela não conseguiu alcançar o OneUptime, nem as configurações de inicialização dela: eles ficam no próprio log dela. Veja [O que uma sonda envia quando se comunica](#o-que-uma-sonda-envia-quando-se-comunica). |

Para as sondas que um OneUptime auto-hospedado executa, `PROBE_SEND_RECENT_LOGS` é `GLOBAL_PROBE_1_SEND_RECENT_LOGS` no `config.env` com Docker Compose (`GLOBAL_PROBE_2_SEND_RECENT_LOGS` para a sonda com o nome de `GLOBAL_PROBE_2_NAME`), ou `probes.<name>.sendRecentLogs` nos valores do chart do Helm.

### Descoberta de rede

| Variável | Padrão | O que faz |
| --- | --- | --- |
| `PROBE_DISCOVERY_SCAN_TIMEOUT_IN_MS` | `5400000` (90 minutos) | Prazo de uma varredura de descoberta de rede, após o qual ela é abandonada e a varredura é relatada como falha. |
| `PROBE_DISCOVERY_PROGRESS_INTERVAL_IN_MS` | `30000` | Com que frequência uma varredura de descoberta em andamento envia os hosts encontrados até ali, para que uma varredura longa mostre o progresso e seus dispositivos possam ser importados antes do fim. Mínimo `5000`. |
| `PROBE_DISCOVERY_SCAN_CONCURRENCY` | `0` | Número fixo de endereços que uma varredura de descoberta sonda ao mesmo tempo. Deixe sem definir (ou `0`) para dimensioná-lo pelo alvo da varredura, que é o que você quer, a menos que o contêiner da sonda seja incomumente pequeno ou incomumente grande. |
| `PROBE_DISCOVERY_REVERSE_DNS_BUDGET_IN_MS` | `0` | Limite de tempo, em milissegundos, para buscar os nomes de DNS reverso (PTR) dos hosts que uma varredura encontrou. Veja abaixo. |
| `PROBE_DISCOVERY_NETBIOS_MAX_HOSTS` | `0` | Quantos hosts a consulta NetBIOS de uma varredura pode consultar. Veja abaixo. |
| `PROBE_DISCOVERY_MAX_CONCURRENT_SCANS` | `4` | Máximo de varreduras de descoberta independentes rodando ao mesmo tempo nesta sonda, de 1 a 16. Veja abaixo. |

`PROBE_DISCOVERY_REVERSE_DNS_BUDGET_IN_MS`: deixe sem definir (ou `0`) para dimensionar o limite pelo número de hosts: 60 segundos para até cerca de 860 hosts, crescendo até no máximo 10 minutos. Você pode defini-la de 1000 a 1200000. Os hosts que as consultas não alcançam a tempo ficam sem nome de DNS reverso (são listados pelo endereço IP, a menos que SNMP ou NetBIOS os nomeie), e a mensagem de status da varredura diz quantos ficaram de fora. Uma consulta que expira ou falha é repetida uma vez enquanto o limite durar, perguntando a cada um dos servidores de nomes da sonda por vez. Aumente-a para uma rede grande atrás de um servidor DNS lento.

`PROBE_DISCOVERY_NETBIOS_MAX_HOSTS`: nas varreduras com nomes NetBIOS ativados, a consulta pergunta a cada host sem nome de sistema SNMP, primeiro aos que não têm nome de DNS reverso. Deixe sem definir (ou `0`) para manter o teto embutido de 2.000; você pode defini-la de 1 a 4000. Os hosts acima do teto não são consultados, e a mensagem de status da varredura diz quantos. Aumentá-la também alonga a consulta (o limite de tempo é dimensionado por ela: cerca de 104 segundos com 4.000 hosts) e coloca mais datagramas NBSTAT na rede, que as regras de detecção de intrusão observam.

`PROBE_DISCOVERY_MAX_CONCURRENT_SCANS`: a sonda procura outra varredura pendente a cada minuto enquanto houver capacidade, para que uma varredura longa não bloqueie todas as outras. Quando todos os espaços estão ocupados, as varreduras adicionais ficam pendentes até um espaço ser liberado. Cada varredura tem a própria concorrência de hosts, então o uso de recursos cresce com as duas configurações; reduza qualquer um dos limites em contêineres pequenos. Defina como 1 para executar as varreduras uma após a outra.

Atualize o servidor do OneUptime antes de atualizar as sondas personalizadas para usar a descoberta concorrente. O servidor precisa conseguir excluir as varreduras que a sonda ainda está executando, para que editar uma varredura em andamento coloque a nova configuração na fila com segurança. Ao conectar uma sonda atualizada a um servidor mais antigo, defina `PROBE_DISCOVERY_MAX_CONCURRENT_SCANS=1` até o servidor ser atualizado.

### Captura de pacotes

| Variável | Padrão | O que faz |
| --- | --- | --- |
| `PROBE_PACKET_CAPTURE_ENABLED` | desativada | Defina como `true` para que pessoas com a permissão iniciem capturas de pacotes nesta sonda pelo painel. As capturas também precisam da rede do host e da capability `NET_RAW`. Veja [Captura de pacotes](/docs/probe/packet-capture). |
| `PROBE_PACKET_CAPTURE_MAX_DURATION_IN_SECONDS` | `1800` | A captura de pacotes mais longa que esta sonda executa, de 5 a 1800. |
| `PROBE_PACKET_CAPTURE_MAX_FILE_SIZE_IN_MB` | `25` | O maior arquivo de captura que esta sonda cria, de 1 a 25. |

### Onde a sonda escuta

Uma sonda só abre conexões de saída, a menos que você ative um listener, ou mantenha um que vem ativado por padrão:

| Listener | Configuração | Padrão | Saiba mais |
| --- | --- | --- | --- |
| Requisições recebidas e heartbeats | `PROBE_INGRESS_PORT` | Desativado | [Ingress de requisições recebidas](/docs/probe/incoming-request-ingress) |
| Traps SNMP | `PROBE_SNMP_TRAP_RECEIVER_ENABLED` | Ativado, UDP 162 | [Monitor de dispositivos de rede](/docs/monitor/network-device-monitor) |
| Syslog | `PROBE_SYSLOG_RECEIVER_ENABLED` | Ativado, UDP e TCP 5140 | [Eventos de rede](/docs/monitor/network-events) |
| NetFlow, IPFIX e sFlow | `PROBE_NETFLOW_RECEIVER_ENABLED` | Ativado, UDP 2055, 4739 e 6343 | [Tráfego de rede](/docs/monitor/network-traffic) |
| Verificações de saúde | `PORT` | Ativado, TCP 3874 | `/status/live` e `/status/ready` |

Dentro de um contêiner, uma porta só é alcançável de outras máquinas com a rede do host ou quando você a publica.

O receptor de syslog encaminha no máximo `PROBE_SYSLOG_RATE_LIMIT_PER_MINUTE` mensagens por minuto, `600` por padrão. Passado esse limite, ele ainda encaminha as mensagens de um dispositivo que enviou menos de um décimo dele, até outro tanto, e as que lê como eventos de rede, até outro tanto. Ele descarta o resto e registra quantas descartou e qual endereço enviou mais.

Enquanto não for possível alcançar o OneUptime, também quando a sonda inicia antes do OneUptime, a sonda guarda os traps SNMP, as mensagens de syslog e os registros de fluxo que chegam, e os envia assim que o OneUptime responde, os mais antigos primeiro. Ela guarda até 2.000 traps, 5.000 mensagens e 15.000 registros de fluxo, menos se forem grandes; passado esse limite, descarta os mais antigos e registra quantos. Eles ficam apenas na memória da sonda, então se perdem quando a sonda é reiniciada.

A sonda guarda também o que as suas verificações encontram nesse meio-tempo, e o envia com a hora de cada verificação. Um resultado espera até a hora da próxima verificação do seu monitor, no máximo um dia, e é deixado de lado se vier um mais recente. Esperam no máximo `PROBE_INGEST_MAX_QUEUE_SIZE` resultados, também só na memória da sonda.

`PROBE_NAME` e `PROBE_DESCRIPTION` só são lidas pelas sondas que se registram sozinhas com `REGISTER_PROBE_KEY`, como as sondas que uma instalação auto-hospedada executa para todos os projetos. Uma sonda assim define de novo o nome e a descrição a cada início, então eles são alterados nessas variáveis, e não no Admin Dashboard. Uma sonda personalizada pega o nome e a descrição do painel.

## Solução de problemas

### Diagnosticar uma sonda desconectada

Uma sonda é marcada como `Disconnected` quando suas requisições ao OneUptime deixam de ter sucesso. O log da sonda diz onde cada requisição que falhou ficou presa, então raramente você precisa adivinhar.

Assim que a sonda alcança o OneUptime de novo, você pode ler o mesmo na página dela, sem um shell no host dela. **Problemas recentes** diz de quando até quando ela não conseguiu alcançar o OneUptime, quantas requisições falharam, onde elas travaram e como foi o autoteste de conectividade dela, e lista os avisos e erros que ela registrou. **Configurações de inicialização** mostra o bloco de ambiente que ela imprimiu na inicialização. Os dois são mostrados aos Proprietários do projeto e Administradores do projeto, por 24 horas; os de uma sonda global ficam em **Integridade do OneUptime > Sondas globais** no Admin Dashboard. Enquanto a sonda não consegue alcançar o OneUptime, ela não consegue enviar nada, então leia o log dela.

:::steps
#### Ler o bloco de ambiente impresso na inicialização

Toda sonda imprime as configurações dela na inicialização, em uma linha que começa com `Settings of this probe`: a URL do OneUptime que está usando, o prazo das requisições dela, as configurações de proxy, os resolvedores de DNS que herdou, a versão dela e o sistema operacional em que roda. A página dela as mostra em **Configurações de inicialização**. Inclua-as sempre que relatar um problema.

#### Encontrar o relatório de falha

Cada requisição ao OneUptime que falha registra uma linha com `stalledAt` e o que isso significa. `stalledAt` é a fase que a requisição nunca passou:

| `stalledAt` | O que significa |
| --- | --- |
| `SocketAssignment` | Nada saiu da máquina. O pool de sockets estava saturado, ou um proxy configurado nunca concluiu seu túnel CONNECT. |
| `TcpConnect` | A máquina enviou SYN e não recebeu nada de volta: um firewall ou equipamento de segurança está descartando pacotes, ou o host está inalcançável. |
| `TlsHandshake` | O TCP conectou, o TLS nunca terminou. Geralmente um equipamento intermediário que inspeciona TLS. |
| `RequestSend` | Conectou, mas a requisição nunca foi escrita por inteiro: o outro lado parou de ler. |
| `WaitingForServerResponse` | A requisição foi entregue e o servidor não devolveu nada. **A rede da sonda está bem**: verifique o servidor do OneUptime, seu balanceador de carga e seu proxy reverso. |
| `ResponseBody` | O servidor começou a responder e travou no meio. |
| `Unknown` | A sonda não conseguiu saber onde a requisição parou. Leia em seguida o autoteste de conectividade, mais abaixo. |

#### Ler o autoteste de conectividade

Depois de três falhas consecutivas, a sonda testa o mesmo servidor uma camada por vez (DNS, depois TCP, depois TLS, depois uma ida e volta HTTP real) e registra cada etapa com seu tempo. A primeira etapa que falha é a sua resposta. Quando há um proxy configurado, a sonda testa o trecho até o proxy, porque é o único trecho que ela realmente faz. O teste roda no máximo uma vez a cada cinco minutos.

#### Ficar de olho nas requisições lentas antes que falhem

As requisições que têm sucesso mas levam mais que `PROBE_API_SLOW_REQUEST_THRESHOLD_IN_MS` são registradas com o tempo decorrido. Uma sonda que começa a registrar requisições de 20 segundos está a caminho de ultrapassar o prazo de 45 segundos.
:::

No lado do servidor do OneUptime, uma requisição de sonda respondida devagar, ou que a sonda abandonou antes de uma resposta ser enviada, também é registrada, com o id da sonda. Esses dois logs juntos dizem de que lado da conexão está o problema.

### Uma sonda está atrasada

Uma sonda fica com o status **Atrasado** quando seus monitores esperam mais de um minuto além do horário de verificação, então são verificados com menos frequência do que o configurado. O **Status** dela na tabela **Sondas personalizadas** passa a mostrar quanto ela está atrasada, por exemplo 15 minutos: quanto o monitor dela que espera há mais tempo esperou além do horário de verificação. A página dela diz o mesmo, e desde quando, em **Verificações dos monitores**. Para as sondas que um OneUptime auto-hospedado executa por conta própria, a Integridade do OneUptime no Painel do administrador também avisa, com quanto atraso e desde quando. O mesmo vale para os dispositivos de rede que ela consulta: quando eles esperam mais de um minuto além do horário de consulta, o **Status** dela também mostra **Atrasado**, e a página dela mostra **Consultas de dispositivos de rede** com quanto atraso e desde quando. Um dispositivo que espera a sua vez mantém então o status dos seus monitores em vez de ficar offline, e os proprietários da sonda são avisados uma vez: veja [Monitor de dispositivos de rede](/docs/monitor/network-device-monitor#um-dispositivo-de-cada-vez). Os administradores principais são avisados quando uma sonda global fica atrasada, e um [monitor de status de sondas](/docs/monitor/probe-status-monitor) pode gerar um alerta quando uma das suas fica.

Uma sonda também pode se atrasar porque o OneUptime não está entregando o trabalho a ela: as réplicas do App do OneUptime recusam a maioria dos pedidos de trabalho das sondas por falta de capacidade, e todas as sondas se atrasam ao mesmo tempo. A página dela diz isso, e desde quando, no lugar do que mudar na sonda. Nada precisa mudar na sonda, e ela se atualiza assim que o OneUptime voltar a distribuir o trabalho. Em um OneUptime auto-hospedado, a Integridade do OneUptime no Painel do administrador nomeia essas réplicas do App e diz o que fazer, a começar por reiniciá-las. Os administradores principais são avisados pelas [Notificações de interrupção](/docs/emails/email-providers#ser-avisado-quando-o-e-mail-ou-as-sondas-param), e cada uma dessas réplicas escreve uma linha `Probe alarm:` no log dela.

Uma sonda verifica até `PROBE_MONITORING_WORKERS` × `PROBE_MONITOR_FETCH_LIMIT` monitores ao mesmo tempo, 500 com as configurações padrão, e pede mais assim que tem espaço. Ela pede os monitores no mesmo momento de cada minuto, e quando dar conta do que está pendente invade o minuto seguinte, passa a pedir mais cedo no minuto a partir de então, para que os monitores dela continuem sendo verificados a cada minuto. Ela se atrasa quando há mais monitores pendentes do que consegue verificar, por exemplo quando muitas das verificações duram até o tempo limite. Para que ela se recupere:

- Atualize a sonda. Uma sonda mais antiga pede seus monitores só uma vez por minuto, então verifica no máximo `PROBE_MONITORING_WORKERS` × `PROBE_MONITOR_FETCH_LIMIT` monitores por minuto.
- Deixe que ela verifique mais monitores ao mesmo tempo: aumente `PROBE_MONITORING_WORKERS` e reinicie a sonda. Para as sondas que um OneUptime auto-hospedado executa, é `GLOBAL_PROBE_1_MONITORING_WORKERS` no `config.env` com Docker Compose (`GLOBAL_PROBE_2_MONITORING_WORKERS` para a sonda com o nome de `GLOBAL_PROBE_2_NAME`), ou o `monitoringWorkers` da sonda nos valores do chart do Helm.
- Dê a ela mais CPU e memória, ou execute outra cópia com o mesmo `PROBE_ID` e o mesmo `PROBE_KEY`: as cópias dividem os monitores dela.

Uma sonda consulta até `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` dispositivos de rede ao mesmo tempo, 25 com as configurações padrão, e pede mais assim que tem espaço. Ela se atrasa com eles quando há mais dispositivos pendentes do que consegue consultar, por exemplo quando muitos não respondem e as consultas deles duram até o tempo limite. Para que ela se recupere:

- Atualize a sonda. Uma sonda mais antiga pede seus dispositivos apenas uma vez por minuto, então consulta no máximo `NETWORK_DEVICE_POLL_FETCH_LIMIT` dispositivos por minuto, 250 por padrão.
- Deixe que ela consulte mais dispositivos ao mesmo tempo: aumente `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` e reinicie a sonda. Para as sondas que um OneUptime auto-hospedado executa, é `GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY` no `config.env` com Docker Compose (`GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY` para a sonda com o nome de `GLOBAL_PROBE_2_NAME`), ou o `networkDevicePollConcurrency` da sonda nos valores do chart do Helm.
- Dê a ela mais CPU e memória, ou execute outra cópia com o mesmo `PROBE_ID` e o mesmo `PROBE_KEY`: as cópias dividem os dispositivos dela.
- Mova alguns dos dispositivos dela para outra sonda.

Enquanto ela está atrasada com seus dispositivos, a página dela diz quantos consulta por minuto, quantos precisa consultar para consultar cada um com a frequência configurada, e para qual valor definir `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY`, e em quantas cópias, para acompanhar o ritmo. O aviso que os proprietários dela recebem diz o mesmo. Para as sondas que um OneUptime auto-hospedado executa por conta própria, a Integridade do OneUptime no Painel do administrador diz o que definir.

### Quando uma sonda perde o acesso à internet

Uma sonda que alcança a internet verifica se ainda alcança ao iniciar e a cada dez minutos: ela consulta google.com, facebook.com, microsoft.com, youtube.com e apple.com por HTTPS, pelas configurações de proxy dela. Quando ela alcançava um deles e agora não alcança nenhum, ela perdeu a saída (uma mudança de firewall ou de proxy, um resolvedor de DNS falhando no host dela, uma interrupção do gateway NAT), e toda verificação de um endereço público falha junto. A sonda então:

- registra uma linha dizendo isso e informa quando e por quê com as comunicações dela: a Integridade do OneUptime no Admin Dashboard a nomeia, e a página de uma sonda personalizada diz isso em **Acesso à internet**;
- segura os resultados das verificações com falha de endereços públicos até alcançar os sites de novo, como fazem as sondas do OneUptime Cloud, para que os monitores delas mantenham o status em vez de caírem todos de uma vez. Uma verificação com falha consulta os sites de novo, então a retenção começa com a primeira. As verificações de endereços privados (endereços RFC 1918, CGNAT e IPv6 unique-local, nomes de um só rótulo, nomes que terminam em `.local` ou `.internal`, e nomes que resolvem para esses endereços) continuam sendo reportadas, assim como toda execução de Testar monitor. As verificações com falha de um monitor sintético ou Custom Code também são seguradas quando todos os endereços escritos no script dele são públicos.

Defina `PROBE_HOLD_RESULTS_WHEN_OFFLINE=false` para reportar toda verificação com falha como ela é. Uma sonda que não alcançou nenhum desses sites desde que iniciou, como uma em uma rede isolada, nunca segura um resultado: ela reporta toda verificação como sempre fez.

Em uma rede mantida fora da internet, defina `PROBE_INTERNET_ACCESS_CHECK_ENABLED=false`, para que o seu firewall não veja tentativas de alcançar esses sites. A sonda não consulta nenhum deles: nem ao iniciar, nem a cada dez minutos, nem depois de uma verificação com falha. Ela também não tenta os servidores de e-mail do Google, da Microsoft e da Apple, como faz uma sonda que não consegue enviar pings quando um servidor de e-mail na internet não responde na porta 25. Ela reporta toda verificação com falha como ela é, e a página de uma sonda personalizada diz **Verificação desativada** em **Acesso à internet**.

Para as sondas que um OneUptime auto-hospedado executa, defina `GLOBAL_PROBE_1_HOLD_RESULTS_WHEN_OFFLINE=false` no `config.env` com Docker Compose (`GLOBAL_PROBE_2_HOLD_RESULTS_WHEN_OFFLINE` para a sonda com o nome de `GLOBAL_PROBE_2_NAME`) e execute `npm start`, ou defina `probes.<name>.holdResultsWhenOffline: false` nos valores do chart do Helm e execute `helm upgrade`. `GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED=false` e `probes.<name>.internetAccessCheckEnabled: false` desativam a verificação da mesma forma.

Quando mais de uma sonda verifica os mesmos monitores, o OneUptime também nomeia uma sonda que falha onde as outras passam: mais de 80% das verificações dela de pelo menos 10 monitores que outra sonda viu no ar nos últimos 10 minutos. A Integridade do OneUptime diz isso, e a página de uma sonda personalizada, em **Outras sondas**.

### Testar de dentro da sonda

Uma sonda pode alcançar endereços e encontrar nomes diferentes dos que o seu computador encontra. Estes comandos, executados no contêiner da sonda, mostram o que a sonda vê:

| Comando | O que mostra |
| --- | --- |
| `ping -c 3 <address>` | Se um endereço responde a um ping. |
| `traceroute <address>` | A rota até um endereço. |
| `oneuptime lookup <name>` | Os endereços de um nome, como as verificações da sonda os encontram. |
| `oneuptime lookup <address>` | O nome de um endereço, segundo cada servidor DNS da sonda. As varreduras de rede dão esse nome aos hosts. |
| `oneuptime in-container fetch <URL>` | O status HTTP com que uma URL responde, ou por que ela não responde. |
| `oneuptime in-container date` | O relógio da sonda. |

:::tabs
@tab Docker
```bash
docker exec oneuptime-probe oneuptime lookup fileserver.example.com
```
@tab Kubernetes
```bash
kubectl exec deploy/oneuptime-probe -- oneuptime lookup fileserver.example.com
```
:::

As sondas anteriores à 19.1 têm `nslookup` em vez de `oneuptime lookup`.

A imagem da sonda não tem shell nem outras ferramentas. Para usar as suas, inicie um contêiner que compartilhe a rede da sonda:

:::tabs
@tab Docker
```bash
docker run --rm -it --network container:oneuptime-probe alpine sh
```
@tab Kubernetes
```bash
kubectl debug -it <probe-pod> --image=alpine -- sh
```
:::

### Outros problemas

:::details A sonda para logo depois de iniciar
O log dela nomeia o que falta: `PROBE_KEY is not set`, `Neither ONEUPTIME_URL nor PROBE_INGEST_URL is set` ou `PROBE_ID is not set`. Quando os três estão definidos, mas o ID e a chave não correspondem a uma sonda, o OneUptime os recusa e a sonda para na hora, com a resposta do OneUptime no log dela: `No probe has this ID and key`. Copie de novo o ID e a chave com **Mostrar ID e chave**.

Quando o ID é de uma sonda e a chave não é a dela, a página da sonda também diz isso, abaixo do status de conexão dela: quando a sonda foi recusada pela última vez, e de qual endereço, por 24 horas.
:::

:::details A sonda iniciou enquanto o OneUptime não podia ser alcançado
Ela continua tentando e se conecta assim que o OneUptime responde: 30 segundos depois da primeira falha, depois cerca de uma vez por minuto. Cada falha é registrada com o que deu errado e quando a sonda tenta de novo, começando com `Failed to register probe`. Até ela se conectar, `/status/ready` responde que ela ainda não está registrada.
:::

:::details A sonda aparece como Desconectado depois que o host dela reiniciou
Ela foi iniciada sem uma política de reinício, então continuou parada. Inicie-a com `docker start oneuptime-probe` e depois dê a ela a política com `docker update --restart unless-stopped oneuptime-probe`, para que ela inicie sozinha depois do próximo reinício.
:::

:::details A sonda funcionava até alguém redefinir a chave dela
**Redefinir chave da Sonda**, na página da sonda, cria uma chave nova e a antiga para de funcionar na hora. Copie a chave nova com **Mostrar ID e chave**, defina-a como `PROBE_KEY` e reinicie a sonda.

Até lá, a página da sonda diz isso abaixo do status de conexão dela: quando a sonda foi recusada pela última vez, de qual endereço, e que a chave que ela envia é a que ela tinha antes da redefinição.
:::

:::details Uma sonda global auto-hospedada aparece duas vezes, e a antiga continua como Desconectado
Uma sonda global é conhecida só pela chave dela. Iniciada com uma chave nova, ela se registra como uma nova sonda global com o mesmo nome, e todo monitor continua na antiga, que fica como **Desconectado**. Isso acontece quando a chave é gerada de novo, por exemplo pelo chart do Helm sob o Argo CD ou com `helm template` sem `gitops: argocd`. O log do servidor então nomeia a nova sonda e diz o que fazer. O OneUptime nunca move os monitores sozinho: qualquer pessoa com a `REGISTER_PROBE_KEY` pode registrar uma sonda com qualquer nome, então um nome não prova nada. Os novos monitores deixam de receber uma sonda global que aparece como **Desconectado** há mais de um dia.

Para que os monitores voltem a ser verificados, faça uma destas coisas no Admin Dashboard, em **Configurações > Sondas globais**:

- Devolva à sonda a chave antiga. Escolha **Mostrar ID e chave** na linha antiga, defina essa chave como a `PROBE_KEY` da sonda (a `key` da sonda nos valores do chart do Helm, ou `GLOBAL_PROBE_1_KEY` no `config.env`), reinicie a sonda e depois exclua a linha nova.
- Ou escolha **Mover monitores** na linha antiga e escolha a nova sonda. Todo monitor da sonda antiga, em todos os projetos, passa para ela de uma vez. Um monitor que já roda nas duas mantém as duas. Depois, exclua a linha antiga.

Fixe a chave para que ela não mude de novo: com o chart do Helm, defina a `key` ou o `existingSecret` da sonda, ou `gitops: argocd` (veja [Argo CD and `helm template`](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#argo-cd-and-helm-template) do chart).
:::

:::details Um monitor diz que não consegue alcançar um endereço privado
As sondas recusam endereços privados até que você os permita. Defina `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true` na sonda e reinicie-a: veja [Acesso à rede privada](/docs/self-hosted/private-network-access).
:::

Se o problema continuar, abra uma issue no [GitHub](https://github.com/oneuptime/oneuptime) ou [fale com o suporte](https://oneuptime.com/support).

## Próximos passos

:::cards
- [Criar um monitor](/docs/monitor/create-monitor): Escolher o que verificar e quais sondas o verificam.
- [Ingress de requisições recebidas](/docs/probe/incoming-request-ingress): Deixar serviços sem acesso à internet enviarem heartbeats pela sonda.
- [Captura de pacotes](/docs/probe/packet-capture): Capturar pelo painel o tráfego que a sonda vê.
- [Acesso à rede privada](/docs/self-hosted/private-network-access): Deixar uma sonda verificar endereços privados.
:::
