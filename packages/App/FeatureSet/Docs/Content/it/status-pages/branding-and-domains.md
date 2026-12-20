# Branding e domini della pagina di stato

La vostra pagina di stato è l'unica schermata di OneUptime che guardano i vostri clienti, quindi dovrebbe somigliarvi e stare sul vostro dominio, come `status.yourcompany.com`. Questa pagina percorre la pagina **Branding** scheda per scheda, poi porta la pagina di stato sul vostro dominio: aggiungete il dominio, aggiungete i suoi record DNS e il certificato SSL gratuito arriva da solo.

> [!TIP]
> Prima volta qui? Inizia dalla guida: [Pubblicare una pagina di stato](/docs/guides/status-page).

:::cards
- [La pagina Branding](#la-pagina-branding): Logo, tema, titolo, favicon, link, footer, colori e lingue.
- [HTML, CSS e JavaScript personalizzati](#html-css-e-javascript-personalizzati): Tutto ciò che le impostazioni integrate non coprono.
- [Domini personalizzati](#domini-personalizzati): Il vostro nome host, con un certificato gratuito.
- [La colonna Stato](#leggere-la-colonna-stato-del-dominio): A che punto è ogni dominio sulla strada verso HTTPS.
:::

## Dove si trova ogni impostazione di branding

Aprite una pagina di stato: la sezione **Branding** del suo menu laterale ha tre voci:

| Pagina | Cosa impostate lì |
| ---- | ------------------ |
| **Branding** | Logo e immagine di copertina, il tema (chiaro, scuro o come è impostato il dispositivo di ogni visitatore), link dell'intestazione, testo introduttivo, riga del copyright e link del footer. Chiusi in **Altre impostazioni**: il titolo della pagina e la descrizione per i motori di ricerca, la favicon, i colori del grafico della cronologia, le lingue e l'indicizzazione nei motori di ricerca. |
| **Domini personalizzati** | Il vostro dominio, il suo record DNS e il suo certificato SSL gratuito. |
| **HTML, CSS e JavaScript** | HTML dell'intestazione, HTML del footer, CSS personalizzato, JavaScript personalizzato. |

Tre cose che sembrano branding si trovano invece in **Pagine di stato → la vostra pagina → Avanzato → Impostazioni** (`{id}/settings`), perché decidono cosa mostra la pagina e non il suo aspetto: la percentuale di uptime complessiva, quali stati dei monitor contano contro l'uptime e la riga «Powered by OneUptime». Le prime due sono righe della scheda **Cosa mostra la tua pagina di stato** di quella schermata, e la riga ha una scheda tutta sua, subito sotto, chiusa in **Altre impostazioni**.

Il branding era un tempo diviso tra schermate separate **Branding essenziale**, **Intestazione**, **Footer**, **Pagina panoramica** e **Lingue**. I loro vecchi indirizzi (`{id}/header-style`, `{id}/footer-style`, `{id}/overview-page-branding` e `{id}/languages`) ora aprono la pagina **Branding**, quindi i vecchi segnalibri e link continuano a funzionare.

## La pagina Branding

**Pagine di stato → la vostra pagina → Branding → Branding** (`{id}/branding`). Ogni scheda si salva per conto proprio. Dopo il logo e il tema, le schede seguono la vostra pagina di stato dall'alto in basso: i link dell'intestazione, il testo introduttivo in cima alla panoramica, poi il footer. Quello che pochi cambiano è chiuso in **Altre impostazioni**, in fondo: il titolo e la descrizione per i motori di ricerca, la favicon, i colori del grafico della cronologia, le lingue e l'indicizzazione nei motori di ricerca.

### Logo e immagine di copertina

La prima scheda, **Logo e immagine di copertina**, ha un pulsante **Modifica immagini** che apre due passaggi:

| Passaggio | Campi |
| ---- | ------ |
| **Logo** | Il caricamento del logo (segnaposto `Upload logo`), **Logo per il tema scuro** (segnaposto `Upload logo for the dark theme`), un logo facoltativo pensato per uno sfondo scuro, e **Testo alternativo del logo** (segnaposto `Logo of My Company`). Lasciate vuoto il testo alternativo e verrà usato il titolo della pagina di stato. |
| **Immagine di copertina** | **Copertina**, un caricamento (segnaposto `Upload cover image`) per l'ampio banner dietro l'intestazione, e **Testo alternativo dell'immagine di copertina**. Lasciate vuoto il testo alternativo se la copertina è puramente decorativa. |

Il logo, il logo per il tema scuro, l'immagine di copertina e la favicon sono file caricati nel progetto stesso della pagina di stato, e questo viene verificato a ogni salvataggio, dalla dashboard, dall'API, da Terraform o da un flusso di lavoro. Un file caricato in un altro progetto viene rifiutato con le stesse parole di un file che non esiste più: "The logo's file could not be found. Upload the logo again.", "The dark theme logo's file could not be found. Upload the dark theme logo again.", "The cover image's file could not be found. Upload the cover image again." oppure "The favicon's file could not be found. Upload the favicon again." Caricare di nuovo l'immagine dalla pagina risolve il problema.

La vostra pagina di stato mostra solo immagini del proprio progetto; un'immagine che non può mostrare viene omessa, come se la pagina non ne avesse. La dashboard, l'API e Terraform leggono le immagini della pagina allo stesso modo: un'immagine di un altro progetto torna come nessuna immagine. Le email che la pagina invia (agli iscritti, e agli utenti privati riguardo al loro accesso) mostrano il suo logo allo stesso modo: un logo che la pagina non può mostrare viene omesso anche da esse, invece di comparire come immagine rotta.

Queste email portano il logo al loro interno, quindi si vede anche dove un client di posta non carica immagini da internet o non riesce a raggiungere OneUptime: un logo PNG, JPEG, GIF, WebP o SVG entra come un'immagine delle dimensioni dell'intestazione dell'email. Un logo SVG le cui parole sono testo, e non forme, viene invece mostrato dal suo indirizzo, perché il server non ha alcun font con cui disegnare le parole: convertite il testo in tracciati nel vostro strumento di progettazione, oppure caricate un PNG.

### Tema

La scheda **Tema**, subito sotto il logo, decide come appare la pagina ai suoi visitatori. Scegliete una delle sue tre opzioni e viene salvata subito; non c'è un pulsante **Modifica**.

| Opzione | Cosa vedono i visitatori |
| ------ | ----------------- |
| **Chiaro** | La pagina chiara, comunque sia impostato il loro dispositivo. Le pagine di stato create prima che l'impostazione esistesse sono su **Chiaro**, quindi hanno l'aspetto di sempre. |
| **Scuro** | La pagina scura, comunque sia impostato il loro dispositivo. |
| **Come il dispositivo di ogni visitatore** | Chiara o scura, come è impostato il loro dispositivo, e cambia con esso mentre la pagina è aperta. Un pulsante con il sole o la luna nel footer della pagina permette al visitatore di cambiarla, e il suo browser ricorda la scelta. |

Sulla pagina scura il logo poggia su uno sfondo chiaro, così anche un logo pensato per una pagina bianca resta ben visibile. Una pagina con un **Logo per il tema scuro** mostra quello al suo posto sulla pagina scura, così com'è, senza sfondo, nell'intestazione e nelle sue pagine di accesso. Le email che la pagina invia mostrano sempre il logo.

All'indirizzo della pagina su OneUptime, `/status-page/:id`, anche una pagina su **Chiaro** o **Scuro** ha il pulsante con il sole o la luna nel piè di pagina, così potete vederla nell'altro tema, con il suo **Logo per il tema scuro**, prima di sceglierne uno. Una scelta fatta lì dura finché la pagina non viene ricaricata e non viene ricordata, quindi la pagina si apre sempre nel proprio tema, per voi e per chiunque apra quell'indirizzo. Sui domini personalizzati della pagina, una pagina su **Chiaro** o **Scuro** non ha il pulsante.

Una pagina di stato creata da ora in poi parte con **Come il dispositivo di ogni visitatore**. Tramite l'API e Terraform il campo è `theme`, con uno dei valori `Light`, `Dark` o `System` (**Come il dispositivo di ogni visitatore**), scritti esattamente così; qualsiasi altro valore viene rifiutato. Una configurazione Terraform che non imposta alcun `theme` riceve `Light`, quindi una configurazione scritta prima dell'impostazione non pianifica mai una modifica a una pagina che gestisce.

Il tema è nell'HTML della pagina, quindi la pagina viene disegnata con esso fin dall'inizio: una pagina scura non lampeggia di bianco durante il caricamento, e il browser adegua le sue barre di scorrimento, i campi dei moduli e, sui telefoni, la barra degli indirizzi. Ogni parte della pagina lo segue, compresa la pagina di accesso di una pagina di stato privata. Le barre di uptime mantengono i colori che avete scelto. Sulla pagina scura, il testo in un colore di stato prende una tonalità più chiara di quel colore dove il colore stesso sarebbe difficile da leggere, e una barra troppo scura per essere vista riceve un bordo più chiaro.

Il vostro CSS e il vostro HTML personalizzati si applicano in entrambi i temi; [HTML, CSS e JavaScript personalizzati](#html-css-e-javascript-personalizzati) spiega come dare stile a quello scuro.

### Link dell'intestazione

La tabella **Link intestazione** contiene i link nell'intestazione della pagina di stato, come il vostro sito, la vostra documentazione o un portale di supporto. Ogni link ha un **Titolo** e un **Collegamento** (un URL, segnaposto `https://link.com`), e li riordinate trascinandoli. Senza link, la tabella dice a cosa servono, con **Aggiungi: Link intestazione** sotto.

To add a tab in the page itself, enter a **Title**, leave **Link** empty, and open **More fields** to enter a **Navigation Path**: `/incidents`, `/announcements`, or `/scheduled-events`. An incident path can select a category, such as `/incidents?category=security` (or `category=uncategorized`). A tab appears only while its destination is published.

The built-in tabs keep working, and selecting the built-in Incidents tab clears the category filter. External links still open in a new tab.

You can add up to three custom tabs and external links in total. Drag them to set their order, or turn on **Hidden** under **More fields** to keep a row without showing it to visitors. Check the live preview after saving.

### Testo introduttivo

Il **Testo introduttivo** è la prima cosa che i visitatori leggono nella panoramica della pagina di stato, sopra gli annunci, lo stato generale e le vostre risorse. **Modifica testo introduttivo** apre un campo Markdown. Prima si chiamava **Descrizione della pagina panoramica**. Usatelo per una frase di contesto: cosa copre questa pagina e a chi rivolgersi per il supporto. Un'immagine che ci mettete viene mostrata a ogni visitatore della pagina.

### Tre descrizioni, tre lettori

Una pagina di stato ha tre descrizioni, ciascuna chiamata secondo chi la legge:

| Campo | Dove si imposta | Chi lo legge |
| --- | --- | --- |
| **Descrizione interna** | La scheda **Dettagli della pagina di stato** nella **Panoramica** della pagina | Solo il vostro team. I visitatori non la vedono mai. |
| **Descrizione per i motori di ricerca** | **Titolo e descrizione per i motori di ricerca**, in **Altre impostazioni** su **Branding** | Motori di ricerca e anteprime dei link. |
| **Testo introduttivo** | **Testo introduttivo** su **Branding** | I visitatori, in cima alla pagina di stato. |

Per cambiare ciò che i visitatori leggono sulla pagina, modificate il **Testo introduttivo**.

### Footer

- **Informazioni sul copyright**: **Modifica copyright** apre un campo, **Informazioni sul copyright**, con il segnaposto `Acme, Inc.`.
- **Link del footer**: la stessa coppia **Titolo** e **Collegamento** dei link dell'intestazione, ordinati trascinandoli e aggiunti con **Aggiungi: Link del footer**.

I link dell'intestazione servono alla navigazione; quelli del footer alle clausole, come note legali, privacy e termini.

### Altre impostazioni

L'ultima sezione della pagina è chiusa in **Altre impostazioni**, perché pochi cambiano ciò che contiene. Chiusa, la sua intestazione nomina le sue prime quattro sezioni (**Titolo e descrizione per i motori di ricerca**, **Favicon**, **Colore predefinito della barra** e **Regole per il colore delle barre**), poi quante altre ce ne sono (**Lingue** e **Indicizzazione nei motori di ricerca**), e mostra ciascuna di quelle che differiscono da come parte una nuova pagina di stato: un titolo della pagina o una descrizione per i motori di ricerca, una favicon, un colore predefinito della barra diverso dal verde con cui parte ogni pagina, regole di colore delle barre diverse da quelle consigliate, una lingua predefinita diversa dall'inglese, un elenco di lingue più corto o l'indicizzazione disattivata. Fateci clic per aprirla: è un'unica scheda, con le sue sezioni una sotto l'altra, ciascuna con il proprio titolo, separate da divisori.

**Titolo e descrizione per i motori di ricerca, e favicon.** Si impostano una volta, se mai, e nessuno dei due è ciò che i visitatori leggono sulla pagina, che è il **Testo introduttivo**.

- **Titolo e descrizione per i motori di ricerca**: il nome della pagina nella scheda del browser e nelle email agli iscritti, e la descrizione che mostrano i motori di ricerca. **Modifica** apre **Titolo della pagina** (segnaposto `e.g., Acme Status`) e **Descrizione per i motori di ricerca**. Motori di ricerca e anteprime dei link li mostrano, quindi scriveteli per un cliente, non per il vostro team.
- **Favicon**: **Modifica favicon** apre il caricamento **Favicon**: la piccola icona nella scheda del browser.

**Colori del grafico della cronologia.** Oltre al **Tema**, sono le uniche impostazioni di colore integrate di una pagina di stato. Ogni barra della cronologia uptime è un giorno.

- **Colore predefinito della barra**: **Modifica colore predefinito della barra** apre il selettore **Colore predefinito della barra**. È il colore di un giorno a cui non corrisponde alcuna regola per il colore delle barre. Ogni nuova pagina di stato parte con il verde.
- **Regole per il colore delle barre**: una tabella ordinata di regole che ordinate trascinandole. Ogni regola ha **Quando la % di uptime è maggiore o uguale a** e **Quindi, usa questo colore della barra**; le colonne della tabella dicono `When Uptime Percent >=` e `Then, Bar Color is`. Le regole vengono controllate dall'alto, e la prima raggiunta dall'uptime di un giorno ne stabilisce il colore, quindi tenete le percentuali più alte sopra quelle più basse: una regola sotto un'altra con percentuale uguale o inferiore non colora mai un giorno. Il colore di una nuova regola è già scelto, uno che le altre regole non usano ancora; scegliete invece quello che volete.
- **Anteprima dei colori delle barre**: ogni colore che un giorno può assumere, come lo vede la maggior parte delle persone (**Visione dei colori completa**) e come lo vedono le persone con daltonismo rosso-verde (**Deuteranopia (rosso-verde)**, **Protanopia (rosso-verde)**). Avvisa quando due colori sembrano uguali a loro e quando una regola non colora mai un giorno.

Un giorno di cui la pagina non ha dati viene sempre disegnato grigio con righe diagonali, qualunque cosa dicano le regole. Senza regole, un giorno prende il colore dello stato del monitor più grave che ha avuto, per quanto breve: due minuti in Offline colorano l'intero giorno del colore di Offline. Per questo una pagina di stato creata nella dashboard parte con le regole consigliate, che colorano un giorno in base a quanto è durata l'interruzione:

| Quando la % di uptime è almeno | Colore della barra | In un giorno intero |
| ------------------------- | --------- | ------------- |
| 100 | `#22c55e` verde | Nessuna interruzione |
| 99 | `#fde047` giallo pallido | Fino a 14 minuti 24 secondi di interruzione |
| 95 | `#c2410c` arancione scuro | Fino a 72 minuti di interruzione |
| 0 | `#7f1d1d` rosso molto scuro | Più di 72 minuti di interruzione |

L'uptime di un giorno si misura sulla parte del giorno che ha dati, contando gli stati scelti in **Conta come inattività**. I colori consigliati differiscono per luminosità oltre che per tonalità, così le persone con daltonismo rosso-verde, circa un uomo su dodici, riescono a distinguerli; il verde di Operational e il rosso di Offline con cui partono gli stati dei monitor sembrano loro quasi uguali. Una pagina creata prima di queste regole, o tramite l'API o Terraform, non ha regole finché non ne aggiungete: una tabella **Regole per il colore delle barre** vuota e **Anteprima dei colori delle barre** offrono entrambe **Usa le regole consigliate**. Tramite l'API, inviate `"miscDataProps": {"addRecommendedBarColorRules": true}` con la richiesta che crea la pagina di stato.

Quanti giorni copre il grafico non si imposta qui. È **Cronologia uptime** nella scheda **Cosa mostra la tua pagina di stato** in **Avanzato → Impostazioni**, da 1 a 90 giorni. Quali stati dei monitor contano come inattività è **Conta come inattività**, nella stessa riga di quella scheda.

**Lingue.** La sezione **Lingue** imposta il selettore della lingua che i visitatori trovano nel footer della pagina. **Modifica lingue** apre due campi:

| Campo | Cosa fa |
| ----- | ------------ |
| **Lingua predefinita** | La lingua che vedono i visitatori alla prima visita, scelta da un elenco che nomina ogni lingua nella sua grafia e in inglese (`Deutsch (German)`). È l'inglese per impostazione predefinita, e i visitatori possono sempre cambiarla dal footer. Anche gli iscritti ricevono i messaggi in questa lingua, a meno che non leggessero la pagina in un'altra lingua quando si sono iscritti. |
| **Lingue abilitate** | Una selezione multipla, segnaposto `All languages`. Lasciatela vuota e vengono offerte tutte le lingue supportate; sceglietene alcune e il footer elenca solo quelle. |

OneUptime include diciotto lingue: inglese, tedesco, francese, spagnolo, italiano, portoghese, olandese, danese, norvegese, svedese, russo, giapponese, coreano, cinese (semplificato), cinese (tradizionale), hindi, persiano e arabo. Il persiano e l'arabo si leggono da destra a sinistra, quindi una pagina mostrata in una di queste lingue è disposta a partire da destra, fin dall'apertura se quella lingua è la sua lingua predefinita. Le sue barre di uptime partono comunque da sinistra con il giorno più vecchio.

**Indicizzazione nei motori di ricerca.** Un interruttore, **Consenti ai motori di ricerca di indicizzare questa pagina di stato**, decide se Google, Bing e gli altri motori di ricerca possono elencare la pagina. È attivo per impostazione predefinita. Non c'è un pulsante **Modifica**: l'interruttore si salva nel momento in cui lo spostate. Disattivatelo e la pagina viene servita con `noindex, nofollow` (un meta tag robots e un'intestazione `X-Robots-Tag`); chiunque abbia il link può comunque aprirla. I motori di ricerca possono metterci qualche settimana a togliere una pagina già indicizzata. L'interruttore vale solo per la pagina sui suoi domini personalizzati. Il suo URL di anteprima viene sempre servito con `noindex, nofollow`, quindi una pagina di stato compare nei risultati di ricerca solo quando ha un dominio personalizzato.

> [!TIP]
> Disattivate **Consenti ai motori di ricerca di indicizzare questa pagina di stato** finché una pagina è solo interna o ancora in fase di configurazione, così una pagina a metà non inizia a posizionarsi per il nome del vostro marchio.

## Percentuale di uptime e stati di inattività

Entrambi si trovano nella riga **Cronologia uptime** della scheda **Cosa mostra la tua pagina di stato**, in **Pagine di stato → la vostra pagina → Avanzato → Impostazioni** (`{id}/settings`). Non c'è un pulsante **Modifica**: ciascuno si salva nel momento in cui lo cambiate.

- **Mostra percentuale di uptime complessiva**: un interruttore, disattivo per impostazione predefinita. Finché è attivo, **Precisione** accanto sceglie quanti decimali mostra la percentuale: `99%`, `99.9%`, `99.99%` (il predefinito) o `99.999%`. Su OneUptime Cloud, attivare la percentuale richiede il piano **Scale**; la sua precisione si può cambiare con ogni piano.
- **Conta come inattività**: gli stati dei monitor, come chip colorati, il cui tempo conta contro l'uptime su questa pagina. Qui decidete, per esempio, se uno stato degradato conta contro l'uptime. Almeno uno stato resta sempre selezionato.

Un tempo erano due schede a sé, **Percentuale di uptime complessiva** e **Stati del monitor per i tempi di inattività**, ciascuna dietro un pulsante **Modifica**. Vedete [Panoramica delle pagine di stato](/docs/status-pages/index#scegliere-che-cosa-compare-sulla-pagina) per il resto della scheda.

## HTML, CSS e JavaScript personalizzati

**Pagine di stato → la vostra pagina → Branding → HTML, CSS e JavaScript** (`{id}/custom-code`) ha quattro schede, ciascuna modificata per conto proprio e salvata in una colonna della pagina di stato:

| Scheda | Colonna | Cosa contiene |
| ---- | ------ | ------------- |
| **HTML intestazione** | `headerHTML` | HTML mostrato al posto dell'intestazione della pagina, con il logo e i link dell'intestazione (segnaposto `Insert Custom HTML here.`). |
| **HTML del footer** | `footerHTML` | HTML mostrato al posto del footer della pagina, con i suoi link e i selettori di lingua e tema. |
| **CSS personalizzato** | `customCSS` | Stili per tutta la pagina (segnaposto `Insert Custom CSS here.`). |
| **JavaScript personalizzato** | `customJavaScript` | Uno script che la pagina esegue (segnaposto `Insert Custom JavaScript here.`). |

> [!IMPORTANT]
> HTML, CSS e JavaScript personalizzati vengono serviti solo su un dominio personalizzato verificato. Sono disattivati sull'indirizzo predefinito `/status-page/:id`, perché quell'indirizzo condivide l'origine con accesso effettuato di OneUptime.

Su OneUptime Cloud, aggiungerne o modificarne uno richiede il piano **Growth**. Svuotarli funziona con ogni piano, quindi il codice personalizzato aggiunto durante una prova si può sempre rimuovere.

**Non c'è un selettore del colore del marchio.** Oltre al **Tema**, che rende la pagina chiara o scura, le uniche impostazioni di colore integrate, ovunque, sono **Colore predefinito della barra** e le regole di colore delle barre del grafico della cronologia, in **Altre impostazioni** nella pagina **Branding**. Caratteri, colori di sfondo, colori di accento e ritocchi del layout passano tutti da **CSS personalizzato**. Se stavate cercando un campo «colore del marchio», questa è la risposta: non esiste, e questa casella è il modo per farlo.

**Codice personalizzato nel tema scuro.** Il vostro CSS e il vostro HTML personalizzati si applicano in entrambi i temi. Finché la pagina è scura, il suo elemento `<html>` ha la classe `dark`, quindi una regola CSS che inizia con `html.dark` dà stile solo al tema scuro: `html.dark .my-banner { background: #1e293b; }`. Una regola senza di essa si applica in entrambi, quindi un colore di sfondo o del testo impostato per la pagina chiara resta anche su quella scura: controllate il vostro CSS personalizzato in entrambi i temi. Se la pagina ha CSS personalizzato o HTML personalizzato nell'intestazione o nel footer, la scheda **Tema** lo dice sotto le sue opzioni.

> [!WARNING]
> Il JavaScript personalizzato viene eseguito nei browser dei vostri visitatori, su una pagina che si apre proprio quando si pensa che qualcosa sia rotto. Mantenetelo piccolo, ospitate voi stessi ciò che carica quando potete, e provatelo prima di farci affidamento.

## Domini personalizzati

Per impostazione predefinita, una pagina di stato è raggiungibile all'URL di anteprima mostrato nella sua schermata **Panoramica**. Per portarla sul vostro nome host, andate in **Pagine di stato → la vostra pagina → Branding → Domini personalizzati** (`{id}/domains`).

La scheda **Domini personalizzati** dice cosa fare: fate puntare il record CNAME di ogni dominio al record CNAME delle pagine di stato della vostra installazione, e OneUptime emette il certificato SSL del dominio e lo rinnova per voi. Quando non c'è nulla di configurato, la tabella dice **Ancora nessun dominio personalizzato**, con **Aggiungi dominio personalizzato** sotto. La tabella ha due colonne, **Dominio** e **Stato**, e filtri per **Dominio**, **CNAME valido** e **SSL provisionato**.

Portare la pagina sul vostro dominio richiede tre passaggi, tutti su questa pagina, e solo i primi due spettano a voi:

1. **Aggiungere il dominio**: digitate l'indirizzo che le persone apriranno, come `status.yourcompany.com`.
2. **Aggiungere i suoi record DNS** presso il vostro provider DNS. La finestra di dialogo **Configurazione DNS** li mostra: un record CNAME per l'indirizzo e, la prima volta che il progetto usa un dominio, un record TXT che dimostra che il dominio appartiene al progetto.
3. **Il certificato SSL gratuito viene emesso automaticamente** non appena i record vengono trovati. Non c'è nessun pulsante da premere.

```mermaid title="Da un nuovo dominio personalizzato a HTTPS"
flowchart TB
    A["Digitare l'indirizzo"] --> B["Configurazione DNS mostra i record"]
    B --> C["Aggiungerli presso il provider DNS"]
    C --> D{"Record trovati?"}
    D -->|"Non ancora"| E["Verifica ora dice cosa ha trovato"]
    E --> D
    D -->|"Sì"| F["Dominio verificato"]
    F --> G["Certificato gratuito ordinato a Let's Encrypt"]
    G --> H["Servito in HTTPS, di solito entro 15 minuti"]
```

### Prima di iniziare

- **La vostra installazione ha bisogno di un record CNAME per le pagine di stato.** OneUptime Cloud ne ha uno. In un'installazione self-hosted, impostatelo su un nome host che punta al vostro server OneUptime (un record A), e assicuratevi che il server risponda sulle porte 80 e 443: è lì che i visitatori e Let's Encrypt raggiungono ogni dominio personalizzato. Senza di esso, la scheda e la finestra di dialogo **Configurazione DNS** dicono «Custom Domains not enabled for this OneUptime installation» invece di mostrare un record.
- **Un server self-hosted viene controllato per primo.** **Aggiungi dominio personalizzato** e **Configurazione DNS** dicono cosa manca ancora al server prima che qualsiasi dominio personalizzato possa funzionare, sotto «This server is not ready for custom domains yet»: se l'impostazione del record CNAME è definita, se il suo nome host si risolve, se raggiunge questa installazione di OneUptime sulla porta 80 e accetta connessioni sulla porta 443, e se il server emette certificati gratuiti. Ogni riga dice cosa cambiare e dove. I controlli partono dal server stesso, quindi le persone fuori dalla vostra rete devono raggiungere il nome host sulle stesse porte.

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

### Aggiungere il dominio

:::steps
#### Aprire Aggiungi dominio personalizzato

In **Domini personalizzati**, fate clic su **Aggiungi dominio personalizzato**. La finestra di dialogo chiede una sola cosa.

#### Digitare l'indirizzo

In **Dominio** (segnaposto `status.example.com`), digitate l'indirizzo completo che le persone apriranno, come `status.yourcompany.com`. Funziona anche un link incollato: viene tenuto solo il suo nome host. Per usare la radice di un dominio, digitate il dominio stesso.

#### Tenere il certificato gratuito o caricare il vostro

**Altri campi** è chiuso, e la sua intestazione dice quale certificato userà il dominio: «Emettiamo un certificato SSL gratuito per questo dominio e lo rinnoviamo automaticamente.» Apritelo solo per usare un certificato vostro: attivate **Carica certificato personalizzato**, poi incollate il **Certificato** e la **Chiave privata del certificato** in formato PEM. Entrambi diventano allora obbligatori. La chiave viene salvata cifrata e non viene più mostrata. Un certificato e una chiave che non vanno insieme vengono rifiutati, con il motivo sotto il campo sbagliato. Lo stesso vale per un certificato scaduto o non ancora valido, e per uno i cui nomi non coprono il dominio: un certificato wildcard copre i nomi di un livello sotto il proprio.

#### Continuare

Fate clic su **Continua**. Se il progetto ha verificato il dominio su cui si trova l'indirizzo, il dominio viene aggiunto e si apre la sua **Configurazione DNS**, con il record CNAME da aggiungere. Altrimenti, OneUptime aggiunge quel dominio a **Impostazioni del progetto → Avanzato → Domini**, e la **Configurazione DNS** si apre con entrambi i record, così verificate il dominio lì stesso, senza lasciare la pagina.
:::

Il nome completo di un dominio viene fissato quando lo aggiungete, quindi **Modifica** cambia solo il suo certificato. Su un dominio che serve il vostro certificato, **Chiave privata del certificato** è vuota nella finestra **Modifica**: lasciatela vuota per mantenere la chiave salvata, che è tutto ciò che serve a un certificato rinnovato con la stessa chiave, oppure incollate una nuova chiave. Su un dominio con il certificato gratuito, attivare **Carica certificato personalizzato** chiede la chiave. Per usare un altro indirizzo, aggiungete quello ed eliminate quello vecchio. Un nome che una dashboard o un modulo usa già, in qualsiasi progetto, viene rifiutato: un dominio mostra una sola pagina di stato, una sola dashboard o un solo modulo.

Aggiungere un dominio al progetto richiede il permesso di creare domini di progetto (**Create Domain**, oppure Proprietario del progetto o Amministratore del progetto), e verificarlo richiede **Edit Domain**. Senza questi permessi, la finestra di dialogo dice chi può farlo.

### Configurazione DNS e verifica

La finestra di dialogo **Configurazione DNS** mostra ogni record ancora necessario presso il vostro provider DNS, un campo per riga, ciascuno con un pulsante per copiarlo:

| Record | **Tipo** | **Nome** | **Valore** |
| ------ | -------- | -------- | --------- |
| Dimostra che il dominio appartiene al progetto, finché non è verificato | `TXT` | Il dominio, per esempio `yourcompany.com` | Il suo testo di verifica, `oneuptime-verification-…` |
| Fa puntare l'indirizzo a OneUptime | `CNAME` | L'indirizzo completo, per esempio `status.yourcompany.com` | Il record CNAME delle pagine di stato della vostra installazione |

Il record TXT si aggiunge una volta per dominio: ogni indirizzo successivo su quel dominio ha bisogno solo del suo record CNAME. Per un indirizzo sotto il dominio i due stanno su nomi diversi, perché un nome con un record CNAME non può avere nessun altro record; per la radice del dominio, il record ALIAS o di appiattimento del CNAME sta accanto al record TXT.

> [!NOTE]
> Per un dominio radice, senza sottodominio, la finestra di dialogo aggiunge una nota: molti provider DNS non consentono lì un record CNAME. Usate invece il record ALIAS, ANAME o di appiattimento del CNAME del vostro provider, con lo stesso valore.

Fate clic su **Verifica ora** per cercare subito i record. Controlla prima il record TXT e, non appena lo trova, aggiunge il dominio alla pagina di stato e controlla il suo record CNAME. Ogni record mostra poi il proprio stato, **Trovato**, **Valore errato**, **Non ancora trovato** o **Impossibile verificare**, e sotto cosa ha cercato OneUptime e cosa ha ottenuto, con cosa cambiare:

- «Abbiamo cercato il record CNAME di status.yourcompany.com e non abbiamo ottenuto nulla.» Il record non c'è ancora, o non è ancora visibile: un nuovo record può metterci un po' a comparire.
- «Abbiamo cercato il record CNAME di status.yourcompany.com e abbiamo ottenuto other.example.net, ma ci aspettavamo oneuptime.yourcompany.com.» Il record punta altrove: cambiatene il valore.
- «Abbiamo cercato il record CNAME di status.yourcompany.com e non abbiamo ottenuto nulla, ma il nome risponde con l'indirizzo 203.0.113.10.» Il nome ha un record A, oppure il suo provider DNS lo fa passare da un proxy o lo appiattisce (la nuvola arancione di Cloudflare lo fa), il che nasconde il record CNAME a tutti: sostituite il record A, o impostate il nome su DNS only.

OneUptime segue l'intera catena di CNAME, quindi conta anche un record che punta a un vostro nome, che a sua volta punta al record della vostra installazione. Lo stesso vale per un nome le cui richieste raggiungono OneUptime, anche quando il suo provider DNS nasconde il record CNAME.

Una volta trovato il record CNAME, la finestra di dialogo dice «Il tuo record CNAME è verificato.» e cosa succede poi al certificato. Il certificato gratuito viene ordinato in quel momento. Se le richieste all'indirizzo continuano a non raggiungere OneUptime, per esempio perché un proxy davanti a un server self-hosted non inoltra l'indirizzo, la finestra di dialogo lo dice: il certificato non può essere emesso finché non lo raggiungono.

OneUptime controlla il record CNAME di ogni dominio non verificato e verifica il vostro non appena è attivo, che torniate o no: ogni 15 minuti per la prima ora dopo l'aggiunta del dominio, ogni ora per il primo giorno, ogni giorno per i primi 30 giorni e poi ogni settimana. Se modificate il dominio, o se **Verifica ora** non trova alcun record, si ricomincia da capo. Finché un dominio non è verificato e il suo certificato non è pronto, la sua riga ha un'azione **Configurazione DNS** che apre la stessa finestra di dialogo. Su un dominio verificato il cui ordine di certificato continua a fallire, o il cui certificato è scaduto, **Verifica ora** lì ordina di nuovo e mostra perché l'ultimo ordine è fallito. Ordina al massimo una volta per dominio ogni 15 minuti; nel frattempo, OneUptime continua a riprovare da solo.

### Certificati SSL

Ogni dominio personalizzato riceve un certificato gratuito da Let's Encrypt, emesso e rinnovato automaticamente. Non c'è nulla da cliccare:

- **Verifica ora** ordina il certificato nel momento in cui il record viene trovato. La finestra di dialogo dice poi che il certificato è di solito attivo entro 15 minuti.
- Quando un controllo programmato verifica un dominio, ordina il certificato del dominio nello stesso controllo.
- Il rinnovo è automatico, ben prima della scadenza del certificato. Se il vostro DNS non risponde per un momento mentre un certificato viene rinnovato, il certificato continua a essere servito e viene rinnovato in un tentativo successivo. Un controllo DNS fallito non rimuove mai un certificato ancora valido.

Un nuovo certificato viene servito entro 15 minuti dalla sua emissione, perché è la frequenza con cui i certificati vengono scritti sui server che rispondono per il vostro dominio. La colonna Stato dice _di solito_ entro 15 minuti: quando molti domini sono in attesa insieme, vengono elaborati pochi alla volta.

Ogni certificato di OneUptime viene ordinato da un account Let's Encrypt condiviso, e Let's Encrypt limita quanti nuovi ordini un account può effettuare in poco tempo e quante volte un ordine per lo stesso dominio può fallire. OneUptime mantiene tutti i suoi ordini (nuovi domini, **Verifica ora**, riemissioni e rinnovi) entro quei limiti tutti insieme, e i rinnovi hanno sempre la precedenza, così un'ondata di nuovi domini non ritarda mai i rinnovi che tengono online i domini esistenti.

Se un ordine fallisce, la colonna Stato lo dice, con il motivo nella riga sotto, e anche **Verifica ora** in **Configurazione DNS** lo mostra. OneUptime continua a riprovare da solo, aspettando un po' di più dopo ogni fallimento consecutivo, così un dominio il cui ordine continua a fallire non consuma gli ordini di cui hanno bisogno tutti gli altri domini. Le cause più comuni sono un record CAA sul vostro dominio che non consente `letsencrypt.org` e, in un'installazione self-hosted, un server che Let's Encrypt non riesce a raggiungere sulla porta 80; in un'installazione self-hosted, i log del worker riportano i dettagli. Una volta risolta la causa, fate clic su **Verifica ora** per ordinare di nuovo subito. Effettua al massimo un ordine per dominio ogni 15 minuti; un clic nel frattempo mostra com'è andato l'ultimo ordine.

Se avete caricato un certificato vostro in **Altri campi**, OneUptime serve quello, entro 15 minuti dal salvataggio. Caricate il suo sostituto prima che scada modificando il dominio.

Quando un dominio sta per smettere di aprirsi in HTTPS per una causa che solo il vostro progetto può risolvere, i Proprietari del progetto ricevono un'email che indica il dominio, il motivo, la data in cui smette di funzionare e la sua pagina **Domini personalizzati**, e lo Stato della configurazione del progetto lo dice in cima. Succede con un certificato gratuito che non si rinnova da un giorno quando mancano meno di tre settimane alla scadenza, con un record CNAME che non punta più a OneUptime mentre il certificato è ancora servito, o con un certificato che avete caricato e che scade entro 30 giorni, e di nuovo entro 7. Ciascuna causa viene comunicata una volta, in al massimo un'email al giorno. Un server self-hosted non invia nessuna di queste email con `CUSTOM_DOMAIN_CERTIFICATE_EMAILS=false` (`letsEncrypt.customDomainCertificateEmails: false` nel chart Helm).

Un'installazione self-hosted emette certificati gratuiti quando ha una chiave dell'account Let's Encrypt. Con `PROVISION_SSL=true` (`ssl.provision` nel chart Helm), OneUptime ne crea una e la conserva. Dietro un vostro proxy, `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt` (`letsEncrypt.enabled: true` nel chart Helm) fa lo stesso: i domini personalizzati devono allora raggiungere il server stesso sulle porte 80 e 443. `LETS_ENCRYPT_ACCOUNT_KEY` (`letsEncrypt.accountKey` nel chart Helm) imposta invece una chiave vostra. Senza nessuno di questi, non emette certificati gratuiti. Lì un dominio è attivo non appena il suo record CNAME è verificato, e la sua colonna Stato lo dice: servite il suo HTTPS dal vostro proxy o load balancer, oppure caricate un certificato in **Altri campi**.

### Riemettere un certificato

Il rinnovo automatico copre il caso normale, ma a volte volete subito un certificato nuovo: una chiave privata che preferite non tenere, un certificato che non piace al vostro scanner, o un dominio che è cambiato a monte. Non appena per un dominio è stato ordinato un certificato gratuito, la sua riga mostra un'azione **Reissue SSL**.

La sua finestra di dialogo, **Reissue SSL Certificate for this Status Page**, chiede a Let's Encrypt un nuovo certificato per il dominio e sostituisce con esso quello servito. La vostra pagina di stato resta online con il certificato esistente nel frattempo, e il nuovo certificato viene servito entro 15 minuti. Fate clic su **Reissue SSL Certificate** per ordinarlo.

> [!NOTE]
> Un dominio si può riemettere solo una volta ogni 24 ore. Let's Encrypt limita quante volte lo stesso dominio può essere emesso, e ogni certificato di OneUptime viene ordinato da un account condiviso, compresi i rinnovi automatici che tengono online le pagine di tutti gli altri. In quell'intervallo, la finestra di dialogo vi dice quanto manca invece di ordinare. Se in quel momento è in corso l'ordine di un certificato per il dominio, o gli ordini Let's Encrypt dell'installazione sono esauriti per il momento, la finestra di dialogo lo dice, non viene ordinato nulla e il clic non conta come vostra riemissione.

L'azione non compare su un dominio che usa un certificato caricato da voi: non c'è un certificato Let's Encrypt da riemettere, quindi caricatene uno nuovo modificando il dominio. Non compare nemmeno prima che venga ordinato il primo certificato del dominio, cosa che avviene da sola non appena il suo record CNAME è verificato.

Lo stesso pulsante, con lo stesso limite di 24 ore, si trova sui domini personalizzati delle dashboard, in **Dashboard → la vostra dashboard → Link pubblico → Domini personalizzati**, che funzionano come i domini personalizzati delle pagine di stato: vedete [Condivisione e dashboard pubbliche](/docs/dashboards/sharing#domini-personalizzati).

### Leggere la colonna Stato del dominio

La colonna **Stato** dice a che punto è ogni dominio sulla strada verso HTTPS, in uno di dieci stati. Quando un ordine è fallito, il motivo è nella riga sotto.

| Cosa dice la colonna Stato | Cosa significa |
| --------------------------- | ------------- |
| In attesa del DNS: aggiungi il record CNAME. | Il record CNAME non è ancora stato trovato. Aprite **Configurazione DNS** per vedere il record, aggiungetelo presso il vostro provider DNS, poi fate clic su **Verifica ora** o attendete il prossimo controllo programmato. |
| Emissione di un certificato gratuito, di solito entro 15 minuti. | Il record è verificato, e il certificato viene ordinato o scritto. Non c'è niente da fare. |
| Non è ancora stato possibile emettere un certificato gratuito. Continuiamo a provare. | Il record è verificato, ma l'ordine del suo certificato è fallito, per il motivo indicato nella riga sotto. Risolvete la causa, poi aprite **Configurazione DNS** e fate clic su **Verifica ora** per ordinare di nuovo subito. |
| Certificato scaduto. Continuiamo a provare a rinnovarlo. | Il certificato del dominio è scaduto perché i suoi rinnovi sono falliti. Aprite **Configurazione DNS** e fate clic su **Verifica ora** per rinnovarlo subito e vedere perché. |
| Certificato emesso, si rinnova automaticamente. | Fatto. Il dominio serve il suo certificato in HTTPS, e OneUptime lo rinnova. |
| Certificato emesso, ma il rinnovo non è riuscito. Continuiamo a provare. | Il dominio serve ancora un certificato valido, ma il suo ultimo rinnovo è fallito, per il motivo indicato nella riga sotto. OneUptime riprova ben prima della scadenza del certificato. |
| Usa il tuo certificato caricato. | Il record è verificato, e il dominio viene servito con il certificato che avete caricato. |
| Il certificato caricato scade a breve. Caricane uno rinnovato. | Il certificato che avete caricato scade entro 30 giorni, nella data indicata nella riga sotto. Modificate il dominio e incollate il suo certificato rinnovato prima di allora. Lo dice anche lo Stato della configurazione del progetto. |
| Il certificato caricato è scaduto. Caricane uno rinnovato. | Il certificato che avete caricato è scaduto nella data indicata nella riga sotto, quindi i browser rifiutano il dominio. Modificate il dominio e incollate il suo certificato rinnovato. |
| Verificato. Usa l'HTTPS del tuo proxy. | Su un'installazione self-hosted senza chiave dell'account Let's Encrypt, il record è verificato e il dominio è attivo. Il suo HTTPS spetta al vostro proxy, a meno che non carichiate un certificato. |

:::details Un dominio resta su «In attesa del DNS» molto dopo l'aggiunta del record
Aprite **Configurazione DNS** e fate clic su **Verifica ora**: sotto il record, dice cosa ha cercato OneUptime e cosa ha ottenuto. Controllate che il nome del record sia il dominio completo, come `status.yourcompany.com`, e che il suo valore corrisponda al record CNAME della vostra installazione. Se dice che il nome risponde con un indirizzo, il nome ha un record A o passa dal proxy del suo provider DNS: sostituite il record A, o impostate il nome su DNS only. Su un dominio radice, usate un record ALIAS, ANAME o CNAME appiattito.
:::

:::details La colonna Stato dice che non è stato possibile emettere un certificato gratuito
La colonna Stato riporta il motivo dato da Let's Encrypt e cosa fare: spesso un record CAA sul vostro dominio che esclude `letsencrypt.org` o, in un'installazione self-hosted, un server che non risponde sulla porta 80. Risolvete la causa, poi fate clic su **Verifica ora** in **Configurazione DNS** per ordinare di nuovo.
:::

### Chi può verificare e riemettere

**Verifica ora**, l'ordine del certificato di un dominio e **Reissue SSL** modificano il dominio, quindi richiedono il permesso di modificarlo: **Edit Status Page Domain**, oppure un ruolo che lo includa (Proprietario del progetto, Amministratore del progetto, Membro del progetto, Amministratore delle pagine di stato o Membro delle pagine di stato).

Chi può solo leggere il dominio, come un Visualizzatore o un Visualizzatore delle pagine di stato, vede comunque la colonna **Stato** e il record da aggiungere in **Configurazione DNS**. Per loro **Verifica ora** e **Reissue SSL** sono bloccati e indicano quale permesso serve. OneUptime continua comunque a controllare ogni dominio e a ordinarne il certificato da solo.

Lo stesso vale per le chiavi API. Una chiave che può solo leggere i domini delle pagine di stato non può chiamare `verify-cname`, `check-dns`, `order-ssl` o `reissue-ssl` su `/status-page-domain`. Datele **Read Status Page Domain** e **Edit Status Page Domain** se le servono. Quando il record non viene trovato, `verify-cname` rifiuta indicando cosa ha cercato e cosa ha ottenuto, con le stesse parole che mostra **Configurazione DNS**; `check-dns` risponde in ogni caso per ogni record che ha cercato.

## Powered by OneUptime

La riga «Powered by OneUptime» non è un'impostazione di branding. Ha una scheda tutta sua, **Powered by OneUptime**, chiusa in **Altre impostazioni** sotto la scheda **Cosa mostra la tua pagina di stato**, in **Pagine di stato → la vostra pagina → Avanzato → Impostazioni** (`{id}/settings`): **Mostra il marchio Powered By OneUptime**, attivo per impostazione predefinita. Disattivatelo per nascondere la riga; si salva subito. Su OneUptime Cloud, nasconderla richiede il piano **Scale**. In self-hosting, nasconderla fa parte della Enterprise Edition: nella Community Edition ogni pagina di stato mostra la riga.

## Passaggi successivi

:::cards
- [Panoramica delle pagine di stato](/docs/status-pages/index): Cosa mostra la pagina e chi può vederla.
- [Risorse e gruppi della pagina di stato](/docs/status-pages/resources-and-groups): Scegliere cosa vedono davvero i visitatori sulla pagina.
- [Iscritti e annunci](/docs/status-pages/subscribers): Le email che portano il vostro logo e rimandano al vostro dominio.
- [API pubblica](/docs/status-pages/public-api): Leggere la pagina come JSON, anche sul vostro dominio.
:::
