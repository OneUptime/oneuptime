# Port-monitor

En port-monitor tjekker, at en vært accepterer TCP-forbindelser på en port, og måler, hvor lang tid forbindelsen tager. Brug den til tjenester, der ikke taler HTTP, eller hvis HTTP du ikke vil tjekke: databaser, mailservere, SSH, meddelelsesbrokere og lignende.

:::cards
- [Opret monitoren](#opret-en-port-monitor): Seks trin i dashboardet.
- [Forbindelsestider](#forbindelsestider): Hvad DNS-, TCP- og totaltiderne måler.
- [Overvågningskriterier](#overvågningskriterier): Tilgængelighed og forbindelsestider.
- [Fejlfinding](#fejlfinding): Når tjenesten kører, men monitoren siger offline.
:::

## Sådan virker det

Ved hvert tjek slår en sonde værtsnavnet op, hvis du har angivet et, og åbner en TCP-forbindelse til porten. Porten er online, så snart forbindelsen accepteres; sonden lukker den så uden at sende noget. En forbindelse, der afvises eller får timeout, forsøges igen, op til det antal genforsøg, du tillader. Derefter kører OneUptime resultatet gennem monitorens kriterier.

```mermaid title="Hvad et porttjek måler"
sequenceDiagram
    participant P as Sonde
    participant D as DNS
    participant H as Vært
    P->>D: Slå værtsnavnet op
    D-->>P: Adresser
    P->>H: Åbn en TCP-forbindelse til porten
    H-->>P: Forbindelse accepteret
    Note over P,H: Den samlede forbindelsestid er opslaget plus forbindelsen
```

Sonden åbner kun TCP-forbindelser: en tjeneste, der kun lytter på UDP, som en SNMP-agent, kan ikke tjekkes med en port-monitor.

En katalogserver, der hænger, tager stadig imod forbindelser. For Active Directory, OpenLDAP og andre kataloger kan monitoren også [kræve et LDAP-svar](#katalogservere).

Når et tjek fejler, sporer sonden også ruten til værten og slår dens navn op og vedhæfter det, den fandt, til resultatet som **Netværkssti på fejltidspunktet**, så du kan se, hvor ruten brød sammen. En sonde, der har mistet sin egen netværksforbindelse, rapporterer intet resultat, så den kan ikke markere din tjeneste som offline.

## Før du starter

- **En rolle, der kan oprette monitorer**: Projektejer, Projektadministrator, Projektmedlem, Monitoradministrator eller Monitormedlem eller en brugerdefineret rolle med tilladelsen Create Monitor.
- **En sonde, der kan nå porten.** Dit projekts standardsonder vælges for hver ny monitor. Står der en firewall foran tjenesten, så tillad [OneUptime Clouds sonde-IP-adresser](/docs/configuration/ip-addresses) at forbinde til porten. En tjeneste på et privat netværk, som en database, har brug for en [brugerdefineret sonde](/docs/probe/custom-probe) i det netværk.

## Opret en port-monitor

:::steps
### Start en ny monitor

Gå til **Monitorer**, og klik på **Opret monitor**. Vælg **Port** under **Monitortype**.

### Angiv værten og porten

Angiv under **Værtsnavn eller IP-adresse** den vært, porten er på, som `db.example.com` eller `10.0.0.12`. Angiv portnummeret under **Port**, som `5432`.

### Navngiv den

**Navn** udfyldes ud fra det, du angav, som `db.example.com:5432`. Behold det, eller angiv dit eget, som `Orders database`, og klik så på **Næste**.

### Test den

Klik på **Test monitor**: testen starter på en sonde, der tjekker monitoren. Vælg en anden under **Vælg sonde**, hvis du vil, og klik så på **Kør test**. **Monitortestresultat** viser, om forbindelsen åbnede, og hvor lang tid hver del tog. Det fortæller også, hvilket kriterium svaret opfylder, og hvad der ville følge: status, hændelsen eller advarslen, og hvem der får besked.

### Gennemgå kriterierne

**Kriterier** starter med [standardkriterierne](#standardkriterier): offline, når porten ikke accepterer en forbindelse, online, når den gør. Ret dem efter behov, og klik så på **Næste**.

### Vælg sonder, og opret

Behold eller ret **Sonder** og **Overvågningsinterval** (det starter på **Hvert 5. minut**), og klik så på **Opret monitor**. Monitorens side åbner.
:::

## Konfigurationsmuligheder

| Felt | Standard | Hvad du angiver |
| --- | --- | --- |
| **Værtsnavn eller IP-adresse** | Ingen | Værten, som `example.com`, `192.168.1.1` eller `2001:db8::1`. Angiv kun værten, uden `http://`. |
| **Port** | Ingen | Den TCP-port, der forbindes til, fra `1` til `65535`. |
| **Kræv et LDAP-svar** | Fra | Om [kataloget bag porten](#katalogservere) skal svare. Vises for portene `389`, `636`, `3268` og `3269`. |
| **Anmodningstimeout (sekunder)** (under **Flere felter**) | `60` | Hvor længe ét forsøg må tage, DNS-opslaget og TCP-forbindelsen tilsammen. Maksimum er 60 sekunder. |
| **Genforsøg ved fejl** (under **Flere felter**) | Sondens standard, som regel `3` | Hvor mange gange et mislykket forsøg gentages. Maksimum er 3. |

**Genforsøg ved fejl** tæller genforsøg _efter_ det første forsøg, så `0` kører tjekket én gang og `2` op til tre gange. Står feltet tomt, bruges sondens standard: 3, medmindre sondens `PROBE_MONITOR_RETRY_LIMIT` siger andet. Hver fejl forsøges igen, timeouts medregnet, med en pause på et sekund mellem forsøgene. En vellykket forbindelse, der tog længere end 10 sekunder, tjekkes også igen.

Almindelige porte:

| Port | Tjeneste |
| --- | --- |
| `22` | SSH |
| `25` | SMTP |
| `80` | HTTP |
| `389` | LDAP |
| `443` | HTTPS |
| `636` | LDAP over TLS |
| `3306` | MySQL |
| `5432` | PostgreSQL |
| `6379` | Redis |
| `27017` | MongoDB |

> [!NOTE]
> Mange hostingudbydere blokerer udgående SMTP, og bag sådan en blokering ser enhver mailserver ud til at være nede. Når et tjek af port `25` på en offentlig adresse får timeout på en sonde, der ikke kan sende ping, prøver sonden derfor mailserverne hos Google, Microsoft og Apple. Tjekket tæller kun som online, hvis heller ingen af dem svarer, og sonden ikke har nået nogen offentlig mailserver, siden den startede. For pålideligt at tjekke port `25` på en mailserver kører du monitoren på en [brugerdefineret sonde](/docs/probe/custom-probe), der må forbinde til den.

## Katalogservere

En katalogserver, der hænger, tager stadig imod forbindelser, så dens port ser online ud, mens ingen kan logge ind. Med **Kræv et LDAP-svar** slået til er porten først online, når kataloget bag den har svaret. Afkrydsningsfeltet vises under porten for `389` og `636` og for `3268` og `3269`, som er portene for et Active Directorys globale katalog.

Når porten har accepteret forbindelsen, spørger sonden efter katalogets rodpost, hvilket ikke kræver login. En afvisning tæller også som et svar, for eksempel fra et katalog, der intet viser før et login. Tjekket fejler, når:

- Der ikke kommer noget svar inden for **Anmodningstimeout (sekunder)**, som dækker DNS-opslaget, forbindelsen og svaret tilsammen. Så er **Timeout for anmodning** også sand.
- Serveren lukker forbindelsen uden et svar eller sender noget, der ikke er LDAP.
- Kataloget svarer, at det har for travlt eller ikke er tilgængeligt.

På portene `636` og `3269` spørger sonden over TLS 1.2 eller nyere og på alle andre porte uden TLS. Den kontrollerer ikke certifikatet: det gør en [SSL-certifikatmonitor](/docs/monitor/ssl-certificate-monitor). [Forbindelsestiderne](#forbindelsestider) omfatter ikke svaret.

En brugerdefineret sonde, der er for gammel til at spørge, lader tjekket fejle og siger det: [opdater den](/docs/probe/custom-probe#opdater-en-sonde).

## Forbindelsestider

For et værtsnavn måler sonden tjekket i to faser:

| Fase | Fra | Til |
| --- | --- | --- |
| **DNS-opslag** | Starten af tjekket | Det første TCP-forbindelsesforsøg |
| **TCP-forbindelse** | Det første TCP-forbindelsesforsøg | At forbindelsen accepteres, inklusive den tid, der går med at skifte mellem IPv6- og IPv4-adresser |

**Samlet forbindelsestid (DNS + TCP)** løber fra starten af tjekket, til forbindelsen accepteres. Det er også port-monitorens svartid, så eksisterende kriterier, advarsler og diagrammer, der bruger svartiden, fortsætter med at virke.

Når målet er en IP-adresse, er der intet DNS-opslag, så den fase udelades. Tjekresultater fra før fasetiderne fandtes, viser kun den samlede forbindelsestid.

## Overvågningskriterier

Kriterier afgør, hvornår porten tæller som online, forringet eller offline, og om det erklærer en hændelse eller opretter en advarsel. Hvert kriterium tjekker et eller flere filtre:

| Filter | Betingelser | Hvad det tjekker |
| --- | --- | --- |
| **Er online** | **Sand**, **Falsk** | Om porten accepterede en forbindelse, og kataloget bag den svarede, hvis monitoren [kræver det](#katalogservere). |
| **Total Connection Time (DNS + TCP) (in ms)** | **Større end**, **Mindre end**, **Større end eller lig med**, **Mindre end eller lig med** | Hele forbindelsestiden, inklusive DNS-opslaget for et værtsnavn. |
| **DNS-opslagstid for port (i ms)** | **Større end**, **Mindre end**, **Større end eller lig med**, **Mindre end eller lig med** | DNS-opslaget før det første TCP-forsøg. Det har ingen værdi, når målet er en IP-adresse. |
| **TCP-forbindelsestid for port (i ms)** | **Større end**, **Mindre end**, **Større end eller lig med**, **Mindre end eller lig med** | Fra det første TCP-forsøg, til forbindelsen accepteres, inklusive skift mellem IPv6 og IPv4. |
| **Timeout for anmodning** | **Sand**, **Falsk** | Om DNS-opslaget eller TCP-forbindelsen overskred timeout ved hvert forsøg. |

Et kriterium for DNS-opslagstid har intet at evaluere, når målet er en IP-adresse. Til kriterier, der skal virke med både værtsnavne og IP-adresser, bruger du totaltiden eller TCP-forbindelsestiden.

Med to eller flere filtre afgør **Matchbetingelse**, om **Alle** skal matche, eller om **Enhver** enkelt er nok. Et kriteriums **Handlinger** afgør, hvad det gør: ændrer monitorstatus, opretter en advarsel, erklærer en hændelse eller flere af dem.

### Standardkriterier

En ny port-monitor starter med to kriterier:

- **Offline** — porten accepterer ikke en forbindelse efter alle genforsøg. Monitoren markeres som **Offline**, og der oprettes en hændelse med navnet "_monitornavn_ er offline". Hændelsen løser sig selv, når porten accepterer forbindelser igen.
- **Oppe** — porten accepterer en forbindelse. Monitoren markeres som **I drift**.

Kriterier tjekkes fra top til bund, og det første, der matcher, afgør, hvad der sker. Når intet matcher, viser monitoren sin standardstatus: **I drift**, medmindre du vælger en anden under **Flere felter** under kriterierne.

### Evaluering over en periode

**Evaluér disse kriterier over en periode** er et afkrydsningsfelt under et filter, der tilbydes for **Er online**, **Total Connection Time (DNS + TCP) (in ms)**, **DNS-opslagstid for port (i ms)**, **TCP-forbindelsestid for port (i ms)** og **Timeout for anmodning**. Slå det til for at bedømme et vindue af tidligere tjek i stedet for kun det seneste: vælg en aggregering under **Evaluér** og et vindue fra 2 minutter til 24 timer under **For de seneste**.

| Aggregering | Matcher, når |
| --- | --- |
| **Gennemsnit**, **Sum**, **Maksimumværdi**, **Minimumværdi**, **Percentil** | Den værdi over vinduet opfylder betingelsen, for eksempel p95-svartiden. Kun numeriske filtre. |
| **Alle værdier** | Hvert tjek i vinduet opfylder betingelsen. |
| **Vilkårlig værdi** | Mindst ét tjek i vinduet opfylder betingelsen. |
| **Antal**, **Procentdel**, **Statusskift** | Hvor mange kontroller der opfyldte betingelsen, deres andel, eller hvor ofte de skiftede mellem at opfylde den og ikke at opfylde den, sammenlignes med tallet, der er angivet nedenunder. |
| **Forrige kontrol** | Denne kontrol sammenlignet med sondens forrige kontrol, som angivet under **Ændring fra den forrige kontrol**: fx en svartid, der ligger mere end 50 % over den. Et filter, der er sandt eller falsk, matcher ved den kontrol, der begyndte at opfylde betingelsen. |

**Alle værdier** matcher først, når vinduet virkelig er dækket af data. En monitor, der lige er oprettet, eller en, hvis tjek ikke længere er blevet registreret, har ikke nok historik til at sige noget om de seneste N minutter, så kriteriet venter i stedet for at matche på den ene måling, det har. **Vilkårlig værdi** er indstillingen for "sig det med det samme, når et enkelt tjek overskrider grænsen" og udløses stadig med det samme.

**Timeout for anmodning** er ikke et tal, OneUptime registrerer. OneUptime registrerer derfor, om filteret passede ved hvert tjek, og bedømmer vinduet ud fra den registrering med **Alle værdier** eller **Vilkårlig værdi**. Eller OneUptime tæller den med **Antal**, **Procentdel** eller **Statusskift**. Med **Forrige kontrol** matcher filteret ved den kontrol, hvor det begyndte at matche.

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
| Offline, når porten er lukket | **Er online** | **Falsk** | — |
| Advar, når det går langsomt at forbinde | **Total Connection Time (DNS + TCP) (in ms)** | **Større end** | `500` |
| Markér tjenesten som forringet, når den er langsom til at forbinde | **Total Connection Time (DNS + TCP) (in ms)** | **Større end** | `200` |
| Advar, når DNS er langsom | **DNS-opslagstid for port (i ms)** | **Større end** | `100` |
| Advar, når TCP-handshaket er langsomt | **TCP-forbindelsestid for port (i ms)** | **Større end** | `250` |

## Fejlfinding

:::details Tjenesten kører, men monitoren siger offline
Sonden kunne ikke åbne en forbindelse: en firewall dropper den, tjenesten lytter kun på en privat grænseflade, eller porten er forkert. Hændelsens grundårsag og **Overvågningslogs** på monitoren viser fejlen, og **Netværkssti på fejltidspunktet** viser, hvor langt ruten nåede. Lad sonderne komme gennem firewallen, eller brug en [brugerdefineret sonde](/docs/probe/custom-probe) inde i netværket.
:::

:::details DNS-opslagstiden er altid tom
Målet er en IP-adresse, så der er intet at slå op. Brug i stedet **Total Connection Time (DNS + TCP) (in ms)** eller **TCP-forbindelsestid for port (i ms)**.
:::

:::details Jeg skal tjekke en UDP-tjeneste
Port-monitorer åbner kun TCP-forbindelser. Til en DNS-server bruger du en [DNS-monitor](/docs/monitor/dns-monitor), og til en tidsserver på UDP-port 123 en [NTP-monitor](/docs/monitor/ntp-monitor). Begge sender rigtige forespørgsler.
:::

## Næste skridt

:::cards
- [Ping-monitor](/docs/monitor/ping-monitor): Tjek, at selve værten kan nås.
- [SSL-certifikat-monitor](/docs/monitor/ssl-certificate-monitor): Tjek certifikatet på en TLS-port.
- [Databasetilstands-monitor](/docs/monitor/database-health-monitor): Gå videre end en åben port, og hold øje med en databases tilstand.
- [Brugerdefinerede sonder](/docs/probe/custom-probe): Tjek porte på dit eget netværk.
:::
