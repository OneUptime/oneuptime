# Sua conta

Sua conta é como o OneUptime conhece você: o e-mail e a senha com que você entra, seu nome, seu fuso horário e seu idioma, e o que protege o seu login. Uma conta pode pertencer a muitos projetos, e estas configurações acompanham você em cada um deles. Como o OneUptime contata você, e quando aciona você, se configura em cada projeto, em **Configurações do usuário**.

```mermaid title="O que pertence à sua conta, e o que cada projeto guarda para você"
flowchart TB
    account["Sua conta:<br/>login e perfil"] --> projectA["Projeto A"]
    account --> projectB["Projeto B"]
    projectA --> settingsA["Configurações do usuário em A:<br/>como você é acionado"]
    projectB --> settingsB["Configurações do usuário em B:<br/>como você é acionado"]
```

:::cards
- [Seu perfil](#seu-perfil): Seu nome, seu e-mail, seu fuso horário, seu idioma e sua foto.
- [Entrar com segurança](#entrar-com-segurança): Sua senha, os links de acesso, suas chaves de acesso e a autenticação de dois fatores.
- [Seus projetos](#seus-projetos): Trocar de projeto, criar um e aceitar convites.
- [Configurações do usuário](#o-que-cada-projeto-guarda-para-você): Como o OneUptime contata você em cada projeto.
:::

## O menu do usuário

Clique na sua foto, no canto superior direito do painel.

| Item | O que faz |
| --- | --- |
| **Perfil do usuário** | Abre **Perfil do usuário**: seu nome, seu e-mail, seu fuso horário, seu idioma, sua foto e a segurança do seu login. |
| **Minhas notificações e plantão** | Abre **Configurações do usuário** para o projeto atual: como o OneUptime entra em contato com você e quando aciona seu plantão. |
| **Painel do administrador** | Abre o Admin Dashboard. Só os administradores principais de uma instalação auto-hospedada o veem. |
| **Tema** | Define o tema do painel: **Claro**, **Escuro** ou **Sistema**, que é claro ou escuro conforme a configuração do seu dispositivo. |
| **Sair** | Encerra sua sessão, na hora, em todos os servidores do OneUptime. Onde o seu administrador configurou, encerra também a sua sessão no provedor de identidade. |

**Perfil do usuário** tem o próprio menu lateral. **Básico** contém **Visão geral** e **Foto do perfil**. **Segurança** e **Zona de perigo** ficam recolhidas: clique no título de uma seção para abri-la.

## Seu perfil

:::steps
### Abrir seu perfil

Clique na sua foto, no canto superior direito, e escolha **Perfil do usuário**. A página **Visão geral** abre no cartão **Informações básicas**: seu nome, seu e-mail, seu fuso horário e seu idioma.

### Editar seus dados

Clique em **Editar: Usuário** e mude o que precisar:

- **E-mail**: o endereço com que você entra. Se você o mudar, o OneUptime envia um link para o novo endereço, e o seu endereço muda assim que você o abrir em um navegador em que esteja conectado. Até lá, você entra com o atual, e **Cancelar alteração** interrompe a alteração. O endereço de um administrador principal muda na hora. Se o link expirar, **Enviar o link novamente** envia um novo. Sempre que o seu endereço muda, o OneUptime envia um e-mail para o endereço que você tinha.
- **Nome completo**: o nome que sua equipe vê em todo o OneUptime.
- **Fuso horário**: o fuso horário em que o painel mostra e lê os horários, e o dos horários nas notificações enviadas a você.
- **Formato da hora**: **12 horas** (5:14 PM) ou **24 horas** (17:14), para todos os horários que o painel mostra, gráficos incluídos, e para os horários nas notificações enviadas a você. **Automático (do seu navegador)**, o padrão, segue o seu navegador no painel, e as notificações usam então 12 horas, exceto as duas que sempre escreveram seus horários no formato de 24 horas: o lembrete de um turno de plantão e a notificação de uma etapa de caso de segurança que deixou de se sustentar.
- **Idioma**: o idioma do painel em cada navegador em que você entra, e o dos seus acionamentos de plantão. Sem definir, seus acionamentos ficam em inglês e o painel segue o seu navegador.

Clique em **Salvar alterações**.

### Adicionar uma foto

Escolha **Foto do perfil**, clique em **Update Profile Picture** e envie uma imagem. Ela aparece no seu menu do usuário, e ao lado do seu nome nas listas de pessoas.
:::

> [!NOTE]
> Na primeira vez que você entra em um navegador, o OneUptime salva o fuso horário desse navegador no seu perfil. Se depois você entrar onde o navegador tem outro fuso horário, o painel pergunta se deve **Atualizar Fuso Horário**. Feche a pergunta, e ele não pergunta de novo para esse fuso horário.

## Entrar com segurança

Expanda **Segurança** no menu lateral de **Perfil do usuário**. Ela tem quatro páginas.

| Página | Para que serve |
| --- | --- |
| **Gerenciamento de senhas** | Definir uma senha nova. |
| **Chaves de acesso** | Entrar sem senha, com sua digital, seu rosto, o bloqueio de tela ou uma chave de segurança. |
| **Autenticação de dois fatores** | Pedir uma segunda etapa depois da senha ou de um link enviado por e-mail: um código de um app, ou uma chave de segurança. |
| **Sessões ativas** | Revisar os navegadores e dispositivos conectados à sua conta no momento, revogar uma sessão individual ou encerrar todas as outras sessões. |

### Mudar sua senha

:::steps
1. Abra **Segurança → Gerenciamento de senhas**.
2. Digite a nova senha em **Nova senha** e de novo em **Confirmar senha**. Ela precisa ter pelo menos 15 caracteres e não pode ser previsível, como uma senha comum ou um padrão repetido: algumas palavras sem relação entre si funcionam bem. A lista de verificação abaixo do campo marca cada item enquanto você digita.
3. Clique em **Atualizar Senha**.
:::

Uma nova senha desconecta todos os dispositivos da sua conta, e qualquer link de redefinição ou de acesso já enviado deixa de funcionar. Ela também cancela uma alteração do seu endereço cujo link ainda não foi aberto: se a alteração era sua, faça-a de novo.

Toda página que define uma senha pede o mesmo: o cadastro, o link de redefinição de **Esqueceu a senha?**, esta página e **Definir senha** de um administrador do servidor. Uma senha definida antes desta regra continua funcionando até você trocá-la.

Enquanto o endereço de uma conta nova não é confirmado, ninguém consegue entrar com a senha dela. No navegador em que você se cadastrou, o link que o OneUptime envia por e-mail confirma o endereço na hora. Em qualquer outro navegador, a página pede a senha que você escolheu: digite-a ou clique em **Verificar sem senha**, que a remove. Se você entrar antes de outra forma, por exemplo com Google, Microsoft, SSO ou um link de acesso, isso confirma seu endereço e também remove a senha, porque outra pessoa pode tê-la escolhido. O OneUptime avisa você por e-mail quando isso acontece, e em **Esqueceu a senha?** você define uma nova. Em um servidor que não pode enviar e-mails, a senha funciona na hora. Lá ela é removida na primeira vez que você entra com Google, Microsoft ou o SSO do próprio servidor, e com ela as chaves de acesso, a autenticação de dois fatores e os clientes MCP conectados da conta. A conta também é desconectada em todos os outros lugares, e uma página avisa você. Entrar com o SSO próprio de um projeto não remove nada.

### Adicionar uma chave de acesso

:::steps
1. Abra **Segurança → Chaves de acesso** e clique em **Adicionar chave de acesso**.
2. Dê a ela um nome que você reconheça, como seu dispositivo ou seu gerenciador de senhas, e clique em **Criar chave de acesso**.
3. Siga o aviso do navegador para salvar a chave de acesso.
:::

Na próxima vez, escolha **Mais formas de entrar** → **Entrar com uma chave de acesso** na página de login.

### Entrar com um link enviado por e-mail

Você pode entrar com um link em vez da sua senha. Não há nada para configurar.

:::steps
1. Na página de login, escolha **Mais formas de entrar** → **Enviar link de acesso por e-mail**.
2. Digite seu endereço de e-mail e clique em **Enviar link de acesso**. A página mostra então **Verifique seu e-mail**.
3. Abra o link do e-mail e clique em **Entrar**.
:::

O link funciona uma vez, por 15 minutos, e um link mais recente o substitui. Você pode abri-lo em outro dispositivo, e é nele que você entra. Se você usa a autenticação de dois fatores, o OneUptime continua pedindo a sua segunda etapa.

> [!NOTE]
> Os administradores principais de uma instalação auto-hospedada podem desativar os links de acesso com **Permitir entrar com um link enviado por e-mail**, em **Admin Dashboard > Configurações > Autenticação**. Os links já enviados deixam então de funcionar. Enquanto o servidor exigir SSO, a página de login oferece apenas SSO.

### Ativar a autenticação de dois fatores

A autenticação de dois fatores vale quando você entra com sua senha ou com um link enviado por e-mail. Ela só é ativada quando sua segunda etapa funciona, então nunca pede uma etapa que você não tem. No OneUptime Cloud, o login único também a pede, uma vez para cada provedor que faz o seu login.

:::steps
### Escolher sua segunda etapa

Abra **Segurança → Autenticação de dois fatores** e clique em **Ativar a autenticação de dois fatores**. Escolha **App autenticador** ou **Chave de segurança** e clique em **Continuar**.

### Configurá-la

Para um app autenticador, escaneie o código QR com um app como 1Password, Google Authenticator ou Microsoft Authenticator, digite o código de 6 dígitos que ele mostra e clique em **Verificar e concluir**. Em um celular, toque em **Adicionar ao app autenticador** em vez de escanear: o app abre com sua conta já preenchida. Para uma chave USB ou NFC, dê um nome a ela e siga as instruções do navegador. A autenticação de dois fatores fica então ativada, e o cartão mostra **Habilitado**. A partir do seu próximo login com senha ou com um link enviado por e-mail, o OneUptime pede sua segunda etapa.

### Guardar seus códigos de backup

Na primeira vez que você adiciona um app, uma chave ou uma chave de acesso, o OneUptime mostra **Seus códigos de backup**. Cada código permite entrar uma vez se você perder o app ou a chave. Copie-os ou baixe-os, marque a caixa dizendo que você os guardou e clique em **Concluído**.
:::

Se você já tem um app em **Apps autenticadores** ou uma chave em **Chaves de segurança**, **Ativar a autenticação de dois fatores** só pede uma confirmação. Enquanto ela está ativada, seu último app, chave ou chave de acesso não pode ser removido: adicione outro antes ou desative a autenticação de dois fatores. Se o cartão mostrar **Configuração necessária**, a autenticação de dois fatores está ativada sem nada configurado, muitas vezes porque um administrador a exigiu: clique em **Concluir a configuração**, ou isso será pedido no seu próximo login.

### Configurar a autenticação de dois fatores ao fazer login

Quando um administrador exige a autenticação de dois fatores e você ainda não configurou nada, seu próximo login com uma senha ou um link enviado por e-mail pede que você a configure antes de deixar você entrar. Escolha **App autenticador** ou **Chave de segurança** e clique em **Continuar**:

- **App autenticador**: escaneie o código QR, digite o código de 6 dígitos que seu app mostra e clique em **Verificar e entrar**. Em um celular, toque em **Adicionar ao app autenticador** em vez de escanear.
- **Chave de segurança**: clique em **Registrar chave de segurança** e siga as instruções do navegador. Toque em uma chave USB ou NFC, ou use a impressão digital, o rosto ou o bloqueio de tela do seu celular ou computador.

O OneUptime mostra então seus códigos de backup uma única vez, e você está conectado. Os códigos que você criou antes param de funcionar. **Escolher outra forma** volta à escolha. Um navegador que não consegue registrar uma chave de segurança, como um em uma página sem HTTPS, oferece só o app autenticador.

> [!TIP]
> Seus códigos de backup estão acabando? **Gerar novos códigos** na mesma página dá a você um conjunto novo, e os códigos antigos param de funcionar na hora.

### Quando sua organização gerencia seu login

Em um servidor que exige login único, você entra apenas pelo provedor de identidade da sua organização, como Okta ou Microsoft Entra ID, e o OneUptime não define para você senha, chave de acesso nem autenticação de dois fatores. O **Perfil do usuário** então não tem a seção **Segurança**, e a **Visão geral** dele mostra seu provedor em **Login único**. Altere sua senha e sua segunda etapa no seu provedor de identidade. O que você configurou antes continua salvo: só volta a funcionar se o servidor deixar de exigir login único, a menos que um administrador do servidor o limpe, e você recebe um e-mail se isso acontecer. Os administradores principais mantêm suas próprias configurações de **Segurança**.

O mesmo acontece quando todos os projetos de que você faz parte exigem login único e têm **Gerenciar o login com SSO** ligado. Uma senha que você já tem ainda faz seu login no OneUptime, mas todos os projetos pedem SSO, então o OneUptime não define para você nenhuma nova senha, chave de acesso ou segunda etapa:

- **Um projeto que não faz isso**: assim que você é membro de um projeto, ou é convidado para um, que não exige SSO ou não tem **Gerenciar o login com SSO** ligado, sua seção **Segurança** volta. A **Visão geral** então mostra esses projetos em **Login único**, como o motivo de suas configurações serem suas. Sair desse projeto as tira de você de novo.
- **Projetos com provedores diferentes**: se todos os seus projetos gerenciam o login, cada um com o próprio provedor de identidade, a **Visão geral** mostra cada provedor.
- **Os administradores principais** sempre mantêm suas próprias configurações de **Segurança**, com uma exceção: em um servidor que não pode enviar e-mails, se você se tornou administrador principal depois de se cadastrar, seu primeiro login com o SSO do próprio servidor remove o que você tinha configurado. Defina então uma nova senha: é com ela que você entra quando o provedor não funciona.
- **O que você configurou antes** continua salvo, exceto em um servidor que não pode enviar e-mails: lá, seu primeiro login com o SSO do próprio servidor, Google ou Microsoft o remove, porque outra pessoa pode tê-lo configurado. Um administrador do servidor pode limpá-lo, e também um proprietário de todos os projetos de que você faz parte; você recebe um e-mail quando isso acontece.

### Confirmar que é você

Algumas alterações pedem primeiro que você confirme que é você, mesmo que já tenha entrado, para que ninguém possa fazê-las em um navegador em que você deixou a sessão aberta. O OneUptime pede isso antes de você:

- alterar seu endereço de e-mail ou sua senha;
- adicionar ou remover uma chave de acesso, uma chave de segurança ou um app autenticador;
- obter novos códigos de backup enquanto ainda tiver códigos não usados;
- desativar a autenticação de dois fatores;
- excluir sua conta.

A janela **Confirme que é você** pede sua senha e, enquanto a autenticação de dois fatores estiver ativada, sua segunda etapa: um código do seu app autenticador, sua chave de segurança ou um dos seus códigos de backup. Cada código de um app autenticador funciona uma única vez: se você acabou de entrar com um, espere o próximo. Com uma chave de acesso, clique em **Usar uma chave de acesso**. Se você entra apenas com login único, Google ou Microsoft, clique em **Entrar novamente**: o OneUptime faz seu provedor de identidade pedir que você entre de novo e depois traz você de volta à página. Em seguida, a alteração é feita. Se você entra apenas com o Vercel, que não pode confirmar que é você, escolha em vez disso **Entrar de outra forma** e entre com um link enviado para o seu e-mail.

Depois que você confirma, não é perguntado de novo por 10 minutos nesse navegador. Cinco tentativas erradas encerram a sessão desse navegador, mas nunca bloqueiam sua conta: entre novamente e tente outra vez. O OneUptime envia um e-mail quando isso acontece, e sempre que um código de backup confirma que é você.

Em um servidor auto-hospedado, os administradores principais confirmam da mesma forma que são eles antes de alterar como outra pessoa entra, excluir a conta de outra pessoa, tornar alguém administrador principal, alterar os provedores de login único ou as configurações de e-mail do servidor, fazer com que pessoas sejam adicionadas às equipes sem convite, obter o link de convite de alguém que ainda não tem senha, ou criar uma chave de API mestra ou reativá-la. A chave de API mestra não pode fazer essas alterações.

Entrar novamente só conta quando seu provedor de identidade informa que você entrou depois que o OneUptime enviou você até ele. Se o provedor fizer você entrar com uma sessão que ele já tem, sem pedir sua senha, isso não confirma nada: saia primeiro do provedor e depois clique em **Entrar novamente**. Onde seu servidor permite entrar com um link enviado por e-mail, **Entrar de outra forma** faz isso no lugar. O que o OneUptime pede a cada provedor, e o que um administrador pode mudar quando entrar novamente não confirma nada:

| Provedor | O que o OneUptime pede | Quando não confirma nada |
| --- | --- | --- |
| SAML | `ForceAuthn="true"` e quando você entrou (`AuthnInstant`) | Faça o provedor respeitar a solicitação, por exemplo com Honor Force Authentication no Okta. |
| OpenID Connect | `prompt=login` e `max_age=0` (Microsoft Entra ID: só `prompt=login`), e quando você entrou (`auth_time`) | Faça o provedor enviar `auth_time`. No Microsoft Entra ID, adicione-o ao token de ID como uma declaração opcional. |
| Google | Quando você entrou (`auth_time`). Não é possível pedir ao Google que faça você entrar de novo. | Ative Session age claims para o aplicativo de login do Google do servidor, que precisa estar publicado e verificado. |
| Microsoft | `prompt=login`, e quando você entrou (`auth_time`) | Adicione `auth_time` ao token de ID do aplicativo de login da Microsoft do servidor como uma declaração opcional. |
| Vercel | Nada: não é possível pedir ao Vercel que faça você entrar novamente, e ele não informa quando você entrou. | Nunca confirma. Escolha **Entrar de outra forma** e entre com um link enviado para o seu e-mail, ou defina uma senha com **Esqueceu a senha?** e confirme com ela. |

O que configurar no Okta, no Microsoft Entra ID, no Keycloak e no Google Workspace está na página [SSO](/docs/identity/sso#entrar-novamente-para-confirmar-que-é-você).

## Seus projetos

Você pode pertencer a quantos projetos quiser. O seletor de projetos, no canto superior esquerdo do painel, lista todos eles: escolha um para trocar.

- **Criar um projeto**: abra o seletor de projetos e clique em **Criar Novo Projeto**. Em uma instalação auto-hospedada, o administrador pode reservar a criação de projetos aos administradores.
- **Aceitar um convite**: quando alguém convida você, o sino no canto superior direito mostra o convite pendente e abre **Convites do projeto**. Ali você pode **Aceitar** ou clicar em **Rejeitar**.
- **Sair de um projeto**: peça a alguém que gerencia os usuários do projeto para remover você, com **Remover do Projeto** na página **Usuários** dele.

## O que cada projeto guarda para você

As **Configurações do usuário**, à direita na barra abaixo da barra do topo, são só suas, e cada projeto tem as suas. Abra-as em cada projeto em que você está de plantão. Elas abrem em **Lista de configuração** enquanto houver algo a configurar, e em **Métodos de notificação** quando não faltar nada essencial.

| Página | Para que serve | Saiba mais |
| --- | --- | --- |
| **Lista de configuração** | Guia você por tudo o que vem a seguir, e mostra o que falta fazer. | |
| **Métodos de notificação** | Os e-mails, números de telefone, aplicativos e webhooks pelos quais o OneUptime pode contatar você. Seu e-mail de login é adicionado para você. | |
| **Como me contatar** | Qual método usar, e depois de quanto tempo, quando uma política de plantão aciona você. | [Regras de escalonamento](/docs/on-call/escalation-rules) |
| **Configurações de notificação** | Que novidades você recebe sobre incidentes, alertas, monitores e mais, e por qual canal. | |
| **Preferências de e-mail** | Quantos e-mails você recebe: um a um, ou agrupados. | [Resumo de notificações](/docs/emails/notification-rollup) |
| **Registros de plantão** | Cada acionamento enviado a você, e o que aconteceu com ele. | |
| **Números de telefone recebidos** | O número para o qual uma política de chamadas recebidas liga para você. | [Política de chamadas recebidas](/docs/on-call/incoming-call-policy) |
| **Feed de calendário** | Seus turnos de plantão no Google Calendar, Apple Calendar ou Outlook. | [Feeds de calendário](/docs/on-call/calendar-feeds) |

## Idioma e tema

Seu tema fica salvo no seu navegador, então configure-o de novo em outro navegador ou dispositivo. Seu idioma fica salvo na sua conta assim que você o escolhe, e todo navegador em que você entra começa nele. Eles continuam salvos quando você sai, então, em um computador compartilhado, a próxima pessoa começa com as suas configurações.

- **Idioma**: o painel começa no idioma do seu navegador. Para mudá-lo, use o menu de idiomas no rodapé de qualquer página. Sua escolha fica salva na sua conta, como **Idioma** no seu perfil, e o OneUptime escreve seus acionamentos de plantão nele. Veja [O idioma dos seus acionamentos](/docs/notifications/index#o-idioma-dos-seus-acionamentos). Esta documentação tem seu próprio menu de idiomas, no topo.
- **Tema**: escolha **Claro**, **Escuro** ou **Sistema** no menu do usuário. **Sistema** é claro ou escuro conforme a configuração do seu dispositivo, e muda com ela; todo navegador começa nele. As páginas de login usam o mesmo tema.

## Excluir sua conta

Abra **Zona de perigo → Excluir conta**. Você só pode excluir sua conta quando não estiver em nenhum projeto: a página lista os projetos em que você ainda está. Saia deles primeiro, depois clique em **Excluir conta** e confirme. Excluir sua conta é permanente e não pode ser desfeito. Antes de excluir sua conta, o OneUptime pede que você confirme que é você.

## Solução de problemas

:::details Não recebi o e-mail para verificar meu endereço
Entrar de novo envia um link novo: confira também sua pasta de spam. Se você não conseguir entrar, use **Esqueceu a senha?** na página de login. O link de redefinição também verifica o seu endereço.
:::

:::details Ao me cadastrar, recebi um e-mail dizendo que já tenho uma conta
Esse endereço já tem uma conta no OneUptime, então o cadastro não criou nem mudou nada. Entre com ele, ou use **Esqueceu a senha?** na página de login se você não lembrar a sua senha. A página de cadastro diz o mesmo para qualquer endereço, então não conta a ninguém quais endereços têm uma conta.
:::

:::details Meu endereço de e-mail não mudou
O seu endereço só muda quando você abre o link que o OneUptime enviou para o novo endereço, e somente em um navegador em que esteja conectado à sua conta. O link funciona por 24 horas: depois que expira, o seu perfil avisa, e **Enviar o link novamente** envia um novo. Se outra conta já usa esse endereço, o e-mail enviado para lá diz isso, e o seu endereço continua como está.
:::

:::details Recebi um e-mail dizendo que meu endereço de e-mail foi alterado
O OneUptime envia um e-mail para o endereço que a sua conta tinha sempre que esse endereço muda: quando você abre o link enviado a um novo endereço, quando um administrador do servidor o altera ou quando o provedor de identidade da sua organização o altera. Se foi você quem fez a alteração, não há nada a fazer. Se não foi, alguém que conseguia entrar na sua conta a mudou para um endereço próprio: a partir do seu endereço antigo, fale com o administrador do seu servidor ou, no OneUptime Cloud, com support@oneuptime.com, que podem voltar o endereço. O e-mail mostra só uma parte do novo endereço e não tem nenhum link para desfazer a alteração: um link assim funcionaria para qualquer pessoa que leia a sua caixa de correio antiga.
:::

:::details Recebi um e-mail sobre um novo acesso
Quando alguém entra só com a sua senha, de um dispositivo ou de um país de onde a sua conta não foi usada recentemente, o OneUptime avisa você por e-mail quando foi, de onde e em qual dispositivo. Se foi você, com um celular novo ou em viagem, não há nada a fazer. Se não foi, outra pessoa sabe a sua senha: redefina-a com o botão do e-mail, o que desconecta todos os dispositivos da sua conta. Depois abra **Segurança → Autenticação de dois fatores** e adicione uma segunda etapa, para que a sua senha sozinha não abra mais a sua conta. Um login que pediu mais do que a sua senha, como uma segunda etapa, uma chave de acesso, um link enviado por e-mail ou o login único, não envia esse e-mail.
:::

:::details Perdi meu app autenticador
Na segunda etapa do login, escolha **Perdeu o acesso ao seu autenticador?** e digite um dos seus códigos de backup. Depois abra **Segurança → Autenticação de dois fatores** e adicione seu novo app. Sem códigos de backup, peça a um administrador da sua instalação do OneUptime para redefinir a autenticação de dois fatores da sua conta. Se você for o único, veja [Deixar um administrador mestre entrar de novo](/docs/self-hosted/hardening#deixar-um-administrador-mestre-entrar-de-novo). No OneUptime Cloud, escreva em vez disso para support@oneuptime.com ou, se o SSO gerencia o seu login, peça a um Proprietário do projeto para limpar as suas configurações de login.
:::

:::details O login pede que eu espere antes de tentar outro código
Depois de cinco códigos errados seguidos, cada código seguinte espera antes de ser verificado: um minuto, depois dois, depois quatro, e assim por diante, até uma hora. O OneUptime conta os códigos errados da sua conta de onde quer que sejam digitados, envia um e-mail quando as esperas começam e recomeça a contagem quando você acerta um código. Espere e tente de novo, entre com uma chave de segurança ou escolha **Perdeu o acesso ao seu autenticador?** e digite um código de backup. Se não foi você quem digitou esses códigos, alguém sabe a sua senha, consegue ler o seu e-mail ou, no OneUptime Cloud, entrou como você pelo login único de um projeto, e o e-mail enviado pelo OneUptime diz qual dos três. Se essa pessoa consegue ler o seu e-mail, primeiro altere a senha da sua conta de e-mail e remova qualquer encaminhamento que você não tenha configurado: uma nova senha do OneUptime, sozinha, não a impede de pedir outro link de acesso. Depois, redefina a sua senha com **Esqueceu a senha?** na página de login, o que encerra a espera e invalida qualquer link de acesso já enviado. No OneUptime Cloud, nenhum projeto pode então fazer o seu login pelo login único dele até você confirmá-lo de novo pelo seu e-mail: se a pessoa veio por aí, avise também um administrador do projeto.
:::

:::details Os horários do painel estão uma hora errados
O painel mostra os horários no **Fuso horário** do seu perfil, não no do seu computador. Confira em **Perfil do usuário → Visão geral**.
:::

## Próximos passos

:::cards
- [Página inicial e atalhos](/docs/introduction/home): Encontrar o caminho no painel.
- [Regras de escalonamento](/docs/on-call/escalation-rules): Como uma política de plantão aciona você.
- [Usuários, equipes e permissões](/docs/permissions/index): O que decide o que você pode fazer em um projeto.
- [SSO](/docs/identity/sso): Entrar pelo provedor de identidade da sua empresa.
:::
