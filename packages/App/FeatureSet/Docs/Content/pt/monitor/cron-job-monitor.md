# Monitor de tarefas cron

Um monitor de tarefa cron vigia uma tarefa agendada. Você diz ao OneUptime quando a tarefa deve ser executada, e a tarefa reporta cada execução às URLs do monitor. O OneUptime abre um incidente quando uma execução é perdida, falha ou demora demais, e o resolve quando a próxima execução corre bem.

Ele se apoia no [Monitor de requisições recebidas](/docs/monitor/incoming-request-monitor): usa a mesma chave secreta e a mesma URL `/heartbeat`, e acrescenta um agendamento, durações de execução e detecção de falhas.

## Criar um monitor de tarefa cron

Vá a **Monitores** e clique em **Criar monitor**. Em **Tipo de monitor**, escolha **Tarefa cron**, digite um **Nome** e defina o **Agendamento**: uma expressão cron de cinco campos, como `0 2 * * *` para todos os dias às 02:00. A página do monitor mostra as URLs a chamar.

Em **Mais campos** você também pode definir:

- **Fuso horário**: O fuso horário em que o agendamento é lido. O padrão é UTC.
- **Período de tolerância (minutos)**: Quanto tempo após o horário agendado uma execução ainda pode se reportar antes de ser contada como perdida.
- **Duração máxima (minutos)**: Quanto tempo uma execução pode levar, do ping de início até o fim. Deixe vazio para não limitar.

## As URLs de ping

Seu monitor tem três URLs, construídas a partir da sua chave secreta:

```text
https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/start
https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/success
https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/fail
```

Substitua `https://oneuptime.com` pela URL da sua instância do OneUptime se for auto-hospedada. Envie requisições **GET** ou **POST**.

- **start** marca o início de uma execução. É opcional, mas sem ele o OneUptime não sabe quanto tempo uma execução levou.
- **success** marca uma execução que terminou bem. Uma requisição simples a `/heartbeat/YOUR_SECRET_KEY` significa o mesmo.
- **fail** marca uma execução que terminou mal.

Adicione `?exitCode=N` a qualquer uma delas para reportar o código de saída da tarefa. Um código de saída diferente de zero conta como falha, seja qual for a URL chamada. O que você enviar como corpo é guardado como o log da execução e aparece nos logs do monitor.

Se uma nova execução começar enquanto outra ainda está em andamento, vale o último início. Um ping de sucesso sem ping de início conta como uma execução de duração desconhecida.

## Reportar uma execução

Envolva sua tarefa para que ela reporte antes e depois:

```bash
curl -fsS https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/start
/usr/local/bin/backup.sh
curl -fsS "https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/success?exitCode=$?"
```

Para enviar o final da saída da tarefa junto com o resultado:

```bash
output=$(/usr/local/bin/backup.sh 2>&1); code=$?
echo "$output" | tail -c 10000 | curl -fsS --data-binary @- \
  "https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/success?exitCode=$code"
```

## O que conta como falha

- **Execução perdida**: um horário agendado passou por mais do que o período de tolerância e a tarefa não deu sinal desde então. Horários anteriores à criação do monitor nunca contam. Enquanto uma execução ainda está em andamento e há uma duração máxima definida, nenhuma execução conta como perdida: uma execução travada é informada como longa demais.
- **Execução com falha**: a última execução terminou com um ping de falha ou um código de saída diferente de zero.
- **Execução longa demais**: a execução em andamento, ou a última, passou da duração máxima.

O monitor verifica o agendamento a cada minuto, então uma execução perdida ou longa demais é notada em cerca de um minuto.

## Critérios

Um novo monitor de tarefa cron começa com dois critérios. O monitor passa a **Offline** e um incidente é aberto quando qualquer uma destas verificações é verdadeira: **Execução da tarefa cron perdida**, **Execução da tarefa cron com falha**, **Execução da tarefa cron demorou demais**. Ele volta a **Online** e o incidente se resolve sozinho quando as três são falsas.

Você pode editar esses critérios como quaisquer outros: por exemplo, remova **Execução da tarefa cron demorou demais** para ignorar execuções lentas, ou adicione um filtro **Expressão JavaScript** sobre o log que sua tarefa envia.

> [!NOTE]
> A chave secreta na URL é a credencial. Quem a conhece pode reportar execuções do monitor, então trate-a como um segredo. Para substituí-la, use **Redefinir chave secreta de requisição recebida** na página **Configurações** do monitor e depois atualize a tarefa.
