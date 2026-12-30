# Webbplatsövervakning

En webbplatsmonitor kontrollerar att en webbsida svarar. Vid varje kontroll begär en sond sidans URL, och monitorn går offline och deklarerar en incident när sidan inte svarar eller svarar med ett fel. För att anropa en slutpunkt med en metod, huvuden eller en kropp använder du i stället en [API-monitor](/docs/monitor/api-monitor).

> [!TIP]
> Ny här? Följ guiden först: [Få veta när din webbplats eller ditt API går ner](/docs/guides/website-down).

:::cards
- [Skapa monitorn](#skapa-en-webbplatsmonitor): Sex steg i instrumentpanelen.
- [Konfigurationsalternativ](#konfigurationsalternativ): URL-platshållare, omdirigeringar, certifikat, tidsgränser och återförsök.
- [Övervakningskriterier](#övervakningskriterier): Vad som från början räknas som uppe eller nere.
- [Felsökning](#felsökning): När monitorn och din webbläsare inte håller med varandra.
:::

## Så fungerar det

Vid varje kontroll begär en sond URL:en, följer omdirigeringar och registrerar vad som kom tillbaka: statuskoden, svarstiden, huvudena och, när ett kriterium behöver den, kroppen. En begäran som misslyckas, når tidsgränsen, svarar med status `4xx` eller `5xx` eller tar längre än 10 sekunder görs om, upp till det antal återförsök du tillåter. Det sker inte när monitorns kriterier godtar svaret som det är. Sedan kör OneUptime resultatet genom monitorns kriterier.

```mermaid title="En kontroll av en webbplats"
flowchart TB
    subgraph probe["På sonden"]
        direction TB
        request["Begär URL:en"] --> answer{"Snabbt svar<br/>under 400?"}
        answer -->|"Nej, återförsök kvar"| request
    end
    answer -->|"Ja, eller inga återförsök kvar"| criteria{"Kriterier,<br/>uppifrån och ned"}
    criteria -->|"Inget svar, 4xx eller 5xx"| down["Offline, incident deklarerad"]
    criteria -->|"2xx eller 3xx"| up["Fungerar"]
```

När inget av monitorns kriterier läser svarets kropp (ett filter **Svarstext** eller **JavaScript-uttryck**) skickar sonden en begäran `HEAD` i stället för en `GET`, och upprepar den som `GET` om servern avvisar `HEAD`. Serverns åtkomstloggar kan visa vilken som helst av dem. När en server har svarat `HEAD` med `405` eller `501` skickar den monitorn `GET` direkt under den närmaste timmen. En monitor vars kriterier bara räknar en felstatus som online, som `401` från en sida bakom en inloggning, skickar alltid `GET`.

Sonden kontrollerar webbplatsens certifikat som en webbläsare gör, även om utfärdaren har återkallat det. Ett återkallat certifikat får kontrollen att misslyckas precis som ett utgånget: monitorn går offline, och felorsaken säger att certifikatet har återkallats. **Tillåt självsignerade certifikat** stänger av de här kontrollerna för monitorns eget värdnamn.

En sond som har förlorat sin egen nätverksanslutning rapporterar inget resultat, så den kan inte markera din webbplats som offline.

## Innan du börjar

- **En roll som kan skapa monitorer**: Projektägare, Projektadministratör, Projektmedlem, Monitoradministratör eller Monitormedlem, eller en anpassad roll med behörigheten Create Monitor.
- **En sond som når webbplatsen.** Projektets standardsonder väljs för varje ny monitor. Om en brandvägg står framför webbplatsen tillåter du [OneUptime Clouds sond-IP-adresser](/docs/configuration/ip-addresses). Kontrollerna bär `User-Agent` `OneUptime-Probe/<version>`, så ett botfilter kan släppa in dem på namnet `OneUptime-Probe`. Vilken klient som helst kan skicka det namnet, så gå efter adresserna där du känner till dem. En webbplats i ett privat nätverk behöver en [anpassad sond](/docs/probe/custom-probe) i det nätverket, som får nå privata adresser: se [Åtkomst till privat nätverk](/docs/self-hosted/private-network-access).

## Skapa en webbplatsmonitor

:::steps
### Börja en ny monitor

Gå till **Monitorer** och klicka på **Skapa monitor**. Välj **Webbplats** under **Monitortyp**.

### Ange URL:en

Ange sidans fullständiga adress under **Webbplats-URL**, inklusive `https://`, som `https://example.com`.

### Namnge den

**Namn** fylls i utifrån det du angav, som `example.com`. Behåll det eller ange ett eget, som `Marketing site`, och klicka sedan på **Nästa**.

### Testa den

För att ändra omdirigeringar, certifikat, tidsgränsen eller återförsök öppnar du **Fler fält** under **Monitor-mål** (se [Konfigurationsalternativ](#konfigurationsalternativ)). Klicka på **Testa monitor**: testet börjar på en sond som kontrollerar monitorn. Välj en annan under **Välj sond** om du vill, och klicka sedan på **Kör test**. **Resultat av övervakningstest** visar vad sonden fick tillbaka. Det säger också vilket kriterium svaret uppfyller och vad som skulle följa: statusen, incidenten eller larmet, och vem som får besked.

### Gå igenom kriterierna

**Kriterier** börjar med [standardkriterierna](#standardkriterier): offline när webbplatsen inte svarar eller svarar med ett fel, online vid varje status `2xx` eller `3xx`. Ändra dem vid behov och klicka sedan på **Nästa**.

### Välj sonder och skapa

Behåll eller ändra **Sonder** och **Övervakningsintervall** (det börjar på **Var 5:e minut**) och klicka sedan på **Skapa monitor**. Monitorns sida öppnas.
:::

## Konfigurationsalternativ

### Webbplats-URL

Sidan som ska kontrolleras, som fullständig URL med schema: `https://example.com`, `https://example.com/pricing` eller `http://example.com:8080/health`. Du kan lägga in en [övervakningshemlighet](/docs/monitor/monitor-secrets) i URL:en som `{{monitorSecrets.NAME}}`, till exempel en token i frågesträngen. Felet från en misslyckad kontroll nämner bara URL:ens schema, värd och port, som `https://example.com`, så hemligheten visas aldrig.

### Dynamiska URL-platshållare

När ett CDN eller en cachande proxy står framför webbplatsen kan en sond få svar från cachen i stället för från din server. För att komma förbi cachen lägger du till en platshållare i URL:en; sonden ersätter den med ett nytt värde vid varje kontroll.

| Platshållare | Ersätts med | Exempelvärde |
| --- | --- | --- |
| `{{timestamp}}` | Aktuell Unix-tid i sekunder | `1719500000` |
| `{{random}}` | En slumpmässig, unik sträng på 32 hexadecimala tecken | `3f2b8c1d9e7a4b6c8d0e1f2a3b4c5d6e` |

En URL med en platshållare:

```text
https://example.com/health?cb={{timestamp}}
```

Vad sonden begär vid två kontroller med fem minuters mellanrum:

```text
https://example.com/health?cb=1719500000
https://example.com/health?cb=1719500300
```

Använd `{{random}}` på samma sätt: `https://example.com/health?nocache={{random}}`.

### Fler fält

De här inställningarna är hopfällda under **Fler fält**, i **Monitor-mål**. Den hopfällda rubriken nämner dem och visar vilka du har ändrat.

| Fält | Standard | Vad det gör |
| --- | --- | --- |
| **Följ inte omdirigeringar** | Av | Bedöm det första svaret i stället för att följa omdirigeringar. Se [nedan](#följ-inte-omdirigeringar). |
| **Tillåt självsignerade certifikat** | Av | Hoppa över valideringen av TLS-certifikatet för monitorns eget värdnamn. |
| **Använd klientcertifikat (mTLS)** | Av | Visa upp ett klientcertifikat och en privat nyckel. Se [Klientcertifikat (mTLS)](#klientcertifikat-mtls). |
| **Begärandetimeout (sekunder)** | `60` | Hur länge varje försök får vänta. Maxvärdet är 60 sekunder. |
| **Återförsök vid misslyckande** | Sondens standard, oftast `3` | Hur många gånger ett misslyckat försök görs om. Maxvärdet är 3. Se [Återförsök och tidsgränser](#återförsök-och-tidsgränser). |

#### Följ inte omdirigeringar

Som standard följer sonden omdirigeringar (`301`, `302`, `303`, `307` och `308`), upp till 10 av dem, och bedömer sidan den hamnar på. Slå på **Följ inte omdirigeringar** för att i stället bedöma själva omdirigeringssvaret, till exempel för att kontrollera att `http://` omdirigerar till `https://`. [Standardkriterierna](#standardkriterier) räknar ett omdirigeringssvar som online.

**Tillåt självsignerade certifikat** följer omdirigeringar som stannar på monitorns eget värdnamn. En omdirigering till ett annat värdnamn verifieras som vanligt.

#### Klientcertifikat (mTLS)

Om webbplatsen kräver ömsesidig TLS slår du på **Använd klientcertifikat (mTLS)** och fyller i:

| Fält | Vad du anger |
| --- | --- |
| **Klientcertifikat (PEM)** | Det PEM-kodade klientcertifikat som visas upp. |
| **Privat klientnyckel (PEM)** | Den matchande PEM-kodade privata nyckeln. |
| **Lösenfras för privat klientnyckel** | Valfritt. Lösenfrasen, bara om den privata nyckeln är krypterad. |

Det motsvarar curls flaggor `--cert` och `--key`:

```bash
curl --cert client.crt --key client.key https://example.com/health
```

För att hålla nyckeln utanför monitorns inställningar sparar du certifikatet och nyckeln som [övervakningshemligheter](/docs/monitor/monitor-secrets) och anger `{{monitorSecrets.NAME}}` i de här fälten. Hemligheter fylls i på servern, och deras värden visas aldrig i instrumentpanelen.

Klientcertifikatet visas bara upp så länge begäran stannar på monitor-URL:ens ursprung (samma schema, värd och port). Efter en omdirigering till ett annat ursprung fortsätter sonden utan det.

#### Återförsök och tidsgränser

**Återförsök vid misslyckande** räknar återförsök _efter_ det första försöket, så `0` kör kontrollen en gång och `2` upp till tre gånger. Lämnas fältet tomt används sondens standard: 3, om inte sondens `PROBE_MONITOR_RETRY_LIMIT` säger något annat. Sonden väntar en sekund mellan försöken. En kontroll måste rymmas i 90 % av övervakningsintervallet: varje försök får hela **Begärandetimeout (sekunder)**, eller den tid som är kvar när den är kortare, och ett misslyckat försök görs om bara när det finns tid kvar för ett lika långt. En monitor som kontrolleras varje minut får med standardvärdet 60 sekunder ett enda försök på 54 sekunder när ingenting svarar.

Dessa fel görs om: anslutningsfel, tidsgränser, svar `4xx` och `5xx` och svar som är långsammare än 10 sekunder. Dessa görs inte om, eftersom ett nytt försök inte kan ändra dem: en ogiltig eller blockerad URL, fler än 10 omdirigeringar och ett svar större än 512 KiB. Det görs inte heller för en status `4xx` eller `5xx` som dina kriterier räknar som online, som `401` från en sida bakom en inloggning eller `404` från en adress som ska förbli borta. Ett svar som är långsammare än 10 sekunder görs om bara när ett kriterium läser svarstiden.

## Övervakningskriterier

Kriterier avgör när webbplatsen räknas som online, försämrad eller offline, och om det deklarerar en incident eller skapar ett larm. Varje kriterium kontrollerar ett eller flera filter:

| Filter | Villkor | Vad det kontrollerar |
| --- | --- | --- |
| **Är online** | **Sant**, **Falskt** | Om webbplatsen svarade alls, oavsett statuskod. |
| **Statuskod för svar** | **Lika med**, **Inte lika med**, **Större än**, **Mindre än**, **Större än eller lika med**, **Mindre än eller lika med** | HTTP-statuskoden. |
| **Svarstid (i ms)** | **Större än**, **Mindre än**, **Större än eller lika med**, **Mindre än eller lika med** | Hur lång tid begäran tog, omdirigeringar inräknade. |
| **Svarstext** | **Innehåller**, **Innehåller inte** | Text i svarets kropp. Jämförelsen skiljer på versaler och gemener. |
| **Svarshuvud** | **Innehåller**, **Innehåller inte** | Om svaret har ett huvud med det här namnet. Ange namnet med gemener, som `x-cache`. |
| **Värde för svarshuvud** | **Innehåller**, **Innehåller inte** | Om ett huvud har exakt det här värdet, jämfört med gemener, som `no-store`. |
| **JavaScript-uttryck** | **Utvärderas till sant** | Ett uttryck över svaret. Se [JavaScript-uttryck](/docs/monitor/javascript-expression). |
| **Är begärandetimeout** | **Sant**, **Falskt** | Om begäran nådde tidsgränsen vid varje försök. |

**Lägg till kriterier** lägger till ett kriterium som redan är namngivet efter sitt filter, till exempel _Response Time (in ms) is above 3000_. Namnet ändras med filtren tills du skriver ett eget. En beskrivning är valfri: för att lägga till en öppnar du kriteriets **Inställningar**.

Med två eller fler filter avgör **Matchningsvillkor** om **Alla** måste matcha eller om **Valfri** av dem räcker. Ett kriteriums **Åtgärder** avgör vad det gör: ändrar monitorns status, skapar ett larm, deklarerar en incident eller flera av dessa.

### Standardkriterier

En ny webbplatsmonitor börjar med två kriterier, så den fungerar utan att du ändrar något:

- **Offline** — webbplatsen svarar inte, eller svarar med en statuskod på `400` eller högre (eller under `200`). Monitorn markeras som **Offline** och en incident skapas. Incidenten löser sig själv när webbplatsen är tillbaka.
- **Uppe** — webbplatsen svarar med valfri statuskod `2xx` eller `3xx`, som `200`, `204` eller `301`. Monitorn markeras som **Fungerar**.

I listan över kriterier är de namngivna efter monitorn: "Kontrollera om _monitornamn_ är offline" och "Kontrollera om _monitornamn_ är online".

En sida som svarar `204 No Content`, eller en omdirigering du bevakar med **Följ inte omdirigeringar** påslaget, räknas alltså som uppe. Om bara en statuskod betyder frisk för dig ändrar du båda kriterierna på monitorns sida **Konfiguration → Kriterier**: till exempel **Statuskod för svar** / **Lika med** / `200` i online-kriteriet och **Inte lika med** / `200` i offline-kriteriet, i stället för de två statuskodsfilter som vart och ett har.

Kriterier kontrolleras uppifrån och ned, och det första som matchar avgör vad som händer.

När inget matchar faller monitorn tillbaka på sin standardstatus: **Fungerar**, om du inte väljer en annan under **Fler fält** under kriterierna. Den hopfällda rubriken för **Fler fält** visar vilken status det är.

Monitorer som skapades innan OneUptime ändrade dessa standarder behåller de kriterier de skapades med, och räknar bara `200` som online. Monitorer som skapas via API:et eller Terraform använder de kriterier du skickar.

### Utvärdering över en tidsperiod

**Utvärdera dessa kriterier över en tidsperiod** är en kryssruta under ett filter, som erbjuds för **Är online**, **Statuskod för svar**, **Svarstid (i ms)**, **Svarstext**, **Svarshuvud**, **Värde för svarshuvud**, **JavaScript-uttryck** och **Är begärandetimeout**. Slå på den för att bedöma ett fönster av tidigare kontroller i stället för bara den senaste: välj en aggregering under **Utvärdera** och ett fönster från 2 minuter till 24 timmar under **Under de senaste**.

| Aggregering | Matchar när |
| --- | --- |
| **Genomsnitt**, **Summa**, **Maxvärde**, **Minvärde**, **Percentil** | Det värdet över fönstret uppfyller villkoret, till exempel p95-svarstiden. Bara numeriska filter. |
| **Alla värden** | Varje kontroll i fönstret uppfyller villkoret. |
| **Minst ett värde** | Minst en kontroll i fönstret uppfyller villkoret. |
| **Antal**, **Procentandel**, **Statusbyten** | Hur många kontroller som uppfyllde villkoret, deras andel eller hur ofta de växlade mellan att uppfylla det och inte, jämförs med talet som anges under. |
| **Föregående kontroll** | Den här kontrollen jämförd med sondens föregående kontroll, som angivet under **Förändring från föregående kontroll**: till exempel en svarstid som ligger mer än 50 % över den. Ett filter som är sant eller falskt matchar vid den kontroll som började uppfylla villkoret. |

**Alla värden** matchar först när fönstret verkligen täcks av data. En monitor som just skapats, eller en vars kontroller slutade registreras, har inte tillräcklig historik för att säga något om de senaste N minuterna, så kriteriet väntar i stället för att matcha på den enda mätning det har. **Minst ett värde** är inställningen för "säg till direkt när en enda kontroll går över gränsen" och utlöses fortfarande omedelbart.

En body, en header, ett headervärde eller ett uttryck är inte ett tal som OneUptime registrerar. För de filtren och för **Är begärandetimeout** registrerar OneUptime därför om filtret matchade vid varje kontroll, och bedömer fönstret utifrån den registreringen med **Alla värden** eller **Minst ett värde**. Eller så räknar OneUptime den med **Antal**, **Procentandel** eller **Statusbyten**. Så tar sig en monitor igenom en omstart. En app som startar kan svara `200` med en tillfällig sida som `Application starting...`; med **Alla värden** sätter ett filter **Svarstext** som letar efter appens titel monitorn offline först när den tillfälliga sidan har varat hela fönstret. Med **Föregående kontroll** matchar filtret vid den kontroll då det började matcha.

Gör fönstret längre än övervakningsintervallet så att det rymmer flera kontroller: en monitor som kontrolleras var 5:e minut har bara en kontroll i varje fönster på 5 minuter.

**Om ingen data** avgör vad som händer så länge fönstret inte kan bära kriteriet:

| Alternativ | Vad som händer | Använd det för |
| --- | --- | --- |
| **Ignore** (standard) | Kriteriet matchar inte. | Vanliga tröskellarm. |
| **Utlösare** | Den saknade datan räknas som problemet. | Kontroller där tystnad i sig är ett fel. |
| **Treat As Zero** | Fönstret jämförs som en enda nolla. | Räknare där inga händelser verkligen betyder noll. |

### Exempelkriterier

| Mål | Filter | Villkor | Värde |
| --- | --- | --- | --- |
| Markera webbplatsen som försämrad när den är långsam | **Svarstid (i ms)** | **Större än** | `3000` |
| Fånga en felsida som levereras med `200` | **Svarstext** | **Innehåller inte** | `Welcome` |
| Kontrollera att ett CDN-huvud finns | **Svarshuvud** | **Innehåller** | `x-cache` |
| Godta bara `200` som frisk | **Statuskod för svar** | **Lika med** | `200` |

För att ta dig igenom en omstart slår du på **Utvärdera dessa kriterier över en tidsperiod** för filtret på svarstexten och väljer **Alla värden** över 15 minuter.

## Felsökning

:::details Monitorn är offline, men webbplatsen laddas i min webbläsare
Sonden fick ett annat svar än din webbläsare. Incidentens rotorsak och **Övervakningsloggar** på monitorn visar vad sonden såg. Vanliga orsaker:

- En brandvägg eller ett botfilter blockerar sonderna. Tillåt [OneUptime Clouds sond-IP-adresser](/docs/configuration/ip-addresses). Ett botfilter kan också släppa in kontrollerna på den `User-Agent` de bär, `OneUptime-Probe/<version>`.
- Webbplatsen nås bara i ditt nätverk. Använd en [anpassad sond](/docs/probe/custom-probe) inuti det.
- Certifikatet är självsignerat eller från en privat certifikatutfärdare. Slå på **Tillåt självsignerade certifikat**, eller övervaka certifikatet separat med en [SSL-certifikatmonitor](/docs/monitor/ssl-certificate-monitor).
:::

:::details Kontrollen misslyckas med "Remote response exceeded the allowed size."
Sonden läser högst 512 KiB av ett svar, och den här sidan är större. Peka monitorn mot en mindre sida, som en hälsoslutpunkt, eller ta bort filtren **Svarstext** och **JavaScript-uttryck** så att sonden bara behöver huvudena.
:::

:::details Kontrollen misslyckas med "Monitor target exceeded 10 redirects."
URL:en omdirigerar mer än 10 gånger, oftast i en slinga. Öppna URL:en med `curl -IL` för att se kedjan, och peka monitorn mot sidan där kedjan borde sluta.
:::

:::details Kontrollen misslyckas med ett meddelande om en privat nätverksadress
URL:en slås upp till en privat adress, och sonden som körde kontrollen får inte nå privata adresser. På en egen sond slår du på det med `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS`: se [Åtkomst till privat nätverk](/docs/self-hosted/private-network-access).
:::

## Nästa steg

:::cards
- [API-övervakning](/docs/monitor/api-monitor): Anropa en slutpunkt med en metod, huvuden och en kropp.
- [Övervakning av SSL-certifikat](/docs/monitor/ssl-certificate-monitor): Få en varning innan webbplatsens certifikat går ut.
- [Övervakningshemligheter](/docs/monitor/monitor-secrets): Håll tokens och nycklar utanför monitorinställningarna.
- [Incidenter](/docs/incidents/index): Vad som händer efter att monitorn har deklarerat en.
:::
