# API-monitor

En API-monitor kalder et HTTP-endpoint efter en tidsplan, med den metode, de headere og den brødtekst, du vælger, og tjekker, hvad der kommer tilbage: statuskoden, svartiden, headerne og brødteksten. Brug den til REST-, JSON- og GraphQL-endpoints, sundhedstjek og ethvert kald, dine brugere er afhængige af.

> [!TIP]
> Ny her? Følg guiden først: [Få besked, når dit websted eller API går ned](/docs/guides/website-down).

:::cards
- [Opret monitoren](#opret-en-api-monitor): Seks trin i dashboardet.
- [Konfigurationsmuligheder](#konfigurationsmuligheder): Metode, headere, brødtekst, omdirigeringer, certifikater, timeouts og genforsøg.
- [Overvågningskriterier](#overvågningskriterier): Hvad der fra start tæller som oppe eller nede.
- [Fejlfinding](#fejlfinding): Når et tjek fejler, som burde bestå.
:::

## Sådan virker det

Ved hvert tjek sender en sonde anmodningen, følger omdirigeringer og registrerer statuskoden, svartiden, headerne og brødteksten. En anmodning, der fejler, får timeout, svarer med en status `4xx` eller `5xx` eller tager længere end 10 sekunder, forsøges igen, op til det antal genforsøg, du tillader. Det sker ikke, når monitorens kriterier accepterer svaret, som det er. Derefter kører OneUptime resultatet gennem monitorens kriterier.

```mermaid title="Ét tjek af en API"
sequenceDiagram
    participant P as Sonde
    participant A as Din API
    participant O as OneUptime
    P->>A: Anmodning med din metode,<br/>dine headere og din brødtekst
    A-->>P: Statuskode, headere<br/>og brødtekst
    Note over P: Forsøger igen ved en<br/>fejl, en 4xx eller 5xx<br/>eller et svar<br/>langsommere end 10 s
    P->>O: Resultatet af tjekket
    O->>O: Tjek kriterierne<br/>fra top til bund
```

Sonden kontrollerer API'ets certifikat, som en browser gør, også om udstederen har tilbagekaldt det. Et tilbagekaldt certifikat får kontrollen til at mislykkes ligesom et udløbet: monitoren går offline, og fejlårsagen siger, at certifikatet blev tilbagekaldt. **Tillad selvsignerede certifikater** slår disse kontroller fra for monitorens eget værtsnavn.

En sonde, der har mistet sin egen netværksforbindelse, rapporterer intet resultat, så den kan ikke markere din API som offline.

## Før du starter

- **En rolle, der kan oprette monitorer**: Projektejer, Projektadministrator, Projektmedlem, Monitoradministrator eller Monitormedlem eller en brugerdefineret rolle med tilladelsen Create Monitor.
- **En sonde, der kan nå API'et.** Dit projekts standardsonder vælges for hver ny monitor. Står der en firewall foran API'et, så tillad [OneUptime Clouds sonde-IP-adresser](/docs/configuration/ip-addresses). Tjekkene bærer `User-Agent` `OneUptime-Probe/<version>`, medmindre monitoren sætter sin egen, så et botfilter kan lukke dem ind på navnet `OneUptime-Probe`. Enhver klient kan sende det navn, så gå efter adresserne, hvor du kender dem. En API på et privat netværk har brug for en [brugerdefineret sonde](/docs/probe/custom-probe) i det netværk, som må nå private adresser: se [Adgang til privat netværk](/docs/self-hosted/private-network-access).
- **Legitimationsoplysninger som monitorhemmeligheder.** Har API'et brug for en nøgle eller et token, så gem det først som en [monitorhemmelighed](/docs/monitor/monitor-secrets), så monitoren kun indeholder en henvisning til den.

## Opret en API-monitor

:::steps
### Start en ny monitor

Gå til **Monitorer**, og klik på **Opret monitor**. Vælg **API** under **Monitortype**.

### Angiv anmodningen

Angiv endpointets fulde URL under **API-URL**, som `https://api.example.com/health`.

### Navngiv den

**Navn** udfyldes ud fra det, du angav, som `api.example.com/health`. Behold det, eller angiv dit eget, som `Orders API`, og klik så på **Næste**.

### Test den

Vælg **API-anmodningstype** under **Monitor-mål** (**GET**, medmindre du ændrer den). For at tilføje headere eller en brødtekst åbner du **Flere felter** og udfylder **Anmodningsheadere** og **Anmodningsbrødtekst**. Klik på **Test monitor**: testen starter på en sonde, der tjekker monitoren. Vælg en anden under **Vælg sonde**, hvis du vil, og klik så på **Kør test**. **Monitortestresultat** viser, hvad API'et svarede. Det fortæller også, hvilket kriterium svaret opfylder, og hvad der ville følge: status, hændelsen eller advarslen, og hvem der får besked.

### Gennemgå kriterierne

**Kriterier** starter med [standardkriterierne](#standardkriterier): offline, når API'et ikke svarer eller svarer med en fejl, online ved enhver status `2xx` eller `3xx`. For også at tjekke, hvad API'et returnerer, tilføjer du et filter og klikker så på **Næste**.

### Vælg sonder, og opret

Behold eller ret **Sonder** og **Overvågningsinterval** (det starter på **Hvert 5. minut**), og klik så på **Opret monitor**. Monitorens side åbner.
:::

## Konfigurationsmuligheder

### API-URL

Det endpoint, der kaldes, som fuld URL med skema, som `https://api.example.com/v1/health`. Du kan sætte en [monitorhemmelighed](/docs/monitor/monitor-secrets) ind i URL'en som `{{monitorSecrets.NAME}}`. Fejlen fra et mislykket tjek nævner kun URL'ens skema, vært og port, som `https://api.example.com`, så hemmeligheden vises aldrig.

### Dynamiske URL-pladsholdere

Når et CDN eller en caching-proxy står foran API'et, kan en sonde få svar fra cachen i stedet for fra din server. For at komme forbi cachen tilføjer du en pladsholder i URL'en; sonden erstatter den med en ny værdi ved hvert tjek.

| Pladsholder | Erstattes med | Eksempelværdi |
| --- | --- | --- |
| `{{timestamp}}` | Den aktuelle Unix-tid i sekunder | `1719500000` |
| `{{random}}` | En tilfældig, unik streng på 32 hexadecimale tegn | `3f2b8c1d9e7a4b6c8d0e1f2a3b4c5d6e` |

En URL med en pladsholder:

```text
https://api.example.com/health?cb={{timestamp}}
```

Hvad sonden anmoder om ved to tjek med fem minutters mellemrum:

```text
https://api.example.com/health?cb=1719500000
https://api.example.com/health?cb=1719500300
```

Brug `{{random}}` på samme måde: `https://api.example.com/health?nocache={{random}}`.

### API-anmodningstype

Den HTTP-metode, der sendes. **GET** er standard; de andre er **POST**, **PUT**, **PATCH**, **DELETE** og **HEAD**. Får en anmodning **HEAD** et svar med status `4xx` eller `5xx`, gentager sonden den som `GET`. Når en server har svaret `HEAD` med `405` eller `501`, sender den monitor `GET` med det samme den næste time.

### Flere felter

Disse indstillinger er foldet sammen under **Flere felter**. Den sammenfoldede overskrift nævner dem og viser, hvilke du har ændret.

| Felt | Standard | Hvad det gør |
| --- | --- | --- |
| **Anmodningsheadere** | Ingen | Headere, der sendes, som par af navn og værdi. Klik på **Tilføj Anmodningsheader** for hver af dem. |
| **Format for anmodningsbrødtekst** | **JSON** | Hvordan brødteksten læses. **JSON** tager en hvilken som helst JSON-værdi, for eksempel et objekt, et array, en streng eller et tal. **Tekst** tager alt andet, for eksempel XML til et SOAP-endpoint, almindelig tekst eller formularfelter skrevet som `a=1&b=2`, og læses aldrig som JSON. |
| **Anmodningsbrødtekst** | Ingen | Brødteksten, der sendes, som regel med **POST**, **PUT** eller **PATCH**. Den sendes præcis, som du skriver den: i formatet **JSON** som `application/json`, i formatet **Tekst** som `text/plain`, medmindre du angiver en `Content-Type` under **Anmodningsheadere**. Med `application/x-www-form-urlencoded` eller `multipart/form-data` sendes et objekt i formatet **JSON** som formularfelter. |
| **Følg ikke omdirigeringer** | Fra | Bedøm det første svar i stedet for at følge omdirigeringer. Se [nedenfor](#følg-ikke-omdirigeringer). |
| **Tillad selvsignerede certifikater** | Fra | Spring valideringen af TLS-certifikatet over for monitorens eget værtsnavn. |
| **Brug klientcertifikat (mTLS)** | Fra | Præsentér et klientcertifikat og en privat nøgle. Se [Klientcertifikat (mTLS)](#klientcertifikat-mtls). |
| **Anmodningstimeout (sekunder)** | `60` | Hvor længe der ventes på hvert forsøg. Maksimum er 60 sekunder. |
| **Genforsøg ved fejl** | Sondens standard, som regel `3` | Hvor mange gange et mislykket forsøg gentages. Maksimum er 3. Se [Genforsøg og timeouts](#genforsøg-og-timeouts). |

Anmodningsheadere og anmodningens brødtekst kan bruge [monitorhemmeligheder](/docs/monitor/monitor-secrets), for eksempel en header `Authorization` med værdien `Bearer {{monitorSecrets.ApiKey}}`. I en brødtekst i formatet **JSON** escapes en hemmelighed i anførselstegn, som i `{"password": "{{monitorSecrets.Password}}"}`, for sin streng, så en værdi med et `"`, et `\` eller et linjeskift forbliver én streng. En hemmelighed uden for anførselstegn, som i `[{{monitorSecrets.Ids}}]`, sættes ind, som den er, og det gør enhver hemmelighed i en brødtekst i formatet **Tekst** også.

#### Følg ikke omdirigeringer

Som standard følger sonden omdirigeringer (`301`, `302`, `303`, `307` og `308`), op til 10 af dem, og bedømmer det svar, den ender på. Slå **Følg ikke omdirigeringer** til for i stedet at bedømme selve omdirigeringssvaret. [Standardkriterierne](#standardkriterier) tæller et omdirigeringssvar som online.

Når den følger en omdirigering:

- En `303`, eller en `301` eller `302` som svar på et `POST`, gør anmodningen til et `GET` uden brødtekst, som browsere gør.
- Dine anmodningsheadere sendes kun til URL'ens egen oprindelse (samme skema, vært og port). En omdirigering til en anden oprindelse sendes uden dem.
- En omdirigering til en anden oprindelse får tjekket til at fejle, hvis anmodningen stadig har en brødtekst eller en anden metode end `GET` eller `HEAD`.
- **Tillad selvsignerede certifikater** følger omdirigeringer, der bliver på monitorens eget værtsnavn. En omdirigering til et andet værtsnavn verificeres som normalt.

#### Klientcertifikat (mTLS)

Kræver API'et gensidig TLS, så slå **Brug klientcertifikat (mTLS)** til, og udfyld:

| Felt | Hvad du angiver |
| --- | --- |
| **Klientcertifikat (PEM)** | Det PEM-kodede klientcertifikat, der præsenteres. |
| **Privat klientnøgle (PEM)** | Den tilsvarende PEM-kodede private nøgle. |
| **Adgangsudtryk til privat klientnøgle** | Valgfrit. Adgangsudtrykket, kun hvis den private nøgle er krypteret. |

Det svarer til curls flag `--cert` og `--key`:

```bash
curl --cert client.crt --key client.key https://api.example.com/health
```

For at holde nøglen ude af monitorens indstillinger gemmer du certifikatet og nøglen som [monitorhemmeligheder](/docs/monitor/monitor-secrets) og angiver `{{monitorSecrets.NAME}}` i disse felter. Hemmeligheder udfyldes på serveren, og deres værdier vises aldrig i dashboardet.

Klientcertifikatet præsenteres kun, så længe anmodningen bliver på URL'ens oprindelse. Efter en omdirigering til en anden oprindelse fortsætter sonden uden det.

#### Genforsøg og timeouts

**Genforsøg ved fejl** tæller genforsøg _efter_ det første forsøg, så `0` kører tjekket én gang og `2` op til tre gange. Står feltet tomt, bruges sondens standard: 3, medmindre sondens `PROBE_MONITOR_RETRY_LIMIT` siger andet. Sonden venter et sekund mellem forsøgene. Et tjek skal passe ind i 90 % af overvågningsintervallet: hvert forsøg får hele **Anmodningstimeout (sekunder)**, eller den tid, der er tilbage, når den er kortere, og et mislykket forsøg prøves kun igen, når der er tid tilbage til et lige så langt. En monitor, der tjekkes hvert minut med standardværdien på 60 sekunder, får ét forsøg på 54 sekunder, når intet svarer.

Disse fejl forsøges igen: forbindelsesfejl, timeouts, svar `4xx` og `5xx` og svar, der er langsommere end 10 sekunder. Disse gør ikke, fordi et nyt forsøg ikke kan ændre dem: en ugyldig eller blokeret URL, mere end 10 omdirigeringer og et svar større end 512 KiB. Det gør en status `4xx` eller `5xx` heller ikke, når dine kriterier tæller den som online, som `401` fra en side bag et login eller `404` fra en adresse, der skal forblive væk. Et svar, der er langsommere end 10 sekunder, forsøges kun igen, når et kriterium læser svartiden.

## Overvågningskriterier

Kriterier afgør, hvornår API'et tæller som online, forringet eller offline, og om det erklærer en hændelse eller opretter en advarsel. Hvert kriterium tjekker et eller flere filtre:

| Filter | Betingelser | Hvad det tjekker |
| --- | --- | --- |
| **Er online** | **Sand**, **Falsk** | Om API'et overhovedet svarede, uanset statuskode. |
| **Svarstatuskode** | **Lig med**, **Ikke lig med**, **Større end**, **Mindre end**, **Større end eller lig med**, **Mindre end eller lig med** | HTTP-statuskoden. |
| **Svartid (i ms)** | **Større end**, **Mindre end**, **Større end eller lig med**, **Mindre end eller lig med** | Hvor lang tid anmodningen tog, omdirigeringer medregnet. |
| **Svarets brødtekst** | **Indeholder**, **Indeholder ikke** | Tekst i svarets brødtekst. Der skelnes mellem store og små bogstaver. |
| **Svar-header** | **Indeholder**, **Indeholder ikke** | Om svaret har en header med dette navn. Angiv navnet med små bogstaver, som `x-request-id`. |
| **Svar-headerværdi** | **Indeholder**, **Indeholder ikke** | Om en header har præcis denne værdi, sammenlignet med små bogstaver, som `application/json`. |
| **JavaScript-udtryk** | **Evalueres til sand** | Et udtryk over svaret. Se [JavaScript-udtryk](/docs/monitor/javascript-expression). |
| **Timeout for anmodning** | **Sand**, **Falsk** | Om anmodningen fik timeout ved hvert forsøg. |

Et JSON-svar tjekkes i sin kompakte form uden mellemrum mellem nøgler og værdier. For at finde `"status": "ok"` med **Svarets brødtekst** angiver du `"status":"ok"`.

**Tilføj kriterier** tilføjer et kriterium, der allerede er navngivet efter sit filter, for eksempel _Response Time (in ms) is above 3000_. Navnet ændrer sig med filtrene, indtil du skriver dit eget. En beskrivelse er valgfri: for at tilføje en åbner du kriteriets **Indstillinger**.

Med to eller flere filtre afgør **Matchbetingelse**, om **Alle** skal matche, eller om **Enhver** enkelt er nok. Et kriteriums **Handlinger** afgør, hvad det gør: ændrer monitorstatus, opretter en advarsel, erklærer en hændelse eller flere af dem.

### Standardkriterier

En ny API-monitor starter med to kriterier, så den virker uden ændringer:

- **Offline** — API'et svarer ikke eller svarer med en statuskode på `400` eller derover (eller under `200`). Monitoren markeres som **Offline**, og der oprettes en hændelse. Hændelsen løser sig selv, når API'et er tilbage.
- **Oppe** — API'et svarer med en hvilken som helst statuskode `2xx` eller `3xx`, som `200`, `201`, `202` eller `204`. Monitoren markeres som **I drift**.

På listen over kriterier er de navngivet efter monitoren: "Tjek, om _monitornavn_ er offline" og "Tjek, om _monitornavn_ er online".

Et endpoint, der svarer `201 Created` eller `204 No Content`, tæller altså som oppe. Hvis kun én statuskode betyder sund for dig, så ret begge kriterier på monitorens side **Konfiguration → Kriterier**: for eksempel **Svarstatuskode** / **Lig med** / `200` i online-kriteriet og **Ikke lig med** / `200` i offline-kriteriet, i stedet for de to statuskodefiltre, hvert af dem har. For også at tjekke, hvad API'et returnerer, tilføjer du et filter **Svarets brødtekst** eller **JavaScript-udtryk** til offline-kriteriet.

Kriterier tjekkes fra top til bund, og det første, der matcher, afgør, hvad der sker.

Når intet matcher, falder monitoren tilbage til sin standardstatus: **I drift**, medmindre du vælger en anden under **Flere felter** under kriterierne. Den sammenfoldede overskrift på **Flere felter** viser, hvilken status det er.

Monitorer, der blev oprettet, før OneUptime ændrede disse standarder, beholder de kriterier, de blev oprettet med, og tæller kun `200` som online. Monitorer, der oprettes via API'et eller Terraform, bruger de kriterier, du sender.

### Evaluering over en periode

**Evaluér disse kriterier over en periode** er et afkrydsningsfelt under et filter, der tilbydes for **Er online**, **Svarstatuskode**, **Svartid (i ms)**, **Svarets brødtekst**, **Svar-header**, **Svar-headerværdi**, **JavaScript-udtryk** og **Timeout for anmodning**. Slå det til for at bedømme et vindue af tidligere tjek i stedet for kun det seneste: vælg en aggregering under **Evaluér** og et vindue fra 2 minutter til 24 timer under **For de seneste**.

| Aggregering | Matcher, når |
| --- | --- |
| **Gennemsnit**, **Sum**, **Maksimumværdi**, **Minimumværdi**, **Percentil** | Den værdi over vinduet opfylder betingelsen, for eksempel p95-svartiden. Kun numeriske filtre. |
| **Alle værdier** | Hvert tjek i vinduet opfylder betingelsen. |
| **Vilkårlig værdi** | Mindst ét tjek i vinduet opfylder betingelsen. |
| **Antal**, **Procentdel**, **Statusskift** | Hvor mange kontroller der opfyldte betingelsen, deres andel, eller hvor ofte de skiftede mellem at opfylde den og ikke at opfylde den, sammenlignes med tallet, der er angivet nedenunder. |
| **Forrige kontrol** | Denne kontrol sammenlignet med sondens forrige kontrol, som angivet under **Ændring fra den forrige kontrol**: fx en svartid, der ligger mere end 50 % over den. Et filter, der er sandt eller falsk, matcher ved den kontrol, der begyndte at opfylde betingelsen. |

**Alle værdier** matcher først, når vinduet virkelig er dækket af data. En monitor, der lige er oprettet, eller en, hvis tjek ikke længere er blevet registreret, har ikke nok historik til at sige noget om de seneste N minutter, så kriteriet venter i stedet for at matche på den ene måling, det har. **Vilkårlig værdi** er indstillingen for "sig det med det samme, når et enkelt tjek overskrider grænsen" og udløses stadig med det samme.

En body, en header, en headerværdi eller et udtryk er ikke et tal, OneUptime registrerer. For de filtre og for **Timeout for anmodning** registrerer OneUptime derfor, om filteret passede ved hvert tjek, og bedømmer vinduet ud fra den registrering med **Alle værdier** eller **Vilkårlig værdi**. Eller OneUptime tæller den med **Antal**, **Procentdel** eller **Statusskift**. Sådan kommer en monitor igennem en genstart. En app, der er ved at starte, svarer måske `200` med en midlertidig side som `Application starting...`; med **Alle værdier** sætter et filter **Svarets brødtekst**, der leder efter appens titel, først monitoren offline, når den midlertidige side har varet hele vinduet. Med **Forrige kontrol** matcher filteret ved den kontrol, hvor det begyndte at matche.

Gør vinduet længere end overvågningsintervallet, så det rummer flere tjek: en monitor, der tjekkes hvert 5. minut, har kun ét tjek i et vindue på 5 minutter.

**Hvis ingen data** afgør, hvad der sker, så længe vinduet ikke kan bære kriteriet:

| Mulighed | Hvad der sker | Brug den til |
| --- | --- | --- |
| **Ignore** (standard) | Kriteriet matcher ikke. | Almindelige tærskeladvarsler. |
| **Trigger** | De manglende data tæller som problemet. | Tjek, hvor stilhed i sig selv er en fejl. |
| **Treat As Zero** | Vinduet sammenlignes som et enkelt nul. | Tællere, hvor ingen hændelser virkelig betyder nul. |

### Eksempelkriterier

| Mål | Filter | Betingelse | Værdi |
| --- | --- | --- | --- |
| Markér API'et som forringet, når det er langsomt | **Svartid (i ms)** | **Større end** | `1000` |
| Offline, når sundhedstjekket melder et problem | **Svarets brødtekst** | **Indeholder ikke** | `"status":"ok"` |
| Det samme, læst fra den fortolkede JSON | **JavaScript-udtryk** | **Evalueres til sand** | `"{{responseBody.status}}" !== "ok"` |
| Accepter kun `201` fra et `POST` | **Svarstatuskode** | **Lig med** | `201` |

For at komme igennem en genstart skal du slå **Evaluér disse kriterier over en periode** til for filteret på svarets brødtekst og vælge **Alle værdier** over 15 minutter.

## Fejlfinding

:::details API'et svarer på mine anmodninger, men monitoren er offline
Sonden fik et andet svar end dig. Hændelsens grundårsag og **Overvågningslogs** på monitoren viser, hvad sonden så. Tjek, at sonden sender det, API'et forventer: metoden, headeren `Authorization`, brødteksten. En firewall eller en hastighedsbegrænser foran API'et kan også blokere sonderne: tillad [OneUptime Clouds sonde-IP-adresser](/docs/configuration/ip-addresses). Et botfilter kan også lukke tjekkene ind på den `User-Agent`, de bærer, `OneUptime-Probe/<version>`.
:::

:::details Monitoren sender `{{monitorSecrets.NAME}}` bogstaveligt
Monitoren må ikke bruge hemmeligheden, eller navnet passer ikke. Se [Monitorhemmeligheder](/docs/monitor/monitor-secrets) for, hvem der må bruge en hemmelighed.
:::

:::details Tjekket fejler med "unsafe cross-origin redirect"
API'et omdirigerede en anmodning med en brødtekst, eller med en anden metode end `GET` eller `HEAD`, til en anden oprindelse, og sonden videresender ikke den slags. Peg monitoren på den URL, API'et omdirigerer til, eller slå **Følg ikke omdirigeringer** til, og tjek selve omdirigeringen.
:::

:::details Tjekket fejler med "Remote response exceeded the allowed size."
Sonden læser højst 512 KiB af et svar, og dette er større. Kald et endpoint, der returnerer mindre, for eksempel med en mindre sidestørrelse.
:::

:::details Tjekket fejler med "Anmodningsteksten er ikke gyldig JSON, så anmodningen blev ikke sendt."
Brødteksten er ikke JSON, når dens [monitorhemmeligheder](/docs/monitor/monitor-secrets) er sat ind, så sonden sendte ikke anmodningen. Ret brødteksten under **Flere felter**, eller værdien af en hemmelighed uden for anførselstegn i den, som sættes ind, som den er. For at sende en brødtekst, der ikke er JSON, for eksempel XML eller formularfelter, skal du sætte **Format for anmodningsbrødtekst** til **Tekst**.
:::

:::details Tjekket siger, at sonden er for gammel til at sende brødteksten
Monitorens brødtekst er et JSON-array, en enkelt værdi eller **Tekst**, og den brugerdefinerede sonde, der tjekker den, kører en ældre udgivelse, som kun sender et JSON-objekt, så tjekket blev ikke kørt på den. Monitorens formular og sondens side nævner en sådan sonde. [Opdater sonden](/docs/probe/custom-probe#opdater-en-sonde) til den nyeste udgivelse, eller tjek monitoren fra en anden sonde.
:::

## Næste skridt

:::cards
- [JavaScript-udtryk](/docs/monitor/javascript-expression): Tjek felter dybt inde i et JSON-svar.
- [Monitorhemmeligheder](/docs/monitor/monitor-secrets): Hold API-nøgler og tokens ude af monitorindstillingerne.
- [Websted-monitor](/docs/monitor/website-monitor): Tjek en webside i stedet for et endpoint.
- [Hændelse- og advarselsskabeloner](/docs/monitor/incident-alert-templating): Sæt detaljer fra svaret ind i titler på hændelser og advarsler.
:::
