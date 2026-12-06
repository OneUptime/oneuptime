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
- **Uma máquina na rede que você quer monitorar.** Ela precisa de Docker, Docker Compose ou Kubernetes, de uma rota até os serviços que a sonda vai verificar e de HTTPS de saída para `ONEUPTIME_URL`. Outbound HTTPS to the internet is optional: see [When a probe loses its internet access](#when-a-probe-loses-its-internet-access).

## Instalar uma sonda

:::steps
### Criar a sonda

Abra **Monitores → Configurações → Sondas** e clique em **Criar: Sonda**. Dê a ela um **Nome** e uma **Descrição**: ambos são obrigatórios. **Mais campos** contém o **Logotipo da sonda**, **Adicionar aos novos monitores**, que faz cada novo monitor começar com esta sonda selecionada, e os **Rótulos**.

On a self-hosted OneUptime, a master admin can create a global probe instead, which every project can use, in the Admin Dashboard under **Settings > Global Probes**. There, **Add to new monitors**, under **More fields**, starts on: new monitors start with the probe selected, except in a project that turned off **Add global probes to new monitors** on this page. To put the probe on the monitors there are already, pick **Add to Existing Monitors** in its menu, which says how many monitors that is before it adds the probe. It adds it to every monitor a probe checks, but not in those projects, and not to a monitor made for a network device, which keeps its device's probe. A monitor someone took the probe off gets it back.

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
Put the probe's key in a Secret first, so that the Deployment does not hold it:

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

Each setup starts the probe again after it crashes and after its host restarts: Docker and Docker Compose with the `unless-stopped` restart policy, which the install script sets too, and Kubernetes with its Deployment. A probe started with an older command, without `--restart`, stays stopped after a reboot: give it the policy with `docker update --restart unless-stopped oneuptime-probe`.

Each setup starts the probe from the image of the release this OneUptime runs, `oneuptime/probe:{{PROBE_IMAGE_TAG}}`, as the install script and the command on the probe's page do, so the probe runs every check OneUptime hands it. These docs name the release of the OneUptime that serves them: on a self-hosted OneUptime, open them there, or copy the command from the probe's page.

Sem a rede do host, como no Deployment do Kubernetes acima ou com Docker em uma rede bridge, as verificações da sonda saem da máquina pelo endereço do próprio host, que a sonda não consegue ver de dentro do seu contêiner. `PROBE_HOST_IP_ADDRESSES` informa esse endereço a ela, para que [Eventos de segurança](/docs/telemetry/security-events) reconheça as consultas, descobertas e verificações de monitores da sonda como trabalho dela. O Deployment do Kubernetes o define a partir de `status.hostIPs`, que contém os dois endereços de um nó dual-stack; no Kubernetes anterior à 1.29, use `status.hostIP`. Em uma rede bridge do Docker, informe você mesmo o endereço do host, por exemplo `-e PROBE_HOST_IP_ADDRESSES=192.168.1.20`.

The Kubernetes Deployment also sets `enableServiceLinks: false`. Otherwise Kubernetes gives the probe a variable for every Service in its namespace, and one called `redis`, `database` or `clickhouse` gives it a value such as `REDIS_PORT=tcp://10.96.12.7:6379` under the name of a OneUptime setting: the probe ignores it and says so in its log. With its 2Gi memory limit, the probe runs one synthetic check at a time: [Synthetic Monitor](/docs/monitor/synthetic-monitor) says what more checks at once need. Kubernetes restarts the probe when `/status/live` stops answering, and counts it ready once `/status/ready` says it has connected to OneUptime.

### Verificar se ela se conecta

Em um ou dois minutos, o **Status** da sonda na tabela **Sondas personalizadas** mostra **Conectado**. Se continuar mostrando **Desconectado**, o log da sonda diz por quê: veja [Diagnosticar uma sonda desconectada](#diagnosticar-uma-sonda-desconectada).

### Verificar um monitor a partir da sonda

Uma sonda só verifica os monitores aos quais foi adicionada. Um novo monitor escolhe suas sondas na etapa **Sondas e intervalo** de **Criar monitor**. Para um monitor que já existe, abra-o e vá em **Configuração → Sondas e intervalo**. A página tem três cartões:

- **Intervalo de monitoramento**: com que frequência cada uma das sondas do monitor o verifica. Escolha um intervalo e ele é salvo na hora. Monitores sintéticos, Custom Code e de certificado SSL são oferecidos a cada 5 minutos ou mais; um que já está num intervalo menor, ou num agendamento definido pela API, mantém esse valor e o mostra na lista.
- **Sondas**: clique em **Adicionar sonda** e escolha sua sonda personalizada. Para que uma sonda pare de verificar este monitor, desative-a com **Editar** no menu da linha, ou exclua a linha.
- **Concordância de sondas**: quantas sondas do monitor precisam ver o mesmo resultado antes que seu status mude, digitado na frase "Alterar o status deste monitor quando ... sondas concordarem". Deixe a caixa vazia para todas. Só participam as sondas ativadas e conectadas, então um número maior também significa todas. O número é salvo quando você sai da caixa ou pressiona **Enter**.

Os monitores que as sondas não verificam (Manual, Requisição recebida, E-mail recebido, Servidor, Dispositivo de rede e os monitores de telemetria) não têm a página Sondas e intervalo.
:::

> [!TIP]
> Uma sonda que deve verificar endereços privados, como `http://10.0.0.5/health`, precisa de `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true`. As sondas recusam endereços privados até que você os permita: veja [Acesso à rede privada](/docs/self-hosted/private-network-access). Se você não precisar de coleta passiva de Syslog ou fluxos nas portas do host, defina `PROBE_SYSLOG_RECEIVER_ENABLED=false` e `PROBE_NETFLOW_RECEIVER_ENABLED=false` (ou use o script `/install/probe` do seu servidor, que os desativa por padrão).

## Atualizar uma sonda

A probe runs the release of the image it was started from. To update it, start it again with the same probe ID and key from the image of the release OneUptime runs, `oneuptime/probe:{{PROBE_IMAGE_TAG}}`. The `oneuptime/probe:release` image is always the newest release, which can be newer than a self-hosted OneUptime.

A probe of a server that follows the stable channel can run `oneuptime/probe:stable`, the newest stable release, instead: see [Release channels](/docs/installation/upgrading#release-channels).

:::tabs
@tab Docker
```bash
docker pull oneuptime/probe:{{PROBE_IMAGE_TAG}}
docker rm -f oneuptime-probe
```

Depois, execute de novo o comando de [Executar a sonda](#executar-a-sonda).
@tab Docker Compose

Set the probe's `image` in `docker-compose.yml` to `oneuptime/probe:{{PROBE_IMAGE_TAG}}`, then:

```bash
docker compose pull oneuptime-probe
docker compose up -d oneuptime-probe
```
@tab Kubernetes
```bash
kubectl set image deployment/oneuptime-probe oneuptime-probe=oneuptime/probe:{{PROBE_IMAGE_TAG}}
```

Write the same image in `oneuptime-probe.yaml`, so that applying the file again keeps it.
@tab install.sh
```bash
./oneuptime-probe/update.sh
```

`update.sh` is in the probe's folder, `./oneuptime-probe` unless you set `ONEUPTIME_PROBE_DIR`. It asks OneUptime which release it runs, starts the probe from that release's image and writes the release into the probe's `.env`. When OneUptime cannot be reached, it changes nothing and says so. For a probe installed before the install script wrote `update.sh`, run `install.sh` again with the same ID and key.

To keep the probe on OneUptime's release with nobody running `update.sh`, set `ONEUPTIME_PROBE_DAILY_UPDATE=true` when you run `install.sh`: it adds `update.sh` to the crontab of the user who runs it, once a day.
:::

A página da sonda mostra a versão que ela executa, em **Status da sonda**. Uma sonda anterior à 17.1.0 não consegue gerar os códigos de um [segredo de código de uso único](/docs/monitor/monitor-secrets#entrar-com-um-código-de-uso-único): a página dela diz isso, assim como o formulário de um monitor que ela verifica. O mesmo vale para uma sonda antiga demais para enviar o corpo da requisição de um monitor de API que seja um array JSON, um único valor ou texto.

A probe on a later release than OneUptime, such as one started from `oneuptime/probe:release` before a self-hosted OneUptime was upgraded to it, says so on its page too, with the image of OneUptime's release to start it from.

Quando uma sonda fica uma versão principal ou mais atrás do OneUptime, seus proprietários são avisados uma vez, com o que falta a ela e um link para esta seção; uma sonda sem proprietários avisa os Proprietários do projeto. Eles só são avisados de novo quando ela fica atrás de uma versão principal posterior, ou quando volta a ficar atrás depois de ser atualizada. Cada pessoa escolhe como fica sabendo com **Sonda uma versão principal atrás**, em **Configurações do usuário → Configurações de notificação**: de início, por e-mail. Uma sonda atrás apenas em versões secundárias mostra isso na sua página, e ninguém é avisado.

## O que uma sonda envia quando se comunica

Every request the probe sends carries its ID and key, the release it runs and what it can do, and once a minute it checks in with the addresses it knows itself by and what went wrong on it since its last check-in. Nothing else about your network is sent, beyond the results of its checks and what its warnings and errors say.

| Campo | Enviado | O que o OneUptime faz com ele |
| --- | --- | --- |
| `probeVersion` | Em cada solicitação | Guarda a versão que a sonda executa. A página dela e **Sondas personalizadas** mostram quando ela é mais antiga que o OneUptime, e seus proprietários são avisados uma vez quando ela fica uma versão principal atrás. |
| `probeCapabilities` | Em cada solicitação | Entrega à sonda só o trabalho que ela sabe fazer. Uma verificação que precisa de uma sonda mais nova falha, com uma frase dizendo para atualizá-la. |
| `probeInterfaceAddresses` | Uma vez por minuto | Guarda os endereços das interfaces de rede da sonda, e os que `PROBE_HOST_IP_ADDRESSES` informa a ela. [Eventos de segurança](/docs/telemetry/security-events) reconhece por eles as consultas, descobertas e verificações de monitores da própria sonda nos seus fluxos de rede, e a lista de bloqueio nunca os bloqueia. Endereços de loopback, link-local e multicast ficam de fora. |
| `recentProblems` | With a check-in, when there is something new | Keeps for 24 hours, in Valkey only, the warnings and errors the probe logged (the last 50 at most), each time it could not reach OneUptime, and the settings it printed at startup, sent once and then every hour. Keys and passwords are hidden, as in its log. Its page shows them under **Recent Problems** and **Startup Settings** to Project Owners and Project Admins. Not sent when the probe was started with `PROBE_SEND_RECENT_LOGS=false`. |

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
- **As verificações HTTP dos monitores**: monitores Website, API, Página de status externa, Custom Code, de certificado SSL, sintéticos e de domínio. Os monitores de certificado SSL e sintéticos usam `HTTPS_PROXY_URL`, ou `HTTP_PROXY_URL` quando só essa está definida.
- **Não as outras verificações.** Ping, Port, DNS, SNMP e as demais verificações que não são HTTP se conectam diretamente.

A `NO_PROXY` entry is a host name (`api.internal`), a domain with a leading dot or `*.` for every name under it (`.internal.example.com`), either of them with a `:port`, an address (`10.0.0.5`, `fd00::5`), an address range (`10.0.0.0/8`, `fd00::/8`), or `*` for everything. A range matches a monitor whose URL holds an address in it, not a host name that resolves into it: list such names too. Every monitor reads the list the same way, and the probe logs a warning at startup for each entry it cannot read, which it ignores. The lowercase names `http_proxy`, `https_proxy` and `no_proxy`, and `HTTP_PROXY` and `HTTPS_PROXY`, work too.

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
| `Cannot assign requested address` | O IPv6 está desativado no namespace de rede da sonda. Verifique `net.ipv6.conf.all.disable_ipv6` e `net.ipv6.conf.lo.disable_ipv6`: `cat /proc/sys/net/ipv6/conf/all/disable_ipv6` dentro da sonda imprime `1` quando está desativado. Com a rede do host, essas são as configurações do host. |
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

- **Quais hosts são consultados:** hosts descobertos que não têm nem nome de sistema SNMP nem nome de DNS reverso (PTR), e só em endereços privados (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`) ou de NAT de nível de operadora (`100.64.0.0/10`). Endereços públicos nunca são consultados, e um host cuja consulta de DNS reverso a partir da sonda retornou um nome nunca recebe uma consulta. Um host cuja consulta falhou, expirou ou foi pulada quando o orçamento de tempo das consultas acabou ainda pode ser consultado, mesmo que tenha um registro PTR.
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
| `PROBE_MONITOR_CHECK_TIMEOUT_IN_MS` | `900000` | Prazo para verificar um monitor, após o qual a verificação é abandonada e repetida no próximo ciclo. O padrão aumenta quando o tempo limite dos scripts sintéticos é elevado, para que um script nunca seja interrompido. |
| `PROBE_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS` | `60000` | Tempo limite dos scripts de monitores sintéticos, em milissegundos. |
| `PROBE_SYNTHETIC_MONITOR_CHROMIUM_SANDBOX_ENABLED` | `false` | Defina como `true` para executar o Chromium, nos monitores sintéticos, dentro do seu próprio sandbox. Ative-a só quando o contêiner da sonda rodar com um perfil seccomp que permita o sandbox, como o do Playwright: sem um, o Chromium não consegue iniciar. Enquanto estiver desativada, a sonda registra um aviso ao iniciar. |
| `PROBE_SYNTHETIC_MONITOR_MAX_QUEUE_SIZE` | `16` | Número máximo de execuções de monitores sintéticos aguardando uma vaga de navegador nesta sonda antes de parar de buscar mais, mínimo 1. O padrão é quatro vezes a concorrência sintética da sonda (no mínimo 4). |
| `PROBE_CUSTOM_CODE_MONITOR_SCRIPT_TIMEOUT_IN_MS` | `60000` | Tempo limite dos scripts de monitores Custom Code, em milissegundos. |
| `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS` | `false` | Defina como `true` para que os monitores Website, API, Página de status externa e Custom Code desta sonda possam alcançar endereços privados. Veja [Acesso à rede privada](/docs/self-hosted/private-network-access). |
| `PROBE_CERTIFICATE_REVOCATION_CHECK_ENABLED` | `true` | Os monitores Certificado SSL, Website e API desta sonda perguntam ao emissor de um certificado se ele revogou o certificado, como os navegadores fazem. Defina como `false` para parar de perguntar, por exemplo em uma sonda sem acesso à internet. Um emissor que a sonda não consegue alcançar nunca é tomado como uma revogação: a sonda espera alguns segundos por cada respondedor que não consegue alcançar, mais ou menos uma vez a cada 5 minutos. Veja [Monitor de certificado SSL](/docs/monitor/ssl-certificate-monitor). |
| `PROBE_CRL_CACHE_MAX_MB` | `64` | Memória, em megabytes, em que esta sonda guarda as listas de revogação de certificados (CRL), mínimo 1. Cada CRL é guardada até a próxima atualização do seu emissor, no máximo uma hora, e depois só é baixada de novo se tiver mudado. Se as CRL que seus monitores usam não couberem, a sonda baixa algumas delas antes da hora e registra um aviso no máximo uma vez por hora. |
| `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` | `25` | Quantos dispositivos de rede a sonda consulta ao mesmo tempo. Aumente-a para uma sonda que consulta muitos dispositivos. |
| `PROBE_MAX_CONCURRENT_TRACEROUTES` | `8` | Número máximo de traceroutes que a sonda executa ao mesmo tempo após verificações falhas de monitores de rede, de 1 a 64. |
| `PROBE_HOLD_RESULTS_WHEN_OFFLINE` | `true` | Set to `false` to report every failed check of a public address while the probe has lost the internet access it had, instead of holding its result until the probe is back. See [When a probe loses its internet access](#when-a-probe-loses-its-internet-access). |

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
| `PROBE_INGEST_MAX_QUEUE_SIZE` | `2000` | Número máximo de resultados não enviados mantidos em memória na sonda enquanto o OneUptime está ocupado, de 1 a 50000. |
| `PROBE_NETWORK_DEVICE_INGEST_BATCH_SIZE` | `25` | Número máximo de resultados de sondagem de dispositivos de rede agrupados pela sonda em uma solicitação em lote para o OneUptime, de 1 a 100. |
| `PROBE_NETWORK_DEVICE_INGEST_FLUSH_INTERVAL_MS` | `500` | Espera máxima em milissegundos antes de a sonda enviar um lote parcial de resultados de dispositivos de rede, de 0 a 10000. |
| `PROBE_NETWORK_DEVICE_INGEST_MAX_QUEUE_SIZE` | `1000` | Número máximo de resultados de dispositivos de rede não enviados mantidos em memória na sonda enquanto o OneUptime está ocupado, de 1 a 20000. |
| `PROBE_SEND_RECENT_LOGS` | `true` | Set to `false` to send none of the warnings and errors the probe logs, the times it could not reach OneUptime, or its startup settings with its check-ins: they stay in its own log. See [What a probe sends when it checks in](#o-que-uma-sonda-envia-quando-se-comunica). |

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

O receptor de syslog encaminha no máximo `PROBE_SYSLOG_RATE_LIMIT_PER_MINUTE` mensagens por minuto, `600` por padrão. Passado esse limite, ele ainda encaminha as mensagens que lê como eventos de rede, até outro tanto, descarta o resto e registra quantas descartou.

`PROBE_NAME` e `PROBE_DESCRIPTION` só são lidas pelas sondas que se registram sozinhas com `REGISTER_PROBE_KEY`, como as sondas que uma instalação auto-hospedada executa para todos os projetos. Uma sonda personalizada pega o nome e a descrição do painel.

## Solução de problemas

### Diagnosticar uma sonda desconectada

Uma sonda é marcada como `Disconnected` quando suas requisições ao OneUptime deixam de ter sucesso. O log da sonda diz onde cada requisição que falhou ficou presa, então raramente você precisa adivinhar.

Once the probe reaches OneUptime again, you can read the same on its page, without a shell on its host. **Recent Problems** says from when to when it could not reach OneUptime, how many requests failed, where they stalled and how its connectivity self-test went, and lists the warnings and errors it logged. **Startup Settings** shows the environment block it printed at startup. Both are shown to Project Owners and Project Admins, for 24 hours; a global probe's are under **OneUptime Health > Global Probes** in the Admin Dashboard. While the probe cannot reach OneUptime it can send nothing, so read its log.

:::steps
#### Ler o bloco de ambiente impresso na inicialização

Every probe prints one JSON block at boot with the OneUptime URL it is using, its request deadline, its proxy settings, the DNS resolvers it inherited, the Node/OS version, and whether TLS verification has been disabled. Its page shows it under **Startup Settings**. Include this block whenever you report a problem.

#### Encontrar o relatório de falha

Cada requisição ao OneUptime que falha registra um bloco com `stalledAt` e `whatThisMeans`. `stalledAt` é a fase que a requisição nunca passou:

| `stalledAt` | O que significa |
| --- | --- |
| `SocketAssignment` | Nada saiu da máquina. O pool de sockets estava saturado, ou um proxy configurado nunca concluiu seu túnel CONNECT. |
| `TcpConnect` | A máquina enviou SYN e não recebeu nada de volta: um firewall ou equipamento de segurança está descartando pacotes, ou o host está inalcançável. |
| `TlsHandshake` | O TCP conectou, o TLS nunca terminou. Geralmente um equipamento intermediário que inspeciona TLS. |
| `RequestSend` | Conectou, mas a requisição nunca foi escrita por inteiro: o outro lado parou de ler. |
| `WaitingForServerResponse` | A requisição foi entregue e o servidor não devolveu nada. **A rede da sonda está bem**: verifique o servidor do OneUptime, seu balanceador de carga e seu proxy reverso. |
| `ResponseBody` | O servidor começou a responder e travou no meio. |
| `Unknown` | A sonda não conseguiu saber onde a requisição parou. Leia em seguida o autoteste de conectividade, mais abaixo. |

O mesmo bloco também informa `deadlineOverrunInMs`. Se um prazo de 45000ms levou muito mais que 45000ms de tempo real, o próprio processo da sonda estava bloqueado: verifique `probeProcess.eventLoopMaxDriftInMs` no bloco antes de investigar a rede.

#### Ler o autoteste de conectividade

Depois de três falhas consecutivas, a sonda testa o mesmo servidor uma camada por vez (DNS, depois TCP, depois TLS, depois uma ida e volta HTTP real) e registra cada etapa com seu tempo. A primeira etapa que falha é a sua resposta. Quando há um proxy configurado, a sonda testa o trecho até o proxy, porque é o único trecho que ela realmente faz. O teste roda no máximo uma vez a cada cinco minutos.

#### Ficar de olho nas requisições lentas antes que falhem

As requisições que têm sucesso mas levam mais que `PROBE_API_SLOW_REQUEST_THRESHOLD_IN_MS` são registradas com o tempo decorrido. Uma sonda que começa a registrar requisições de 20 segundos está a caminho de ultrapassar o prazo de 45 segundos.
:::

No lado do servidor do OneUptime, uma requisição de sonda respondida devagar, ou que a sonda abandonou antes de uma resposta ser enviada, também é registrada, com o id da sonda. Esses dois logs juntos dizem de que lado da conexão está o problema.

### Uma sonda está atrasada

Uma sonda fica com o status **Atrasado** quando seus monitores esperam mais de um minuto além do horário de verificação, então são verificados com menos frequência do que o configurado. O **Status** dela na tabela **Sondas personalizadas** passa a mostrar quanto ela está atrasada, por exemplo 15 minutos: quanto o monitor dela que espera há mais tempo esperou além do horário de verificação. A página dela diz o mesmo, e desde quando, em **Verificações dos monitores**. Para as sondas que um OneUptime auto-hospedado executa por conta própria, a Integridade do OneUptime no Painel do administrador também avisa, com quanto atraso e desde quando. O mesmo vale para os dispositivos de rede que ela consulta: quando eles esperam mais de um minuto além do horário de consulta, o **Status** dela também mostra **Atrasado**, e a página dela mostra **Consultas de dispositivos de rede** com quanto atraso e desde quando. Um dispositivo que espera a sua vez mantém então o status dos seus monitores em vez de ficar offline, e os proprietários da sonda são avisados uma vez: veja [Monitor de dispositivos de rede](/docs/monitor/network-device-monitor#um-dispositivo-de-cada-vez). Os administradores principais são avisados quando uma sonda global fica atrasada, e um [monitor de status de sondas](/docs/monitor/probe-status-monitor) pode gerar um alerta quando uma das suas fica.

Uma sonda também pode se atrasar porque o OneUptime não está entregando o trabalho a ela: as réplicas do App do OneUptime recusam a maioria dos pedidos de trabalho das sondas por falta de capacidade, e todas as sondas se atrasam ao mesmo tempo. A página dela diz isso, e desde quando, no lugar do que mudar na sonda. Nada precisa mudar na sonda, e ela se atualiza assim que o OneUptime voltar a distribuir o trabalho. Em um OneUptime auto-hospedado, a Integridade do OneUptime no Painel do administrador nomeia essas réplicas do App e diz o que fazer, a começar por reiniciá-las. Os administradores principais são avisados pelas [Notificações de interrupção](/docs/emails/email-providers#ser-avisado-quando-o-e-mail-ou-as-sondas-param), e cada uma dessas réplicas escreve uma linha `Probe alarm:` no log dela.

Uma sonda verifica até `PROBE_MONITORING_WORKERS` × `PROBE_MONITOR_FETCH_LIMIT` monitores ao mesmo tempo, 10 com as configurações padrão, e pede mais assim que tem espaço. Ela pede os monitores no mesmo momento de cada minuto, e quando dar conta do que está pendente invade o minuto seguinte, passa a pedir mais cedo no minuto a partir de então, para que os monitores dela continuem sendo verificados a cada minuto. Ela se atrasa quando há mais monitores pendentes do que consegue verificar, por exemplo quando muitas das verificações duram até o tempo limite. Para que ela se recupere:

- Atualize a sonda. Uma sonda mais antiga pede seus monitores só uma vez por minuto, então verifica no máximo `PROBE_MONITORING_WORKERS` × `PROBE_MONITOR_FETCH_LIMIT` monitores por minuto.
- Deixe que ela verifique mais monitores ao mesmo tempo: aumente `PROBE_MONITORING_WORKERS` e reinicie a sonda. Para as sondas que um OneUptime auto-hospedado executa, é `GLOBAL_PROBE_1_MONITORING_WORKERS` no `config.env` com Docker Compose (`GLOBAL_PROBE_2_MONITORING_WORKERS` para a sonda com o nome de `GLOBAL_PROBE_2_NAME`), ou o `monitoringWorkers` da sonda nos valores do chart do Helm.
- Dê a ela mais CPU e memória, ou execute outra cópia com o mesmo `PROBE_ID` e o mesmo `PROBE_KEY`: as cópias dividem os monitores dela.

Uma sonda consulta até `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` dispositivos de rede ao mesmo tempo, 25 com as configurações padrão, e pede mais assim que tem espaço. Ela se atrasa com eles quando há mais dispositivos pendentes do que consegue consultar, por exemplo quando muitos não respondem e as consultas deles duram até o tempo limite. Para que ela se recupere:

- Atualize a sonda. Uma sonda mais antiga pede seus dispositivos apenas uma vez por minuto, então consulta no máximo `NETWORK_DEVICE_POLL_FETCH_LIMIT` dispositivos por minuto, 250 por padrão.
- Deixe que ela consulte mais dispositivos ao mesmo tempo: aumente `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` e reinicie a sonda. Para as sondas que um OneUptime auto-hospedado executa, é `GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY` no `config.env` com Docker Compose (`GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY` para a sonda com o nome de `GLOBAL_PROBE_2_NAME`), ou o `networkDevicePollConcurrency` da sonda nos valores do chart do Helm.
- Dê a ela mais CPU e memória, ou execute outra cópia com o mesmo `PROBE_ID` e o mesmo `PROBE_KEY`: as cópias dividem os dispositivos dela.
- Mova alguns dos dispositivos dela para outra sonda.

Enquanto ela está atrasada com seus dispositivos, a página dela diz quantos consulta por minuto, quantos precisa consultar para consultar cada um com a frequência configurada, e para qual valor definir `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY`, e em quantas cópias, para acompanhar o ritmo. O aviso que os proprietários dela recebem diz o mesmo. Para as sondas que um OneUptime auto-hospedado executa por conta própria, a Integridade do OneUptime no Painel do administrador diz o que definir.

### When a probe loses its internet access

A probe that reaches the internet checks that it still does when it starts and every ten minutes: it asks google.com, facebook.com, microsoft.com, youtube.com and apple.com over HTTPS, through its proxy settings. When it reached one of them and now reaches none, it has lost its way out (a firewall or proxy change, a DNS resolver failing on its host, a NAT gateway outage), and every check of a public address fails with it. The probe then:

- logs one line saying so, and reports when and why with its check-ins: OneUptime Health in the Admin Dashboard names it, and a custom probe's page says so under **Internet Access**;
- holds the results of its failed checks of public addresses until it reaches the sites again, as OneUptime Cloud's probes do, so their monitors keep their status instead of all going down at once. A failed check asks the sites again, so holding starts with the first one. Checks of private addresses (RFC 1918, CGNAT and IPv6 unique-local addresses, single-label names, names ending in `.local` or `.internal`, and names that resolve to such addresses) are still reported, and so is every Test Monitor run.

Set `PROBE_HOLD_RESULTS_WHEN_OFFLINE=false` to report every failed check as it is. A probe that has not reached any of these sites since it started, such as one in an air-gapped network, never holds a result: it reports every check as it always did.

When more than one probe checks the same monitors, OneUptime also names a probe that fails what the others pass: more than 80% of its checks of at least 10 monitors that another probe saw up in the last 10 minutes. OneUptime Health says so, and a custom probe's page under **Other Probes**.

### Outros problemas

:::details A sonda para logo depois de iniciar
Its log names what is missing: `PROBE_KEY is not set`, `Neither ONEUPTIME_URL nor PROBE_INGEST_URL is set`, or `PROBE_ID is not set`. When all three are set but the ID and key do not match a probe, OneUptime refuses them and the probe stops at once, with OneUptime's answer in its log: `No probe has this ID and key`. Copy the ID and key again with **Show ID and Key**.

When the ID is a probe's and the key is not its key, the probe's page says so too, under its connection status: when the probe was last refused, and from which address, for 24 hours.
:::

:::details The probe started while OneUptime could not be reached
It keeps trying, and connects as soon as OneUptime answers: 30 seconds after the first failure, then twice as long after each one, up to every 5 minutes. Each failure is logged with what went wrong and when the probe tries again, starting `Failed to register probe`. Until it connects, `/status/ready` answers that it is not registered yet.
:::

:::details The probe is Disconnected after its host restarted
It was started without a restart policy, so it stayed stopped. Start it with `docker start oneuptime-probe`, then give it the policy with `docker update --restart unless-stopped oneuptime-probe`, so that it starts by itself after the next restart.
:::

:::details A sonda funcionava até alguém redefinir a chave dela
**Redefinir chave da Sonda**, na página da sonda, cria uma chave nova e a antiga para de funcionar na hora. Copie a chave nova com **Mostrar ID e chave**, defina-a como `PROBE_KEY` e reinicie a sonda.

Until then, the probe's page says so under its connection status: when the probe was last refused, from which address, and that the key it sends is the one it had before the reset.
:::

:::details A self-hosted global probe shows twice, and the old one stays Disconnected
A global probe is known by its key alone. Started with a new key, it registers as a new global probe of the same name, and every monitor stays on the old one, which stays **Disconnected**. This happens when the key is generated again, for example by the Helm chart under Argo CD or `helm template` without `gitops: argocd`. The server's log then names the new probe and says what to do. OneUptime never moves the monitors on its own: anyone with `REGISTER_PROBE_KEY` can register a probe of any name, so a name proves nothing. New monitors are no longer given a global probe that has been **Disconnected** for more than a day.

To get the monitors checked again, do one of these in the Admin Dashboard, under **Settings > Global Probes**:

- Give the probe its old key back. Pick **Show ID and Key** on the old row, set that key as the probe's `PROBE_KEY` (the probe's `key` in the Helm chart's values, or `GLOBAL_PROBE_1_KEY` in `config.env`), restart the probe, then delete the new row.
- Or pick **Move Monitors** on the old row and choose the new probe. Every monitor of the old probe, in every project, moves to it in one step. A monitor that already runs on both keeps both. Then delete the old row.

Pin the key so it does not change again: with the Helm chart, set the probe's `key` or `existingSecret`, or `gitops: argocd` (see the chart's [Argo CD and `helm template`](https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Public/oneuptime/docs/configuration.md#argo-cd-and-helm-template)).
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
