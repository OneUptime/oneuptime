# Logs de notificação

Os logs de notificação listam cada mensagem que o OneUptime enviou para o seu projeto, uma aba por canal, e o que aconteceu com cada uma: se saiu, se chegou e, se não, por quê. Abra-os em **Configurações do projeto → Notificações → Logs de notificação**, ou em **Logs de notificação** de um incidente, um alerta, um evento de manutenção, uma página de status ou uma política de plantão, para ver o que foi enviado sobre ele. Na mensagem de um acionamento, `[link]` fica no lugar dos links que o confirmam e o escalonam, que são só para a pessoa a quem ele foi enviado.

:::cards
- [Como ler um status](#como-ler-um-status): A cor diz onde a mensagem está, e apontar para ele diz o que significa.
- [SMS](#sms): Enviando, depois Enviado, depois Entregues, conforme a operadora informa.
- [Chamadas](#chamadas): Chamando, depois como a chamada terminou.
- [WhatsApp e Telegram](#whatsapp-e-telegram): O que cada aplicativo informa depois de aceitar uma mensagem.
- [E-mail, push, webhooks e espaços de trabalho](#e-mail-push-webhooks-e-espaços-de-trabalho): Sucesso, ou Erro e por quê, e se um e-mail foi devolvido.
- [Quando um SMS fica em Enviado](#quando-um-sms-fica-em-enviado): Operadoras que nunca respondem, e relatórios que nunca chegam.
:::

## Como ler um status

Cada status é uma etiqueta cuja cor diz onde a mensagem está:

| Cor | Onde a mensagem está |
| --- | --- |
| Cinza | Entregue ao provedor, ou retido para um resumo, e nada voltou ainda, como **Enviando**. |
| Azul | O provedor a tem, e ainda vai dizer como terminou, como **Enviado** em um SMS ou **Chamando** em uma chamada. |
| Verde | Chegou à pessoa, como **Entregues**, ou este é o último status que terá. |
| Amarelo | Chegou ao telefone e ninguém atendeu, como **Chamada perdida**, saiu com um aviso, ou foi retido e depois não foi mais necessário. |
| Vermelho | Não chegou à pessoa, como **Não entregue**, **Falhou**, **Erro** ou **Saldo insuficiente**. |

Aponte para um status, toque nele ou chegue até ele com a tecla Tab, e ele diz o que significa e o que vem depois. **Ver mensagem de status**, no menu da linha, mostra o que o provedor respondeu, como o ID da mensagem ou o motivo da falha. O filtro **Status** de cada aba lista todos os status que a aba pode mostrar, na ordem em que uma mensagem passa por eles. As abas de SMS, chamadas, WhatsApp, Telegram e webhooks também podem mostrar uma coluna **Tentativas**: quantas tentativas foram necessárias para entregar a mensagem ao provedor. Uma tentativa que nunca chegou ao provedor, porque o nome dele não resolveu ou ele recusou a conexão, é feita de novo um ou dois segundos depois. Uma tentativa que pode ter chegado a ele nunca é feita de novo, para que nenhuma mensagem seja enviada duas vezes.

O cartão **Quem foi avisado**, na visão geral de um incidente ou de um alerta, o resultado de uma chamada de teste e os seus **Registros de plantão** mostram o status de cada mensagem da mesma forma, nas mesmas cores: uma chamada que ainda está tocando aparece como **Chamando** lá também, nunca como **Enviado**, um SMS que a operadora entregou aparece como **Entregues**, e uma mensagem do WhatsApp que foi aberta aparece como **Lido**. Abaixo de uma mensagem que falhou ou não foi atendida, o cartão "Quem foi avisado" e o resultado de uma chamada de teste dizem por quê no seu idioma: o que o código de erro significa e o que fazer, com o código vinculado à página do Twilio, ou como a chamada terminou.

## SMS

```mermaid title="Os status de um SMS, do OneUptime ao telefone"
flowchart TB
    sending["Enviando:<br/>a caminho<br/>da operadora"] --> sent["Enviado:<br/>a operadora o tem"]
    sent --> delivered["Entregues:<br/>chegou ao telefone"]
    sent --> undelivered["Não entregue:<br/>a operadora não<br/>conseguiu entregá-lo"]
    sending --> failed["Falhou:<br/>não foi possível<br/>enviá-lo"]
```

| Status | O que significa |
| --- | --- |
| **Enviando** | O OneUptime entregou o SMS ao Twilio, que o está repassando à operadora. |
| **Enviado** | A operadora aceitou o SMS. Passa para **Entregues** ou **Não entregue** assim que a operadora responder. |
| **Entregues** | A operadora confirmou que o SMS chegou ao telefone. É o último status de um SMS que chegou. |
| **Não entregue** | A operadora não conseguiu entregá-lo. **Código de erro** informa o motivo e o que o código significa. |
| **Falhou** | O Twilio não conseguiu enviá-lo. **Código de erro** informa o motivo. |
| **Erro** | Não foi enviado, por exemplo porque os SMS estão desativados no projeto, ou porque o Twilio recusou o número. **Ver mensagem de status** informa o motivo. |
| **Saldo insuficiente** | Não foi enviado: o saldo do projeto era baixo demais para pagar por ele. |
| **Sucesso** | Foi enviado antes de o OneUptime acompanhar a entrega, e o Twilio o aceitou. |
| **Retido** | A pessoa tinha atingido o [limite](/docs/on-call/policies#limitar-sms-e-chamadas-em-uma-tempestade-de-alertas) do projeto, então não houve um envio separado. Um único resumo sai no lugar de todos os retidos: **Ver mensagem de status** informa quando. |
| **Enviado em um resumo** | Foi retido, e um único resumo avisou a pessoa de todos os retidos. **Ver mensagem de status** informa quando. |
| **Não enviado** | Foi retido, e nenhum resumo precisou falar dele: ninguém mais precisava dele, ou o próprio acionamento saiu no lugar. |

Um SMS que o próprio gateway de SMS e chamadas do servidor aceitou fica em **Enviado**, em verde: o gateway não informa a entrega, então esse é o seu último status.

O Twilio informa ao OneUptime cada mudança assim que ela acontece, assinada com o token de autenticação da conta pela qual o SMS saiu, e o OneUptime recusa qualquer relatório que não seja do Twilio. Para isso, o Twilio precisa conseguir alcançar o seu servidor: veja [Integração do Twilio](/docs/self-hosted/twilio-integration).

### Códigos de erro

Cada código em **Código de erro** abre a página do Twilio sobre ele, que lista o que pode causá-lo. Abaixo dos códigos com que um SMS mais falha, o log diz em uma linha o que eles significam, e o cartão "Quem foi avisado" e o resultado de uma chamada de teste dizem também o que fazer:

| Código | O que significa | O que fazer |
| --- | --- | --- |
| `20003` | O Twilio não aceitou as credenciais da conta. | Confira o SID da conta e o token de autenticação da conta Twilio usada no envio. |
| `21211` | O número não é um número de telefone válido. | Confira o número, com o código do país, nos métodos de notificação do destinatário. |
| `21408` | A conta Twilio não tem permissão para enviar SMS para este país. | Permita SMS para este país nas permissões geográficas da conta Twilio. |
| `21606` | O número de envio não pode enviar SMS por esta conta Twilio. | Envie de um número da conta Twilio que possa enviar SMS. |
| `21608` | Uma conta de teste do Twilio só pode enviar para números verificados nela. | Verifique o número na conta Twilio ou faça upgrade da conta. |
| `21610` | O destinatário respondeu STOP, então o Twilio não envia mais SMS para ele a partir deste número. | O destinatário pode responder START ao número de envio para voltar a receber SMS dele. |
| `21612` | O número de envio não consegue alcançar este número. | Envie de um número que consiga alcançar este, como um do mesmo país. |
| `21614` | O número não é um número de celular, e sim, por exemplo, um telefone fixo. | Use um número de celular para SMS ou ligue para o destinatário. |
| `30001` | Foram enviados SMS demais de uma vez, e a fila do Twilio transbordou. | Tente novamente em instantes ou envie menos SMS de uma vez. |
| `30002` | A conta Twilio foi suspensa antes de o SMS sair. | Peça ao Twilio para restaurar a conta. |
| `30003` | O telefone está desligado ou fora de alcance. | Contate o destinatário de outra forma ou tente novamente quando o telefone estiver ligado de novo. |
| `30004` | O número está bloqueado para receber o SMS. | Peça ao destinatário para desbloquear o número de envio ou contate-o de outra forma. |
| `30005` | O número é desconhecido e pode não existir mais. | Confira o número nos métodos de notificação do destinatário. |
| `30006` | O número não pode receber SMS, por exemplo por ser um telefone fixo. | Use um número de celular para SMS ou ligue para o destinatário. |
| `30007` | O Twilio ou a operadora filtrou o SMS como spam. | Registre o número de envio no Twilio para o país de destino, para que as operadoras confiem nele. |
| `30008` | A operadora não conseguiu entregar o SMS e não disse o motivo. | Tente novamente. Se continuar falhando, entre em contato com o suporte do Twilio. |
| `30032` | O número gratuito de envio ainda não foi verificado. | Verifique o número gratuito no console do Twilio. |
| `30034` | O número de envio não está registrado no A2P 10DLC, que as operadoras dos EUA exigem. | Registre o número de envio no A2P 10DLC pelo console do Twilio. |

Um código que não é do Twilio, como o status HTTP com que o seu gateway de SMS e chamadas respondeu, é mostrado como está.

## Chamadas

| Status | O que significa |
| --- | --- |
| **Chamando** | O provedor fez a chamada. Muda assim que o provedor informar como a chamada terminou. |
| **Sucesso** | A chamada foi atendida, e **Ver mensagem de status** informa quanto tempo ela durou. Uma chamada que o próprio gateway de SMS e chamadas do servidor aceitou fica em **Sucesso** assim que o gateway a aceita, a menos que o gateway informe como as chamadas terminam. |
| **Chamada perdida** | A chamada tocou sem resposta: ninguém atendeu. |
| **Ocupado** | A linha estava ocupada, ou a chamada foi recusada. |
| **Caixa postal** | A caixa postal atendeu uma chamada de plantão. **Ver mensagem de status** informa se uma mensagem foi deixada. |
| **Erro** | Não foi possível fazer ou conectar a chamada. |
| **Saldo insuficiente** | Não foi feita: o saldo do projeto era baixo demais para pagar por ela. |
| **Retido** | A pessoa tinha atingido o [limite](/docs/on-call/policies#limitar-sms-e-chamadas-em-uma-tempestade-de-alertas) do projeto, então a chamada não foi feita separadamente. Um único resumo sai no lugar de todas as retidas: **Ver mensagem de status** informa quando. |
| **Enviado em um resumo** | Foi retida, e um único resumo avisou a pessoa de todas as retidas. **Ver mensagem de status** informa quando. |
| **Não enviado** | Foi retida, e nenhum resumo precisou falar dela: ninguém mais precisava dela, ou o próprio acionamento saiu no lugar. |

## WhatsApp e Telegram

Uma mensagem do WhatsApp fica **Na fila** enquanto o OneUptime a entrega, **Enviado** assim que o WhatsApp a aceita, **Entregues** assim que chega ao telefone, e **Lido** assim que é aberta, se a pessoa compartilhar confirmações de leitura. **Falhou** é uma mensagem que o WhatsApp não conseguiu entregar, e **Aviso** uma que ele enviou com um aviso: **Ver mensagem de status** informa o que o WhatsApp relatou. **Erro** e **Saldo insuficiente** significam que ela não foi enviada, como em um SMS.

O Telegram não informa mais nada depois de aceitar uma mensagem, então o status **Enviado** de uma mensagem do Telegram é verde: o Telegram a publicou no chat, e esse é o seu último status.

## E-mail, push, webhooks e espaços de trabalho

Estas abas dizem **Sucesso** ou **Erro**, e um e-mail pode dizer mais, como abaixo. **Sucesso** significa que o servidor de e-mail aceitou o e-mail, o serviço de push aceitou a notificação, o endereço do webhook respondeu que recebeu a solicitação, ou o espaço de trabalho fez o que foi pedido, e uma notificação push muda para **Erro** se o serviço de push informar depois que ela não foi entregue.

Onde o servidor lê as devoluções e as denúncias de spam do serviço de e-mail dele (veja [Ler devoluções e denúncias de spam](/docs/emails/email-providers#ler-devoluções-e-denúncias-de-spam)), um e-mail enviado pelas configurações do próprio servidor passa de **Sucesso**: para **Entregues** assim que o servidor de e-mail do destinatário o aceita, para **Devolvido** se esse servidor o recusou de vez, ou para **Marcado como spam** se o destinatário o marcou assim. Um e-mail que o serviço de e-mail não enviou, ou que parou de tentar entregar, passa para **Erro**. Em outros casos, e para um e-mail enviado pelo servidor de e-mail próprio do seu projeto, **Sucesso** é o último status dele.

**Ver mensagem de status** informa por que uma mensagem está em **Erro** ou **Devolvido**, assim como **Motivo** na aba **Espaço de trabalho**.

## Quando um SMS fica em Enviado

**Enviado** significa que a operadora tem o SMS e ainda não respondeu. A maioria das operadoras responde em segundos ou minutos, mas algumas nunca respondem: então o Twilio também mantém o SMS em `sent`, como mostram os seus logs de mensagens, e o OneUptime não tem como saber se ele chegou.

Um SMS que fica em **Enviando** é outra coisa: os relatórios do Twilio não estão chegando ao OneUptime. Verifique se o Twilio consegue alcançar o seu servidor, e procure no log do servidor as linhas que começam com `Twilio callback refused`: veja [Integração do Twilio](/docs/self-hosted/twilio-integration).

## Próximos passos

:::cards
- [Integração do Twilio](/docs/self-hosted/twilio-integration): Conecte o Twilio, e deixe os seus relatórios de entrega chegarem ao OneUptime.
- [Gateway de SMS e chamadas](/docs/self-hosted/sms-and-call-gateway): Envie SMS e chamadas por um gateway próprio.
- [Métricas de entrega de notificações](/docs/self-hosted/notification-delivery-metrics): Conte o que foi entregue em toda a instalação.
:::
