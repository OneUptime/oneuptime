# Episodi

Un episodio raggruppa incidenti correlati, o avvisi correlati, perché il vostro team li gestisca come uno solo: un unico posto in cui vederli, un unico gruppo di proprietari, un unico stato da riconoscere e risolvere. Le regole di raggruppamento aprono episodi e vi aggiungono incidenti e avvisi man mano che arrivano (vedete [Regole di raggruppamento degli incidenti](/docs/incidents/settings#regole-di-raggruppamento-degli-incidenti)). Potete anche mettere voi stessi degli incidenti in un episodio, più di uno alla volta: dall'episodio oppure dagli elenchi degli incidenti.

Tutto ciò che è descritto in questa pagina funziona allo stesso modo per gli episodi di avvisi: leggete «avviso» dove c'è scritto «incidente». Gli episodi di incidenti si trovano in **Incidenti → Episodi**, quelli di avvisi in **Avvisi → Episodi**.

## Aggiungere incidenti da un episodio

Aprite l'episodio, scegliete **Incidenti dei membri** nel menu laterale (`/dashboard/{projectId}/incidents/episodes/{episodeId}/incidents`) e fate clic su **Aggiungi incidenti**. La finestra elenca i 50 incidenti più recenti che potete vedere e che non sono ancora nell'episodio, ciascuno con numero, titolo, stato e gravità. Per trovarne uno più vecchio, cercate per titolo o per numero: `INC-42`, `42` e `#42` trovano tutti l'incidente 42.

- Selezionate tutti quelli che vi servono, fino a 100 alla volta. Il pulsante li conta: **Aggiungi 3 elementi (Incidenti)**.
- Un incidente che è già in un altro episodio lo indica sotto il titolo, con il numero di quell'episodio. Aggiungerlo qui lo lascia anche lì: un incidente può far parte di più episodi. In un progetto in cui un incidente può far parte di un solo episodio, non si può scegliere: vedere [Un solo episodio per incidente](#un-solo-episodio-per-incidente).
- Se alcuni non possono essere aggiunti, la finestra resta aperta e li elenca con il motivo; gli altri vengono aggiunti.

## Aggiungere incidenti dagli elenchi degli incidenti

Selezionate gli incidenti nell'elenco **Incidenti**, o in qualsiasi altro elenco di incidenti come quello di un monitor, e aprite **Azioni di massa**:

| Azione | Cosa fa |
| --- | --- |
| **Aggiungi a un episodio esistente** | Scegliete un episodio. Prima vengono gli episodi in corso, dal più recente, poi quelli risolti di recente; cercate per titolo o numero per trovarne qualsiasi altro. Prima di aggiungere, la finestra dice quanti degli incidenti selezionati sono già in quell'episodio, e restano come sono, e quanti sono in un altro episodio, dove restano. |
| **Aggiungi a un nuovo episodio** | Crea un episodio che contiene gli incidenti selezionati. Chiede solo un titolo e una gravità, entrambi compilati in base all'incidente selezionato più grave; il titolo di un incidente privato non viene mai copiato. Aggiungete proprietari, criteri di reperibilità e note nella pagina dell'episodio. |

Entrambe accettano fino a 100 incidenti selezionati. Il risultato dice quanti sono stati aggiunti, quanti erano già nell'episodio e quali non sono stati aggiunti e perché, con un link che apre l'episodio.

## Cosa fa l'aggiunta

- **Una sola voce nel feed dell'episodio** nomina ogni incidente aggiunto: i primi 20 per numero e titolo, poi quanti altri. Viene pubblicata una sola volta nel canale Slack o Microsoft Teams dell'episodio, non una volta per incidente, e, per un episodio creato con quegli incidenti, segue lì il messaggio di creazione dell'episodio. Un incidente privato viene indicato solo con il suo numero.
- **Il feed di ogni incidente** dice a quale episodio è stato aggiunto.
- **La gravità dell'episodio** sale a quella dell'incidente più grave aggiunto a un episodio esistente, e non scende mai. Un nuovo episodio parte con la gravità che scegliete.
- **Un episodio risolto resta risolto.** Aggiungervi incidenti non lo riapre, e l'aggiunta non cambia mai lo stato di un incidente.
- **I proprietari dell'episodio vengono avvisati** che sono stati aggiunti incidenti, come quando ne viene aggiunto uno solo. Quando l'episodio viene creato con loro, la sua notifica di creazione li comprende.

## Togliere un incidente

In **Incidenti dei membri**, **Rimuovi** su una riga, o sulle righe selezionate da **Azioni di massa**, toglie l'incidente solo da questo episodio. L'incidente in sé non viene eliminato e resta in ogni altro episodio di cui fa parte.

## Un solo episodio per incidente

Un incidente può far parte di più episodi contemporaneamente. Perché ogni incidente faccia parte al massimo di un episodio, attivate **Un incidente può far parte di un solo episodio** in **Incidenti → Impostazioni → Campi e flusso di lavoro → Appartenenza agli episodi**. Per gli avvisi, l'interruttore è **Un avviso può far parte di un solo episodio**, in **Avvisi → Impostazioni → Modelli e campi → Appartenenza agli episodi**. Entrambi sono disattivati finché non li attivate, e solo i Proprietari del progetto e gli Amministratori del progetto possono cambiarli.

Finché è attivo, un incidente che fa parte di un episodio non viene aggiunto a nessun altro:

- **Aggiungi incidenti** elenca solo gli incidenti che non fanno parte di nessun episodio. Una ricerca trova anche gli altri, ma uno che fa parte di un altro episodio non si può spuntare, e lo indica.
- **Aggiungi a un episodio esistente** indica quanti degli incidenti selezionati fanno parte di un altro episodio e aggiunge solo gli altri. Quando fanno già tutti parte di un episodio, la finestra di dialogo indica che non c'è niente da aggiungere.
- **Aggiungi a un nuovo episodio** lascia fuori gli incidenti selezionati che fanno già parte di un episodio e indica quanti sono. Quando lo sono tutti, indica che non c'è niente da aggiungere.
- Le **Regole di raggruppamento** lasciano dove si trova un incidente che fa già parte di un episodio.
- **L'API, i flussi di lavoro e Terraform** seguono la stessa regola: l'aggiunta di un incidente che fa parte di un altro episodio viene rifiutata, con il motivo.

Attivarlo non toglie nessun incidente da un episodio: un incidente che fa già parte di più episodi resta in tutti. Per spostare un incidente, toglietelo con **Rimuovi** nella pagina **Incidenti dei membri** del suo episodio, poi aggiungetelo all'altro episodio.

## Chi può aggiungere

Per aggiungere serve il permesso di aggiungere incidenti a un episodio, che hanno i ruoli Proprietario del progetto, Amministratore del progetto, Membro del progetto, Amministratore degli incidenti e Membro degli incidenti, oltre a un ruolo personalizzato con Create Incident Episode Member. Potete aggiungere solo incidenti che potete vedere: un incidente privato può essere aggiunto solo dai suoi proprietari e dai Proprietari del progetto e Amministratori del progetto. Aggiungi a un nuovo episodio richiede anche il permesso di creare un episodio. Quando non potete usare un'azione, è bloccata e il suo suggerimento nomina il permesso che manca.

## Con l'API

Aggiungete più incidenti a un episodio con una sola richiesta:

```bash
curl -X POST 'https://oneuptime.com/api/incident-episode-member/add-incidents' \
  -H "ApiKey: $ONEUPTIME_API_KEY" \
  -H 'Content-Type: application/json' \
  -d '{
    "incidentEpisodeId": "<episode id>",
    "incidentIds": ["<incident id>", "<incident id>"]
  }'
```

La risposta nomina ogni incidente inviato, una sola volta: aggiunto, già nell'episodio, oppure non aggiunto e perché. Una richiesta con più di 100 ID viene rifiutata.

```json
{
  "added": ["<incident id>"],
  "alreadyInEpisode": ["<incident id>"],
  "notAdded": [
    {
      "id": "<incident id>",
      "reason": "This incident does not exist in this project, or you do not have access to it."
    }
  ]
}
```

In un progetto in cui un incidente può far parte di un solo episodio, un incidente che fa parte di un altro episodio torna in `notAdded`, con `Already in another episode. An incident can be in only one episode in this project.` come motivo.

Per gli avvisi, inviate `alertEpisodeId` e `alertIds` a `/api/alert-episode-member/add-alerts`. Per creare un episodio che contiene degli incidenti, inviate i loro ID con la richiesta che crea l'episodio, `POST /api/incident-episode`, come `{ "data": { "title": "Checkout outage" }, "miscDataProps": { "incidentIdsToAdd": ["<incident id>"] } }`; per un episodio di avvisi, `POST /api/alert-episode` con `alertIdsToAdd`. Se uno di essi non può essere aggiunto, non viene creato alcun episodio.

## Chi guida un episodio di incidenti

La **Panoramica** di un episodio di incidenti indica nell'intestazione il suo **Comandante dell'incidente**, chi ha il ruolo principale del vostro progetto nei **Ruoli episodio** dell'episodio, accanto ai suoi **Proprietari**. Finché nessuno ha quel ruolo e l'episodio è aperto, **Assegna** apre subito sotto un elenco delle persone del vostro progetto. Finché l'episodio è aperto, il nome del comandante passa il ruolo a qualcun altro: puntatelo e sotto compare **Fai clic per riassegnare**, poi fate clic, o premete Invio su di esso, e chi scegliete prende il ruolo in un solo passaggio, sull'episodio e su ogni suo incidente. Un incidente che ha un altro comandante lo mantiene. Passare un ruolo richiede il permesso di modificare i ruoli dell'episodio: i ruoli **Proprietario del progetto**, **Amministratore del progetto**, **Membro del progetto**, **Amministratore degli incidenti** e **Membro degli incidenti**, oppure **Edit Incident Episode Role Member** in un ruolo personalizzato, quando il suo permesso raggiunge questo episodio. Per chiunque altro, e su un episodio risolto, il nome è testo semplice. Gli episodi di avvisi non hanno ruoli.

## Scrivere la causa principale

La pagina **Causa principale** di un episodio è dove scrivete perché è successo, una volta per tutti i suoi incidenti. Accanto alla causa principale traccia le metriche dietro l'episodio: quelle del suo primo incidente, il primo dichiarato, come le traccia la scheda della telemetria della **Panoramica** dell'episodio, attorno all'inizio dell'episodio e con i momenti dell'episodio stesso segnati. Scegliete un altro intervallo, trascinate su un grafico per ingrandirlo, o cambiate e aggiungete metriche lì stesso; l'indirizzo della pagina conserva ciò che avete cambiato, così un link alla pagina apre gli stessi grafici. Quando quell'incidente non ha conservato un'istantanea di un controllo delle metriche (uno dichiarato a mano su un monitor di metriche, per esempio), la pagina traccia le metriche di quel monitor come il monitor le legge ora, e lo dice. Un episodio il cui primo incidente non ha metriche dietro mostra solo la causa principale.
