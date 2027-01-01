# Filtros de descarte e regras de mascaramento

Os filtros de descarte e as regras de mascaramento agem sobre os seus registros e spans à medida que chegam, antes que qualquer coisa seja armazenada. Um filtro de descarte joga fora as entradas de que você nunca precisa, ou mantém só uma amostra delas. Uma regra de mascaramento oculta dados pessoais e segredos, como endereços de e-mail, números de cartão e senhas, para que nunca cheguem ao seu armazenamento.

:::cards
- [Onde eles rodam](#onde-eles-rodam): Antes dos pipelines, antes do armazenamento.
- [Descartar ou amostrar entradas](#descartar-ou-amostrar-entradas): Selecionar entradas e depois descartá-las ou manter uma parte.
- [O que um filtro levaria](#o-que-um-filtro-levaria): O que lê as entradas, antes de você salvá-lo.
- [Mascarar dados sensíveis](#mascarar-dados-sensíveis): Ocultar, mascarar ou trocar por um hash o que um padrão encontra.
- [Verificar o que um filtro descartou](#verificar-o-que-um-filtro-descartou): Contagens em cada filtro.
:::

## Onde eles rodam

Os registros têm os seus em **Registros → Configurações**, e os spans em **Traços → Configurações**. Quando uma entrada chega, o OneUptime os executa nesta ordem:

```mermaid title="O que acontece com um registro ou span quando ele chega"
flowchart TB
    arrive["Chega um registro<br/>ou um span"] --> drop{"Um filtro de descarte<br/>o descarta?"}
    drop -->|"Sim"| gone["Descartado:<br/>nunca armazenado"]
    drop -->|"Não"| scrub["As regras de<br/>mascaramento ocultam<br/>o que encontram"]
    scrub --> pipelines["Os pipelines<br/>alteram a entrada"]
    pipelines --> stored["Armazenado, pronto<br/>para pesquisa"]
```

- **Eles agem só sobre entradas novas.** Uma regra que você cria ou altera se aplica às entradas que chegam alguns segundos depois. As entradas já armazenadas não mudam.
- **Uma entrada descartada se foi.** Nenhuma pesquisa, gráfico, monitor ou regra de gravação a vê, e nenhuma exceção é criada a partir dela. No OneUptime Cloud, ela também não é cobrada.
- **Cada lista roda em ordem.** Arraste as linhas de uma lista para mudar a ordem. Só os filtros e as regras habilitados rodam.
- **Uma lista comporta 10.000 filtros ou regras habilitados, 8 MB ao todo.** O OneUptime recusa salvar ou ativar mais até que você desative ou exclua alguns.

Os filtros de descarte e as regras de mascaramento de registros valem igualmente para os registros do OpenTelemetry, do Syslog, do Fluent Bit e do Fluentd. Valem também para os registros que o OneUptime guarda dos [traps SNMP](/docs/monitor/network-device-monitor). [Pipelines de registros](/docs/telemetry/log-pipelines) explica a etapa seguinte.

## Antes de começar

- **Registros ou spans chegando.** Veja [OpenTelemetry](/docs/telemetry/open-telemetry).
- **Uma função que altere as configurações de telemetria.** Proprietário do projeto ou Administrador do projeto, ou uma função personalizada com a permissão para o que você altera, como Create Log Drop Filter ou Create Trace Scrub Rule. As funções de Telemetry podem ver os filtros e as regras, mas não alterá-los.

## Descartar ou amostrar entradas

:::steps
### Abrir os filtros de descarte

Acesse **Registros → Configurações → Filtros de descarte**, ou **Traços → Configurações → Filtros de descarte** para os spans.

### Selecionar as entradas

Clique em **Criar: Log Descarte Filtro**, ou em **Criar: Trace Descarte Filtro** para os spans. Em **Corresponder**, dê ao filtro um **Nome** e monte a sua **Consulta do filtro**: um campo, um operador e um valor para cada condição, e se devem corresponder **Todas as condições** ou **Qualquer condição**. Clique em **Próximo**.

### Escolher a ação

Em **Ação**, mantenha **Descartar** para jogar fora cada entrada correspondente, ou escolha **Amostra** e informe a **Porcentagem de amostragem** a manter, de 1 a 99. Depois crie o filtro.
:::

O filtro começa a descartar em poucos segundos. Para salvá-lo sem descartar nada ainda, desative **Habilitado** em **Mais campos** antes de criá-lo.

> [!WARNING]
> Uma entrada descartada não pode ser recuperada. Mantenha a consulta de um filtro restrita, e acompanhe a contagem **Descartadas** dele depois de criá-lo.

Um filtro pode testar estes campos, e qualquer atributo com **Custom Attribute...**:

| Entradas | Campos |
| --- | --- |
| Registros | **Gravidade**, **Corpo do registro**, **ID do serviço** |
| Spans | **Nome do span**, **Tipo de span**, **Status**, **Mensagem de status**, **ID do serviço**, **Tem exceção**, **É span raiz** |

| Operador | Corresponde a |
| --- | --- |
| **é igual a** | O valor exato, com as suas maiúsculas e minúsculas: `Debug` corresponde, `DEBUG` não. |
| **não é igual a** | Qualquer coisa exceto o valor exato. |
| **contém** | O valor em qualquer ponto do campo, sem diferenciar maiúsculas e minúsculas. Um `%` no valor é um curinga. |
| **é um de** | Um de uma lista de valores exatos, separados por vírgulas. |

**Preview query** mostra a consulta que as condições formam. Esta descarta as linhas de depuração de uma verificação de integridade:

```text
severityText = 'Debug' AND body LIKE 'healthcheck'
```

A amostragem decide entrada por entrada: com uma **Porcentagem de amostragem** de 10, cerca de uma em cada dez entradas correspondentes é mantida. Os filtros rodam na ordem da lista, e o primeiro que descarta uma entrada decide; uma entrada que uma amostra mantém segue para o filtro seguinte.

## O que um filtro levaria

Uma entrada descartada se foi para tudo o que a lê, então, enquanto você escreve um filtro de descarte, o formulário dele diz o que ele levaria, um instante depois que você para de digitar: sob a **Consulta do filtro** em **Corresponder**, e sob a ação em **Ação**. Uma linha diz o efeito mais importante, e **Mostrar detalhes** diz o resto:

- **Com quanto ele corresponde.** Das entradas armazenadas no último dia, quantas correspondem: o que o filtro mantém fora do seu armazenamento e da sua fatura. A contagem é feita sobre o que foi armazenado, depois que as regras de mascaramento e os pipelines o alteraram, e só nos serviços cujas entradas você pode ler. Uma contagem que leva mais de 10 segundos é interrompida, e o formulário avisa.
- **O que os Eventos de segurança perderiam.** Onde os [Eventos de segurança](/docs/telemetry/security-events) leem os seus registros com o cartão **Seus logs**, ou os seus spans, o formulário diz quantas das entradas correspondentes eles leram: os logins, ataques e entradas de firewall que eles transformam em eventos. Um filtro de **Amostra** também nomeia as regras que disparam a partir de uma contagem, e o que acontece com elas quando ele mantém só a sua parte: a 10%, uma regra que dispara com 10 logins com falha em cinco minutos precisa de cerca de 100, então dispara muito menos vezes, ou nunca.
- **O que mais lê as mesmas entradas.** Os monitores, SLOs, painéis com os seus widgets, regras de gravação e visualizações salvas cujas consultas podem incluir uma entrada que o filtro leva. Uma consulta as lê quando lê o mesmo tipo de entrada, de um serviço do qual o filtro pode levar entradas, e nada do que ela fixa num valor exato exclui o filtro: um filtro de registros de **Depuração** deixa em paz um monitor de erros, e um filtro de um serviço deixa em paz o SLO de outro serviço. Tudo o que o formulário não consegue excluir, como uma pesquisa no corpo do registro, conta como leitura. Cada um é um link, e os que você não pode abrir são contados, nunca nomeados.

Quando algo lê o que um filtro leva, criar o filtro, ativá-lo ou alterar a consulta ou a ação de um filtro ativo pede que você confirme. Você ainda pode salvar o filtro: a pergunta está ali para que você decida sabendo. Um filtro que nada lê é salvo sem pergunta.

Pela API, nenhuma pergunta é feita, porque um script ou o Terraform não tem ninguém para responder. Um filtro que a API cria ou altera é salvo, e quando ele leva o que outros leem, a resposta traz um cabeçalho `X-OneUptime-Write-Warning` que diz isso em números, e que o provider do Terraform mostra como um aviso. Para perguntar antes, envie `filterQuery`, `action` e `samplePercentage` do filtro para `POST /api/telemetry/logs/drop-filter-impact`, ou para `/api/telemetry/traces/drop-filter-impact` no caso dos spans: a resposta traz tudo o que o formulário mostra.

Os filtros do OpenStack que o OneUptime adiciona a um projeto mantêm cada linha que os Eventos de segurança leem, desde que estejam como o OneUptime os criou. Altere um, e ele descarta o que corresponde, como um filtro seu.

## Mascarar dados sensíveis

:::steps
### Abrir as regras de mascaramento

Acesse **Registros → Configurações → Regras de mascaramento**, ou **Traços → Configurações → Regras de mascaramento** para os spans.

### Escolher o que procurar

Clique em **Criar: Log Limpar Regra**, ou em **Criar: Trace Limpar Regra** para os spans, e escolha um **Tipo de padrão**. A regra recebe o nome dele, como **Limpar endereços de e-mail**, até você digitar um nome seu. Para **Regex personalizado**, informe também o **Padrão Regex Personalizado**, e para **Atributos nomeados**, os **Atributos a ocultar**, um por linha.

### Escolher como mascarar

Em **Mais campos**, escolha a **Ação de limpeza** e os **Campos a depurar**, ou deixe-os como estão: uma regra nova substitui cada correspondência por `[REDACTED]`, onde quer que esteja na entrada. Depois crie a regra.
:::

| Tipo de padrão | O que encontra |
| --- | --- |
| **Endereço de e-mail** | Endereços de e-mail, como `jane@example.com`, também noutra escrita, como `张伟@example.com`, numa URL com codificação percentual, e digitados em largura total, como `ｊａｎｅ＠ｅｘａｍｐｌｅ．ｃｏｍ` |
| **Número do cartão de crédito** | Números de cartão, como `4111 1111 1111 1111` ou um número American Express, também nos dígitos de outra escrita, como `４１１１ １１１１ １１１１ １１１１`, digitados inteiramente em largura total, como `４１１１－１１１１－１１１１－１１１１`, com outro tipo de traço entre os seus grupos, como `4111–1111–1111–1111`, numa URL com um espaço em codificação percentual ou um sinal de mais entre os seus grupos, e quaisquer dezesseis dígitos em grupos de quatro |
| **SSN (Número de Seguro Social)** | Números do Seguro Social dos EUA, como `123-45-6789`, também separados por pontos, espaços ou outro tipo de traço, numa URL, nos dígitos de outra escrita, como `１２３-４５-６７８９`, e digitados inteiramente em largura total, e nove dígitos seguidos ao lado de uma palavra que os nomeia ou sozinhos sob uma chave que os nomeia, como `customer.ssn` |
| **Número de telefone** | Números de telefone, como `555-123-4567` ou `+44 20 7946 0958`, os internacionais nos grupos em que se escrevem, também separados por outro tipo de traço, numa URL com codificação percentual, como um formulário a escreve, nos dígitos de outra escrita e digitados inteiramente em largura total, como `＋８１ ３－１２３４－５６７８`, e um número nacional ao lado de uma palavra que o nomeia ou sozinho sob uma chave que o nomeia, como `user.phone`, mas não um número decimal, o deslocamento de um fuso horário nem uma versão |
| **Endereço IP** | Endereços IPv4 e IPv6 públicos, como `203.0.113.7`, `2001:db8::1` ou `2001::1`, também logo após os dois-pontos de uma chave e numa URL com codificação percentual, mas não os privados, de loopback ou link-local |
| **Código postal** | Códigos postais do Reino Unido e do Canadá, como `SW1A 2AA` ou `K1A 0B1`, e um código ZIP dos EUA ao lado de uma palavra como zip ou postal, ou sozinho sob uma chave que o nomeia, como `address.zip` |
| **Coordenadas** | Pares de latitude e longitude, como `51.50722, -0.12750`, e uma coordenada avulsa ao lado de uma palavra como lat ou lng, ou sozinha sob uma chave que a nomeia, como `location.lat` |
| **Chaves de atributos sensíveis** | O valor inteiro de qualquer atributo cuja chave pareça secreta, como `password`, `token`, `api_key`, `authorization` ou `cookie` |
| **Atributos nomeados** | O valor inteiro dos atributos que você nomear, seja o que for que contenha, como o nome de uma pessoa sob `customer_name`. Uma chave também nomeia os atributos aninhados sob ela: `user` oculta `user.email` |
| **Regex personalizado** | A sua própria expressão regular, escrita sem barras nem flags, e comparada diferenciando maiúsculas e minúsculas, também numa URL com codificação percentual, como um formulário a escreve, nos dígitos de outra escrita e num valor digitado inteiramente em largura total, letras incluídas |

| Ação de limpeza | No que uma correspondência se transforma |
| --- | --- |
| **Ocultar** | `[REDACTED]`, o padrão |
| **Máscara** | Quase toda oculta: um e-mail mantém a primeira letra e o fim do domínio, um número de cartão, de telefone ou do Seguro Social os últimos quatro dígitos, e uma correspondência personalizada, um código postal, uma coordenada ou um valor secreto o primeiro e o último caractere. Um endereço IP é ocultado por completo. |
| **Hash** | Um token exclusivo do seu projeto, sempre o mesmo para o mesmo valor, para que as repetições ainda possam ser contadas, sem que ninguém consiga chegar ao valor |

Por exemplo, uma regra de **Endereço de e-mail** armazena este corpo de registro:

```text
Payment failed for jane@example.com
```

de uma destas formas, conforme a sua **Ação de limpeza**:

```text
Redact: Payment failed for [REDACTED]
Mask:   Payment failed for j***@***.com
Hash:   Payment failed for [HASHED:5e29db14e508e09a]
```

**Campos a depurar** é **Ambos (Corpo e atributos)** para uma regra de registros, a menos que você escolha **Apenas o corpo** ou **Apenas atributos**, e **Todos (Nome, Atributos e Eventos)** para uma regra de spans, a menos que você escolha **Somente nome do span**, **Apenas atributos** ou **Apenas atributos do evento**. Os atributos dos links de um span são mascarados junto com os atributos do próprio span, e **Todos (Nome, Atributos e Eventos)** também mascara a mensagem de status de um span e os nomes dos seus eventos. Uma regra de **Chaves de atributos sensíveis** lê chaves, então sempre mascara os valores sob elas: nos atributos e no corpo JSON de um registro.

- **Uma regra pode valer para um só serviço.** Em **Mais campos**, escolha o serviço em **Apenas para um serviço**: a regra mascara os registros desse serviço, e os dos outros serviços ficam como estão. Deixada vazia, ela mascara os registros de todos os serviços. A coluna **Escopo** da lista diz qual. Se o serviço for excluído, a regra fica: **Escopo** diz que o serviço foi excluído, e a telemetria que ainda chega com o nome dele é mascarada como antes. Exclua a regra quando não precisar mais dela.
- **Uma regra pode nomear os atributos que lê.** Uma regra **Atributos nomeados** oculta os atributos que nomeia. Qualquer outro padrão, exceto **Chaves de atributos sensíveis**, lê só os atributos listados em **Mais campos**, no campo **Apenas nestes atributos**, um por linha, ou todos os atributos quando ele está vazio: o corpo do log, ou o nome e a mensagem de status de um span, continua sendo lido como diz **Campos a depurar**. Uma regra que a Segurança de dados cria para uma descoberta lê só o atributo em que os dados foram encontrados, e o formulário dela o mostra ali, para que você possa adicionar outro, como `db.password_old`, ou esvaziá-lo. A lista os nomeia sob o **Tipo de padrão** da regra: os atributos que uma regra oculta por inteiro, ou os únicos que o padrão dela lê.
- **Indique um atributo tal como é enviado**, mesmo um que o recurso envia, como `deployment.environment`. Com `resource.` à frente, como em `resource.deployment.environment`, refere-se apenas ao do recurso.
- **A lista diz o que cada regra alterou.** **Valores alterados** conta os valores que cada regra ocultou nos últimos 7 dias, e **Por serviço** abre de quais serviços e versões eles vieram. Uma versão que não envia mais o que uma regra oculta não altera mais nada, e é assim que um vazamento corrigido no código aparece aqui.
- **Uma regra que a Segurança de dados comprovou diz isso.** Uma regra criada para uma descoberta foi executada nos registros em que os dados foram vistos antes de ser salva, e mostra **Comprovada** enquanto ainda for a regra que foi comprovada (veja [Dados sensíveis na telemetria](/docs/data-security/telemetry#comprovada-nos-registros-em-que-foi-vista)). Mude o que ela encontra, os atributos que lê, como limpa, o que limpa ou o serviço dela, e **Comprovada** desaparece. Os mesmos atributos em outra ordem ou com outras maiúsculas e minúsculas a mantêm.
- **O formulário diz o que uma regra mudaria para os outros.** Antes de você criar uma regra, e quando ativa uma, o OneUptime lista o que lê os valores que ela ocultaria: monitores, painéis, visualizações salvas, regras de gravação e SLOs, cada um como um link, e o que os [Eventos de segurança](/docs/telemetry/security-events) perderiam. Um monitor que filtra por um valor oculto deixa de encontrá-lo. A regra é salva de qualquer forma.
- **Uma regra de endereço IP oculta os endereços que são dados pessoais.** São os endereços IPv4 e IPv6 públicos, como quer que sejam escritos: abreviados, como `2001:db8::1`, ou com um grupo de cada lado de `::`, como `2001::1`, entre colchetes com uma porta, como `[2001:db8::1]:443`, que mantém os colchetes e a porta, com uma zona, como `2001:db8::2%eth0`, que mantém a zona, ou um endereço IPv4 escrito como IPv6, como `::ffff:203.0.113.7`, ocultado inteiro. Um endereço logo após os dois-pontos de uma chave, como as linhas de log em logfmt ou syslog o escrevem, por exemplo `peer ip:2001:db8::1` ou `remote:2001:db8::1`, é ocultado sozinho, e a chave mantém todas as suas letras. Um endereço com um grupo de cada lado de `::` é um endereço quando o primeiro grupo tem quatro dígitos hexadecimais e começa com 2 ou 3, como o de um endereço público, então um texto como `10::30` ou `ab::cd` é mantido. Um endereço com codificação percentual numa URL, como `2001%3Adb8%3A%3A1` em `/geo?ip=2001%3Adb8%3A%3A1`, é lido decodificado e ocultado como está escrito, com os escapes, e o resto da URL é mantido. Mantém os endereços privados, de loopback e link-local, como `10.0.0.12`, `127.0.0.1` e `fe80::1`, e o endereço de metadados da nuvem `169.254.169.254` na URL de uma requisição, onde [Eventos de segurança](/docs/telemetry/security-events) procura falsificação de requisição do lado do servidor. Para ocultar também os endereços internos, adicione para eles uma regra de **Regex personalizado**, como `(?<![\d.])(?:\d{1,3}\.){3}\d{1,3}(?!\.?\d)` para todo endereço IPv4, que deixa como está um número com pontos mais longo, como um OID de SNMP. A menos que a regra aplique hash a eles, Eventos de segurança então não nomeia nenhum endereço para os ataques que encontra nos logs ou traces que a regra mascara: veja [Ocultado por uma regra de limpeza](/docs/telemetry/security-events#ocultado-por-uma-regra-de-limpeza).
- **Uma regra de endereço de e-mail oculta o que a Segurança de dados chama de endereço de e-mail.** Além do que o seu próprio padrão encontra, ela oculta um endereço em qualquer escrita, como `张伟@example.com`, `josé@example.com` ou `user@例え.jp`, e um endereço com codificação percentual numa URL, como `jane%40example.com` em `/signup?email=jane%40example.com`, inclusive nos bytes UTF-8 das suas letras, como `jos%C3%A9%40example.com`, que é lido decodificado e ocultado como está escrito, enquanto o resto da URL é mantido. Ela também oculta um endereço digitado em largura total, como um método de entrada no modo de largura total o digita, por exemplo `ｊａｎｅ＠ｅｘａｍｐｌｅ．ｃｏｍ`, ou com só o seu `＠` em largura total. **Máscara** lê esse endereço decodificado e em ASCII, então, como qualquer endereço de e-mail, ele mantém a primeira letra e o fim do domínio.
- **Uma regra de número do cartão de crédito oculta o que a Segurança de dados chama de número de cartão.** Além de quaisquer dezesseis dígitos em grupos de quatro, ela oculta todo cartão que a Segurança de dados encontra, como um número American Express em grupos de quatro, seis e cinco, e um cartão nos dígitos de outra escrita: dígitos de largura total, como um texto japonês escreve um cartão, por exemplo `４１１１ １１１１ １１１１ １１１１`, dígitos arábico-índicos e persas, os dígitos das outras escritas, ou um cartão digitado em duas escritas. Ela também oculta um cartão numa URL, com os grupos separados por um espaço em codificação percentual ou pelo sinal de mais que um formulário escreve no lugar de um espaço, como `4111%201111%201111%201111` ou `4111+1111+1111+1111` em `/pay?card=4111+1111+1111+1111`, ou pelo sinal de mais em codificação percentual de uma query string escrita dentro de outra, como `next=%2Fpay%3Fcard%3D4111%2B1111%2B1111%2B1111`, e o resto da URL é mantido. Do mesmo modo, oculta um cartão digitado inteiramente em largura total, com os grupos separados por hífenes de largura total ou espaços ideográficos, como `４１１１－１１１１－１１１１－１１１１`, ou separados por outro tipo de traço, lido como hífen entre dois dígitos: a marca de som prolongado `ー` que um texto japonês digita no lugar de um hífen, um hífen tipográfico, um traço de algarismo, uma meia-risca ou um sinal de menos, como `4111–1111–1111–1111`. Um cartão enviado como número, como o JSON o escreve, é ocultado sob qualquer chave, como `{"payment": {"ref": 4111111111111111}}`, e escrito como o texto da regra, enquanto um número que não é cartão, como um timestamp ou um id que não passa no dígito verificador de um cartão, é mantido. **Máscara** mantém os seus últimos quatro dígitos, escritos como dígitos ASCII.
- **Uma regra de número de telefone ou de SSN oculta o que a Segurança de dados chama de número desse tipo.** Além do que o seu próprio padrão encontra, uma regra de **Número de telefone** oculta todo número de telefone que a Segurança de dados encontra, e uma regra de **SSN (Número de Seguro Social)** todo número do Seguro Social dos EUA, cada um também digitado inteiramente em largura total, como um texto japonês ou chinês escreve um número, inclusive o sinal de mais, os hífenes, os parênteses, os pontos e os espaços ideográficos, como `＋８１ ３－１２３４－５６７８` ou `５３６－２２－８７３１`. Cada uma também oculta um número que a Segurança de dados só considera como tal ao lado de uma palavra que o nomeia: um número de telefone nacional de 9 a 12 dígitos com uma palavra como tel, phone, mobile ou fax logo antes ou depois, como `tel 02012345678`, escrito todo seguido ou nos grupos em que o seu país o escreve, como `tel 03-1234-5678`, e nove dígitos seguidos perto de uma palavra como SSN ou social security number, como `SSN 536221234`. A palavra tem de estar tão perto do número quanto a Segurança de dados procura: `order 02012345678` e `ref 536221234` são mantidos. Call, cell e contact só nomeiam um número numa expressão como call me on, cell number ou contact number, ou antes de um número com o seu prefixo nacional, como `call 02031234567`, então um tamanho ou um id depois de uma dessas palavras isolada, como `cell 104857600 bytes`, é mantido. A chave de um atributo é essa palavra quando o seu nome designa o número, como a Segurança de dados lê o nome de um campo: um número nacional sozinho sob `user.phone` e nove dígitos sob `customer.ssn` são ocultados, enviados como texto ou como número, assim como um valor que tem por inteiro a forma de um número de telefone sob uma chave dessas, como `020 1234 5678`. Uma lista ou um mapa é lido como o texto JSON em que está armazenado, então um número ao lado de uma chave ou de uma palavra dentro dele é ocultado, como `[{"system": "phone", "value": "02012345678"}]`, assim como um enviado como número, como `[{"system": "phone", "value": 2012345678}]`, que é escrito como o texto da regra. Um número sob uma chave que não nomeia nada, como `order.id`, é mantido, a menos que o próprio padrão da regra o encontre, como encontra quaisquer dez dígitos. Cada uma também oculta um número cujos grupos são separados por outro tipo de traço, lido como hífen só entre dois dígitos: a marca de som prolongado que um texto japonês digita no lugar de um hífen, como `＋８１ ３ー１２３４ー５６７８`, ou um hífen tipográfico, uma meia-risca ou um sinal de menos, como `536–22–8731`. Uma palavra que nomeia um número também conta digitada em largura total, como `ＴＥＬ`. **Máscara** mantém os últimos quatro dígitos, escritos como dígitos ASCII.
- **Uma regra de código postal ou de coordenadas oculta o que a Segurança de dados chama assim.** Além de códigos postais do Reino Unido e do Canadá e de pares de coordenadas, uma regra de **Código postal** oculta um código ZIP dos EUA, de cinco dígitos ou ZIP+4, que a Segurança de dados só encontra ao lado de uma palavra como zip, zip code ou postal, como `zip 94107`, ou sozinho sob uma chave que o nomeia, como `address.zip`, e uma regra de **Coordenadas** uma coordenada avulsa ao lado de uma palavra como lat, lng ou longitude, como `lat 37.77493`, ou sozinha sob uma chave dessas, como `location.lat`, cada um enviado como texto ou como número. Uma lista ou um mapa é lido como o seu texto JSON, então `{"zip": 94107}` e um par enviado como dois números, como `[51.50722, -0.12750]`, também são ocultados. Cinco dígitos ou um decimal sem nenhuma palavra dessas ao lado e sob uma chave que não nomeia nada, como `order 94107` ou `price.total`, são mantidos. Um código postal digitado num formulário ou em largura total, como `postcode=SW1A+2AA` ou `ＳＷ１Ａ ２ＡＡ`, é ocultado como está escrito.
- **Uma regra de regex personalizado lê um valor como a Segurança de dados o lê.** Ela lê o texto como está escrito, depois com os escapes percentuais lidos, inclusive os bytes UTF-8 de um caractere, depois como um formulário escreve a query string de uma URL, com um sinal de mais para cada espaço, depois com os dígitos de todas as escritas lidos como dígitos ASCII, depois com o sinal de mais, os hífenes, os parênteses, os pontos e as barras de largura total e os espaços ideográficos de um número, e os outros tipos de traço entre dois dígitos, lidos como caracteres ASCII, depois com cada letra, dígito e sinal de largura total lido como o seu caractere ASCII, e oculta o que encontra em qualquer dessas leituras como está escrito, com os escapes: `\+44 \d{2} \d{4} \d{4}` oculta `%2B44%2020%207946%200958` e `%2B44+20+7946+0958` numa URL, `+٤٤ ٢٠ ٧٩٤٦ ٠٩٥٨` em dígitos arábico-índicos e `＋４４ ２０ ７９４６ ０９５８` digitado inteiramente em largura total. As regras de **Regex personalizado** que **Limpar** cria para outros tipos de dados, como um token do GitHub ou um IBAN, leem um valor das mesmas formas, então um IBAN digitado num formulário, como `DE44+5001+0517+5407+3249+31`, ou digitado em letras de largura total, como `ＤＥ４４　５００１　０５１７　５４０７　３２４９　３１`, é ocultado por inteiro. Uma regra dessas também oculta um número do seu tipo de dados enviado como número, sob qualquer chave, quando a Segurança de dados encontra o tipo nele, como um PESEL ou um CPF, e uma regra restrita ao atributo em que estava a sua descoberta, como a que **Limpar** cria para um número de roteamento, lê um número ali como o seu texto. Uma regra de **Regex personalizado** escrita por você lê um número inteiro de um atributo como os seus dígitos e mantém um número com casas decimais, a menos que a regra nomeie o atributo. **Máscara** mantém o primeiro e o último caractere de uma correspondência tal como a lê. Uma lista ou um mapa também é lido como o texto JSON em que está armazenado, como a Segurança de dados o lê, e o que o padrão encontra ali é ocultado nos textos e números do valor, nunca nas suas chaves: o padrão que **Limpar** cria para um código de segurança de cartão oculta o `123` de `{"cvv": "123"}`.
- **Um token de hash é do seu projeto.** Ele é criado com uma chave do seu projeto, derivada do `ENCRYPTION_SECRET` da instalação, então o mesmo valor tem outro token em outro projeto, e ninguém que leia um token consegue chegar ao valor nem calcular o hash de um palpite para comparar. Um endereço IP tem um só token, como quer que seja escrito: `::ffff:203.0.113.7` e `203.0.113.7` compartilham um, assim como `2001%3Adb8%3A%3A1` e `2001:db8::1`. O mesmo vale para um endereço de e-mail com codificação percentual e como está escrito, como `jane%40example.com` e `jane@example.com`, ou `jos%C3%A9%40example.com` e `josé@example.com`, para um cartão nos dígitos de outra escrita e em dígitos ASCII, para um cartão escrito numa URL e escrito normalmente, como `4111+1111+1111+1111` e `4111 1111 1111 1111`, para um número digitado inteiramente em largura total e em ASCII, como `＋８１ ３－１２３４－５６７８` e `+81 3-1234-5678`, para um número separado por outro tipo de traço e por hífenes, como `536–22–8731` e `536-22-8731`, para um endereço de e-mail digitado em largura total e em ASCII, como `ｊａｎｅ＠ｅｘａｍｐｌｅ．ｃｏｍ` e `jane@example.com`, e para o que uma regra de **Regex personalizado** encontra, pelo que ela lê. Os registros guardados antes de os tokens terem chave contêm tokens de 8 caracteres, como `[HASHED:8c87b489]`, diferentes dos atuais, de 16 caracteres: até que esses registros cheguem ao fim da retenção, procure os dois. Mudar o `ENCRYPTION_SECRET` muda todos os tokens, e numa instalação auto-hospedada os tokens são só tão secretos quanto ele.
- **Uma regra de endereço IP que suprime ou mascara diz o que custa aos Eventos de segurança.** Onde os [Eventos de segurança](/docs/telemetry/security-events) leem os seus logs ou traces, essa regra diz na linha dela que também oculta endereços dos Eventos de segurança, que assim não conseguem dizer qual endereço bloquear, com **Usar hash**, que muda a regra para **Hash**: as pessoas veem um token em vez do endereço, e os Eventos de segurança ainda veem o endereço. O formulário da regra diz o mesmo sob as ações dela, e **Limpar** aplica hash a um endereço IP ali desde o início.
- **Eventos de segurança ainda pode nomear um endereço IP com hash.** Quando [Eventos de segurança](/docs/telemetry/security-events) lê seus logs ou traces, uma regra de endereço IP que aplica hash também guarda cada endereço que oculta ao lado do seu token, num armazenamento que só as varreduras de Eventos de segurança leem: nenhuma página, busca, exportação, API ou ferramenta de IA consegue lê-lo. Assim, um ataque vindo de um endereço que seus logs mostram só como token ainda nomeia o endereço, e o caso dele diz qual endereço bloquear. Cada endereço é guardado até 30 dias depois da última vez em que foi visto. Uma regra que apaga ou mascara o endereço não guarda nada, e então Eventos de segurança diz que uma regra de mascaramento ocultou o endereço, como faz com um token de mais de 30 dias ou criado antes de os tokens terem uma chave.
- **Eventos de segurança ainda pode nomear um usuário com hash.** Onde [Eventos de segurança](/docs/telemetry/security-events) lê um usuário nos seus logs ou traces, como o `enduser.id` de uma requisição, o usuário de uma chamada de IA ou o principal de um log de auditoria da nuvem, uma regra que aplica hash a ele também guarda o usuário ao lado do seu token, num armazenamento que só as varreduras de Eventos de segurança leem: nenhuma página, busca, exportação, API ou ferramenta de IA consegue lê-lo. Assim, um caso sobre uma conta que seus logs mostram só como token nomeia a conta, e um playbook pode agir sobre ela. Cada usuário é guardado até 30 dias depois da última vez em que foi visto. Um valor com hash onde Eventos de segurança não lê nenhum usuário, como um endereço de e-mail numa mensagem de erro, nunca é guardado, e uma regra que apaga ou mascara não guarda nada. Para tirar uma pessoa dele de vez, registre uma solicitação de apagamento: veja [Apagar uma pessoa](/docs/telemetry/security-events#apagar-uma-pessoa).
- **Listas e valores aninhados também são lidos.** Uma regra lê cada texto dentro de uma lista, de uma lista de listas ou de uma lista de chave-valor, como os valores de um cabeçalho HTTP, e mantém a forma do valor: números e valores verdadeiro ou falso ficam como estão, exceto um número em que uma regra de padrão encontra o seu tipo de dados, como um número de telefone enviado como número ao lado da chave que o nomeia, que é escrito como o texto da regra. Uma regra de **Chaves de atributos sensíveis** também lê as chaves dentro de um valor, então o `password` dentro de uma lista de chave-valor também é ocultado, e ela oculta um número sob uma chave dessas quando a Segurança de dados encontra dados nele, como um cartão ou um SSN enviado como número, `{"card_number": 4111111111111111}`, enquanto uma contagem, um tempo ou as contagens de tokens de uma chamada de IA sob uma chave dessas continuam sendo números. O corpo de um registro enviado como mapa ou como lista é armazenado como seu texto JSON, e uma regra de **Chaves de atributos sensíveis** lê as chaves dentro dele, como faz num corpo escrito em JSON. Uma regra de padrão mantém esse corpo em JSON, e também um atributo escrito em JSON, como as mensagens de uma chamada de IA: ela lê o texto como sua aplicação o escreveu, com uma sequência de escape como `\n` lida como a quebra de linha que representa, e substitui o que encontra apenas dentro de seus textos e números.
- **O JSON dentro de um texto também é lido.** Um texto que é JSON por si só, como um atributo `http.request.body` que contém `{"password":"hunter2"}`, ou a linha `log` de um registro do Fluentd dentro do corpo de um registro, é lido como JSON, até 4 níveis de JSON um dentro do outro, e além disso como texto. Uma regra de **Chaves de atributos sensíveis** oculta os valores sob as chaves que parecem secretas dentro dele, também um cartão ou um SSN enviado como número, e nada mais: seus outros números, espaços e textos ficam como sua aplicação os escreveu. Um texto que só parece JSON, como `{token}`, fica como está.
- **Um valor grande demais para ser lido item por item é lido como texto.** Um valor aninhado a mais de 32 níveis de profundidade, ou que levaria uma entrada a passar de 10.000 valores dentro de suas listas e mapas, é lido e armazenado como seu texto JSON. Uma regra de padrão mascara o que encontra nesse texto, e uma regra de **Chaves de atributos sensíveis** oculta o valor inteiro quando uma palavra como `password` ou `token` aparece nele. No corpo de um registro, e no JSON dentro de um texto, só a parte além desses limites é lida como texto: o resto continua sendo lido chave por chave.
- **As exceções vêm da entrada mascarada.** Uma exceção encontrada em um registro é criada depois do mascaramento, e as regras que mascaram os eventos dos spans também mascaram as exceções registradas neles. Cada exceção continua agrupada pelo que dizia antes do mascaramento, então adicionar uma regra nunca transforma uma exceção que você já tem em uma nova nem dispara **Nova exceção** de novo para ela. Quando uma regra oculta parte do que agrupa uma nova exceção, sua impressão digital é calculada com uma chave do seu projeto, como um token de hash, para que ninguém consiga chegar ao que foi ocultado. Uma exceção criada antes da regra passa para uma impressão digital assim na próxima ocorrência que a regra alterar; as ocorrências registradas antes mantêm a antiga até o fim da retenção delas.
- **As cópias brutas de uma linha de syslog ocultam o que as regras ocultaram nas suas partes.** O syslog guarda os dados estruturados de uma linha RFC 5424 como chegaram em `syslog.structured.raw`, e o syslog enviado por HTTP guarda a linha inteira em `syslog.raw`. Cada cópia é montada de novo a partir do que as regras deixaram dos campos do cabeçalho, de cada parâmetro dos dados estruturados e da mensagem, e depois as regras a leem como leem qualquer atributo. Assim, uma senha que uma regra de **Chaves de atributos sensíveis** oculta em `syslog.structured.auth_1.password`, ou um endereço que uma regra **Apenas o corpo** oculta na mensagem, fica oculto também nas cópias, escrito como o RFC 5424 escreve um valor: `password="[REDACTED\]"`. Uma linha em que as regras não mudam nada mantém as suas cópias como chegou.
- **O ID de sessão de uma entrada é mantido.** Uma regra de **Chaves de atributos sensíveis** oculta uma sessão de login, como um `session_id`, um `sessionid` ou um cookie, mas mantém `session.id` quando ele contém a sessão à qual o registro ou o span pertence: o ID aleatório sob o qual o [Session Replay](/docs/telemetry/session-replay) arquiva a entrada, que a entrada mantém como sua sessão de qualquer forma. O ID de conversa de uma chamada de IA é mantido da mesma forma. Não envie o segredo de uma sessão de login como `session.id`.
- **As Session Replays também são mascaradas.** As regras de mascaramento de registros para todos os serviços também rodam sobre as gravações de Session Replay, além do mascaramento que o gravador faz no navegador. O valor de um campo de formulário, e o que é digitado nele, é lido sob o nome, o id, o autocomplete e o tipo do campo, como o valor de um registro é lido sob a sua chave: uma regra de **Número de telefone** oculta um número nacional digitado em `<input name="phone">`, e uma regra de **Chaves de atributos sensíveis** o valor inteiro de um campo de senha. Uma gravação chega ao OneUptime em partes, e os nomes de um campo são lembrados durante a sessão, então o que é digitado num campo que uma parte mostrou é lido sob esses nomes em todas as partes seguintes. Um número que uma página envia num evento personalizado sob uma chave que nomeia o seu tipo, como `{"phone": 2012345678}`, também é ocultado, assim como um cartão enviado como número sob qualquer chave.
- **As regras rodam na ordem da lista.** Cada regra vê o que as regras anteriores deixaram.
- **Um padrão personalizado leva tempo na proporção da entrada.** Ele mantém a sintaxe e as respostas do JavaScript, lookaheads e lookbehinds incluídos, seja qual for a forma como foi escrito. Uma referência retroativa, como `\1`, não pode ser executada assim: uma regra com uma delas é recusada ao salvar, assim como um padrão grande demais para ser executado. Se encontrar cada correspondência exigisse ler um valor longo repetidas vezes, a regra mascara o valor inteiro. Os filtros de descarte, as regras de mascaramento e os pipelines de um projeto também dividem uma cota de trabalho para cada lote que ele envia, na proporção do tamanho do lote e suficiente para que dezenas de padrões personalizados leiam cada valor. Quando os padrões deles precisam de mais, uma regra de mascaramento personalizada mascara o valor inteiro, e um filtro que não pode ser respondido não se aplica à entrada.

## Verificar o que um filtro descartou

A lista **Filtros de descarte** mostra de cada filtro a contagem **Descartadas** e quando foi o seu **Last Dropped**. **Nothing dropped yet** significa que ele nunca correspondeu. A página de um filtro mostra o mesmo em **Atividade**, atualizado em até um minuto após um descarte. O seu cartão **Condições de filtro** mostra o que ele seleciona, e você pode alterar as condições ali.

## Solução de problemas

:::details Um filtro de descarte não descarta nada
**é igual a**, **não é igual a** e **é um de** comparam o texto exato, incluindo maiúsculas e minúsculas. As gravidades são `Information` e `Warning`, não `INFO` ou `WARN`. Verifique se o filtro está habilitado, e espere um minuto depois de uma alteração.
:::

:::details Faltam registros que eu esperava
Veja a contagem **Descartadas** e a hora do **Last Dropped** de cada filtro de descarte. Desative **Habilitado** naquele de que você suspeita, e os próximos registros voltam a chegar.
:::

:::details Uma regra de mascaramento personalizada mostra Não limpa nada
O padrão dela está vazio, então ela não mascara nada. Edite a regra e dê a ela um padrão que corresponda a pelo menos um caractere.
:::

:::details Uma regra de mascaramento personalizada mostra Oculta valores inteiros
O padrão dela não é uma expressão regular válida, ou não pode ser executado, por exemplo um com uma referência retroativa como `\1`. A regra oculta então por inteiro cada valor que lê, para que nada do que ela deveria ocultar seja armazenado. Edite a regra e dê a ela um padrão que possa ser executado, ou exclua-a. Os valores que ela já ocultou não podem ser recuperados.
:::

:::details Entradas antigas ainda mostram os dados que uma regra nova mascara
As regras de mascaramento agem quando as entradas chegam. As entradas armazenadas antes da regra mantêm o que tinham até o fim da sua retenção. Veja [Retenção de dados](/docs/telemetry/data-retention).
:::

## Próximos passos

:::cards
- [Pipelines de registros](/docs/telemetry/log-pipelines): Analise e enriqueça os registros que você mantém.
- [Explorador de registros](/docs/telemetry/logs-explorer): Pesquise o que foi armazenado.
- [Explorador de traços](/docs/telemetry/traces-explorer): Acompanhe os spans que você mantém.
- [Retenção de dados](/docs/telemetry/data-retention): Decida por quanto tempo eles são mantidos.
:::
