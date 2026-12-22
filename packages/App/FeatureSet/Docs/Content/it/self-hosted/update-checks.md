# Controlli di aggiornamento e sicurezza

Una volta al giorno, un'installazione self-hosted di OneUptime chiede a GitHub se è uscita una versione più recente e se un avviso di sicurezza pubblicato da OneUptime riguarda la versione che esegui. Quando un avviso la riguarda, ai tuoi amministratori principali viene chiesto di aggiornare. Questa pagina spiega cosa invia il controllo, cosa vedi e come disattivarlo.

:::cards
- [Cosa invia il controllo](#cosa-invia-il-controllo): Tre domande pubbliche, e nulla sulla tua installazione.
- [Cosa vedi](#cosa-vedi): Il piè di pagina, l'Admin Dashboard e un'email per ogni avviso.
- [Disattivare il controllo](#disattivare-il-controllo): Per una rete senza accesso a internet, o per usare un mirror.
:::

## Cosa invia il controllo

Il worker invia queste richieste all'API di GitHub (`api.github.com`), senza token:

| Richiesta | Cosa chiede |
| --- | --- |
| `GET /repos/OneUptime/oneuptime/releases/latest` | Qual è la release più recente di OneUptime |
| `GET /repos/OneUptime/oneuptime/releases` | Solo mentre è uscita una release più recente, e una volta per ogni ultima release: le release più recenti di quella che esegui, e le modifiche incompatibili che le note di rilascio di ciascuna elencano |
| `GET /repos/OneUptime/oneuptime/security-advisories?state=published` | Quali avvisi di sicurezza ha pubblicato OneUptime, le versioni che ciascuno riguarda e la release che lo corregge |

Non contengono nulla sulla tua installazione: né la versione che esegui, né il suo indirizzo, né nulla sui tuoi utenti, progetti o dati di monitoraggio. GitHub vede l'indirizzo IP pubblico del tuo server, come per qualsiasi richiesta, e l'intestazione `User-Agent`, che nomina OneUptime. È il tuo server a stabilire se un avviso riguarda la tua versione, e nessun browser chiama GitHub.

GitHub elenca le release dalla più recente, 100 per pagina, e il controllo legge l'elenco finché non raggiunge la versione che esegui, al massimo 1.000 release. Anche quali release stanno tra la tua e l'ultima, e cosa elencano le loro note di rilascio, viene calcolato sul tuo server.

Sul canale stabile, `APP_TAG=stable` con Docker Compose o `updateCheck.channel: stable` con Kubernetes, il controllo legge invece ogni volta l'elenco delle release per trovare l'ultima release: la release più recente le cui note dicono che è una release stabile. Vedi [Aggiornamento](/docs/installation/upgrading) per i canali.

Il controllo viene eseguito all'avvio del worker e poi una volta al giorno. Torna a interrogare GitHub al massimo ogni 12 ore, e al massimo una volta all'ora dopo una richiesta non riuscita.

## Cosa vedi

Vengono informati solo gli amministratori principali. Sono loro a poter aggiornare, e dire a chiunque altro che il server esegue una versione con un problema di sicurezza noto indicherebbe un server senza patch.

- Una versione più recente aggiunge **Aggiornamento disponibile** al piè di pagina della Dashboard e dell'Admin Dashboard. Un clic apre la guida all'aggiornamento.
  - Quando le release tra la versione che esegui e quella più recente elencano modifiche incompatibili, il tooltip del badge dice quante sono, e l'etichetta dell'edizione le elenca una per una, dalla release più recente, con il titolo che hanno nelle note di rilascio. Anche le release minori portano modifiche incompatibili, e ogni titolo dice cosa fare.
  - Integrità di OneUptime nell'Admin Dashboard indica la release più recente e quelle modifiche incompatibili. Avvisa finché ce ne sono, finché un avviso di sicurezza riguarda la tua versione, finché non riesce a capire cosa c'è nel mezzo, o una volta che una release più recente è uscita da più di 30 giorni. Altrimenti annota la release, senza avviso.
  - Sul canale stabile, la release più recente è la release stabile più recente. Il tooltip del badge dice che l'installazione segue il canale stabile, e lo dice anche l'etichetta dell'edizione, che ci sia o no una release più recente.
- Un avviso di sicurezza pubblicato che riguarda la versione che esegui aggiunge lì, al suo posto, **Aggiornamento di sicurezza**, in rosso.
- La prima pagina dell'Admin Dashboard elenca allora ogni avviso: la sua gravità, le versioni che riguarda, la release che lo corregge e un link all'avviso su GitHub. Indica anche quando il controllo ha letto gli avvisi l'ultima volta e, se l'ultimo controllo non è riuscito, perché.
- I tuoi amministratori principali e l'E-mail di notifica admin (**Impostazioni** > **E-mail** nell'Admin Dashboard) ricevono un'email per ogni avviso che riguarda la tua versione, e mai una seconda.

Tutto questo scompare non appena esegui una versione che nessun avviso riguarda. Per aggiornare, vedi [Aggiornamento](/docs/installation/upgrading).

## Disattivare il controllo

Su una rete senza accesso a internet, o se il tuo server non deve contattare GitHub, disattiva il controllo. A quel punto non viene mostrato né inviato via email nulla.

:::tabs
@tab Kubernetes
```yaml
updateCheck:
  disabled: true
```
@tab Docker Compose
```bash
DISABLE_UPDATE_CHECK=true
```
Imposta questo valore in `config.env`, poi esegui `npm start`.
:::

Per controllare invece un mirror all'interno della tua rete, punta il controllo verso di esso. Il mirror deve rispondere nei formati di GitHub.

| Valore Helm | Impostazione Docker Compose | Predefinito |
| --- | --- | --- |
| `updateCheck.url` | `LATEST_RELEASE_CHECK_URL` | `https://api.github.com/repos/OneUptime/oneuptime/releases/latest` |
| `updateCheck.securityAdvisoriesUrl` | `SECURITY_ADVISORIES_CHECK_URL` | `https://api.github.com/repos/OneUptime/oneuptime/security-advisories` |

Il controllo legge l'elenco delle release all'indirizzo dell'ultima release senza il suo `/latest`. Un mirror il cui indirizzo non termina in `/releases/latest` non ha un elenco da leggere: allora nulla indica le modifiche incompatibili nel mezzo, e Integrità di OneUptime avvisa di ogni release più recente, perché non può capire quali sono di routine.

Sul canale stabile, il controllo trova la release stabile più recente in quell'elenco: un mirror senza elenco non ha alcuna release stabile da offrire, e l'Admin Dashboard dice che la risposta non è quella di GitHub.

## Quando GitHub non è raggiungibile

Su una rete senza accesso a internet una richiesta non riuscita è prevista, non è un errore. Il worker la registra a livello debug, conserva ciò che ha letto l'ultima volta e riprova più tardi. L'Admin Dashboard indica quando gli avvisi sono stati letti l'ultima volta e perché l'ultimo controllo non è riuscito: il limite di frequenza di GitHub, nessun percorso verso GitHub, un timeout o una risposta che non è di GitHub.

## Passaggi successivi

:::cards
- [Aggiornamento](/docs/installation/upgrading): Aggiorna a una versione più recente, una versione principale alla volta.
- [Architettura](/docs/self-hosted/architecture): Ogni connessione stabilita da un'installazione self-hosted di OneUptime.
- [Dietro una VPN o un firewall](/docs/self-hosted/behind-a-firewall): Cosa raggiunge il tuo server dall'esterno.
:::
