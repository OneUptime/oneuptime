# Monitor de ping

Um monitor de ping verifica se um host responde ao ping (requisições de eco ICMP) e mede o tempo de ida e volta, a perda de pacotes e o jitter. Use-o para servidores, roteadores, firewalls e outros dispositivos que você alcança por nome de host ou endereço IP.

:::cards
- [Criar o monitor](#criar-um-monitor-de-ping): Seis etapas no painel.
- [Opções de configuração](#opções-de-configuração): O host, o tempo limite e as novas tentativas.
- [Critérios de monitoramento](#critérios-de-monitoramento): Alcançabilidade, latência, perda de pacotes e jitter.
- [Solução de problemas](#solução-de-problemas): Quando o host está no ar mas o monitor diz que está offline.
:::

## Como funciona

A cada verificação, uma sonda envia cinco requisições de eco ao host, com um quinto de segundo entre elas. Se pelo menos uma resposta voltar, o host está online, e a sonda registra o tempo médio de ida e volta como tempo de resposta, junto com a perda de pacotes, o jitter e as respostas mais rápida e mais lenta. Se nenhuma resposta voltar, a sonda tenta de novo, até o número de novas tentativas que você permitir. Depois, o OneUptime passa o resultado pelos critérios do monitor.

```mermaid title="Uma verificação de um host"
flowchart TB
    send["Enviar 5 requisições de eco"] --> reply{"Alguma resposta?"}
    reply -->|"Sim"| measure["Registrar o tempo de ida e volta,<br/>a perda de pacotes e o jitter"]
    reply -->|"Não, ainda há tentativas"| send
    reply -->|"Não, sem tentativas"| trace["Rastrear o caminho de rede"]
    measure --> criteria["Verificar os critérios"]
    trace --> criteria
```

Quando uma verificação falha, a sonda também rastreia a rota até o host e procura o nome dele, e anexa o que encontrou ao resultado como **Caminho de rede no momento da falha**, para você ver onde a rota se interrompeu.

> [!NOTE]
> Alguns provedores de hospedagem bloqueiam ICMP nas máquinas em que uma sonda roda. Uma sonda que não consegue enviar pings de forma alguma se conecta à porta TCP `80` do host. Um host que aceita ou recusa a conexão está online, e um que deixa de responder ali está offline. A perda de pacotes e o jitter não são medidos nesse caso.

Uma sonda que perdeu a própria conexão de rede não informa nenhum resultado, então não pode marcar o seu host como offline.

## Antes de começar

- **Uma função que possa criar monitores**: Proprietário do projeto, Administrador do projeto, Membro do projeto, Administrador de monitores ou Membro de monitores, ou uma função personalizada com a permissão Create Monitor.
- **Uma sonda que alcance o host**, com ICMP permitido no caminho. As sondas padrão do seu projeto são escolhidas para cada monitor novo. Se um firewall protege o host, libere as requisições de eco ICMP dos [endereços IP das sondas do OneUptime Cloud](/docs/configuration/ip-addresses). Um host em uma rede privada precisa de uma [sonda personalizada](/docs/probe/custom-probe) dentro dessa rede.

## Criar um monitor de ping

:::steps
### Começar um monitor novo

Acesse **Monitores** e clique em **Criar monitor**. Em **Tipo de monitor**, escolha **Ping**.

### Informar o host

Em **Nome do host ou endereço IP**, informe o nome de host ou o endereço IPv4 ou IPv6 a pingar, como `example.com` ou `192.168.1.1`. Informe só o host, sem `http://` nem porta.

### Dar um nome a ele

O **Nome** é preenchido com o que você informou, como `example.com`. Mantenha-o ou informe um seu, como `Core router`, e clique em **Próximo**.

### Testá-lo

Clique em **Testar monitor**: o teste começa em uma sonda que verifica o monitor. Se quiser, escolha outra em **Selecionar Sonda** e depois clique em **Executar teste**. **Resultado do Teste do Monitor** mostra os tempos de ida e volta e a perda de pacotes que a sonda viu. Ele também diz qual critério a resposta atende e o que viria a seguir: o status, o incidente ou alerta, e quem é avisado.

### Revisar os critérios

**Critérios** começa com os [critérios padrão](#critérios-padrão): offline quando o host não responde, online quando responde. Altere-os se precisar e clique em **Próximo**.

### Escolher as sondas e criar

Mantenha ou altere as **Sondas** e o **Intervalo de monitoramento** (começa em **A cada 5 minutos**) e clique em **Criar monitor**. A página do monitor abre.
:::

## Opções de configuração

| Campo | Padrão | O que informar |
| --- | --- | --- |
| **Nome do host ou endereço IP** | Nenhum | O host a pingar, como `example.com`, `192.168.1.1` ou `2001:db8::1`. Um nome de host é resolvido a cada verificação, então o monitor acompanha as mudanças de DNS. |
| **Tempo Limite da Requisição (segundos)** (em **Mais campos**) | `5` | Quanto esperar por uma resposta a cada tentativa, depois da sua última requisição de eco. O máximo é 60 segundos. |
| **Tentativas em caso de falha** (em **Mais campos**) | Padrão da sonda, geralmente `3` | Quantas vezes repetir uma tentativa que falhou. O máximo é 3. |

**Tentativas em caso de falha** conta as novas tentativas _depois_ da primeira, então `0` executa a verificação uma vez e `2` até três vezes. Em branco, usa o padrão da sonda: 3, a menos que `PROBE_MONITOR_RETRY_LIMIT` da sonda diga outra coisa. Toda falha é repetida, tempos limite incluídos, com uma pausa de um segundo entre as tentativas. Uma verificação bem-sucedida cujas respostas demoraram mais de 10 segundos também é verificada de novo.

Para vigiar um endereço IP fixo e nunca um nome de host, você pode usar um [monitor de IP](/docs/monitor/ip-monitor). Ele executa a mesma verificação.

## Critérios de monitoramento

Os critérios decidem quando o host conta como online, degradado ou offline, e se isso declara um incidente ou cria um alerta. Cada critério verifica um ou mais filtros:

| Filtro | Condições | O que verifica |
| --- | --- | --- |
| **Online** | **Verdadeiro**, **Falso** | Se pelo menos uma requisição de eco recebeu resposta. |
| **Tempo de resposta (em ms)** | **Maior que**, **Menor que**, **Maior ou igual a**, **Menor ou igual a** | O tempo médio de ida e volta das respostas. |
| **Perda de pacotes (em %)** | **Maior que**, **Menor que**, **Maior ou igual a**, **Menor ou igual a** | A parcela das cinco requisições de eco que ficaram sem resposta. |
| **Jitter (em ms)** | **Maior que**, **Menor que**, **Maior ou igual a**, **Menor ou igual a** | O desvio padrão dos tempos de ida e volta entre os pacotes enviados em uma verificação. |
| **Tempo limite da requisição esgotado** | **Verdadeiro**, **Falso** | Se o ping excedeu o tempo limite em todas as tentativas. Isso inclui um host informado como inacessível, mas não um ping que a sonda não conseguiu enviar. |

Com dois ou mais filtros, **Condição de correspondência** decide se **Todos** precisam corresponder ou se basta **Qualquer** um. As **Ações** de um critério decidem o que ele faz: mudar o status do monitor, criar um alerta, declarar um incidente, ou várias dessas coisas.

### Critérios padrão

Um monitor de ping novo começa com dois critérios:

- **Offline** — o host não responde a nenhuma das requisições de eco, ou não pode ser alcançado de forma alguma, depois de todas as novas tentativas. O monitor é marcado como **Offline** e um incidente chamado "_nome do monitor_ está offline" é criado. O incidente se resolve sozinho quando o host volta a responder.
- **No ar** — o host responde. O monitor é marcado como **Operacional**.

Os critérios são verificados de cima para baixo, e o primeiro que corresponde decide o que acontece. Quando nenhum corresponde, o monitor mostra o status padrão: **Operacional**, a menos que você escolha outro em **Mais campos**, abaixo dos critérios.

Um host que não responde a nenhuma das requisições de eco tem uma perda de pacotes de 100%, então um critério sobre **Perda de pacotes (em %)** também corresponde. Coloque-o abaixo do critério sobre **Online**, para que o host seja marcado como offline e não apenas como degradado. Se ele estiver acima, o OneUptime ainda assim verifica primeiro o critério sobre **Online** quando nenhuma resposta volta.

### Avaliar durante um período de tempo

**Avaliar este critério durante um período de tempo** é uma caixa de seleção abaixo de um filtro, oferecida para **Online**, **Tempo de resposta (em ms)**, **Perda de pacotes (em %)**, **Jitter (em ms)** e **Tempo limite da requisição esgotado**. Ative-a para avaliar uma janela de verificações anteriores em vez da última: escolha uma agregação em **Avaliar** e uma janela, de 2 minutos a 24 horas, em **No último período de**.

| Agregação | Corresponde quando |
| --- | --- |
| **Média**, **Soma**, **Valor máximo**, **Valor mínimo**, **Percentil** | Esse valor, na janela, atende à condição, como o tempo de resposta p95. Somente filtros numéricos. |
| **Todos os valores** | Cada verificação na janela atende à condição. |
| **Qualquer valor** | Pelo menos uma verificação na janela atende à condição. |
| **Contagem**, **Porcentagem**, **Mudanças de status** | Quantas verificações atenderam à condição, a proporção delas ou quantas vezes passaram de atendê-la para não atendê-la é comparado com o número definido abaixo. |
| **Verificação anterior** | Esta verificação, comparada com a verificação anterior da sonda conforme definido em **Variação em relação à verificação anterior**: um tempo de resposta mais de 50% acima dela, por exemplo. Um filtro verdadeiro ou falso corresponde na verificação que começou a atender à condição. |

A opção **Todos os valores** só corresponde quando a janela está realmente coberta por dados. Um monitor recém-criado, ou um cujas verificações deixaram de ser registradas, não tem histórico suficiente para dizer algo sobre os últimos N minutos, então o critério espera em vez de corresponder com a única leitura que tem. **Qualquer valor** é a configuração para "me avise no momento em que uma única verificação ultrapassar o limite" e continua disparando imediatamente.

**Tempo limite da requisição esgotado** não é um número que o OneUptime registre, por isso ele registra se o filtro correspondeu em cada verificação e avalia a janela a partir desse registro com **Todos os valores** ou **Qualquer valor**. Também pode contá-lo com **Contagem**, **Porcentagem** ou **Mudanças de status**. Com **Verificação anterior**, o filtro corresponde na verificação em que começou a corresponder.

Escolha uma janela mais longa que o intervalo de monitoramento, para que ela contenha várias verificações: um monitor verificado a cada 5 minutos tem uma única verificação em qualquer janela de 5 minutos.

**Se não houver dados** decide o que acontece enquanto a janela não consegue sustentar o critério:

| Opção | O que acontece | Use para |
| --- | --- | --- |
| **Ignore** (padrão) | O critério não corresponde. | Alertas de limite comuns. |
| **Gatilho** | A falta de dados conta como o problema. | Verificações em que o silêncio é em si uma falha. |
| **Treat As Zero** | A janela é comparada como um único zero. | Contadores em que nenhum evento significa realmente zero. |

### Exemplos de critérios

| Objetivo | Filtro | Condição | Valor |
| --- | --- | --- | --- |
| Offline quando o host está inacessível | **Online** | **Falso** | — |
| Alertar quando a latência está alta | **Tempo de resposta (em ms)** | **Maior que** | `200` |
| Marcar o host como degradado em um enlace com perdas | **Perda de pacotes (em %)** | **Maior que** | `20` |
| Alertar sobre uma conexão instável | **Jitter (em ms)** | **Maior que** | `30` |

Para alertar só quando a latência continua alta, ative **Avaliar este critério durante um período de tempo** no filtro de tempo de resposta e escolha **Todos os valores** durante **5** minutos.

## Solução de problemas

:::details O host está no ar, mas o monitor diz que está offline
O host, ou um firewall na frente dele, não responde às requisições de eco ICMP da sonda. Muitos servidores e redes de nuvem descartam o ping por padrão. Libere as requisições de eco ICMP das sondas, ou vigie um serviço do host com um [monitor de porta](/docs/monitor/port-monitor). **Caminho de rede no momento da falha**, na verificação que falhou, mostra até onde a rota chegou.

Se o resultado da verificação mostra **Verificado com**, a sonda não conseguiu enviar pings e se conectou à porta TCP `80` em vez disso. Um host que respondia ali antes e agora está em silêncio aparece offline. Execute o monitor em uma sonda que consiga enviar pings.
:::

:::details Nenhuma sonda pode verificar este monitor
Nenhuma das sondas dele consegue enviar pings, e o host também não responde na porta TCP `80`, então nada diz se ele está no ar. O status do monitor continua sendo o último registrado, e após 15 minutos os proprietários são avisados. A página da sonda diz, em **Autoverificações**, por que ela não consegue enviar pings. Execute o monitor em uma sonda que consiga, ou devolva a esta os seus pings: veja [o que uma sonda precisa para enviar pings](/docs/probe/custom-probe#o-que-uma-sonda-precisa-para-fazer-ping).
:::

:::details A verificação falha com "This probe could not resolve" para o host
O servidor DNS da sonda não conhece o nome de host. Confira o nome, ou informe o endereço IP. Um nome que só é resolvido dentro da sua rede precisa de uma [sonda personalizada](/docs/probe/custom-probe) lá.
:::

:::details A perda de pacotes e o jitter estão vazios
Se só o jitter está vazio, o host não respondeu a nenhuma das requisições de eco: a perda de pacotes é de 100%, e sem respostas não há jitter.

Se os dois estão vazios, a sonda não enviou nenhum ping. Uma sonda que não consegue enviar pings verifica a porta TCP `80`, que não mede nenhum dos dois. Execute o monitor em uma sonda com permissão para enviar ICMP.

O resultado da verificação diz isso em **Verificado com**, com o motivo da sonda. Para devolver os pings a uma [sonda personalizada](/docs/probe/custom-probe#o-que-uma-sonda-precisa-para-fazer-ping), conceda ao contêiner dela `CAP_NET_RAW` ou defina `net.ipv4.ping_group_range` e depois reinicie-a; onde a rede dela bloqueia ICMP, libere o ICMP de saída a partir dela. A página da sonda mostra em **Autoverificações** se ela consegue enviar pings. Uma sonda global é executada por quem opera o seu servidor OneUptime, não pelo seu projeto, então o resultado dela não traz o motivo: escolha outra sonda em **Configuração → Sondas e intervalo**, como uma sonda personalizada que consiga enviar pings.
:::

## Próximos passos

:::cards
- [Monitor de IP](/docs/monitor/ip-monitor): Vigiar um endereço IPv4 ou IPv6 fixo.
- [Monitor de porta](/docs/monitor/port-monitor): Verificar um serviço no host, não só o host.
- [Sondas personalizadas](/docs/probe/custom-probe): Pingar hosts da sua própria rede.
- [Incidentes](/docs/incidents/index): O que acontece depois que o monitor declara um.
:::
