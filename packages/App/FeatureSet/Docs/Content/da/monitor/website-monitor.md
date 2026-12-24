# Websted-monitor

En webstedsmonitor tjekker, at en webside svarer. Ved hvert tjek anmoder en sonde om sidens URL, og monitoren går offline og erklærer en hændelse, når siden ikke svarer eller svarer med en fejl. For at kalde et endpoint med en metode, headere eller en brødtekst bruger du i stedet en [API-monitor](/docs/monitor/api-monitor).

> [!TIP]
> Ny her? Følg guiden først: [Få besked, når dit websted eller API går ned](/docs/guides/website-down).

:::cards
- [Opret monitoren](#opret-en-webstedsmonitor): Seks trin i dashboardet.
- [Konfigurationsmuligheder](#konfigurationsmuligheder): URL-pladsholdere, omdirigeringer, certifikater, timeouts og genforsøg.
- [Overvågningskriterier](#overvågningskriterier): Hvad der fra start tæller som oppe eller nede.
- [Fejlfinding](#fejlfinding): Når monitoren og din browser er uenige.
:::

## Sådan virker det

Ved hvert tjek anmoder en sonde om URL'en, følger omdirigeringer og registrerer, hvad der kom tilbage: statuskoden, svartiden, headerne og, når et kriterium har brug for den, brødteksten. En anmodning, der fejler, får timeout, svarer med en status `4xx` eller `5xx` eller tager længere end 10 sekunder, forsøges igen, op til det antal genforsøg, du tillader. Det sker ikke, når monitorens kriterier accepterer svaret, som det er. Derefter kører OneUptime resultatet gennem monitorens kriterier.

```mermaid title="Ét tjek af et websted"
flowchart TB
    subgraph probe["På sonden"]
        direction TB
        request["Anmod om URL'en"] --> answer{"Hurtigt svar<br/>under 400?"}
        answer -->|"Nej, genforsøg tilbage"| request
    end
    answer -->|"Ja, eller ingen genforsøg tilbage"| criteria{"Kriterier,<br/>fra top til bund"}
    criteria -->|"Intet svar, 4xx eller 5xx"| down["Offline, hændelse erklæret"]
    criteria -->|"2xx eller 3xx"| up["I drift"]
```

Når ingen af monitorens kriterier læser svarets brødtekst (et filter **Svarets brødtekst** eller **JavaScript-udtryk**), sender sonden en anmodning `HEAD` i stedet for et `GET` og gentager den som `GET`, hvis serveren afviser `HEAD`. Din servers adgangslogge kan vise begge. Når en server har svaret `HEAD` med `405` eller `501`, sender den monitor `GET` med det samme den næste time. En monitor, hvis kriterier kun tæller en fejlstatus som online, som `401` fra en side bag et login, sender altid `GET`.

Sonden kontrollerer webstedets certifikat, som en browser gør, også om udstederen har tilbagekaldt det. Et tilbagekaldt certifikat får kontrollen til at mislykkes ligesom et udløbet: monitoren går offline, og fejlårsagen siger, at certifikatet blev tilbagekaldt. **Tillad selvsignerede certifikater** slår disse kontroller fra for monitorens eget værtsnavn.

En sonde, der har mistet sin egen netværksforbindelse, rapporterer intet resultat, så den kan ikke markere dit websted som offline.

## Før du starter

- **En rolle, der kan oprette monitorer**: Projektejer, Projektadministrator, Projektmedlem, Monitoradministrator eller Monitormedlem eller en brugerdefineret rolle med tilladelsen Create Monitor.
- **En sonde, der kan nå webstedet.** Dit projekts standardsonder vælges for hver ny monitor. Står der en firewall foran webstedet, så tillad [OneUptime Clouds sonde-IP-adresser](/docs/configuration/ip-addresses). Tjekkene bærer `User-Agent` `OneUptime-Probe/<version>`, så et botfilter kan lukke dem ind på navnet `OneUptime-Probe`. Enhver klient kan sende det navn, så gå efter adresserne, hvor du kender dem. Et websted på et privat netværk har brug for en [brugerdefineret sonde](/docs/probe/custom-probe) i det netværk, som må nå private adresser: se [Adgang til privat netværk](/docs/self-hosted/private-network-access).

## Opret en webstedsmonitor

:::steps
### Start en ny monitor

Gå til **Monitorer**, og klik på **Opret monitor**. Vælg **Websted** under **Monitortype**.

### Angiv URL'en

Angiv sidens fulde adresse under **Websteds-URL**, inklusive `https://`, som `https://example.com`.

### Navngiv den

**Navn** udfyldes ud fra det, du angav, som `example.com`. Behold det, eller angiv dit eget, som `Marketing site`, og klik så på **Næste**.

### Test den

For at ændre omdirigeringer, certifikater, timeout eller genforsøg åbner du **Flere felter** under **Monitor-mål** (se [Konfigurationsmuligheder](#konfigurationsmuligheder)). Klik på **Test monitor**: testen starter på en sonde, der tjekker monitoren. Vælg en anden under **Vælg sonde**, hvis du vil, og klik så på **Kør test**. **Monitortestresultat** viser, hvad sonden fik tilbage. Det fortæller også, hvilket kriterium svaret opfylder, og hvad der ville følge: status, hændelsen eller advarslen, og hvem der får besked.

### Gennemgå kriterierne

**Kriterier** starter med [standardkriterierne](#standardkriterier): offline, når webstedet ikke svarer eller svarer med en fejl, online ved enhver status `2xx` eller `3xx`. Ret dem efter behov, og klik så på **Næste**.

### Vælg sonder, og opret

Behold eller ret **Sonder** og **Overvågningsinterval** (det starter på **Hvert 5. minut**), og klik så på **Opret monitor**. Monitorens side åbner.
:::

## Konfigurationsmuligheder

### Websteds-URL

Siden, der skal tjekkes, som fuld URL med skema: `https://example.com`, `https://example.com/pricing` eller `http://example.com:8080/health`. Du kan sætte en [monitorhemmelighed](/docs/monitor/monitor-secrets) ind i URL'en som `{{monitorSecrets.NAME}}`, for eksempel et token i forespørgselsstrengen. Fejlen fra et mislykket tjek nævner kun URL'ens skema, vært og port, som `https://example.com`, så hemmeligheden vises aldrig.

### Dynamiske URL-pladsholdere

Når et CDN eller en caching-proxy står foran webstedet, kan en sonde få svar fra cachen i stedet for fra din server. For at komme forbi cachen tilføjer du en pladsholder i URL'en; sonden erstatter den med en ny værdi ved hvert tjek.

| Pladsholder | Erstattes med | Eksempelværdi |
| --- | --- | --- |
| `{{timestamp}}` | Den aktuelle Unix-tid i sekunder | `1719500000` |
| `{{random}}` | En tilfældig, unik streng på 32 hexadecimale tegn | `3f2b8c1d9e7a4b6c8d0e1f2a3b4c5d6e` |

En URL med en pladsholder:

```text
https://example.com/health?cb={{timestamp}}
```

Hvad sonden anmoder om ved to tjek med fem minutters mellemrum:

```text
https://example.com/health?cb=1719500000
https://example.com/health?cb=1719500300
```

Brug `{{random}}` på samme måde: `https://example.com/health?nocache={{random}}`.

### Flere felter

Disse indstillinger er foldet sammen under **Flere felter** i **Monitor-mål**. Den sammenfoldede overskrift nævner dem og viser, hvilke du har ændret.

| Felt | Standard | Hvad det gør |
| --- | --- | --- |
| **Følg ikke omdirigeringer** | Fra | Bedøm det første svar i stedet for at følge omdirigeringer. Se [nedenfor](#følg-ikke-omdirigeringer). |
| **Tillad selvsignerede certifikater** | Fra | Spring valideringen af TLS-certifikatet over for monitorens eget værtsnavn. |
| **Brug klientcertifikat (mTLS)** | Fra | Præsentér et klientcertifikat og en privat nøgle. Se [Klientcertifikat (mTLS)](#klientcertifikat-mtls). |
| **Anmodningstimeout (sekunder)** | `60` | Hvor længe der ventes på hvert forsøg. Maksimum er 60 sekunder. |
| **Genforsøg ved fejl** | Sondens standard, som regel `3` | Hvor mange gange et mislykket forsøg gentages. Maksimum er 3. Se [Genforsøg og timeouts](#genforsøg-og-timeouts). |

#### Følg ikke omdirigeringer

Som standard følger sonden omdirigeringer (`301`, `302`, `303`, `307` og `308`), op til 10 af dem, og bedømmer den side, den ender på. Slå **Følg ikke omdirigeringer** til for i stedet at bedømme selve omdirigeringssvaret, for eksempel for at tjekke, at `http://` omdirigerer til `https://`. [Standardkriterierne](#standardkriterier) tæller et omdirigeringssvar som online.

**Tillad selvsignerede certifikater** følger omdirigeringer, der bliver på monitorens eget værtsnavn. En omdirigering til et andet værtsnavn verificeres som normalt.

#### Klientcertifikat (mTLS)

Kræver webstedet gensidig TLS, så slå **Brug klientcertifikat (mTLS)** til, og udfyld:

| Felt | Hvad du angiver |
| --- | --- |
| **Klientcertifikat (PEM)** | Det PEM-kodede klientcertifikat, der præsenteres. |
| **Privat klientnøgle (PEM)** | Den tilsvarende PEM-kodede private nøgle. |
| **Adgangsudtryk til privat klientnøgle** | Valgfrit. Adgangsudtrykket, kun hvis den private nøgle er krypteret. |

Det svarer til curls flag `--cert` og `--key`:

```bash
curl --cert client.crt --key client.key https://example.com/health
```

For at holde nøglen ude af monitorens indstillinger gemmer du certifikatet og nøglen som [monitorhemmeligheder](/docs/monitor/monitor-secrets) og angiver `{{monitorSecrets.NAME}}` i disse felter. Hemmeligheder udfyldes på serveren, og deres værdier vises aldrig i dashboardet.

Klientcertifikatet præsenteres kun, så længe anmodningen bliver på monitor-URL'ens oprindelse (samme skema, vært og port). Efter en omdirigering til en anden oprindelse fortsætter sonden uden det.

#### Genforsøg og timeouts

**Genforsøg ved fejl** tæller genforsøg _efter_ det første forsøg, så `0` kører tjekket én gang og `2` op til tre gange. Står feltet tomt, bruges sondens standard: 3, medmindre sondens `PROBE_MONITOR_RETRY_LIMIT` siger andet. Sonden venter et sekund mellem forsøgene. Et tjek skal passe ind i 90 % af overvågningsintervallet: hvert forsøg får hele **Anmodningstimeout (sekunder)**, eller den tid, der er tilbage, når den er kortere, og et mislykket forsøg prøves kun igen, når der er tid tilbage til et lige så langt. En monitor, der tjekkes hvert minut med standardværdien på 60 sekunder, får ét forsøg på 54 sekunder, når intet svarer.

Disse fejl forsøges igen: forbindelsesfejl, timeouts, svar `4xx` og `5xx` og svar, der er langsommere end 10 sekunder. Disse gør ikke, fordi et nyt forsøg ikke kan ændre dem: en ugyldig eller blokeret URL, mere end 10 omdirigeringer og et svar større end 512 KiB. Det gør en status `4xx` eller `5xx` heller ikke, når dine kriterier tæller den som online, som `401` fra en side bag et login eller `404` fra en adresse, der skal forblive væk. Et svar, der er langsommere end 10 sekunder, forsøges kun igen, når et kriterium læser svartiden.

## Overvågningskriterier

Kriterier afgør, hvornår webstedet tæller som online, forringet eller offline, og om det erklærer en hændelse eller opretter en advarsel. Hvert kriterium tjekker et eller flere filtre:

| Filter | Betingelser | Hvad det tjekker |
| --- | --- | --- |
| **Er online** | **Sand**, **Falsk** | Om webstedet overhovedet svarede, uanset statuskode. |
| **Svarstatuskode** | **Lig med**, **Ikke lig med**, **Større end**, **Mindre end**, **Større end eller lig med**, **Mindre end eller lig med** | HTTP-statuskoden. |
| **Svartid (i ms)** | **Større end**, **Mindre end**, **Større end eller lig med**, **Mindre end eller lig med** | Hvor lang tid anmodningen tog, omdirigeringer medregnet. |
| **Svarets brødtekst** | **Indeholder**, **Indeholder ikke** | Tekst i svarets brødtekst. Der skelnes mellem store og små bogstaver. |
| **Svar-header** | **Indeholder**, **Indeholder ikke** | Om svaret har en header med dette navn. Angiv navnet med små bogstaver, som `x-cache`. |
| **Svar-headerværdi** | **Indeholder**, **Indeholder ikke** | Om en header har præcis denne værdi, sammenlignet med små bogstaver, som `no-store`. |
| **JavaScript-udtryk** | **Evalueres til sand** | Et udtryk over svaret. Se [JavaScript-udtryk](/docs/monitor/javascript-expression). |
| **Timeout for anmodning** | **Sand**, **Falsk** | Om anmodningen fik timeout ved hvert forsøg. |

**Tilføj kriterier** tilføjer et kriterium, der allerede er navngivet efter sit filter, for eksempel _Response Time (in ms) is above 3000_. Navnet ændrer sig med filtrene, indtil du skriver dit eget. En beskrivelse er valgfri: for at tilføje en åbner du kriteriets **Indstillinger**.

Med to eller flere filtre afgør **Matchbetingelse**, om **Alle** skal matche, eller om **Enhver** enkelt er nok. Et kriteriums **Handlinger** afgør, hvad det gør: ændrer monitorstatus, opretter en advarsel, erklærer en hændelse eller flere af dem.

### Standardkriterier

En ny webstedsmonitor starter med to kriterier, så den virker uden ændringer:

- **Offline** — webstedet svarer ikke eller svarer med en statuskode på `400` eller derover (eller under `200`). Monitoren markeres som **Offline**, og der oprettes en hændelse. Hændelsen løser sig selv, når webstedet er tilbage.
- **Oppe** — webstedet svarer med en hvilken som helst statuskode `2xx` eller `3xx`, som `200`, `204` eller `301`. Monitoren markeres som **I drift**.

På listen over kriterier er de navngivet efter monitoren: "Tjek, om _monitornavn_ er offline" og "Tjek, om _monitornavn_ er online".

En side, der svarer `204 No Content`, eller en omdirigering, du holder øje med, mens **Følg ikke omdirigeringer** er slået til, tæller altså som oppe. Hvis kun én statuskode betyder sund for dig, så ret begge kriterier på monitorens side **Konfiguration → Kriterier**: for eksempel **Svarstatuskode** / **Lig med** / `200` i online-kriteriet og **Ikke lig med** / `200` i offline-kriteriet, i stedet for de to statuskodefiltre, hvert af dem har.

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
| Markér webstedet som forringet, når det er langsomt | **Svartid (i ms)** | **Større end** | `3000` |
| Fang en fejlside, der leveres med `200` | **Svarets brødtekst** | **Indeholder ikke** | `Welcome` |
| Tjek, at en CDN-header er til stede | **Svar-header** | **Indeholder** | `x-cache` |
| Accepter kun `200` som sund | **Svarstatuskode** | **Lig med** | `200` |

For at komme igennem en genstart skal du slå **Evaluér disse kriterier over en periode** til for filteret på svarets brødtekst og vælge **Alle værdier** over 15 minutter.

## Fejlfinding

:::details Monitoren er offline, men webstedet indlæses i min browser
Sonden fik et andet svar end din browser. Hændelsens grundårsag og **Overvågningslogs** på monitoren viser, hvad sonden så. Almindelige årsager:

- En firewall eller et botfilter blokerer sonderne. Tillad [OneUptime Clouds sonde-IP-adresser](/docs/configuration/ip-addresses). Et botfilter kan også lukke tjekkene ind på den `User-Agent`, de bærer, `OneUptime-Probe/<version>`.
- Webstedet kan kun nås på dit netværk. Brug en [brugerdefineret sonde](/docs/probe/custom-probe) inde i det.
- Certifikatet er selvsigneret eller fra en privat certifikatudsteder. Slå **Tillad selvsignerede certifikater** til, eller overvåg certifikatet for sig med en [SSL-certifikatmonitor](/docs/monitor/ssl-certificate-monitor).
:::

:::details Tjekket fejler med "Remote response exceeded the allowed size."
Sonden læser højst 512 KiB af et svar, og denne side er større. Peg monitoren på en mindre side, som et health-endpoint, eller fjern filtrene **Svarets brødtekst** og **JavaScript-udtryk**, så sonden kun behøver headerne.
:::

:::details Tjekket fejler med "Monitor target exceeded 10 redirects."
URL'en omdirigerer mere end 10 gange, som regel i en løkke. Åbn URL'en med `curl -IL` for at se kæden, og peg monitoren på den side, kæden burde ende på.
:::

:::details Tjekket fejler med en besked om en privat netværksadresse
URL'en slås op til en privat adresse, og sonden, der kørte tjekket, må ikke nå private adresser. På en selvhostet sonde slår du det til med `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS`: se [Adgang til privat netværk](/docs/self-hosted/private-network-access).
:::

## Næste skridt

:::cards
- [API-monitor](/docs/monitor/api-monitor): Kald et endpoint med en metode, headere og en brødtekst.
- [SSL-certifikat-monitor](/docs/monitor/ssl-certificate-monitor): Få besked, før webstedets certifikat udløber.
- [Monitorhemmeligheder](/docs/monitor/monitor-secrets): Hold tokens og nøgler ude af monitorindstillingerne.
- [Hændelser](/docs/incidents/index): Hvad der sker, efter at monitoren har erklæret en.
:::
