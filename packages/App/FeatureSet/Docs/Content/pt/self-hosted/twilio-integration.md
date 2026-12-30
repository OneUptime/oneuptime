# Integração do Twilio

O OneUptime auto-hospedado envia alertas por SMS e por voz pela sua própria conta do Twilio, e você paga o Twilio diretamente. As credenciais do Twilio ficam salvas no painel do OneUptime, para um projeto ou para a instalação inteira. Uma instalação implantada a partir de código pode, em vez disso, definir a conta da instalação inteira com variáveis de ambiente, que o chart do Helm e o Docker Compose repassam: veja [Definir a conta da instalação inteira com variáveis de ambiente](#definir-a-conta-da-instalação-inteira-com-variáveis-de-ambiente).

> [!NOTE]
> Uma migração antiga importou uma vez `TWILIO_ACCOUNT_SID`, `TWILIO_AUTH_TOKEN` e `TWILIO_PHONE_NUMBER`; alterar essas variáveis não atualiza as credenciais de uma instalação existente. As variáveis `GLOBAL_TWILIO_` abaixo atualizam.

:::cards
- [Prepare sua conta Twilio](#1-prepare-sua-conta-twilio): As credenciais, um número de telefone e os limites da conta.
- [Salve as credenciais](#2-salve-as-credenciais-no-oneuptime): Para um projeto, ou para a instalação inteira.
- [Configure o acesso à rede](#3-configure-o-acesso-à-rede): O que o Twilio precisa alcançar no seu servidor, e quando.
- [Verifique números de telefone](#5-verifique-os-números-de-telefone-dos-membros-da-equipe): Como os números dos membros da equipe são verificados.
:::

## 1. Prepare sua conta Twilio

:::steps
### Copie suas credenciais

Abra o [Twilio Console](https://console.twilio.com/) e copie o seu **Account SID** e o seu **Auth Token**.

### Obtenha um número de telefone

Obtenha um número de telefone do Twilio com os recursos de SMS e/ou voz de que você precisa; o Twilio Console mostra o que cada número pode fazer. Use o formato E.164, com o código do país, para os números de remetente e de destinatário. Onde nenhum número faz as duas coisas, obtenha um para chamadas e outro para SMS: veja [Números separados para chamadas e SMS](#números-separados-para-chamadas-e-sms).

### Verifique os limites da conta

Verifique o saldo da conta, as permissões dos países de destino e os requisitos de registro de remetentes aplicáveis. Contas de avaliação têm restrições de destinatários, geográficas e outras que podem impedir que alertas reais do OneUptime funcionem; leia a [documentação do Twilio sobre contas e avaliação gratuita](https://www.twilio.com/docs/usage/tutorials/how-to-use-your-free-trial-account) antes de testar. Em produção, use uma conta atualizada.
:::

## 2. Salve as credenciais no OneUptime

Salve as credenciais para um projeto, ou uma única vez para a instalação inteira:

| | Configuração do projeto | Configuração da instalação |
| --- | --- | --- |
| Onde | O cartão **Configuração do Twilio**, em **Mais configurações** de **Configurações do projeto > Notificações > Canais de notificação** | **Admin Dashboard > Configurações > Chamadas e SMS** |
| Quem pode definir | **Proprietário do projeto**, **Administrador do projeto**, ou **Create Call and SMS** em uma função personalizada | Um administrador mestre |
| Quem pode ler o Auth Token | **Proprietário do projeto**, **Administrador do projeto**, ou **Read Call and SMS** em uma função personalizada. Os demais que veem a configuração veem o restante dela; o token é armazenado criptografado | Um administrador mestre |
| Usada para | SMS aos membros do projeto enquanto ela for a padrão do projeto para SMS, chamadas a eles enquanto ela for a padrão para chamadas, as páginas de status às quais está atribuída e as políticas de chamadas recebidas que a usam | SMS e chamadas aos membros de qualquer projeto que não tenha configuração padrão para eles |

Para adicionar uma configuração de projeto:

:::steps
1. Vá para **Configurações do projeto > Notificações > Canais de notificação** e abra **Mais configurações**.
2. Em **Configuração do Twilio**, selecione **Criar configuração do Twilio**.
3. Informe um nome e escolha em **Usar esta conta para** o que a conta envia: **Chamadas e SMS**, **Somente SMS** ou **Somente chamadas**. Depois informe **SID da Conta Twilio**, **Token de Autenticação Twilio** e o número que a escolha pede: **Número de Telefone Principal do Twilio** para chamadas, ou **Números de Telefone SMS do Twilio** para **Somente SMS**. Em **Mais campos**, se quiser, informe **Números de Telefone Secundários do Twilio** separados por vírgulas para outros países, e **Números de Telefone SMS do Twilio** se os seus números não puderem enviar SMS.
4. **Definir como padrão do projeto** começa ligado na primeira configuração do projeto, então os SMS e as chamadas aos membros do projeto, inclusive as notificações de plantão, passam por ela assim que você salva. Desligue se essa conta for só para páginas de status ou chamadas recebidas. Uma configuração posterior começa com a chave desligada: ligue-a, ou escolha **Definir como padrão do projeto** no menu da linha da configuração, para levar essas mensagens para ela. Uma requisição à API que omite `isProjectDefault` é tratada da mesma forma. Para uma configuração que ficaria só com os SMS ou só com as chamadas, o menu diz quais: **Definir como padrão do projeto para SMS** ou **Definir como padrão do projeto para chamadas**.
5. Salve. Um projeto tem uma configuração padrão para SMS e outra para chamadas, então uma configuração em **Somente SMS** e outra em **Somente chamadas** podem ser padrão ao mesmo tempo: veja [Uma conta só para SMS, ou só para chamadas](#uma-conta-só-para-sms-ou-só-para-chamadas). As páginas de status usam a configuração atribuída explicitamente a cada uma.

> [!IMPORTANT]
> **SMS** e **Chamadas telefônicas** começam desligados em todos os projetos, e enquanto não estiverem ligados ninguém no projeto pode adicionar um número de telefone para eles. Um Proprietário do projeto, um **Administrador de cobrança** ou alguém com **Manage Billing** os liga no cartão **Canais de notificação** da mesma página.
:::

Para um padrão que valha para a instalação inteira, um administrador pode abrir **Admin Dashboard > Configurações > Chamadas e SMS**, escolher o que a conta envia, editar as credenciais e os números de telefone do Twilio e salvar. As notificações dos membros usam essa configuração global quando o projeto deles não tem um padrão. Mantenha o Auth Token em sigilo.

### Definir a conta da instalação inteira com variáveis de ambiente

Uma instalação nova pode subir com SMS e chamadas funcionando, sem nada para configurar à mão: defina a conta da instalação inteira com variáveis de ambiente, pelo Terraform ou pelo que implanta o OneUptime. Assim que `GLOBAL_TWILIO_ACCOUNT_SID` está definida, a conta é a que as variáveis descrevem. A conta salva em **Admin Dashboard > Configurações > Chamadas e SMS** não é usada, e essa página mostra esta em modo somente leitura, cada campo com a variável que o define. Deixe `GLOBAL_TWILIO_ACCOUNT_SID` vazia para configurar a conta no Admin Dashboard. As configurações dos projetos não mudam.

| Variável | Valor do Helm | O que contém |
| --- | --- | --- |
| `GLOBAL_TWILIO_ACCOUNT_SID` | `twilio.accountSid` | O Account SID. É defini-la que faz o OneUptime ler as outras variáveis |
| `GLOBAL_TWILIO_AUTH_TOKEN` | `twilio.authToken`, ou um Secret indicado em `twilio.existingSecret.name` | O Auth Token |
| `GLOBAL_TWILIO_USED_FOR` | `twilio.usedFor` | `calls-and-sms` (também quando vazia), `sms-only` ou `calls-only` |
| `GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER` | `twilio.primaryPhoneNumber` | O número de onde saem as chamadas, com o código do país. Não é necessário para `sms-only` |
| `GLOBAL_TWILIO_SECONDARY_PHONE_NUMBERS` | `twilio.secondaryPhoneNumbers` | Opcional, separados por vírgulas: números usados no lugar do principal para os destinatários do país deles |
| `GLOBAL_TWILIO_SMS_PHONE_NUMBERS` | `twilio.smsPhoneNumbers` | Números separados por vírgulas de onde sai cada SMS. Obrigatório para `sms-only` |
| `GLOBAL_TWILIO_CALL_VOICE` | `twilio.callVoice` | Opcional: a voz com que as chamadas falam, uma das vozes de [A voz com que as chamadas falam](#a-voz-com-que-as-chamadas-falam). É lida com ou sem `GLOBAL_TWILIO_ACCOUNT_SID`, e enquanto está definida, **Voz das chamadas** no Admin Dashboard a mostra em modo somente leitura |
| `GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE` | `twilio.letProjectsChooseCallVoice` | Opcional: `true` ou `false`, se cada projeto escolhe a própria voz, como em [Projetos que escolhem a própria voz](#projetos-que-escolhem-a-própria-voz). É lida com ou sem `GLOBAL_TWILIO_ACCOUNT_SID`, e enquanto está definida, **Deixar os projetos escolherem a voz das suas chamadas** aparece bloqueado no Admin Dashboard |

Com o Helm, defina-as em `twilio` nos seus values. Para manter o auth token fora dos values que o Helm salva a cada release, coloque-o em um Secret seu e indique esse Secret em `twilio.existingSecret.name`:

```bash
kubectl create secret generic oneuptime-twilio --namespace oneuptime \
  --from-literal=authToken=YOUR_TWILIO_AUTH_TOKEN
```

```yaml
twilio:
  accountSid: ACXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXX
  usedFor: calls-and-sms
  primaryPhoneNumber: "+14155550100"
  existingSecret:
    name: oneuptime-twilio
```

Coloque os números de telefone entre aspas em um arquivo de values, e passe-os com `--set-string` em vez de `--set`: sem aspas, `+14155550100` é um número, que o chart recusa. O chart também recusa outros valores de `twilio` sem `twilio.accountSid` (todos menos `twilio.callVoice` e `twilio.letProjectsChooseCallVoice`, que valem seja quem for que defina a conta), um Account SID sem auth token, um auth token informado tanto em `twilio.authToken` quanto em um Secret, um `twilio.callVoice` que não seja uma das vozes, e um `twilio.letProjectsChooseCallVoice` que não seja `true` nem `false`. Com o Terraform, defina os mesmos valores em um `helm_release`, com o auth token como valor sensível.

Com o Docker Compose, defina as configurações `GLOBAL_TWILIO_` no `config.env` e depois execute `npm run start` para recriar os contêineres.

O OneUptime lê as variáveis ao iniciar. Se alguma estiver errada, como um número de telefone que o OneUptime não consegue ler ou um auth token ausente, a conta não envia SMS nem faz chamadas até que isso seja corrigido; o log do servidor, **Admin Dashboard > Configurações > Chamadas e SMS** e a lista de verificação em `/admin/setup` indicam a variável. Uma `GLOBAL_TWILIO_CALL_VOICE` que não indica nenhuma voz oferecida pelo OneUptime não impede nenhuma chamada: as chamadas falam com a voz padrão da conta até que ela seja corrigida, e os mesmos três lugares a indicam. Uma `GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE` que não seja `true` nem `false` não deixa nenhum projeto escolher a sua voz até que seja corrigida, e os mesmos três lugares também a indicam. O auth token nunca é exibido. Para mudar a conta, altere as variáveis e reinicie o OneUptime: o Admin Dashboard não a altera.

### Gerenciar configurações de projeto com o Terraform

Uma configuração de projeto também é o recurso `oneuptime_call_and_sms_config` do [provider do Terraform](/docs/terraform/index), e uma fonte de dados com o mesmo nome lê uma. O Auth Token é sensível, então planos, logs e saídas nunca o exibem. Passe-o em uma variável sensível:

```hcl
variable "twilio_auth_token" {
  type      = string
  sensitive = true
}

resource "oneuptime_call_and_sms_config" "production" {
  name                        = "Production Twilio"
  used_for                    = "Calls and SMS"
  twilio_account_sid          = "ACXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXX"
  twilio_auth_token           = var.twilio_auth_token
  twilio_primary_phone_number = "+14155550100"
  is_project_default          = true
}
```

- **Configuração padrão.** O Terraform só torna uma configuração a padrão do projeto com `is_project_default = true`. Quando o atributo é omitido, o Terraform envia `false`, então a primeira configuração de um projeto não se torna a padrão como acontece no painel. Defina-o em uma única configuração para cada tipo de mensagem: duas com o mesmo `used_for` que o definem tomam a padrão uma da outra a cada apply. O OneUptime define `is_project_default_for_sms` e `is_project_default_for_calls`, que o Terraform apenas lê.
- **Números de telefone.** Escreva cada número com `+` e o código do país. Espaços, hífens, pontos e parênteses entre os dígitos são aceitos: o OneUptime guarda `+1 415 555 0100` como `+14155550100`, e o Terraform o reconhece como o número que você escreveu, então um plan não mostra alterações.
- **Chave de API.** A chave que o Terraform usa precisa poder ler o Auth Token: **Proprietário do projeto**, **Administrador do projeto**, ou **Read Call and SMS** em uma função personalizada, além de criar e editar configurações. Com uma chave que não pode, a leitura da configuração falha, e o erro informa quem pode ler o token.
- **Referências.** O `call_sms_config_id` de uma página de status e o `project_call_sms_config_id` de uma política de chamadas recebidas recebem o `id` da configuração.

### Números separados para chamadas e SMS

Um número do Twilio pode fazer chamadas e enviar SMS, ou só uma das duas coisas, e em alguns países nenhum número faz as duas: os números nacionais podem ser só de voz, enquanto os SMS precisam de um número móvel. Uma configuração, a de um projeto ou a da instalação, pode listar números para SMS em **Mais campos**:

| Campo | O que sai dele |
| --- | --- |
| **Número de Telefone Principal do Twilio** | As chamadas, e os SMS enquanto nenhum número de SMS estiver listado |
| **Números de Telefone Secundários do Twilio** | As chamadas, e os SMS enquanto nenhum número de SMS estiver listado, para destinatários no país de cada número |
| **Números de Telefone SMS do Twilio** | Cada SMS, depois de listados: do número do país do destinatário ou, se não houver, do primeiro |

Se o seu número só pode fazer chamadas, mantenha-o como **Número de Telefone Principal do Twilio** e informe um número que possa enviar SMS, como um número móvel, em **Números de Telefone SMS do Twilio**. Assim que uma configuração lista números de SMS, nenhum SMS sai dos seus outros números; por isso, liste todos os números que devem enviar SMS.

Uma configuração sem números de SMS envia os SMS dos mesmos números que as chamadas, como antes. **Enviar SMS de teste** e **Enviar chamada de teste** saem do número de que sairia um SMS ou uma chamada real para o mesmo destinatário. Se o Twilio recusar um SMS com o erro 21606, o número não pode enviar SMS: adicione um que possa em **Números de Telefone SMS do Twilio**.

> [!NOTE]
> Quais números podem enviar SMS, e se um remetente precisa ser registrado antes, varia de país para país: onde o registro é obrigatório, um SMS de um número não registrado pode ser bloqueado ou marcado como spam. Antes de contar com um número, consulte [as diretrizes de SMS do Twilio](https://www.twilio.com/en-us/guidelines/sms) de cada país para o qual você envia.

### Uma conta só para SMS, ou só para chamadas

Uma conta que você usa só para SMS, ou só para chamadas, não precisa de número para a outra coisa. Escolha isso em **Usar esta conta para**, e o formulário pede só os números de que essa escolha precisa:

| Escolha | Números de que precisa | O que nunca envia |
| --- | --- | --- |
| **Chamadas e SMS** | **Número de Telefone Principal do Twilio** | Nada |
| **Somente SMS** | **Números de Telefone SMS do Twilio** | Chamadas |
| **Somente chamadas** | **Número de Telefone Principal do Twilio** | SMS |

Um projeto tem uma configuração padrão para SMS e outra para chamadas, e uma configuração é a padrão do que ela envia. No menu da linha de uma configuração, **Definir como padrão do projeto para SMS** ou **Definir como padrão do projeto para chamadas** a torna a padrão do que ela envia e deixa a outra como está, então uma configuração em **Somente SMS** e outra em **Somente chamadas** podem ser padrão ao mesmo tempo. Uma configuração em **Chamadas e SMS** fica com as duas coisas. A coluna **Padrão do projeto** mostra de que cada configuração é padrão, e **Deixar de usar como padrão do projeto** no menu da linha encerra isso.

O que nenhuma configuração padrão envia sai como sairia sem configuração: enquanto a única padrão estiver em **Somente SMS**, as chamadas para os membros do projeto passam pela configuração da instalação inteira. Se nenhuma configuração puder enviar uma mensagem, o log da mensagem diz que a configuração do projeto não é usada para isso e quem pode mudar essa escolha.

As páginas de status oferecem só as configurações que enviam SMS, e **Enviar SMS de teste** e **Enviar chamada de teste** aparecem só para o que uma configuração envia. Toda configuração existente fica em **Chamadas e SMS**, como antes. Pela API e pelo Terraform, a escolha é o campo `usedFor`, e uma configuração sem os números de que sua escolha precisa é recusada.

### A voz com que as chamadas falam

As chamadas falam com a voz que a sua conta do Twilio usa por padrão: a voz Basic gratuita do Twilio, a menos que você tenha escolhido outra no Twilio Console. Segundo o Twilio, as vozes Basic não são feitas para produção, por isso cada conta pode, em vez disso, falar com uma destas vozes neurais. Escolha a da conta da instalação inteira no cartão **Voz das chamadas** de **Admin Dashboard > Configurações > Chamadas e SMS**, e a de uma configuração de projeto no campo **Voz das chamadas**, em **Mais campos**. Para definir a da conta da instalação inteira por código, use `GLOBAL_TWILIO_CALL_VOICE` (`twilio.callVoice` com o Helm): veja [Definir a conta da instalação inteira com variáveis de ambiente](#definir-a-conta-da-instalação-inteira-com-variáveis-de-ambiente).

| Voz | Feita por | Como soa |
| --- | --- | --- |
| `Polly.Joanna-Neural` | Amazon Polly | Inglês americano, voz feminina |
| `Polly.Matthew-Neural` | Amazon Polly | Inglês americano, voz masculina |
| `Polly.Amy-Neural` | Amazon Polly | Inglês britânico, voz feminina |
| `Polly.Brian-Neural` | Amazon Polly | Inglês britânico, voz masculina |
| `Google.en-US-Neural2-F` | Google | Inglês americano, voz feminina |
| `Google.en-US-Neural2-J` | Google | Inglês americano, voz masculina |

Toda chamada feita pela conta fala com essa voz: os acionamentos de plantão e a resposta à tecla que você pressiona, a mensagem deixada na caixa postal, os códigos de verificação, **Enviar chamada de teste** e as saudações de uma política de chamadas recebidas. Nessas vozes, um número como `INC-42` é soletrado com SSML, o que soa mais natural do que as letras espaçadas que as outras vozes recebem. O Twilio cobra essas vozes na conta que faz a chamada: $0.0032 a cada 100 caracteres em novembro de 2026, menos de 3 centavos de dólar americano pela chamada de um acionamento, em qualquer idioma. Veja [os preços de voz do Twilio](https://www.twilio.com/en-us/voice/pricing/us). Deixe o campo **Voz das chamadas** vazio para manter a voz padrão da conta. Pela API e pelo Terraform, a voz é o campo `twilioCallVoice`, e uma voz que não está na tabela é recusada.

#### Chamadas em outros idiomas

A chamada de um acionamento de plantão para quem usa o OneUptime em outro idioma é nesse idioma quando a conta fala com uma das vozes acima: as palavras dela são escritas nesse idioma, e uma voz desse idioma as diz, uma voz feminina se a da conta for feminina e uma masculina se for masculina. O pedido para pressionar uma tecla, os detalhes repetidos quando nenhuma tecla é pressionada, a resposta a uma tecla errada e as respostas às teclas ficam todos nesse idioma, e as teclas continuam sendo 1 e 2. Estas são as vozes, da lista de vozes neurais do Twilio, verificadas em 27 de novembro de 2026; elas custam o mesmo que as vozes acima:

| Idioma | Voz feminina | Voz masculina |
| --- | --- | --- |
| Alemão | `Polly.Vicki-Neural` | `Polly.Daniel-Neural` |
| Francês | `Polly.Lea-Neural` | `Polly.Remi-Neural` |
| Espanhol | `Polly.Lucia-Neural` | `Polly.Sergio-Neural` |
| Italiano | `Polly.Bianca-Neural` | `Polly.Adriano-Neural` |
| Português | `Polly.Camila-Neural` | `Polly.Thiago-Neural` |
| Holandês | `Polly.Laura-Neural` | `Google.nl-NL-Wavenet-G` |
| Dinamarquês | `Polly.Sofie-Neural` | `Google.da-DK-Wavenet-G` |
| Norueguês | `Polly.Ida-Neural` | `Google.nb-NO-Wavenet-G` |
| Sueco | `Polly.Elin-Neural` | `Google.sv-SE-Wavenet-G` |
| Russo | `Google.ru-RU-Wavenet-A` | `Google.ru-RU-Wavenet-B` |
| Japonês | `Polly.Kazuha-Neural` | `Polly.Takumi-Neural` |
| Coreano | `Polly.Seoyeon-Neural` | `Google.ko-KR-Neural2-C` |
| Chinês simplificado | `Polly.Zhiyu-Neural` | `Google.cmn-CN-Wavenet-B` |
| Chinês tradicional | `Google.cmn-TW-Wavenet-A` | `Google.cmn-TW-Wavenet-B` |
| Hindi | `Polly.Kajal-Neural` | `Google.hi-IN-Neural2-B` |
| Árabe | `Google.ar-XA-Wavenet-A` | `Google.ar-XA-Wavenet-B` |
| Persa | Nenhuma: as chamadas são em inglês | Nenhuma: as chamadas são em inglês |

Nem o Amazon Polly nem o Google têm uma voz em persa, então uma chamada para quem usa o OneUptime em persa é em inglês, como toda chamada por uma conta que mantém a voz padrão, que só fala inglês. O log de uma chamada guarda o que a chamada disse, no idioma em que disse. A chamada que verifica um número de telefone também é no idioma da pessoa dona do número: ela diz o código um dígito de cada vez, com uma pausa entre os dígitos, três vezes. O mesmo vale para **Enviar chamada de teste** e para a chamada de teste de **Admin Dashboard > Configurações > Chamadas e SMS**, no idioma da pessoa que as envia. As saudações de uma política de chamadas recebidas são ditas no idioma em que a equipe dela diz que estão escritas, pela voz desse idioma do mesmo tipo que a da conta: veja [Mensagens no seu idioma](/docs/on-call/incoming-call-policy#mensagens-no-seu-idioma). Pelo seu próprio [Gateway de SMS e chamadas](/docs/self-hosted/sms-and-call-gateway), uma chamada recebe as palavras dela em inglês e no idioma da pessoa, persa incluído, e o seu gateway escolhe a voz.

#### Projetos que escolhem a própria voz

Em uma instalação auto-hospedada, um administrador master pode deixar cada projeto escolher a voz das suas chamadas pela conta da instalação inteira: ative **Deixar os projetos escolherem a voz das suas chamadas** no cartão **Vozes dos projetos** de **Admin Dashboard > Configurações > Chamadas e SMS**. Um **Proprietário do projeto** ou **Administrador do projeto** então a escolhe no cartão **Voz das chamadas** em **Mais configurações** de **Configurações do projeto > Notificações > Canais de notificação**, e um projeto que não escolhe nenhuma fala com a voz da instalação. O Twilio cobra a voz de cada projeto na conta da instalação inteira, por isso a chave começa desligada, e desligá-la faz todos os projetos voltarem à voz da instalação. O OneUptime Cloud não oferece isso: escolha uma voz com uma configuração de projeto própria. Pela API, a voz é o campo `callVoice` do projeto, que é recusado enquanto a chave estiver desligada. Para definir a chave por código, defina `GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE` (`twilio.letProjectsChooseCallVoice` com o Helm) como `true` ou `false`: enquanto ela estiver definida, a chave aparece bloqueada, com o nome da variável, e só muda ali.

### Caixa postal nas chamadas de plantão

Para o Twilio, uma chamada atendida pela caixa postal foi atendida, como uma atendida por uma pessoa. Por isso cada chamada de plantão pergunta ao Twilio, em segundo plano, se uma pessoa ou a caixa postal atendeu, com a [detecção de secretária eletrônica](https://www.twilio.com/docs/voice/answering-machine-detection): quem atende ouve o acionamento na hora. Uma chamada atendida pela caixa postal conta como não atendida, como uma que toca até cair, e o acionamento continua como para uma chamada perdida. Assim que a saudação termina, o OneUptime deixa uma mensagem curta com o que a chamada dizia. O log da chamada diz se uma mensagem foi deixada, assim como o feed do incidente: "Nitin Kumar did not answer the phone call from on-call policy Payments at Level 1 of 3. It went to voicemail, and a message was left."

O Twilio cobra a detecção de secretária eletrônica por cada chamada atendida que verifica, na conta que faz a chamada: a conta de toda a instalação ou a configuração própria do projeto. Ela vem ativada em todos os projetos. Para desativá-la, desative **Caixa postal nas chamadas de plantão** em **Mais configurações** de **Configurações do projeto > Notificações > Canais de notificação**: uma chamada atendida pela caixa postal volta a contar como atendida, como antes. **Enviar chamada de teste** e as chamadas recebidas nunca são verificadas. Assim como o resultado das chamadas, ela precisa que o Twilio alcance o seu servidor: veja a próxima seção.

## 3. Configure o acesso à rede

O envio funciona só com acesso de saída. As atualizações de entrega, o resultado das chamadas, a confirmação pelo teclado e as chamadas recebidas precisam que o Twilio alcance o seu servidor.

```mermaid title="Envios de saída, callbacks de entrada"
sequenceDiagram
    participant O as OneUptime
    participant T as Twilio
    participant P as Telefone de quem atende
    O->>T: Envia um SMS ou<br/>inicia uma chamada
    T->>P: SMS ou chamada de voz
    T-->>O: Callback do status<br/>de entrega do SMS
    P->>T: Pressiona 1 para confirmar
    T-->>O: Callback da<br/>entrada do teclado
```

Uma implantação privada precisa de resolução DNS e de HTTPS de saída pela porta TCP 443 até o Twilio para enviar SMS e chamadas. O Twilio recomenda liberar o HTTPS de saída para `*.twilio.com`, porque os endereços da API dele são dinâmicos; veja [os endereços IP do Twilio](https://help.twilio.com/articles/115015934048-All-About-Twilio-IP-Addresses). Aplique isso à saída da carga de trabalho da aplicação OneUptime, incluindo as NetworkPolicies do Kubernetes e os firewalls externos.

O acesso de entrada depende do recurso:

| Recurso | O Twilio precisa alcançar o OneUptime? |
| --- | --- |
| Envio de SMS | Não. As atualizações do status de entrega, porém, precisam de um callback. |
| Uma chamada de voz de teste simples | Não. O OneUptime envia as instruções faladas junto com a requisição de saída à API. |
| Saber se uma chamada de plantão foi atendida | Sim. O Twilio informa como cada chamada terminou, e se uma pessoa ou a caixa postal atendeu, para que o feed do incidente possa dizer quando alguém não atendeu. As chamadas saem mesmo sem isso. |
| Pressionar 1 para confirmar um alerta de plantão | Sim. O Twilio envia a entrada do teclado ao OneUptime. |
| Políticas de chamadas recebidas | Sim. O Twilio pede as instruções da chamada e informa os resultados da discagem. |

Estes são os caminhos externos, pelo gateway Nginx do OneUptime. Os marcadores variam a cada notificação:

| Método | Caminho | Finalidade |
| --- | --- | --- |
| POST | `/notification/sms/status-callback/:smsLogId/:token` | Status de entrega do SMS |
| POST | `/notification/call/status-callback/:callLogId/:token` | Resultado da chamada |
| POST | `/notification/call/amd-callback/:callLogId/:token` | Se uma pessoa ou a caixa postal atendeu uma chamada de plantão |
| POST | `/api/user-notification-log-timeline/call/gather-input/:itemId?token=...` | Confirmação pelo teclado |
| POST | `/notification/incoming-call/voice` | Instruções opcionais de chamadas recebidas |
| POST | `/notification/incoming-call/dial-status/:callLogId/:callLogItemId` | Resultados opcionais do roteamento de chamadas recebidas |
| POST | `/notification/incoming-call/ended` | Fim opcional de uma chamada recebida |

O OneUptime gera automaticamente as URLs dos SMS, do resultado das chamadas e da confirmação. Não substitua os tokens delas por uma URL de webhook fixa. Para chamadas recebidas, siga [as políticas de chamadas recebidas](/docs/on-call/incoming-call-policy), que configuram o webhook do número quando você o associa.

O Twilio exige [URLs de webhook acessíveis publicamente](https://www.twilio.com/docs/usage/webhooks/webhooks-overview). Use um certificado TLS de confiança pública e preserve, através dos proxies, o host, o protocolo, o caminho, os parâmetros de consulta, o corpo e o cabeçalho `X-Twilio-Signature` originais. Cada callback da tabela verifica a assinatura do Twilio, feita com o Auth Token da conta do Twilio que enviou o SMS ou fez a chamada: a configuração do Twilio do projeto ou a conta da instalação inteira. Os callbacks de entrega de SMS, de resultado da chamada e da caixa postal também verificam o token da sua URL, e a confirmação pelo teclado, o token assinado da sua consulta: a assinatura mostra que uma solicitação vem do Twilio, e o token, de qual SMS ou chamada se trata. Um callback cuja assinatura não confere é recusado com um 403 e não muda nada. Não exponha os tokens em logs compartilhados nem em capturas de tela. Veja [a segurança dos webhooks do Twilio](https://www.twilio.com/docs/usage/webhooks/webhooks-security).

> [!IMPORTANT]
> O Twilio assina a URL exata que chama e cada parâmetro que envia, então o OneUptime recusa um callback que um proxy alterou no caminho, e os status de entrega de SMS, os resultados das chamadas e a confirmação pelo teclado param de ser atualizados. Verifique se cada proxy entre o Twilio e o OneUptime repassa o caminho, a query string, o corpo e o cabeçalho `X-Twilio-Signature` sem alterações e sem redirecionar. O OneUptime verifica a assinatura com a URL que `HOST` e `HTTP_PROTOCOL` geram e com a que os cabeçalhos `Host`, `X-Forwarded-Host` e `X-Forwarded-Proto` da solicitação indicam, então basta que uma delas seja a URL pública que o Twilio chamou. Quando ele recusa um callback, o log do servidor tem uma linha cuja mensagem começa com `Twilio callback refused` e diz por quê, sem os tokens nem o Auth Token, em qualquer nível de log, a menos que os logs estejam desativados. Cada tipo de callback gera no máximo uma linha dessas por minuto, com quantos desse tipo foram recusados, para que um proxy que quebra todos os callbacks não inunde o log.

A Integridade do OneUptime no Admin Dashboard diz quando os callbacks do Twilio são recusados ou não chegam, e o doctor também. "Callbacks do Twilio recusados" é uma descoberta para cada tipo de callback que o OneUptime recusou no último dia: teclas pressionadas, status de chamadas, relatórios de secretária eletrônica ou status de entrega de SMS. Ela diz quantos foram recusados, quando foi o último e por quê, sem os tokens nem o Auth Token, e some um dia depois da última recusa: um callback desse tipo aceito depois disso não a faz sumir, já que os callbacks de um projeto ainda podem ser recusados enquanto os de outros passam. "Os callbacks do Twilio não estão chegando a este servidor" diz que 10 ou mais SMS e chamadas enviados pelo Twilio no último dia esperaram mais de 30 minutos pelo status deles, e que nenhum callback chegou depois que o mais novo deles foi enviado: os SMS ficam em Enviando e as chamadas em Chamando. Ela some assim que os callbacks voltam a chegar. Cada uma é um aviso, e algo a corrigir enquanto as chamadas de plantão saem pelo Twilio, já que pressionar 1 para confirmar então não funciona. Uma tecla pressionada recusada é sempre algo a corrigir: era alguém de plantão confirmando. Callbacks recusados apontam para um proxy que os altera, ou para o host, o protocolo ou o Auth Token mudando entre um envio e os callbacks dele, como diz a nota acima. Callbacks que nunca chegam apontam para um servidor que o Twilio não consegue alcançar: publique-o como mostra a próxima seção. O pacote de suporte guarda as contagens, para cada tipo de callback, e quantos SMS e chamadas ainda estão esperando.

### Publicar callbacks a partir de uma implantação privada

:::steps
1. Publique o DNS do seu nome de host do OneUptime, por exemplo `oneuptime.example.com`, apontando para um proxy reverso ou balanceador de carga exposto à internet. Libere a porta TCP 443 de entrada e configure um certificado de confiança pública com a cadeia completa. Um IP privado, um DNS só interno ou a conexão VPN de um administrador não dão conectividade ao Twilio.
2. Dê a esse gateway uma rota de rede até o ingress privado do OneUptime, diretamente ou pela sua própria VPN site a site ou link privado. Libere a porta do serviço de origem. Um serviço `ClusterIP` do Kubernetes precisa de um ingress acessível ou de outra rota a partir do gateway. Mantenha privados os bancos de dados e os outros serviços internos.
3. Publique só os caminhos de callback da tabela acima que você usa. Encaminhe-os pelo gateway Nginx do OneUptime, que mapeia o prefixo externo `/notification` para a aplicação. Mantenha `/api` na rota da confirmação pelo teclado. Preserve o método HTTP e os dados da requisição; não redirecione para outra URL. Preserve o `Host` público e defina no seu proxy cabeçalhos de encaminhamento confiáveis para o host público e o esquema HTTPS.
4. Exclua essas rotas do SSO do navegador, dos CAPTCHAs e das páginas de login do proxy. Mantenha ativada a autenticação de callbacks do OneUptime. Limite o acesso à origem privada ao gateway e aos clientes internos autorizados.
5. Defina `HOST=oneuptime.example.com` e `HTTP_PROTOCOL=https` no `config.env` do Docker Compose, ou `host: oneuptime.example.com` e `httpProtocol: https` nos values do Helm. Aplique a mudança na implantação e espere a aplicação reiniciar. Essas configurações geram URLs; elas não criam DNS, certificados nem regras de firewall. O OneUptime não tem uma configuração separada de nome de host para os callbacks do Twilio. Se o nome de host mudar, atualize também o webhook dos números de telefone do Twilio existentes.
:::

O painel pode ficar num ingress privado: com DNS dividido, os funcionários resolvem o mesmo nome de host para esse ingress pela rede corporativa ou pela VPN, enquanto o Twilio o resolve para o gateway. Sirva nos dois caminhos um certificado válido para esse nome de host. As [configurações de acesso a redes privadas](/docs/self-hosted/private-network-access) do OneUptime regem as requisições de saída para serviços internos; `ALLOW_PRIVATE_NETWORK_WEBHOOKS` não publica um endpoint de entrada.

### Restrições de IP e implantações sem acesso de entrada

Os endereços de origem comuns dos webhooks do Twilio mudam, então não use faixas de IP de SIP ou de mídia como lista de permissões dos callbacks. As edições do Twilio elegíveis oferecem [Static Proxy for Webhooks](https://www.twilio.com/docs/iam/twilio-editions/twilio-static-proxy). Confirme a elegibilidade da sua edição e os produtos compatíveis, e configure o seu firewall com as faixas publicadas atualmente pelo Twilio; continue validando os callbacks mesmo ao usá-lo.

> [!WARNING]
> Se uma política proíbe conexões de entrada, o envio de SMS e a reprodução de voz simples embutida podem funcionar com HTTPS de saída. As atualizações de entrega de SMS, o resultado das chamadas, a confirmação pelo teclado e o roteamento de chamadas recebidas não funcionam sem callbacks acessíveis. Uma instalação totalmente desconectada não pode usar o Twilio.

Para desenvolvimento, o [guia de testes de webhooks](https://www.twilio.com/docs/usage/webhooks/webhook-testing) do Twilio descreve o uso de um túnel público: encaminhe-o para um proxy que permita só as rotas necessárias, configure o nome de host resultante como acima e encerre-o depois dos testes. Um túnel ainda assim abre um acesso de entrada.

## 4. Teste a entrega e os callbacks separadamente

:::steps
1. De fora da rede corporativa e da VPN, verifique se o nome de host dos callbacks resolve para o gateway público e apresenta um certificado TLS válido. Um GET no navegador não testa esses callbacks POST.
2. Use **Enviar SMS de teste** e **Enviar chamada de teste** na configuração do Twilio do projeto. Confirme o recebimento no telefone de destino. As duas ações exigem permissão para adicionar configurações do Twilio: **Proprietário do projeto**, **Administrador do projeto**, ou **Create Call and SMS** e **Read Call and SMS** em uma função personalizada. Uma pessoa pode enviar 20 testes por hora, acionamentos de teste incluídos.
3. Configure o contato de SMS ou chamada verificado do usuário e as regras de notificação, e então dispare um alerta de plantão controlado. Pressione 1 e confirme o reconhecimento no OneUptime. Se você usa políticas de chamadas recebidas, ligue para o número configurado e verifique o roteamento e o registro de chamadas.
4. Confirme o status de entrega dos SMS no OneUptime, em [Logs de notificação](/docs/notifications/notification-logs), e nos logs de mensagens do Twilio. Um envio aceito não prova a entrega; [o Twilio informa mudanças de status posteriores por callbacks](https://www.twilio.com/docs/messaging/guides/track-outbound-message-status).
:::

Para a conta da instalação inteira, o SMS de teste na página Configuração do servidor do Admin Dashboard espera até 20 segundos que o Twilio diga como o SMS terminou. Ele diz que o SMS foi entregue, ou que não foi e por quê: por exemplo, o erro 30034 do Twilio quando o número de envio não está registrado para o A2P 10DLC, que as operadoras dos EUA exigem. Quando o Twilio não diz nada nesse tempo, ele diz que o Twilio aceitou o SMS, como antes.

O Admin Dashboard também acompanha o que os callbacks do Twilio dizem dos SMS e das chamadas da conta da instalação inteira depois que o Twilio os aceitou. Ele diz que o SMS está falhando quando cinco deles terminam sem ser entregues em uma hora por um motivo do número de envio ou da conta, como o 30034, ou quando terminam sem ser entregues, sem um motivo claro, para três ou mais números. O motivo dá o código de erro do Twilio e o que ele significa: para o 30034, registre o número de envio para o A2P 10DLC no Twilio Console. Um telefone que está desligado ou não consegue receber SMS não conta. O SMS volta a aparecer como funcionando assim que um SMS desse número é entregue: SMS que o Twilio continua aceitando não encerram a falha. Quando as operadoras do destino os recusaram, como no 30034, o SMS entregue precisa ir para um número com o mesmo código de país, como +1 para os Estados Unidos e o Canadá: um entregue em outro país não encerra a falha. SMS e chamadas pela configuração do Twilio própria de um projeto nunca mudam o que o Admin Dashboard diz. Uma vez por dia, e em até cinco minutos depois que as configurações são salvas, o OneUptime também lê no Twilio a conta da instalação inteira, sem enviar nada. Quando o Twilio recusa o Account SID e o Auth Token dela (erro 20003 do Twilio), ou diz que a conta está suspensa ou encerrada, o SMS e as chamadas aparecem como falhando, nas palavras do Twilio, até que uma verificação ou um SMS posterior funcione, e a página Configuração do servidor diz quando as credenciais foram verificadas pela última vez.

| Sintoma | Onde olhar |
| --- | --- |
| Nada é enviado | As credenciais, os recursos do número, as restrições da conta e a conectividade de saída. |
| O Twilio recusa SMS com o erro 21606 | O número não pode enviar SMS. Adicione um que possa em **Números de Telefone SMS do Twilio**: veja [Números separados para chamadas e SMS](#números-separados-para-chamadas-e-sms). |
| Chamadas ou SMS saem por outra conta que não a do projeto | Nenhuma configuração é a padrão do projeto para elas: a coluna **Padrão do projeto** mostra de que cada configuração é padrão. Veja [Uma conta só para SMS, ou só para chamadas](#uma-conta-só-para-sms-ou-só-para-chamadas). |
| O SMS ou a chamada chega, mas o status ou a confirmação não é atualizado | A URL do callback e os logs do ingress público. O [guia do Twilio sobre falhas de obtenção HTTP](https://www.twilio.com/docs/api/errors/11200) ajuda a diagnosticar callbacks inacessíveis, problemas de TLS e erros HTTP. Um 403 significa que o OneUptime recusou o callback: o log do servidor diz por quê, em uma linha cuja mensagem começa com `Twilio callback refused`, no máximo uma vez por minuto para cada tipo de callback. A Integridade do OneUptime no Admin Dashboard diz quando os callbacks são recusados ou não chegam. |

Uma chamada de teste bem-sucedida, sozinha, não prova que os callbacks são acessíveis.

### Quando a configuração de um projeto para de enviar

Os SMS e as chamadas para os membros de um projeto passam pela configuração padrão dele e nunca recorrem à conta da instalação inteira, então uma configuração cuja conta do Twilio os recusa, por exemplo depois que o **Auth Token** dela foi trocado ou a conta foi suspensa, os interrompe. O OneUptime guarda como foram as mensagens enviadas por cada configuração de projeto, e diz quando ela para de funcionar:

- A coluna **Status** da tabela **Configuração do Twilio** diz **Com falha**, desde quando, e o que parou: SMS, chamadas ou os dois. Para um erro do Twilio que o OneUptime conhece, ela diz o que o erro significa e o que fazer, e as próprias palavras e o código de erro do Twilio ficam em **Detalhes**. Só um **Proprietário do projeto**, um **Administrador do projeto** ou alguém com **Read Call and SMS** em uma função personalizada vê a coluna.
- A **Saúde da configuração** lista a configuração em **Os acionamentos não chegarão**, e **Abrir a configuração do Twilio** abre a tabela dela.
- Os Proprietários do projeto recebem um e-mail cada vez que ela começa a falhar.
- Os painéis que dizem se os acionamentos conseguem alcançar os membros do projeto por SMS ou chamada, como a configuração guiada de plantão, dizem que não conseguem, também no OneUptime Cloud.

A recusa de um destinatário, como um número que não existe (erro 21211 do Twilio), não diz nada sobre a configuração e a deixa como está. O Twilio pedindo para desacelerar, um erro do lado do Twilio ou nenhuma resposta do Twilio só a marcam como com falha depois que isso dura 15 minutos. O próximo SMS ou a próxima chamada que sair por ela, um teste incluído, limpa tudo isso, assim como salvar a conta, o Auth Token, os números ou o uso dela.

## 5. Verifique os números de telefone dos membros da equipe

Adicionar um número de telefone para SMS ou chamadas envia o código de verificação dele na hora, e o diálogo de verificação se abre. Ele mostra quando o código foi enviado e até quando vale, e envia um código novo quando pedido, no máximo uma vez por minuto. Nada precisa ser reenviado antes de verificar.

Quando nenhum código pode ser enviado, o diálogo diz por quê, em vez de afirmar que um código foi enviado: por exemplo, que nenhuma conta do Twilio está configurada, até que exista uma configuração padrão do projeto ou a configuração da instalação descrita acima. Um número cujo primeiro código não pode ser enviado não é adicionado, e o formulário mostra o motivo, como o Twilio recusar um país de destino.

Um número verificado para SMS também fica verificado para chamadas, sem um segundo código. A verificação por chamada não verifica o SMS, porque um número que recebe chamadas, como um telefone fixo, nem sempre consegue receber mensagens de texto. Se o Twilio aceitar um código que nunca chega, o log de SMS do projeto mostra o status de entrega dele.

O SMS com o código fica no idioma em que a pessoa usa o OneUptime, como a chamada, com o código no final em dígitos simples. Ele cabe em um único SMS em todos os idiomas: um escrito em letras latinas sai no alfabeto GSM-7, então alguns acentos, como o ó do espanhol, são omitidos, e um em outra escrita, como russo ou japonês, em Unicode.

Um administrador master pode deixar um acionamento chegar a um número de SMS ou de chamada que um **Proprietário do projeto** ou **Administrador do projeto** adicionou para um colega, antes que o dono o verifique: ative **Permitir acionar telefones adicionados por administradores antes da verificação** no cartão **Verificação de telefones adicionados por administradores** em **Mais configurações** de **Admin Dashboard > Configurações > Chamadas e SMS**. Nenhum código é enviado então quando um número assim é adicionado, e ele pode entrar sem esperar em uma etapa do Como me contatar da pessoa, marcado como não verificado até que ela o verifique: veja [As regras de um colega](/docs/notifications/on-call-rules#as-regras-de-um-colega). A chave começa desligada, e enquanto está desligada, um acionamento só chega a um número depois que o dono o verificou. O OneUptime Cloud não oferece isso.

## Próximos passos

:::cards
- [Política de chamadas recebidas](/docs/on-call/incoming-call-policy): Deixar quem liga falar com os seus engenheiros de plantão por um número do Twilio.
- [Regras de escalonamento](/docs/on-call/escalation-rules): Decidir quem é acionado em cada nível, por SMS, chamada ou qualquer outro método.
- [Gateway de SMS e chamadas](/docs/self-hosted/sms-and-call-gateway): Enviar SMS e chamadas pelo seu próprio provedor em vez do Twilio.
- [SMTP](/docs/emails/smtp): Enviar também os e-mails pelo seu próprio servidor de e-mail.
- [Acesso a redes privadas](/docs/self-hosted/private-network-access): Deixar workflows e webhooks alcançarem ferramentas internas.
- [Métricas de entrega de notificações](/docs/self-hosted/notification-delivery-metrics): Medir quantos SMS e chamadas chegam ao Twilio e ao telefone.
:::
