# Marca e domínios da página de status

Sua página de status é a única tela do OneUptime que seus clientes olham, então ela deve ter a sua cara e ficar no seu próprio domínio, como `status.yourcompany.com`. Esta página percorre a página **Marca** cartão por cartão e depois coloca a página de status no seu domínio: adicione o domínio, adicione os registros DNS dele, e o certificado SSL gratuito vem sozinho.

> [!TIP]
> Novo por aqui? Siga primeiro o guia: [Publicar uma página de status](/docs/guides/status-page).

:::cards
- [A página Marca](#a-página-marca): Logotipo, tema, título, favicon, links, rodapé, cores e idiomas.
- [HTML, CSS e JavaScript personalizados](#html-css-e-javascript-personalizados): Tudo o que os controles embutidos não cobrem.
- [Domínios personalizados](#domínios-personalizados): Seu próprio nome de host, com um certificado gratuito.
- [A coluna Status](#ler-a-coluna-status-do-domínio): Em que ponto cada domínio está no caminho para o HTTPS.
:::

## Onde fica cada controle de marca

Abra uma página de status: a seção **Marca** do menu lateral dela tem três itens:

| Página | O que você define ali |
| ---- | ------------------ |
| **Marca** | Logotipo e imagem de capa, o tema (claro, escuro ou conforme o dispositivo de cada visitante), links do cabeçalho, o texto de introdução, a linha de direitos autorais e os links do rodapé. Recolhidos em **Mais configurações**: o título da página e a descrição para buscadores, o favicon, as cores do gráfico de histórico, os idiomas e a indexação em mecanismos de pesquisa. |
| **Domínios personalizados** | Seu próprio domínio, o registro DNS dele e o certificado SSL gratuito dele. |
| **HTML, CSS e JavaScript** | HTML do cabeçalho, HTML do rodapé, CSS personalizado, JavaScript personalizado. |

Três coisas que parecem marca ficam, em vez disso, em **Páginas de status → sua página → Avançado → Configurações** (`{id}/settings`), porque decidem o que a página mostra, e não a aparência dela: a porcentagem geral de tempo de atividade, quais status de monitor contam contra o tempo de atividade e a linha "Powered by OneUptime". As duas primeiras são linhas do cartão **O que sua página de status mostra** dessa tela, e a linha tem um cartão próprio, logo abaixo, recolhido em **Mais configurações**.

A marca ficava dividida entre telas separadas de **Marca essencial**, **Cabeçalho**, **Rodapé**, **Página de visão geral** e **Idiomas**. Os endereços antigos delas (`{id}/header-style`, `{id}/footer-style`, `{id}/overview-page-branding` e `{id}/languages`) agora abrem a página **Marca**, então favoritos e links antigos continuam funcionando.

## A página Marca

**Páginas de status → sua página → Marca → Marca** (`{id}/branding`). Cada cartão salva por conta própria. Depois do logotipo e do tema, os cartões seguem a sua página de status de cima para baixo: os links do cabeçalho, o texto de introdução no topo da visão geral e, depois, o rodapé. O que pouca gente muda fica recolhido em **Mais configurações**, no final: o título e a descrição para buscadores, o favicon, as cores do gráfico de histórico, os idiomas e a indexação em mecanismos de pesquisa.

### Logotipo e imagem de capa

O primeiro cartão, **Logotipo e Imagem de Capa**, tem um botão **Editar imagens** que abre duas etapas:

| Etapa | Campos |
| ---- | ------ |
| **Logotipo** | O envio do logotipo (texto de exemplo `Upload logo`), **Logotipo do tema escuro** (texto de exemplo `Upload logo for the dark theme`), um logotipo opcional feito para um fundo escuro, e **Texto alternativo do logotipo** (texto de exemplo `Logo of My Company`). Deixe o texto alternativo em branco e o título da página de status é usado no lugar dele. |
| **Imagem de capa** | **Capa**, um envio (texto de exemplo `Upload cover image`) para a faixa larga atrás do cabeçalho, e **Texto alternativo da imagem de capa**. Deixe o texto alternativo em branco se a capa for puramente decorativa. |

O logotipo, o logotipo do tema escuro, a imagem de capa e o favicon são arquivos enviados no próprio projeto da página de status, e isso é verificado sempre que um deles é salvo, pelo painel, pela API, pelo Terraform ou por um fluxo de trabalho. Um arquivo enviado em outro projeto é recusado com as mesmas palavras que recebe um arquivo que não existe mais: "The logo's file could not be found. Upload the logo again.", "The dark theme logo's file could not be found. Upload the dark theme logo again.", "The cover image's file could not be found. Upload the cover image again." ou "The favicon's file could not be found. Upload the favicon again." Enviar a imagem de novo pela página resolve.

Sua página de status só mostra imagens do próprio projeto; uma imagem que ela não pode mostrar fica de fora, como se a página não tivesse nenhuma. O painel, a API e o Terraform leem as imagens da página do mesmo jeito: uma imagem de outro projeto volta como nenhuma imagem. Os e-mails que a página envia (aos assinantes, e aos usuários privados sobre o acesso deles) mostram o logotipo do mesmo jeito: um logotipo que a página não pode mostrar também fica de fora deles, em vez de aparecer como uma imagem quebrada.

Esses e-mails levam o logotipo dentro deles, então ele aparece até onde um cliente de e-mail não carrega imagens da internet ou não consegue acessar o OneUptime: um logotipo PNG, JPEG, GIF, WebP ou SVG vai dentro como uma imagem do tamanho do cabeçalho do e-mail. Um logotipo SVG cujas palavras são texto, e não formas, é mostrado a partir do seu endereço, porque o servidor não tem nenhuma fonte para desenhar as palavras: converta o texto em contornos na sua ferramenta de design, ou envie um PNG.

### Tema

O cartão **Tema**, logo abaixo do logotipo, define como a página aparece para os visitantes. Escolha uma das três opções e ela é salva na hora; não há botão **Editar**.

| Opção | O que os visitantes veem |
| ------ | ----------------- |
| **Claro** | A página clara, seja qual for a configuração do dispositivo deles. As páginas de status criadas antes de existir essa opção estão em **Claro**, então continuam com a aparência de sempre. |
| **Escuro** | A página escura, seja qual for a configuração do dispositivo deles. |
| **Conforme o dispositivo de cada visitante** | Clara ou escura, conforme o dispositivo deles está configurado, e muda junto com ele enquanto a página está aberta. Um botão de sol ou de lua no rodapé da página permite ao visitante trocar, e o navegador dele lembra a escolha. |

Na página escura, o logotipo fica sobre um fundo claro, então um logotipo feito para uma página branca continua bem visível. Uma página com um **Logotipo do tema escuro** mostra esse no lugar na página escura, como ele é, sem fundo, no cabeçalho e nas páginas de login. Os e-mails que a página envia sempre mostram o logotipo.

No endereço da página no OneUptime, `/status-page/:id`, uma página em **Claro** ou **Escuro** também tem o botão de sol ou lua no rodapé, para você vê-la no outro tema, com o seu **Logotipo do tema escuro**, antes de escolher. Uma escolha feita ali dura até a página ser recarregada e não é lembrada, então a página sempre abre no próprio tema, para você e para qualquer pessoa que abrir esse endereço. Nos domínios personalizados da página, uma página em **Claro** ou **Escuro** não tem botão.

Uma página de status criada de agora em diante começa com **Conforme o dispositivo de cada visitante**. Pela API e pelo Terraform, o campo é `theme`, com um dos valores `Light`, `Dark` ou `System` (**Conforme o dispositivo de cada visitante**), escritos exatamente assim; qualquer outro valor é recusado. Uma configuração do Terraform que não define nenhum `theme` recebe `Light`, então uma configuração escrita antes dessa opção nunca planeja uma mudança em uma página que gerencia.

O tema vai no HTML da página, então a página é desenhada nele desde o início: uma página escura não pisca em branco enquanto carrega, e o navegador desenha as barras de rolagem, os campos de formulário e, nos celulares, a barra de endereço combinando com ela. Todas as partes da página o seguem, inclusive a página de login de uma página de status privada. As barras de tempo de atividade mantêm as cores que você escolheu. Na página escura, o texto em uma cor de status ganha um tom mais claro dessa cor onde a própria cor seria difícil de ler, e uma barra escura demais para ser vista ganha uma borda mais clara.

O seu CSS e o seu HTML personalizados valem nos dois temas; [HTML, CSS e JavaScript personalizados](#html-css-e-javascript-personalizados) explica como estilizar o escuro.

### Links do cabeçalho

A tabela **Links do Cabeçalho** contém os links do cabeçalho da página de status, como o seu site, a sua documentação ou um portal de suporte. Cada link tem um **Título** e um **Link** (uma URL, texto de exemplo `https://link.com`), e você os reordena arrastando. Sem nenhum, a tabela diz para que eles servem, com **Adicionar: Link do Cabeçalho** abaixo.

To add a tab in the page itself, enter a **Title**, leave **Link** empty, and open **More fields** to enter a **Navigation Path**: `/incidents`, `/announcements`, or `/scheduled-events`. An incident path can select a category, such as `/incidents?category=security` (or `category=uncategorized`). A tab appears only while its destination is published.

The built-in tabs keep working, and selecting the built-in Incidents tab clears the category filter. External links still open in a new tab.

You can add up to three custom tabs and external links in total. Drag them to set their order, or turn on **Hidden** under **More fields** to keep a row without showing it to visitors. Check the live preview after saving.

### Texto de introdução

**Texto de introdução** é a primeira coisa que os visitantes leem na visão geral da página de status, acima dos comunicados, do status geral e dos seus recursos. **Editar texto de introdução** abre um campo markdown. Antes ele se chamava **Descrição da página de visão geral**. Use-o para uma frase de contexto: o que esta página cobre e onde buscar suporte. Uma imagem que você colocar nele é mostrada a todos os visitantes da página.

### Três descrições, três leitores

Uma página de status tem três descrições, cada uma com o nome de quem a lê:

| Campo | Onde é definido | Quem lê |
| --- | --- | --- |
| **Descrição interna** | O cartão **Detalhes da página de status** na **Visão geral** da página | Só a sua equipe. Os visitantes nunca a veem. |
| **Descrição para buscadores** | **Título e descrição para buscadores**, em **Mais configurações** na página **Marca** | Mecanismos de pesquisa e prévias de links. |
| **Texto de introdução** | **Texto de introdução** na página **Marca** | Os visitantes, no topo da página de status. |

Para mudar o que os visitantes leem na página, edite o **Texto de introdução**.

### Rodapé

- **Informações de direitos autorais**: **Editar direitos autorais** abre um campo, **Informações de direitos autorais**, com o texto de exemplo `Acme, Inc.`.
- **Links do rodapé**: o mesmo par **Título** e **Link** dos links do cabeçalho, ordenados arrastando e adicionados com **Adicionar: Link do rodapé**.

Os links do cabeçalho servem para navegar; os do rodapé, para as letras miúdas, como avisos legais, privacidade e termos.

### Mais configurações

A última seção da página fica recolhida em **Mais configurações**, porque pouca gente muda o que há nela. Recolhida, o cabeçalho dela nomeia as suas quatro primeiras seções (**Título e descrição para buscadores**, **Favicon**, **Cor Padrão da Barra** e **Regras de cor das barras**), depois quantas outras há (**Idiomas** e **Indexação em mecanismos de pesquisa**), e mostra cada uma que difere de como uma página de status nova começa: um título da página ou uma descrição para buscadores, um favicon, uma cor padrão da barra diferente do verde com que toda página começa, regras de cor das barras diferentes das recomendadas, um idioma padrão diferente do inglês, uma lista de idiomas mais curta ou a indexação em mecanismos de pesquisa desativada. Clique para abri-la: é um único cartão, com as suas seções uma embaixo da outra, cada uma com seu próprio título, separadas por divisórias.

**Título e descrição para buscadores, e favicon.** São definidos uma vez, se tanto, e nenhum deles é o que os visitantes leem na página, que é o **Texto de introdução**.

- **Título e descrição para buscadores**: o nome da página na aba do navegador e nos e-mails aos assinantes, e a descrição que os mecanismos de pesquisa mostram. **Editar** abre **Título da página** (texto de exemplo `e.g., Acme Status`) e **Descrição para buscadores**. Mecanismos de pesquisa e prévias de links mostram esses textos, então escreva-os para um cliente, não para a sua equipe.
- **Favicon**: **Editar favicon** abre o envio **Favicon**: o pequeno ícone na aba do navegador.

**Cores do gráfico de histórico.** Além do **Tema**, estes são os únicos controles de cor embutidos de uma página de status. Cada barra do histórico de tempo de atividade é um dia.

- **Cor Padrão da Barra**: **Editar cor padrão da barra** abre o seletor **Cor Padrão da Barra**. É a cor de um dia ao qual nenhuma regra de cor das barras corresponde. Toda página de status nova começa com verde.
- **Regras de cor das barras**: uma tabela ordenada de regras que você ordena arrastando. Cada regra tem **Quando a % de tempo de atividade for maior ou igual a** e **Então, use esta cor de barra**; as colunas da tabela dizem `When Uptime Percent >=` e `Then, Bar Color is`. As regras são verificadas de cima para baixo, e a primeira que o tempo de atividade de um dia alcança define a sua cor, então mantenha as porcentagens maiores acima das menores: uma regra abaixo de outra com porcentagem igual ou menor nunca colore um dia. A cor de uma regra nova já vem escolhida, uma que as outras regras ainda não usam; escolha a que você quiser no lugar dela.
- **Prévia das cores das barras**: cada cor que um dia pode ter, como a maioria das pessoas a vê (**Visão de cores completa**) e como as pessoas com daltonismo vermelho-verde a veem (**Deuteranopia (vermelho-verde)**, **Protanopia (vermelho-verde)**). Avisa quando duas cores parecem iguais para elas e quando uma regra nunca colore um dia.

Um dia para o qual a página não tem dados é sempre desenhado em cinza com listras diagonais, digam o que disserem as regras. Sem regras, um dia recebe a cor do status de monitor mais grave que teve, por mais breve que tenha sido: dois minutos em Offline pintam o dia inteiro com a cor de Offline. Por isso uma página de status criada no painel começa com as regras recomendadas, que colorem um dia pelo tempo que ficou fora do ar:

| Quando a % de tempo de atividade é pelo menos | Cor da barra | Em um dia inteiro |
| ------------------------- | --------- | ------------- |
| 100 | `#22c55e` verde | Nenhuma queda |
| 99 | `#fde047` amarelo-claro | Até 14 minutos e 24 segundos fora do ar |
| 95 | `#c2410c` laranja-escuro | Até 72 minutos fora do ar |
| 0 | `#7f1d1d` vermelho muito escuro | Mais de 72 minutos fora do ar |

O tempo de atividade de um dia é medido sobre a parte do dia que tem dados, contando os status escolhidos em **Conta como indisponibilidade**. As cores recomendadas diferem em luminosidade além de tonalidade, então pessoas com daltonismo vermelho-verde, cerca de um homem em cada doze, conseguem diferenciá-las; o verde de Operational e o vermelho de Offline com que os status de monitor começam parecem quase iguais para elas. Uma página criada antes dessas regras, ou pela API ou pelo Terraform, não tem regras até você adicionar alguma: uma tabela **Regras de cor das barras** vazia e **Prévia das cores das barras** oferecem **Usar regras recomendadas**. Pela API, envie `"miscDataProps": {"addRecommendedBarColorRules": true}` com a requisição que cria a página de status.

Quantos dias o gráfico cobre não é definido aqui. Isso é o **Histórico de tempo de atividade** no cartão **O que sua página de status mostra**, em **Avançado → Configurações**, de 1 a 90 dias. Quais status de monitor contam como fora do ar é **Conta como indisponibilidade**, na mesma linha desse cartão.

**Idiomas.** A seção **Idiomas** define o seletor de idioma que os visitantes encontram no rodapé da página. **Editar idiomas** abre dois campos:

| Campo | O que faz |
| ----- | ------------ |
| **Idioma Padrão** | O idioma que os visitantes veem na primeira visita, escolhido em uma lista que nomeia cada idioma na própria língua e em inglês (`Deutsch (German)`). O padrão é o inglês, e os visitantes sempre podem trocar pelo rodapé. Os assinantes também recebem as mensagens nele, a menos que estivessem lendo a página em outro idioma quando se inscreveram. |
| **Idiomas habilitados** | Uma seleção múltipla, texto de exemplo `All languages`. Deixe-a vazia e todos os idiomas compatíveis são oferecidos; escolha alguns e o rodapé lista só esses. |

O OneUptime vem com dezoito idiomas: inglês, alemão, francês, espanhol, italiano, português, holandês, dinamarquês, norueguês, sueco, russo, japonês, coreano, chinês (simplificado), chinês (tradicional), hindi, persa e árabe. O persa e o árabe são lidos da direita para a esquerda, então uma página exibida em um deles é disposta a partir da direita, desde o primeiro momento quando esse idioma é o seu idioma padrão. As barras de tempo de atividade continuam começando à esquerda pelo dia mais antigo.

**Indexação em mecanismos de pesquisa.** Uma chave, **Permitir que mecanismos de pesquisa indexem esta página de status**, decide se o Google, o Bing e outros mecanismos de pesquisa podem listar a página. Ela vem ativada por padrão. Não há botão **Editar**: a chave salva no momento em que você a aciona. Desative-a e a página é servida com `noindex, nofollow` (uma meta tag robots e um cabeçalho `X-Robots-Tag`); qualquer pessoa com o link ainda consegue abri-la. Os mecanismos de pesquisa podem levar algumas semanas para tirar uma página que já indexaram. A chave vale apenas para a página nos domínios personalizados dela. A URL de prévia dela é sempre servida com `noindex, nofollow`, então uma página de status só aparece nos resultados de pesquisa depois que tem um domínio personalizado.

> [!TIP]
> Desative **Permitir que mecanismos de pesquisa indexem esta página de status** enquanto uma página for só interna ou ainda estiver sendo configurada, para que uma página pela metade não comece a aparecer nas buscas pelo nome da sua marca.

## Porcentagem de tempo de atividade e status de indisponibilidade

Os dois ficam na linha **Histórico de tempo de atividade** do cartão **O que sua página de status mostra**, em **Páginas de status → sua página → Avançado → Configurações** (`{id}/settings`). Não há botão **Editar**: cada um salva no momento em que você o altera.

- **Mostrar percentual geral de tempo de atividade**: uma chave, desativada por padrão. Enquanto ela está ativada, **Precisão** ao lado escolhe quantas casas decimais a porcentagem mostra: `99%`, `99.9%`, `99.99%` (o padrão) ou `99.999%`. No OneUptime Cloud, ativar a porcentagem exige o plano **Scale**; a precisão dela pode ser alterada em qualquer plano.
- **Conta como indisponibilidade**: os status de monitor, como etiquetas coloridas, cujo tempo conta contra o tempo de atividade nesta página. É aqui que você decide se, por exemplo, um status degradado conta contra o tempo de atividade. Pelo menos um status continua escolhido.

Antes eram dois cartões próprios, **Porcentagem geral de tempo de atividade** e **Status de monitor de indisponibilidade**, cada um atrás de um botão **Editar**. Veja [Escolher o que aparece na página](/docs/status-pages/index#escolher-o-que-aparece-na-página) para o resto do cartão.

## HTML, CSS e JavaScript personalizados

**Páginas de status → sua página → Marca → HTML, CSS e JavaScript** (`{id}/custom-code`) tem quatro cartões, cada um editado por conta própria e armazenado em uma coluna da página de status:

| Cartão | Coluna | O que contém |
| ---- | ------ | ------------- |
| **HTML do Cabeçalho** | `headerHTML` | HTML mostrado no lugar do cabeçalho da página, com o logotipo e os links do cabeçalho (texto de exemplo `Insert Custom HTML here.`). |
| **HTML do rodapé** | `footerHTML` | HTML mostrado no lugar do rodapé da página, com os links e os seletores de idioma e tema. |
| **CSS Personalizado** | `customCSS` | Estilos para a página inteira (texto de exemplo `Insert Custom CSS here.`). |
| **JavaScript Personalizado** | `customJavaScript` | Um script que a página executa (texto de exemplo `Insert Custom JavaScript here.`). |

> [!IMPORTANT]
> HTML, CSS e JavaScript personalizados só são servidos em um domínio personalizado verificado. Eles ficam desativados no endereço padrão `/status-page/:id`, porque esse endereço compartilha a origem com sessão iniciada do OneUptime.

No OneUptime Cloud, adicionar ou alterar qualquer um deles exige o plano **Growth**. Esvaziar um deles funciona em qualquer plano, então o código personalizado que um período de teste adicionou sempre pode ser removido.

**Não há seletor de cor da marca.** Além do **Tema**, que deixa a página clara ou escura, os únicos controles de cor embutidos, em qualquer lugar, são **Cor Padrão da Barra** e as regras de cor das barras do gráfico de histórico, em **Mais configurações** na página **Marca**. Fontes, cores de fundo, cores de destaque e ajustes de layout passam todos pelo **CSS Personalizado**. Se você estava procurando um campo de "cor da marca", esta é a resposta: ele não existe, e esta caixa é a forma de fazer isso.

**Código personalizado no tema escuro.** O seu CSS e o seu HTML personalizados valem nos dois temas. Enquanto a página está escura, o elemento `<html>` dela tem a classe `dark`, então uma regra CSS que começa com `html.dark` estiliza só o tema escuro: `html.dark .my-banner { background: #1e293b; }`. Uma regra sem isso vale nos dois, então uma cor de fundo ou de texto que você define para a página clara continua também na escura: confira o seu CSS personalizado nos dois temas. Se a página tem CSS personalizado ou HTML personalizado no cabeçalho ou no rodapé, o cartão **Tema** avisa isso abaixo das opções.

> [!WARNING]
> O JavaScript personalizado roda nos navegadores dos seus visitantes, em uma página que as pessoas abrem justamente quando acham que algo quebrou. Mantenha-o pequeno, hospede você mesmo o que ele carrega quando puder, e teste-o antes de depender dele.

## Domínios personalizados

Por padrão, uma página de status pode ser acessada pela URL de prévia mostrada na tela **Visão geral** dela. Para colocá-la no seu próprio nome de host, vá para **Páginas de status → sua página → Marca → Domínios personalizados** (`{id}/domains`).

O cartão **Domínios personalizados** diz o que fazer: aponte o registro CNAME de cada domínio para o registro CNAME de páginas de status da sua instalação, e o OneUptime emite o certificado SSL do domínio e o renova para você. Sem nada configurado, a tabela diz **Ainda não há domínios personalizados**, com **Adicionar domínio personalizado** abaixo. A tabela tem duas colunas, **Domínio** e **Status**, e filtros para **Domínio**, **CNAME válido** e **SSL provisionado**.

Colocar a página no seu domínio leva três etapas, todas nesta página, e só as duas primeiras são com você:

1. **Adicionar o domínio**: digite o endereço que as pessoas vão abrir, como `status.yourcompany.com`.
2. **Adicionar os registros DNS dele** no seu provedor de DNS. A caixa de diálogo **Configuração de DNS** mostra esses registros: um registro CNAME para o endereço e, na primeira vez que o projeto usa um domínio, um registro TXT que mostra que o domínio é do projeto.
3. **O certificado SSL gratuito é emitido automaticamente** assim que os registros são encontrados. Não há botão para apertar.

```mermaid title="De um novo domínio personalizado ao HTTPS"
flowchart TB
    A["Digitar o endereço"] --> B["Configuração de DNS mostra os registros"]
    B --> C["Adicioná-los no provedor de DNS"]
    C --> D{"Registros encontrados?"}
    D -->|"Ainda não"| E["Verificar agora diz o que encontrou"]
    E --> D
    D -->|"Sim"| F["Domínio verificado"]
    F --> G["Certificado gratuito pedido ao Let's Encrypt"]
    G --> H["Servido em HTTPS, geralmente em até 15 minutos"]
```

### Antes de começar

- **Sua instalação precisa de um registro CNAME de páginas de status.** O OneUptime Cloud tem um. Em uma instalação auto-hospedada, defina-o como um nome de host que aponta para o seu servidor OneUptime (um registro A), e garanta que o servidor responda nas portas 80 e 443: é por elas que os visitantes e o Let's Encrypt chegam a cada domínio personalizado. Sem ele, o cartão e a caixa de diálogo **Configuração de DNS** dizem "Custom Domains not enabled for this OneUptime installation" em vez de mostrar um registro.
- **Um servidor auto-hospedado é verificado primeiro.** **Adicionar domínio personalizado** e **Configuração de DNS** dizem do que o servidor ainda precisa antes que qualquer domínio personalizado possa funcionar, sob "This server is not ready for custom domains yet": se a configuração do registro CNAME está definida, se o nome de host dela resolve, se ele chega a este OneUptime pela porta 80 e aceita conexões na porta 443, e se o servidor emite certificados gratuitos. Cada linha diz o que mudar e onde. As verificações rodam a partir do próprio servidor, então pessoas fora da sua rede precisam chegar ao nome de host pelas mesmas portas.

:::tabs
@tab Docker Compose
```ini title="config.env"
STATUS_PAGE_CNAME_RECORD=oneuptime.yourcompany.com
```
@tab Kubernetes
```yaml title="values.yaml"
statusPage:
  cnameRecord: oneuptime.yourcompany.com
```
:::

### Adicionar o domínio

:::steps
#### Abrir Adicionar domínio personalizado

Em **Domínios personalizados**, clique em **Adicionar domínio personalizado**. A caixa de diálogo pede uma só coisa.

#### Digitar o endereço

Em **Domínio** (texto de exemplo `status.example.com`), digite o endereço completo que as pessoas vão abrir, como `status.yourcompany.com`. Um link colado também funciona: só o nome de host dele é mantido. Para usar a raiz de um domínio, digite o próprio domínio.

#### Manter o certificado gratuito, ou enviar o seu

**Mais campos** começa recolhido, e o cabeçalho dele diz qual certificado o domínio vai usar: "Emitimos um certificado SSL gratuito para este domínio e o renovamos automaticamente." Abra-o só para usar um certificado seu: ative **Carregar Certificado Personalizado** e cole o **Certificado** e a **Chave privada do certificado** em formato PEM. Os dois passam então a ser obrigatórios. A chave é armazenada criptografada e nunca mais é mostrada. Um certificado e uma chave que não combinam são recusados, com o motivo abaixo do campo errado. O mesmo vale para um certificado que expirou ou ainda não é válido, e para um cujos nomes não cobrem o domínio: um certificado curinga cobre os nomes um nível abaixo do nome dele.

#### Continuar

Clique em **Continuar**. Se o projeto já verificou o domínio em que o endereço está, o domínio é adicionado e a **Configuração de DNS** dele se abre, com o registro CNAME a adicionar. Se não, o OneUptime adiciona esse domínio em **Configurações do projeto → Avançado → Domínios**, e a **Configuração de DNS** se abre com os dois registros, para você verificar o domínio ali mesmo, sem sair da página.
:::

O nome completo de um domínio é fixado quando você o adiciona, então **Editar** muda só o certificado dele. Em um domínio que serve o seu próprio certificado, **Chave privada do certificado** fica vazia na caixa de diálogo **Editar**: deixe-a em branco para manter a chave armazenada, que é tudo de que um certificado renovado com a mesma chave precisa, ou cole uma chave nova. Em um domínio com o certificado gratuito, ativar **Carregar Certificado Personalizado** pede a chave. Para usar outro endereço, adicione esse e exclua o antigo. Um nome que um painel ou um formulário já usa, em qualquer projeto, é recusado: um domínio mostra uma única página de status, um único painel ou um único formulário.

Adicionar um domínio ao projeto exige permissão para criar domínios do projeto (**Create Domain**, ou Proprietário do projeto ou Administrador do projeto), e verificá-lo exige **Edit Domain**. Sem elas, a caixa de diálogo diz quem pode fazer isso.

### Configuração de DNS e verificação

A caixa de diálogo **Configuração de DNS** mostra cada registro que ainda falta no seu provedor de DNS, um campo por linha, cada um com um botão de copiar:

| Registro | **Tipo** | **Nome** | **Valor** |
| ------ | -------- | -------- | --------- |
| Mostra que o domínio é do projeto, até ele ser verificado | `TXT` | O domínio, por exemplo `yourcompany.com` | O texto de verificação dele, `oneuptime-verification-…` |
| Aponta o endereço para o OneUptime | `CNAME` | O endereço completo, por exemplo `status.yourcompany.com` | O registro CNAME de páginas de status da sua instalação |

Você adiciona o registro TXT uma vez por domínio: cada endereço seguinte nele só precisa do próprio registro CNAME. Para um endereço sob o domínio, os dois ficam em nomes diferentes, porque um nome com um registro CNAME não pode ter nenhum outro registro; para a raiz do domínio, o registro ALIAS ou de achatamento de CNAME fica ao lado do registro TXT.

> [!NOTE]
> Para um domínio raiz, sem subdomínio, a caixa de diálogo acrescenta uma observação: muitos provedores de DNS não permitem um registro CNAME ali. Use no lugar dele o registro ALIAS, ANAME ou de achatamento de CNAME do seu provedor, com o mesmo valor.

Clique em **Verificar agora** para consultar os registros na hora. Ele verifica primeiro o registro TXT e, assim que o encontra, adiciona o domínio à página de status e verifica o registro CNAME dele. Cada registro então mostra o próprio status, **Encontrado**, **Valor incorreto**, **Ainda não encontrado** ou **Não foi possível verificar**, e embaixo o que o OneUptime consultou e o que voltou, com o que mudar:

- "Consultamos o registro CNAME de status.yourcompany.com e não obtivemos nada." O registro ainda não está lá, ou ainda não está visível: um registro novo pode demorar um pouco para aparecer.
- "Consultamos o registro CNAME de status.yourcompany.com e obtivemos other.example.net, mas esperávamos oneuptime.yourcompany.com." O registro aponta para outro lugar: mude o valor dele.
- "Consultamos o registro CNAME de status.yourcompany.com e não obtivemos nada, mas o nome responde com o endereço 203.0.113.10." O nome tem um registro A, ou o provedor de DNS dele o passa por um proxy ou o achata (a nuvem laranja da Cloudflare faz isso), o que esconde o registro CNAME de todo mundo: substitua o registro A, ou coloque o nome em DNS only.

O OneUptime segue toda a cadeia de CNAME, então conta um registro que aponta para um nome seu, que por sua vez aponta para o registro da sua instalação. Também conta um nome cujas requisições chegam ao OneUptime, mesmo quando o provedor de DNS dele esconde o registro CNAME.

Assim que o registro CNAME é encontrado, a caixa de diálogo diz "Seu registro CNAME está verificado." e o que acontece em seguida com o certificado. O certificado gratuito é pedido nesse momento. Se as requisições para o endereço ainda não chegarem ao OneUptime, por exemplo porque um proxy na frente de um servidor auto-hospedado não repassa o endereço, a caixa de diálogo avisa: o certificado não pode ser emitido até que elas cheguem.

O OneUptime verifica o registro CNAME de cada domínio não verificado e verifica o seu assim que ele está no ar, quer você volte ou não: a cada 15 minutos na primeira hora depois que o domínio é adicionado, a cada hora no primeiro dia, diariamente nos primeiros 30 dias e semanalmente depois disso. Editar o domínio, ou um **Verificar agora** que não encontra nenhum registro, faz isso recomeçar. Até que um domínio esteja verificado e o certificado dele esteja pronto, a linha dele tem uma ação **Configuração de DNS** que abre a mesma caixa de diálogo. Em um domínio verificado cujo pedido de certificado continua falhando, ou cujo certificado expirou, **Verificar agora** ali pede de novo e mostra por que o último pedido falhou. Ele faz no máximo um pedido por domínio a cada 15 minutos; nesse meio-tempo, o OneUptime continua tentando sozinho.

### Certificados SSL

Todo domínio personalizado recebe um certificado gratuito do Let's Encrypt, emitido e renovado automaticamente. Não há nada para clicar:

- **Verificar agora** pede o certificado no momento em que o registro é encontrado. A caixa de diálogo então diz que o certificado costuma estar no ar em até 15 minutos.
- Quando uma verificação programada verifica um domínio, ela pede o certificado do domínio na mesma verificação.
- A renovação é automática, bem antes de o certificado expirar. Se o seu DNS não responder por um momento enquanto um certificado está sendo renovado, o certificado continua sendo servido e é renovado em uma tentativa posterior. Uma verificação de DNS que falha nunca remove um certificado que ainda é válido.

Um certificado novo é servido em até 15 minutos depois de emitido, porque essa é a frequência com que os certificados são gravados nos servidores que respondem pelo seu domínio. A coluna Status diz _geralmente_ em até 15 minutos: quando muitos domínios estão esperando ao mesmo tempo, eles são processados alguns de cada vez.

Todo certificado do OneUptime é pedido por uma conta compartilhada do Let's Encrypt, e o Let's Encrypt limita quantos pedidos novos uma conta pode fazer em pouco tempo, e quantas vezes um pedido para o mesmo domínio pode falhar. O OneUptime mantém todos os seus pedidos (domínios novos, **Verificar agora**, reemissões e renovações) dentro desses limites em conjunto, e as renovações sempre vêm primeiro, então uma enxurrada de domínios novos nunca atrasa as renovações que mantêm os domínios existentes no ar.

Se um pedido falhar, a coluna Status do domínio diz isso, com o motivo na linha de baixo, e **Verificar agora** em **Configuração de DNS** também mostra. O OneUptime continua tentando sozinho, esperando um pouco mais depois de cada falha seguida, para que um domínio cujo pedido continua falhando não gaste os pedidos de que todos os outros domínios precisam. As causas mais comuns são um registro CAA no seu domínio que não permite `letsencrypt.org` e, em uma instalação auto-hospedada, um servidor que o Let's Encrypt não consegue alcançar na porta 80; em uma instalação auto-hospedada, os logs do worker têm os detalhes. Depois de corrigir a causa, clique em **Verificar agora** para pedir de novo na hora. Ele faz no máximo um pedido por domínio a cada 15 minutos; um clique nesse intervalo mostra como foi o último pedido.

Se você enviou o seu próprio certificado em **Mais campos**, o OneUptime serve esse, em até 15 minutos depois de salvar. Envie o substituto dele antes que ele expire, editando o domínio.

Quando um domínio está prestes a deixar de abrir por HTTPS por uma causa que só o seu projeto pode corrigir, os Proprietários do projeto recebem um e-mail com o nome do domínio, o motivo, a data em que ele para de funcionar e a página **Domínios personalizados** dele, e a Saúde da configuração do projeto diz isso no topo. Isso acontece com um certificado gratuito que não consegue ser renovado há um dia e tem menos de três semanas pela frente, com um registro CNAME que não aponta mais para o OneUptime enquanto o certificado ainda é servido, ou com um certificado que você carregou e que expira em até 30 dias, e de novo em até 7. Cada caso é avisado uma vez, em no máximo um e-mail por dia. Um servidor auto-hospedado não envia esse e-mail com `CUSTOM_DOMAIN_CERTIFICATE_EMAILS=false` (`letsEncrypt.customDomainCertificateEmails: false` no chart Helm).

Uma instalação auto-hospedada emite certificados gratuitos quando tem uma chave de conta do Let's Encrypt. Com `PROVISION_SSL=true` (`ssl.provision` no chart Helm), o OneUptime cria uma e a guarda. Atrás de um proxy seu, `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt` (`letsEncrypt.enabled: true` no chart Helm) faz o mesmo: os domínios personalizados precisam então chegar ao próprio servidor nas portas 80 e 443. `LETS_ENCRYPT_ACCOUNT_KEY` (`letsEncrypt.accountKey` no chart Helm) define uma chave sua em vez disso. Sem nenhum desses, ela não emite certificados gratuitos. Ali, um domínio fica no ar assim que o registro CNAME é verificado, e a coluna Status diz isso: sirva o HTTPS dele no seu próprio proxy ou balanceador de carga, ou envie um certificado em **Mais campos**.

### Reemitir um certificado

A renovação automática cobre o caso comum, mas às vezes você quer um certificado novinho agora mesmo: uma chave privada que você prefere não manter, um certificado de que o seu próprio scanner não gosta, ou um domínio que mudou na origem. Assim que um certificado gratuito foi pedido para um domínio, a linha dele mostra uma ação **Reissue SSL**.

A caixa de diálogo dela, **Reissue SSL Certificate for this Status Page**, pede ao Let's Encrypt um certificado novo para o domínio e substitui por ele o que está sendo servido. Enquanto isso, sua página de status continua no ar com o certificado existente, e o certificado novo é servido em até 15 minutos. Clique em **Reissue SSL Certificate** para pedi-lo.

> [!NOTE]
> Um domínio só pode ser reemitido uma vez a cada 24 horas. O Let's Encrypt limita quantas vezes o mesmo domínio pode ser emitido, e todo certificado do OneUptime é pedido por uma conta compartilhada, inclusive as renovações automáticas que mantêm no ar as páginas de todos os outros. Dentro desse intervalo, a caixa de diálogo diz quanto tempo falta em vez de fazer o pedido. Se um certificado para o domínio estiver sendo pedido naquele momento, ou se os pedidos do Let's Encrypt da instalação estiverem esgotados no momento, a caixa de diálogo diz isso, nada é pedido e o clique não conta como a sua reemissão.

A ação não aparece em um domínio que usa um certificado que você enviou: não há certificado do Let's Encrypt para reemitir, então envie um novo editando o domínio. Ela também não aparece antes de o primeiro certificado do domínio ser pedido, o que acontece sozinho assim que o registro CNAME dele é verificado.

O mesmo botão, com o mesmo limite de 24 horas, fica nos domínios personalizados dos painéis, em **Painéis → seu painel → Link público → Domínios personalizados**, que funcionam do mesmo jeito que os domínios personalizados das páginas de status: veja [Compartilhamento e painéis públicos](/docs/dashboards/sharing#domínios-personalizados).

### Ler a coluna Status do domínio

A coluna **Status** diz em que ponto cada domínio está no caminho para o HTTPS, em um de dez estados. Quando um pedido falhou, o motivo está na linha de baixo.

| O que a coluna Status diz | O que significa |
| --------------------------- | ------------- |
| Aguardando o DNS: adicione o registro CNAME. | O registro CNAME ainda não foi encontrado. Abra **Configuração de DNS** para ver o registro, adicione-o no seu provedor de DNS e depois clique em **Verificar agora** ou espere a próxima verificação programada. |
| Emitindo um certificado gratuito, geralmente em até 15 minutos. | O registro está verificado, e o certificado está sendo pedido ou gravado. Não há nada a fazer. |
| Ainda não foi possível emitir um certificado gratuito. Continuamos tentando. | O registro está verificado, mas o pedido do certificado dele falhou, pelo motivo indicado na linha de baixo. Corrija a causa, depois abra **Configuração de DNS** e clique em **Verificar agora** para pedir de novo na hora. |
| Certificado expirado. Continuamos tentando renová-lo. | O certificado do domínio expirou porque as renovações dele falharam. Abra **Configuração de DNS** e clique em **Verificar agora** para renová-lo na hora e ver por quê. |
| Certificado emitido, renovado automaticamente. | Pronto. O domínio serve o certificado dele em HTTPS, e o OneUptime o renova. |
| Certificado emitido, mas a renovação falhou. Continuamos tentando. | O domínio ainda serve um certificado válido, mas a última renovação dele falhou, pelo motivo indicado na linha de baixo. O OneUptime tenta de novo bem antes de o certificado expirar. |
| Usa o seu certificado carregado. | O registro está verificado, e o domínio é servido com o certificado que você enviou. |
| O certificado carregado expira em breve. Carregue um renovado. | O certificado que você carregou expira em até 30 dias, na data da linha de baixo. Edite o domínio e cole o certificado renovado antes disso. A Saúde da configuração do projeto também avisa. |
| O certificado carregado expirou. Carregue um renovado. | O certificado que você carregou expirou na data da linha de baixo, então os navegadores recusam o domínio. Edite o domínio e cole o certificado renovado. |
| Verificado. Usa o HTTPS do seu próprio proxy. | Numa instalação auto-hospedada sem chave de conta do Let's Encrypt, o registro está verificado e o domínio está no ar. O HTTPS dele fica por conta do seu próprio proxy, a menos que você envie um certificado. |

:::details Um domínio continua em "Aguardando o DNS" muito depois de eu adicionar o registro
Abra **Configuração de DNS** e clique em **Verificar agora**: embaixo do registro, ele diz o que o OneUptime consultou e o que voltou. Verifique se o nome do registro é o domínio completo, como `status.yourcompany.com`, e se o valor dele corresponde ao registro CNAME da sua instalação. Se ele disser que o nome responde com um endereço, o nome tem um registro A ou passa pelo proxy do provedor de DNS dele: substitua o registro A, ou coloque o nome em DNS only. Em um domínio raiz, use um registro ALIAS, ANAME ou CNAME achatado.
:::

:::details A coluna Status diz que não foi possível emitir um certificado gratuito
A coluna Status dá o próprio motivo do Let's Encrypt e o que fazer a respeito: muitas vezes um registro CAA no seu domínio que deixa `letsencrypt.org` de fora ou, em uma instalação auto-hospedada, um servidor que não responde na porta 80. Corrija a causa e depois clique em **Verificar agora** em **Configuração de DNS** para pedir de novo.
:::

### Quem pode verificar e reemitir

**Verificar agora**, pedir o certificado de um domínio e **Reissue SSL** alteram o domínio, então exigem permissão para editá-lo: **Edit Status Page Domain**, ou um papel que a inclua (Proprietário do projeto, Administrador do projeto, Membro do projeto, Administrador de páginas de status ou Membro de páginas de status).

Quem só pode ler o domínio, como um Visualizador ou um Visualizador de páginas de status, ainda vê a coluna **Status** e o registro a adicionar em **Configuração de DNS**. Para essas pessoas, **Verificar agora** e **Reissue SSL** ficam bloqueados e dizem qual permissão é necessária. O OneUptime continua verificando cada domínio e pedindo o certificado dele sozinho de qualquer forma.

O mesmo vale para as chaves de API. Uma chave que só pode ler os domínios das páginas de status não consegue chamar `verify-cname`, `check-dns`, `order-ssl` nem `reissue-ssl` em `/status-page-domain`. Dê a ela **Read Status Page Domain** e **Edit Status Page Domain** se precisar. Quando o registro não é encontrado, `verify-cname` recusa informando o que consultou e o que voltou, com as mesmas palavras que a **Configuração de DNS** mostra; `check-dns` responde de qualquer forma para cada registro que consultou.

## Powered by OneUptime

A linha "Powered by OneUptime" não é uma configuração de marca. Ela tem um cartão próprio, **Powered by OneUptime**, recolhido em **Mais configurações** abaixo do cartão **O que sua página de status mostra**, em **Páginas de status → sua página → Avançado → Configurações** (`{id}/settings`): **Mostrar a marca Powered By OneUptime**, ativada por padrão. Desative-a para esconder a linha; ela salva na hora. No OneUptime Cloud, escondê-la exige o plano **Scale**. Na hospedagem própria, escondê-la faz parte da Enterprise Edition: na Community Edition, todas as páginas de status mostram a linha.

## Próximos passos

:::cards
- [Visão geral das páginas de status](/docs/status-pages/index): O que a página mostra e quem pode vê-la.
- [Recursos e grupos da página de status](/docs/status-pages/resources-and-groups): Escolha o que os visitantes realmente veem na página.
- [Assinantes e comunicados](/docs/status-pages/subscribers): Os e-mails que levam o seu logotipo e apontam para o seu domínio.
- [API pública](/docs/status-pages/public-api): Leia a página como JSON, também no seu próprio domínio.
:::
