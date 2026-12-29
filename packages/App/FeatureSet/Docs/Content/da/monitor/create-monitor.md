# Opret en monitor

En monitor tjekker noget, du driver, som et websted, en API, en vært eller en Kubernetes-klynge, og giver dig besked, når det holder op med at virke. **Opret monitor** spørger først, hvad der skal overvåges, så hvad der skal tjekkes, og derefter hvor ofte. Alt undtagen typen, navnet og hvad der skal tjekkes, starter med standardværdier, der passer til de fleste monitorer.

For et websted eller API fører en guidet opsætning dig i stedet fra adressen til et testkald: Klik på **Guidet opsætning** på den tomme liste **Monitorer** eller under **Sådan fungerer det**. **Opret monitor** tilbyder den også, så snart du vælger **Websted** eller **API**. Se [Få besked, når dit websted eller API går ned](/docs/guides/website-down).

> [!NOTE]
> For at oprette en monitor skal du have rollen Projektejer, Projektadministrator, Projektmedlem, Monitoradministrator eller Monitormedlem eller en brugerdefineret rolle med tilladelsen Create Monitor.

## Hvad der skal overvåges

Første trin spørger, hvad der skal overvåges, hvor det er, og hvad monitoren skal hedde.

:::steps
### Åbn Opret monitor

Gå til **Monitorer**, og klik på **Opret monitor**. Formularen åbner på sit første trin, **Hvad der skal overvåges**.

### Vælg monitortypen

Det første spørgsmål er **Monitortype**: hvad vil du overvåge?

- De seks typer, som de fleste opretter, kommer først: **Websted**, **API**, **Ping**, **Port**, **SSL-certifikat** og **Indgående anmodning** til heartbeats fra cronjobs og webhooks.
- **Flere monitortyper** viser alle andre typer under deres kategori, som **Infrastruktur** (Kubernetes, Docker, vært) og **Telemetri** (protokoller, metrikker, spor). **Manuel**, en monitor, hvis status du selv sætter, og **Sondestatus**, der giver besked, når en sonde mister forbindelsen, ligger under **Andet**.
- Eller skriv i søgefeltet. Det kender de ord, du allerede bruger, som `k8s`, `postgres`, `heartbeat` eller `tls`, og **Enter** vælger det første resultat.

Den valgte type skrumper til én linje. Klik på **Skift** for at vælge en anden; tryk på **Escape**, mens du vælger, for at beholde den type, du havde.

### Angiv, hvor det er

En type, hvis tjek gælder én adresse, beder om den lige efter typen: et websteds eller et SSL-certifikats **Websteds-URL**, en API's **API-URL**, værten eller IP-adressen, der skal pinges, en vært og dens **Port** eller en NTP-server. Feltet viser et eksempel. Under et websteds eller en API's adresse viser **Gå uden om caches ved hvert tjek**, hvordan du sætter en værdi ind, der skifter ved hvert tjek. Andre typer spørger på næste trin, hvor der skal kigges, som en DNS-monitors domæne eller en databases forbindelse.

### Navngiv monitoren

Udfyld **Navn**. Efter en adresse udfyldes det af sig selv, for eksempel med `example.com`, indtil du skriver dit eget. Det bruges i advarsler og i hændelsers titler. **Beskrivelse** og **Etiketter** er valgfrie og venter under **Flere felter**. I et projekt, der bruger Netværk, er **Netværkslokation** der også: den siger, hvor monitoren er, og [lokationens tilstand tæller den med](/docs/monitor/network-sites#monitorer-på-en-lokation).

En **Manuel**-monitor behøver ikke mere, så **Opret monitor** ligger på dette trin. For alle andre typer klikker du på **Næste**.
:::

## Kriterier

Andet trin spørger, hvad der skal tjekkes, og afgør, hvad der tæller som et problem.

:::steps
### Angiv, hvad der skal tjekkes

Dette trin åbner på resten af det, tjekket læser. En monitor af én adresse viser den under **Monitor-mål** med det, den ellers skal bruge, som en API's anmodningsmetode; andre typer beder her om et domæne, en forespørgsel, en klynge eller et logfilter. Indstillinger, som de fleste monitorer aldrig ændrer, som timeouts og genforsøg, er foldet sammen under **Flere felter**.

For en monitor, som sonder tjekker, kører **Test monitor** tjekket én gang, før du gemmer, på en sonde, der tjekker monitoren: klik på **Kør test**, eller vælg først en anden sonde under **Vælg sonde**. **Monitortestresultat** fortæller, hvilket kriterium svaret opfylder, og hvad der ville følge (status, hændelsen eller advarslen og hvem der får besked), og viser derefter, hvad sonden fandt.

### Gennemgå kriterierne

Nedenunder afgør **Kriterier**, hvornår monitoren skifter status, erklærer en hændelse eller opretter en advarsel. En ny monitor starter med kriterier, der passer til de fleste monitorer, hver foldet sammen til én linje, der siger, hvad den tjekker, og hvad den gør. En ny webstedsmonitor markeres for eksempel som offline og erklærer en hændelse, når webstedet ikke svarer eller svarer med en fejlstatuskode.

Klik på et kriterium for at åbne og ændre det. **Tilføj kriterier** tilføjer et, åbent og klar til at udfylde. For at ændre rækkefølgen trækker du et kriterium i håndtaget til venstre for det.

En log-, trace-, undtagelse- eller metrik-monitor spørger i stedet, hvad den skal fortælle dig om, og opretter én regel med almindelige ord: hvad der skal holdes øje med, **Hvornår der advares** og **Hvad der sker**, med et diagram over, hvad reglen ville have fanget. Se [Log-monitor](/docs/monitor/logs-monitor#opret-en-log-monitor).

### Gå til næste trin

Klik på **Næste**. Intet på dette trin markeres som manglende, før du klikker på **Næste**.
:::

### Sådan evalueres kriterier

Resultatet af hvert tjek går gennem kriterierne fra top til bund, og det første, der matcher, afgør, hvad der sker. Det kriterium kan ændre monitorens status, erklære en hændelse, oprette en advarsel eller en hvilken som helst kombination af de tre. Et, der ikke ændrer nogen status, afgør ingen: det første kriterium under det, der matcher og ændrer status, sætter den. Når intet matcher, viser monitoren sin **Standardstatus for monitor**, som sættes under **Flere felter** under kriterierne (**I drift**, medmindre du vælger en anden).

```mermaid title="Fra et tjek til en status, en hændelse eller en advarsel"
flowchart TB
    check["Resultatet af et tjek"] --> criteria{"Første kriterium,<br/>der matcher"}
    criteria -->|"Intet matcher"| fallback["Standardstatus for overvågning"]
    criteria -->|"Et matcher"| actions
    subgraph actions["Hvad det kriterium gør"]
        direction LR
        status["Ændre status"]
        incident["Erklære<br/>en hændelse"]
        alert["Oprette<br/>en advarsel"]
    end
```

Hændelser og advarsler, der er sat til at blive løst automatisk, som standardkriteriernes, løser sig selv, så snart deres kriterium ikke længere matcher. En monitor, som flere sonder tjekker, skifter kun, når sonderne er enige: som standard skal hver sonde, der er slået til og forbundet, nå samme resultat. For at kræve færre sætter du **Sondeenighed** på monitorens side **Konfiguration → Sonder og interval**. Alt, hvad et kriterium kan indeholde, og de statusser, en monitor kan vise, står i [Kriterier og statusser](/docs/monitor/criteria-and-statuses).

## Sonder og interval

Monitorer, som sonder tjekker, slutter med dette trin: Websted, API, Ping, IP, Port, SSL-certifikat, DNS, DNSSEC, NTP, Domæne, SQL-forespørgsel, Databasesundhed, Syntetisk monitor, Brugerdefineret JavaScript-kode og Ekstern statusside. **Sonder** er de maskiner, der kører tjekkene, og dit projekts standardsonder er valgt på forhånd. **Overvågningsinterval** starter på **Hvert 5. minut**.

:::steps
### Vælg sonderne

Behold de valgte **Sonder**, eller vælg andre. En monitor uden sonder bliver aldrig tjekket. For at tjekke noget på et privat netværk kører du en [brugerdefineret sonde](/docs/probe/custom-probe) i det netværk og vælger den her.

### Vælg, hvor ofte der tjekkes

Vælg et **Overvågningsinterval** fra **Hvert minut** til **Hver uge**. Monitorer af typen Syntetisk monitor, Brugerdefineret JavaScript-kode og SSL-certifikat får tilbudt intervaller på 5 minutter eller mere. En sonde giver hvert tjek 90 % af intervallet: et mislykket forsøg prøves kun igen, når der er tid tilbage til et lige så langt, og et forsøg i et tjek af typen Websted, API, Ping, IP, Port eller SSL-certifikat får kun den resterende tid, når dets timeout er længere. En sonde tjekker aldrig en monitor to gange på én gang: når et tjek varer ud over intervallet, begynder det næste, så snart det slutter. Hver monitor tjekkes i sit eget minut i sit interval, så en sonde ikke har dem alle at tjekke på én gang: se [Hvornår sonder kontrollerer](/docs/monitor/criteria-and-statuses#hvornår-sonder-kontrollerer).

### Opret monitoren

Klik på **Opret monitor**. Den nye monitors side åbner. Slack og Microsoft Teams hører om monitoren, når dens ejere og etiketter er på plads, så en notifikationsregel, der spørger, hvem der ejer en monitor, eller hvilke etiketter den har, slår dens oprettelsesbesked op, og dens første status følger efter den besked. For senere at ændre dens sonder eller interval åbner du **Konfiguration → Sonder og interval** på den side.
:::

Alle andre typer undtagen Manual oprettes fra trinnet **Kriterier**.

## Start fra en skabelon eller et link

En monitorskabelon og de links, der opretter en monitor andre steder i OneUptime (på et metrikdiagram, en netværksenhed eller en detektionsregel), åbner **Opret monitor** med typen valgt og resten udfyldt. Klik på **Skift** for at vælge en anden type. En skabelons formular bruger den samme typevælger: se [Monitorskabeloner](/docs/monitor/monitor-templates).

For at lave en monitor magen til en, du har, klikker du på **Duplikér** i menuen på dens række under **Monitorer** eller på **Duplikér Monitor** på dens side **Indstillinger**. Kopien har originalens indstillinger, afhængigheder og sonder, hver slået til eller fra som der. Den starter med overvågningen slået fra, så den ikke advarer to gange om det samme problem. Ejere og koblingen til en skabelon bliver hos originalen, og det gør adgangen til [monitorhemmeligheder](/docs/monitor/monitor-secrets) også: vælg også kopien på hver hemmelighed, som dens tjek bruger.

Hver monitortype har sin egen side med sine indstillinger, sine standardkriterier og eksempler. Gode steder at gå videre:

:::cards
- [Websted-monitor](/docs/monitor/website-monitor): Tjek, at en side indlæses, og hvad den svarer.
- [API-monitor](/docs/monitor/api-monitor): Kald et endpoint med en metode, headere og en brødtekst.
- [Kriterier og statusser](/docs/monitor/criteria-and-statuses): Hvad der sætter hver monitors status.
- [Monitorskabeloner](/docs/monitor/monitor-templates): Opret mange monitorer fra én konfiguration, og hold dem ens.
- [Monitorgrupper](/docs/monitor/monitor-groups): Saml flere monitorer i én status.
- [Hændelser](/docs/incidents/index): Hvad der sker, efter at en monitor erklærer en hændelse.
:::
