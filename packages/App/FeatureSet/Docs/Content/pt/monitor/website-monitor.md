# Monitor de site

Um monitor de site verifica se uma página web responde. A cada verificação, uma sonda requisita a URL da página, e o monitor fica offline e declara um incidente quando a página não responde ou responde com um erro. Para chamar um endpoint com um método, cabeçalhos ou um corpo, use um [monitor de API](/docs/monitor/api-monitor).

> [!TIP]
> Novo por aqui? Siga primeiro o guia: [Saber quando seu site ou sua API cai](/docs/guides/website-down).

:::cards
- [Criar o monitor](#criar-um-monitor-de-site): Seis etapas no painel.
- [Opções de configuração](#opções-de-configuração): Marcadores na URL, redirecionamentos, certificados, tempos limite e novas tentativas.
- [Critérios de monitoramento](#critérios-de-monitoramento): O que conta como no ar ou fora do ar, desde o início.
- [Solução de problemas](#solução-de-problemas): Quando o monitor e o seu navegador discordam.
:::

## Como funciona

A cada verificação, uma sonda requisita a URL, segue os redirecionamentos e registra o que voltou: o código de status, o tempo de resposta, os cabeçalhos e, quando um critério precisa dele, o corpo. Uma requisição que falha, excede o tempo limite, responde com um status `4xx` ou `5xx` ou demora mais de 10 segundos é tentada de novo, até o número de novas tentativas que você permitir. Isso não acontece se os critérios do monitor aceitam essa resposta como ela é. Depois, o OneUptime passa o resultado pelos critérios do monitor.

```mermaid title="Uma verificação de um site"
flowchart TB
    subgraph probe["Na sonda"]
        direction TB
        request["Requisitar a URL"] --> answer{"Resposta rápida<br/>abaixo de 400?"}
        answer -->|"Não, ainda há tentativas"| request
    end
    answer -->|"Sim, ou sem tentativas"| criteria{"Critérios,<br/>de cima para baixo"}
    criteria -->|"Sem resposta, 4xx ou 5xx"| down["Offline, incidente declarado"]
    criteria -->|"2xx ou 3xx"| up["Operacional"]
```

Quando nenhum dos critérios do monitor lê o corpo da resposta (um filtro **Corpo da Resposta** ou **Expressão JavaScript**), a sonda envia uma requisição `HEAD` em vez de um `GET`, e a repete como `GET` se o servidor rejeitar `HEAD`. Os logs de acesso do seu servidor podem mostrar qualquer uma das duas. Depois que um servidor responde a `HEAD` com `405` ou `501`, esse monitor envia `GET` direto durante a hora seguinte. Um monitor cujos critérios só contam como online um status de erro, como o `401` de uma página atrás de um login, envia sempre `GET`.

A sonda verifica o certificado do site como um navegador faz, incluindo se o emissor o revogou. Um certificado revogado faz a verificação falhar como um vencido: o monitor fica offline, e a causa da falha diz que o certificado foi revogado. **Permitir certificados autoassinados** desliga essas verificações para o próprio nome de host do monitor.

Uma sonda que perdeu a própria conexão de rede não informa nenhum resultado, então não pode marcar o seu site como offline.

## Antes de começar

- **Uma função que possa criar monitores**: Proprietário do projeto, Administrador do projeto, Membro do projeto, Administrador de monitores ou Membro de monitores, ou uma função personalizada com a permissão Create Monitor.
- **Uma sonda que alcance o site.** As sondas padrão do seu projeto são escolhidas para cada monitor novo. Se um firewall protege o site, libere os [endereços IP das sondas do OneUptime Cloud](/docs/configuration/ip-addresses). As verificações levam o `User-Agent` `OneUptime-Probe/<version>`, então um filtro de bots pode deixá-las passar pelo nome `OneUptime-Probe`. Qualquer cliente pode enviar esse nome, então guie-se pelos endereços onde você os conhece. Um site em uma rede privada precisa de uma [sonda personalizada](/docs/probe/custom-probe) dentro dessa rede, com permissão para alcançar endereços privados: veja [Acesso à rede privada](/docs/self-hosted/private-network-access).

## Criar um monitor de site

:::steps
### Começar um monitor novo

Acesse **Monitores** e clique em **Criar monitor**. Em **Tipo de monitor**, escolha **Site**.

### Informar a URL

Em **URL do site**, informe o endereço completo da página, incluindo `https://`, como `https://example.com`.

### Dar um nome a ele

O **Nome** é preenchido com o que você informou, como `example.com`. Mantenha-o ou informe um seu, como `Marketing site`, e clique em **Próximo**.

### Testá-lo

Para alterar redirecionamentos, certificados, o tempo limite ou as novas tentativas, abra **Mais campos** em **Alvo do monitor** (veja [Opções de configuração](#opções-de-configuração)). Clique em **Testar monitor**: o teste começa em uma sonda que verifica o monitor. Se quiser, escolha outra em **Selecionar Sonda** e depois clique em **Executar teste**. **Resultado do Teste do Monitor** mostra o que a sonda recebeu. Ele também diz qual critério a resposta atende e o que viria a seguir: o status, o incidente ou alerta, e quem é avisado.

### Revisar os critérios

**Critérios** começa com os [critérios padrão](#critérios-padrão): offline quando o site não responde ou responde com um erro, online com qualquer status `2xx` ou `3xx`. Altere-os se precisar e clique em **Próximo**.

### Escolher as sondas e criar

Mantenha ou altere as **Sondas** e o **Intervalo de monitoramento** (começa em **A cada 5 minutos**) e clique em **Criar monitor**. A página do monitor abre.
:::

## Opções de configuração

### URL do site

A página a verificar, como URL completa com o esquema: `https://example.com`, `https://example.com/pricing` ou `http://example.com:8080/health`. Você pode colocar um [segredo de monitor](/docs/monitor/monitor-secrets) na URL como `{{monitorSecrets.NAME}}`, por exemplo um token na string de consulta. O erro de uma verificação que falhou cita a URL apenas pelo esquema, host e porta, como `https://example.com`, então o segredo nunca aparece.

### Marcadores dinâmicos na URL

Quando um CDN ou um proxy de cache fica na frente do site, a sonda pode receber a resposta do cache em vez do seu servidor. Para passar pelo cache, adicione um marcador à URL; a sonda o substitui por um valor novo a cada verificação.

| Marcador | Substituído por | Valor de exemplo |
| --- | --- | --- |
| `{{timestamp}}` | O horário Unix atual, em segundos | `1719500000` |
| `{{random}}` | Uma string aleatória e única de 32 caracteres hexadecimais | `3f2b8c1d9e7a4b6c8d0e1f2a3b4c5d6e` |

Uma URL com um marcador:

```text
https://example.com/health?cb={{timestamp}}
```

O que a sonda requisita em duas verificações com cinco minutos de intervalo:

```text
https://example.com/health?cb=1719500000
https://example.com/health?cb=1719500300
```

Use `{{random}}` da mesma forma: `https://example.com/health?nocache={{random}}`.

### Mais campos

Estas configurações ficam recolhidas em **Mais campos**, dentro de **Alvo do monitor**. O cabeçalho recolhido as lista e mostra quais você alterou.

| Campo | Padrão | O que faz |
| --- | --- | --- |
| **Não seguir redirecionamentos** | Desativado | Avaliar a primeira resposta em vez de seguir os redirecionamentos. Veja [abaixo](#não-seguir-redirecionamentos). |
| **Permitir certificados autoassinados** | Desativado | Pular a validação do certificado TLS para o próprio nome de host do monitor. |
| **Usar certificado de cliente (mTLS)** | Desativado | Apresentar um certificado de cliente e uma chave privada. Veja [Certificado de cliente (mTLS)](#certificado-de-cliente-mtls). |
| **Tempo Limite da Requisição (segundos)** | `60` | Quanto esperar por cada tentativa. O máximo é 60 segundos. |
| **Tentativas em caso de falha** | Padrão da sonda, geralmente `3` | Quantas vezes repetir uma tentativa que falhou. O máximo é 3. Veja [Novas tentativas e tempos limite](#novas-tentativas-e-tempos-limite). |

#### Não seguir redirecionamentos

Por padrão, a sonda segue os redirecionamentos (`301`, `302`, `303`, `307` e `308`), até 10, e avalia a página em que termina. Ative **Não seguir redirecionamentos** para avaliar a própria resposta de redirecionamento, por exemplo para verificar se `http://` redireciona para `https://`. Os [critérios padrão](#critérios-padrão) contam uma resposta de redirecionamento como online.

**Permitir certificados autoassinados** segue os redirecionamentos que ficam no próprio nome de host do monitor. Um redirecionamento para outro nome de host é verificado normalmente.

#### Certificado de cliente (mTLS)

Se o site exige TLS mútuo, ative **Usar certificado de cliente (mTLS)** e preencha:

| Campo | O que informar |
| --- | --- |
| **Certificado do cliente (PEM)** | O certificado de cliente codificado em PEM a apresentar. |
| **Chave privada do cliente (PEM)** | A chave privada correspondente, codificada em PEM. |
| **Senha da chave privada do cliente** | Opcional. A senha, somente se a chave privada estiver criptografada. |

Equivale às opções `--cert` e `--key` do curl:

```bash
curl --cert client.crt --key client.key https://example.com/health
```

Para manter a chave fora das configurações do monitor, guarde o certificado e a chave como [segredos de monitor](/docs/monitor/monitor-secrets) e informe `{{monitorSecrets.NAME}}` nesses campos. Os segredos são preenchidos no servidor, e os valores deles nunca aparecem no painel.

O certificado de cliente só é apresentado enquanto a requisição permanece na origem da URL do monitor (o mesmo esquema, host e porta). Depois de um redirecionamento para outra origem, a sonda continua sem ele.

#### Novas tentativas e tempos limite

**Tentativas em caso de falha** conta as novas tentativas _depois_ da primeira, então `0` executa a verificação uma vez e `2` até três vezes. Em branco, usa o padrão da sonda: 3, a menos que `PROBE_MONITOR_RETRY_LIMIT` da sonda diga outra coisa. A sonda espera um segundo entre as tentativas. Uma verificação precisa caber em 90% do intervalo de monitoramento: cada tentativa recebe o **Tempo Limite da Requisição (segundos)** inteiro, ou o tempo que sobra quando é menor, e uma tentativa que falhou só é repetida quando sobra tempo para outra tão longa. Um monitor verificado a cada minuto, com o padrão de 60 segundos, recebe uma única tentativa de 54 segundos quando nada responde.

Estas falhas são repetidas: erros de conexão, tempos limite excedidos, respostas `4xx` e `5xx` e respostas mais lentas que 10 segundos. Estas não, porque tentar de novo não muda nada: uma URL inválida ou bloqueada, mais de 10 redirecionamentos e uma resposta maior que 512 KiB. Nem um status `4xx` ou `5xx` que seus critérios contam como online, como o `401` de uma página atrás de um login ou o `404` de um endereço que deve continuar inexistente. Uma resposta mais lenta que 10 segundos só é repetida quando um critério lê o tempo de resposta.

## Critérios de monitoramento

Os critérios decidem quando o site conta como online, degradado ou offline, e se isso declara um incidente ou cria um alerta. Cada critério verifica um ou mais filtros:

| Filtro | Condições | O que verifica |
| --- | --- | --- |
| **Online** | **Verdadeiro**, **Falso** | Se o site respondeu, seja qual for o código de status. |
| **Código de status da resposta** | **Igual a**, **Diferente de**, **Maior que**, **Menor que**, **Maior ou igual a**, **Menor ou igual a** | O código de status HTTP. |
| **Tempo de resposta (em ms)** | **Maior que**, **Menor que**, **Maior ou igual a**, **Menor ou igual a** | Quanto a requisição demorou, redirecionamentos incluídos. |
| **Corpo da Resposta** | **Contém**, **Não contém** | Texto no corpo da resposta. A comparação diferencia maiúsculas de minúsculas. |
| **Cabeçalho da resposta** | **Contém**, **Não contém** | Se a resposta tem um cabeçalho com este nome. Informe o nome em minúsculas, como `x-cache`. |
| **Valor do cabeçalho da resposta** | **Contém**, **Não contém** | Se um cabeçalho tem exatamente este valor, comparado em minúsculas, como `no-store`. |
| **Expressão JavaScript** | **Resulta em verdadeiro** | Uma expressão sobre a resposta. Veja [Expressões JavaScript](/docs/monitor/javascript-expression). |
| **Tempo limite da requisição esgotado** | **Verdadeiro**, **Falso** | Se a requisição excedeu o tempo limite em todas as tentativas. |

**Adicionar critérios** adiciona um critério que já leva o nome do filtro, por exemplo _Response Time (in ms) is above 3000_. O nome muda com os filtros até você digitar um nome seu. A descrição é opcional: para adicionar uma, abra as **Configurações** do critério.

Com dois ou mais filtros, **Condição de correspondência** decide se **Todos** precisam corresponder ou se basta **Qualquer** um. As **Ações** de um critério decidem o que ele faz: mudar o status do monitor, criar um alerta, declarar um incidente, ou várias dessas coisas.

### Critérios padrão

Um monitor de site novo começa com dois critérios, então funciona sem que você altere nada:

- **Offline** — o site não responde, ou responde com um código de status `400` ou maior (ou menor que `200`). O monitor é marcado como **Offline** e um incidente é criado. O incidente se resolve sozinho quando o site volta.
- **No ar** — o site responde com qualquer código de status `2xx` ou `3xx`, como `200`, `204` ou `301`. O monitor é marcado como **Operacional**.

Na lista de critérios, eles levam o nome do monitor: "Verificar se _nome do monitor_ está offline" e "Verificar se _nome do monitor_ está online".

Então uma página que responde `204 No Content`, ou um redirecionamento que você vigia com **Não seguir redirecionamentos** ativado, conta como no ar. Se para você só um código de status significa que está saudável, altere os dois critérios na página **Configuração → Critérios** do monitor: por exemplo **Código de status da resposta** / **Igual a** / `200` no critério online e **Diferente de** / `200` no critério offline, no lugar dos dois filtros de código de status que cada um tem.

Os critérios são verificados de cima para baixo, e o primeiro que corresponde decide o que acontece.

Quando nenhum corresponde, o monitor volta ao status padrão: **Operacional**, a menos que você escolha outro em **Mais campos**, abaixo dos critérios. O cabeçalho recolhido de **Mais campos** mostra qual é esse status.

Os monitores criados antes de o OneUptime mudar esses padrões mantêm os critérios com que foram criados, que contam apenas `200` como online. Os monitores criados pela API ou pelo Terraform usam os critérios que você envia.

### Avaliar durante um período de tempo

**Avaliar este critério durante um período de tempo** é uma caixa de seleção abaixo de um filtro, oferecida para **Online**, **Código de status da resposta**, **Tempo de resposta (em ms)**, **Corpo da Resposta**, **Cabeçalho da resposta**, **Valor do cabeçalho da resposta**, **Expressão JavaScript** e **Tempo limite da requisição esgotado**. Ative-a para avaliar uma janela de verificações anteriores em vez da última: escolha uma agregação em **Avaliar** e uma janela, de 2 minutos a 24 horas, em **No último período de**.

| Agregação | Corresponde quando |
| --- | --- |
| **Média**, **Soma**, **Valor máximo**, **Valor mínimo**, **Percentil** | Esse valor, na janela, atende à condição, como o tempo de resposta p95. Somente filtros numéricos. |
| **Todos os valores** | Cada verificação na janela atende à condição. |
| **Qualquer valor** | Pelo menos uma verificação na janela atende à condição. |
| **Contagem**, **Porcentagem**, **Mudanças de status** | Quantas verificações atenderam à condição, a proporção delas ou quantas vezes passaram de atendê-la para não atendê-la é comparado com o número definido abaixo. |
| **Verificação anterior** | Esta verificação, comparada com a verificação anterior da sonda conforme definido em **Variação em relação à verificação anterior**: um tempo de resposta mais de 50% acima dela, por exemplo. Um filtro verdadeiro ou falso corresponde na verificação que começou a atender à condição. |

A opção **Todos os valores** só corresponde quando a janela está realmente coberta por dados. Um monitor recém-criado, ou um cujas verificações deixaram de ser registradas, não tem histórico suficiente para dizer algo sobre os últimos N minutos, então o critério espera em vez de corresponder com a única leitura que tem. **Qualquer valor** é a configuração para "me avise no momento em que uma única verificação ultrapassar o limite" e continua disparando imediatamente.

Um corpo, um cabeçalho, um valor de cabeçalho ou uma expressão não é um número que o OneUptime registre, por isso, para esses filtros e para **Tempo limite da requisição esgotado**, ele registra se o filtro correspondeu em cada verificação e avalia a janela a partir desse registro com **Todos os valores** ou **Qualquer valor**. Também pode contá-lo com **Contagem**, **Porcentagem** ou **Mudanças de status**. É assim que um monitor atravessa uma reinicialização. Um app que está iniciando pode responder `200` com uma página provisória como `Application starting...`; com **Todos os valores**, um filtro **Corpo da Resposta** que procura o título do app só deixa o monitor offline quando a página provisória durou a janela inteira. Com **Verificação anterior**, o filtro corresponde na verificação em que começou a corresponder.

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
| Marcar o site como degradado quando estiver lento | **Tempo de resposta (em ms)** | **Maior que** | `3000` |
| Detectar uma página de erro servida com `200` | **Corpo da Resposta** | **Não contém** | `Welcome` |
| Verificar se um cabeçalho do CDN está presente | **Cabeçalho da resposta** | **Contém** | `x-cache` |
| Aceitar apenas `200` como saudável | **Código de status da resposta** | **Igual a** | `200` |

Para atravessar uma reinicialização, ative **Avaliar este critério durante um período de tempo** no filtro do corpo da resposta e escolha **Todos os valores** em 15 minutos.

## Solução de problemas

:::details O monitor está offline, mas o site carrega no meu navegador
A sonda recebeu uma resposta diferente da do seu navegador. A causa raiz do incidente, e **Registros de monitoramento** no monitor, mostram o que a sonda viu. Causas comuns:

- Um firewall ou um filtro de bots bloqueia as sondas. Libere os [endereços IP das sondas do OneUptime Cloud](/docs/configuration/ip-addresses). Um filtro de bots também pode deixar as verificações passarem pelo `User-Agent` que elas levam, `OneUptime-Probe/<version>`.
- O site só é acessível na sua rede. Use uma [sonda personalizada](/docs/probe/custom-probe) dentro dela.
- O certificado é autoassinado ou de uma autoridade privada. Ative **Permitir certificados autoassinados**, ou monitore o certificado separadamente com um [monitor de certificado SSL](/docs/monitor/ssl-certificate-monitor).
:::

:::details A verificação falha com "Remote response exceeded the allowed size."
A sonda lê no máximo 512 KiB de uma resposta, e esta página é maior. Aponte o monitor para uma página menor, como um endpoint de saúde, ou remova os filtros **Corpo da Resposta** e **Expressão JavaScript** para que a sonda só precise dos cabeçalhos.
:::

:::details A verificação falha com "Monitor target exceeded 10 redirects."
A URL redireciona mais de 10 vezes, geralmente em um loop. Abra a URL com `curl -IL` para ver a cadeia, e aponte o monitor para a página em que a cadeia deveria terminar.
:::

:::details A verificação falha com uma mensagem sobre um endereço de rede privada
A URL é resolvida para um endereço privado, e a sonda que executou a verificação não tem permissão para alcançar endereços privados. Em uma sonda auto-hospedada, ative isso com `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS`: veja [Acesso à rede privada](/docs/self-hosted/private-network-access).
:::

## Próximos passos

:::cards
- [Monitor de API](/docs/monitor/api-monitor): Chamar um endpoint com um método, cabeçalhos e um corpo.
- [Monitor de certificado SSL](/docs/monitor/ssl-certificate-monitor): Ser avisado antes que o certificado do site expire.
- [Segredos do monitor](/docs/monitor/monitor-secrets): Manter tokens e chaves fora das configurações do monitor.
- [Incidentes](/docs/incidents/index): O que acontece depois que o monitor declara um.
:::
