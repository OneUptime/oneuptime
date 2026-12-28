# Como o OneUptime chega até você

O OneUptime chega até você de duas formas. Ele aciona você quando um incidente ou alerta dispara enquanto você está de plantão, e mantém você a par do que é seu: uma nota no seu incidente, um monitor que mudou de status, o seu próximo turno. As duas chegam aos endereços que você mantém em **Configurações do usuário**, projeto por projeto. Esta página explica como as peças se encaixam, onde ficam e com o que você começa.

:::cards
- [Três páginas, três perguntas](#três-páginas-três-perguntas): Métodos, regras de plantão e configurações de notificação, e o que cada um decide.
- [Onde encontrá-los](#onde-encontrá-los): As páginas das configurações do usuário, seção por seção.
- [Com o que você começa](#com-o-que-você-começa): Os métodos, regras e configurações que um novo membro recebe.
- [Quando nenhuma regra corresponde](#quando-nenhuma-regra-corresponde): Como um acionamento chega até você mesmo assim, e quem fica sabendo.
- [O idioma dos seus acionamentos](#o-idioma-dos-seus-acionamentos): Acionamentos no idioma que você escolheu, e o que fica em inglês.
:::

## Como funciona

```mermaid title="Duas formas de o OneUptime chegar até você, pelos mesmos métodos"
flowchart TB
    page["Um incidente ou alerta<br/>aciona você no plantão"] --> rules["Suas regras de plantão"]
    owned["Algo acontece com<br/>um registro seu"] --> settings["Suas configurações<br/>de notificação"]
    rules --> methods["Seus métodos<br/>verificados: e-mail,<br/>telefone, push, chat"]
    settings --> methods
```

- Uma política de plantão aciona você quando uma das regras de escalonamento dela nomeia você, uma equipe da qual você faz parte ou uma escala em que você está de plantão. Suas regras de plantão decidem então quais dos seus métodos o OneUptime tenta, e depois de quanto tempo.
- Quando algo acontece com um registro seu, ou com os seus turnos, suas configurações de notificação decidem por quais canais a novidade vai.
- Em ambos os casos, o OneUptime só usa métodos que você verificou, no projeto de onde vem o acionamento ou a novidade.

## Três páginas, três perguntas

| Página | O que ela guarda | A pergunta que ela responde |
| --- | --- | --- |
| **Métodos de notificação** | Seus endereços de e-mail, números de telefone, números do WhatsApp, contas do Telegram, Slack, Microsoft Teams e Mattermost, dispositivos push e webhooks | Onde o OneUptime pode me encontrar? |
| **Como me contatar** | Para cada tipo de acionamento e cada gravidade, qual método tentar e depois de quanto tempo | Como sou acionado enquanto estou de plantão? |
| **Configurações de notificação** | Para cada evento sobre um registro seu ou sobre os seus turnos, quais canais usar | Do que mais fico sabendo, e onde? |

Elas são separadas de propósito. Ativar todos os canais em **Configurações de notificação** nunca aciona você, e um método que você não verificou nunca é usado, seja o que for que suas regras digam.

> [!IMPORTANT]
> Métodos, regras e configurações pertencem a um projeto. Configure-os em cada projeto em que você trabalha: **Configurações do usuário** sempre mostra o projeto em que você está.

## Onde encontrá-los

Abra **Configurações do usuário**, à direita da barra abaixo da barra superior. O menu lateral reúne tudo sobre como o OneUptime chega até você:

| Seção | Páginas |
| --- | --- |
| **Primeiros passos** | **Integração guiada**: um passo a passo de como o OneUptime alcança você; **Lista de configuração**: o que falta configurar, na ordem que importa |
| **Alertas e notificações** | **Métodos de notificação**, **Como me contatar**, **Configurações de notificação** e **Preferências de e-mail**, que define quantos e-mails as suas novidades somam |
| **Acionamentos e chamadas** | **Registros de plantão**: cada vez que você foi acionado neste projeto, e o que foi enviado; **Números de telefone recebidos**: o número em que uma política de chamadas recebidas liga para você |
| **Perfil e calendário** | **Feed de calendário**: os seus turnos no seu app de calendário, e lembretes antes de começarem; **Campos personalizados**: dados que o seu projeto pede aos membros |
| **Espaço de trabalho** | **Slack**, **Microsoft Teams**, **Mattermost** e **Matrix**: a sua própria conta, em cada espaço de trabalho que o projeto conectou |

**Primeiros passos** e **Alertas e notificações** ficam abertas; as outras seções começam recolhidas, e uma seção se abre sozinha quando você está em uma das páginas dela. **Espaço de trabalho** só aparece quando o projeto conectou o Slack, o Microsoft Teams, o Mattermost ou o Matrix.

Proprietários do projeto e Administradores do projeto também podem ver a sua configuração: em **Usuários**, eles abrem a sua linha e a seção **Plantão** dela, com **Prontidão**, **Métodos de notificação** e **Como me contatar**. Eles podem adicionar um método para você ali, mas o código vai para o próprio método, então só você pode verificá-lo. Em um servidor auto-hospedado cujo administrador permita, nenhum código é enviado a um número de SMS ou de chamada telefônica que eles adicionem, e esse número pode acionar você antes de você verificá-lo, marcado **Não verificado** em Como me contatar: veja [As regras de um colega](/docs/notifications/on-call-rules#as-regras-de-um-colega).

## Com o que você começa

Quando você entra em um projeto com um e-mail de login verificado, o OneUptime configura você para que um acionamento sempre consiga chegar até você:

1. O seu e-mail de login é adicionado como método de e-mail verificado.
2. Para cada gravidade, em cada uma das quatro abas de **Como me contatar**, uma regra envia um e-mail assim que você é acionado.
3. Um conjunto de novidades sobre o que é seu, e sobre os seus turnos, fica ativado por e-mail. Veja [Configurações de notificação](/docs/notifications/notification-settings#o-que-fica-ativado-para-um-novo-membro).

Cada método que você verificar depois recebe as mesmas regras: uma regra para cada gravidade, enviada assim que você é acionado. Então verificar um número de telefone para SMS significa que todo acionamento também manda um SMS para você. Para deixar o SMS só para acionamentos críticos, exclua as regras de SMS das outras gravidades. Veja [Como me contatar](/docs/notifications/on-call-rules#as-regras-com-que-você-começa). Quando o seu projeto tem uma sequência padrão, o seu e-mail e cada método que você verificar a seguem em vez disso: veja [A sequência padrão](/docs/notifications/on-call-rules#a-sequência-padrão).

## A lista de configuração

**Configurações do usuário → Lista de configuração** abre **Your setup checklist**: tudo de que o OneUptime precisa para chegar até você, na ordem que importa. Um passo leva à página que o resolve, e **Verificar de novo** lê tudo de novo.

| Seção | O que ela verifica |
| --- | --- |
| **So we can reach you** | Você tem um método, cada método adicionado está verificado, pelo menos um deles está em um canal que o projeto ativou, e nenhum é um número ou endereço de e-mail cujos últimos acionamentos não foram entregues |
| **How you want to be paged** | Cada gravidade tem uma regra, em cada uma das quatro abas de **Como me contatar** |
| **Staying informed** | Você fica sabendo quando um turno começa, e cada canal que você ativou em **Configurações de notificação** tem um método verificado por trás |
| **Nice to have** | Um número para chamadas recebidas, as suas contas do Slack e do Microsoft Teams, um link de calendário e os seus campos de perfil |

**Staying informed** só aponta o push para uma atualização que não chega até você de nenhuma outra forma: cada atualização que um novo membro recebe por push chega também por e-mail.

**Nice to have** não conta na barra de progresso, nem um passo que só outra pessoa pode resolver. A linha do topo resume tudo:

| Título | O que significa |
| --- | --- |
| **Tudo pronto** | Os acionamentos chegam até você, e não falta nada |
| **Algumas coisas ainda precisam ser configuradas** | Uma gravidade não tem regra, ou um passo ainda não foi feito |
| **Ainda não há como entrar em contato com você** | Nenhum dos seus métodos pode ser usado: nenhum está verificado, ou cada um verificado está em um canal que este projeto desativou ou é um número ou endereço de e-mail cujos últimos acionamentos não foram entregues |
| **Você está configurado e não está de plantão agora** | Tudo está pronto para o dia em que uma política nomear você |

Enquanto restar um passo, as **Configurações do usuário** abrem nesta lista, e em **Métodos de notificação** quando não restar nada essencial. Um link para qualquer outra página das **Configurações do usuário** continua abrindo essa página.

Quando você está em uma política de plantão e a sua configuração não está concluída, o sino no topo de cada página mostra **Conclua a configuração das suas notificações**, e por quê: os seus últimos acionamentos não foram entregues, nada consegue chegar até você, uma gravidade não tem regra, ou o seu projeto pede um método de telefone que você não verificou. Ele abre esta lista, ou **Como me contatar** para o telefone. **Ocultar por uma semana** esconde o aviso neste navegador, e ele some sozinho assim que a sua configuração estiver concluída.

## Quando nenhuma regra corresponde

Um acionamento pode chegar até você para um tipo e uma gravidade para os quais você não tem regra: por exemplo, uma gravidade adicionada depois que você entrou. Ou cada uma das suas regras para ela usa um canal desligado, como SMS em um projeto com SMS desligado, ou indica um método que não pode mais ser usado, como um celular que não recebe mais notificações. O OneUptime aciona você mesmo assim, pelo que você verificou:

1. Cada método gratuito que você tem: dispositivos push, endereços de e-mail, Slack, Microsoft Teams e Mattermost. Slack e Microsoft Teams só são usados enquanto a conexão do projeto com eles funcionar.
2. Se você não tem nenhum desses, um método pago, nesta ordem: SMS, uma chamada telefônica, WhatsApp, Telegram. É o primeiro que você verificou, em um canal que o projeto ativou.
3. Se você também não tem nenhum desses, um webhook.

Você recebe um e-mail avisando, e também os proprietários da política de plantão, ou os Proprietários do projeto se a política não tiver. Se não houver nada verificado, o acionamento não pode ser entregue, e o e-mail diz isso. Ele também diz isso, e por quê, quando nenhum desses métodos aceitou o acionamento. Esses e-mails ficam retidos enquanto os acionamentos continuam chegando, para que uma tempestade de acionamentos não vire uma tempestade de e-mails. Para adicionar a regra que falta, veja [Como me contatar](/docs/notifications/on-call-rules#quando-uma-gravidade-não-tem-regra).

## O idioma dos seus acionamentos

Seus acionamentos são escritos no seu idioma: o que você escolhe no menu de idiomas no rodapé de qualquer página, ou em **Idioma** em **Perfil do usuário**. Até você escolher um, eles ficam em inglês.

| Canal | Idioma |
| --- | --- |
| E-mail, SMS, notificações push e Telegram | Seu idioma |
| Suas próprias mensagens no Slack, Microsoft Teams e Mattermost | Seu idioma |
| Ligações telefônicas | Seu idioma, quando a conta do Twilio que liga fala com uma das vozes do OneUptime; caso contrário, inglês. Veja [O que uma chamada diz](/docs/notifications/on-call-rules#o-que-uma-chamada-diz) |
| WhatsApp | Inglês |

O que muda são as palavras do OneUptime: assuntos, títulos, botões e frases, e os nomes com que todo projeto novo começa, como Identificado e Incidente crítico. O que a sua equipe escreveu fica como foi escrito: títulos, descrições, causas raiz e os nomes de projetos, equipes e estados que o seu projeto nomeou. Um SMS em um idioma com escrita própria, como russo, japonês ou persa, ocupa mais partes do que um em inglês.

## Solução de problemas

:::details Eu estava de plantão, mas nada chegou até mim
Abra **Configurações do usuário → Acionamentos e chamadas → Registros de plantão**. Nenhuma linha para o incidente significa que a política de plantão dele nunca acionou você: verifique as regras de escalonamento dela e quem estava de plantão. Em uma linha com o status **Erro**, **Ver mensagem de status** diz por quê, por exemplo um canal que o projeto desativou. Depois confira se os seus métodos estão verificados e se **Your setup checklist** não tem nada pendente em **So we can reach you**.
:::

:::details Recebo e-mails sobre registros que nunca pedi
Você é proprietário do registro, diretamente ou por meio de uma equipe, ou o registro não tem proprietários e você é Proprietário do projeto. Desative o evento em **Configurações do usuário → Configurações de notificação**, ou reduza o volume em **Configurações do usuário → Preferências de e-mail**.
:::

:::details Meus acionamentos estão em inglês, mas o painel não
O painel segue o seu navegador até você escolher um idioma. Escolha-o no menu de idiomas no rodapé de qualquer página, ou em **Idioma** em **Perfil do usuário**. Mensagens do WhatsApp ficam em inglês, assim como ligações telefônicas por uma conta do Twilio que mantém a voz padrão.
:::

:::details Adicionei um número de telefone, mas ele não está nas minhas regras
Um número entra nas suas regras quando é verificado. Clique em **Verificar** na linha dele e digite o código. Se o cartão dele não tem botão de adicionar, o projeto está com esse canal desativado. Veja [Métodos de notificação](/docs/notifications/notification-methods#ative-um-canal-para-o-seu-projeto).
:::

## Próximos passos

:::cards
- [Métodos de notificação](/docs/notifications/notification-methods): Adicione e verifique os endereços em que o OneUptime pode encontrar você.
- [Como me contatar](/docs/notifications/on-call-rules): Decida qual método cada acionamento tenta, e quando.
- [Configurações de notificação](/docs/notifications/notification-settings): Escolha as novidades de que você fica sabendo, e por quais canais.
- [Regras de escalonamento](/docs/on-call/escalation-rules): Como uma política de plantão decide quem é acionado, nível por nível.
:::
