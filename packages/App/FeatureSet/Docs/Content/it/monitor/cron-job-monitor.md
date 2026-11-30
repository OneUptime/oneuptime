# Monitor job cron

Un monitor job cron sorveglia un job pianificato. Indichi a OneUptime quando il job deve essere eseguito, e il job segnala ogni esecuzione agli URL del monitor. OneUptime apre un incidente quando un'esecuzione viene saltata, fallisce o dura troppo, e lo risolve quando l'esecuzione successiva va a buon fine.

Si basa sul [Monitor richieste in arrivo](/docs/monitor/incoming-request-monitor): usa la stessa chiave segreta e lo stesso URL `/heartbeat`, e aggiunge una pianificazione, le durate delle esecuzioni e il rilevamento dei fallimenti.

## Creare un monitor job cron

Vai su **Monitor** e fai clic su **Crea monitor**. In **Tipo di monitor** scegli **Job cron**, inserisci un **Nome**, poi imposta la **Pianificazione**: un'espressione cron a cinque campi, come `0 2 * * *` per ogni giorno alle 02:00. La pagina del monitor mostra gli URL da chiamare.

In **Altri campi** puoi impostare anche:

- **Fuso orario**: Il fuso orario in cui viene letta la pianificazione. Predefinito: UTC.
- **Periodo di tolleranza (minuti)**: Quanto tempo dopo l'orario pianificato un'esecuzione può ancora segnalarsi prima di essere considerata saltata.
- **Durata massima (minuti)**: Quanto può durare un'esecuzione, dal ping di avvio alla fine. Lascia vuoto per nessun limite.

## Gli URL di ping

Il tuo monitor ha tre URL, costruiti a partire dalla sua chiave segreta:

```text
https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/start
https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/success
https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/fail
```

Sostituisci `https://oneuptime.com` con l'URL della tua istanza OneUptime se la ospiti da solo. Invia richieste **GET** o **POST**.

- **start** segna l'inizio di un'esecuzione. È facoltativo, ma senza di esso OneUptime non può sapere quanto è durata un'esecuzione.
- **success** segna un'esecuzione terminata bene. Una semplice richiesta a `/heartbeat/YOUR_SECRET_KEY` ha lo stesso significato.
- **fail** segna un'esecuzione terminata male.

Aggiungi `?exitCode=N` a uno qualsiasi per segnalare il codice di uscita del job. Un codice di uscita diverso da zero conta come fallimento, qualunque URL sia stato chiamato. Ciò che invii come corpo viene conservato come log dell'esecuzione e compare nei log del monitor.

Se una nuova esecuzione inizia mentre un'altra è ancora in corso, vale l'ultimo avvio. Un ping di successo senza ping di avvio conta come un'esecuzione di durata sconosciuta.

## Segnalare un'esecuzione

Avvolgi il tuo job in modo che segnali prima e dopo:

```bash
curl -fsS https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/start
/usr/local/bin/backup.sh
curl -fsS "https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/success?exitCode=$?"
```

Per inviare la parte finale dell'output del job insieme al risultato:

```bash
output=$(/usr/local/bin/backup.sh 2>&1); code=$?
echo "$output" | tail -c 10000 | curl -fsS --data-binary @- \
  "https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/success?exitCode=$code"
```

## Cosa conta come fallimento

- **Esecuzione saltata**: un orario pianificato è trascorso da più del periodo di tolleranza e il job non si è più fatto sentire. Gli orari precedenti alla creazione del monitor non contano mai. Finché un'esecuzione è ancora in corso ed è impostata una durata massima, nessuna esecuzione conta come saltata: un'esecuzione bloccata viene segnalata invece come troppo lunga.
- **Esecuzione non riuscita**: l'ultima esecuzione è terminata con un ping di errore o con un codice di uscita diverso da zero.
- **Esecuzione troppo lunga**: l'esecuzione in corso, o l'ultima, ha superato la durata massima.

Il monitor controlla la pianificazione ogni minuto, quindi un'esecuzione saltata o troppo lunga viene notata entro circa un minuto.

## Criteri

Un nuovo monitor job cron parte con due criteri. Il monitor passa a **Offline** e si apre un incidente quando una di queste verifiche è vera: **Esecuzione del job cron saltata**, **Esecuzione del job cron non riuscita**, **Esecuzione del job cron troppo lunga**. Torna a **Online** e l'incidente si risolve da solo quando tutte e tre sono false.

Puoi modificare questi criteri come tutti gli altri: per esempio, rimuovi **Esecuzione del job cron troppo lunga** per ignorare le esecuzioni lente, oppure aggiungi un filtro **Espressione JavaScript** sul log inviato dal tuo job.

> [!NOTE]
> La chiave segreta nell'URL è la credenziale. Chiunque la conosca può segnalare esecuzioni per il monitor, quindi trattala come un segreto. Per sostituirla, usa **Reimposta la chiave segreta della richiesta in arrivo** nella pagina **Impostazioni** del monitor, poi aggiorna il job.
