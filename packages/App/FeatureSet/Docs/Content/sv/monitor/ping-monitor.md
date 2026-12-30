# Ping-övervakning

En ping-monitor kontrollerar att en värd svarar på ping (ICMP-ekobegäranden) och mäter tur och retur-tiden, paketförlusten och jittret. Använd den för servrar, routrar, brandväggar och andra enheter som du når via värdnamn eller IP-adress.

:::cards
- [Skapa monitorn](#skapa-en-ping-monitor): Sex steg i instrumentpanelen.
- [Konfigurationsalternativ](#konfigurationsalternativ): Värden, tidsgränsen och återförsök.
- [Övervakningskriterier](#övervakningskriterier): Nåbarhet, latens, paketförlust och jitter.
- [Felsökning](#felsökning): När värden är uppe men monitorn säger offline.
:::

## Så fungerar det

Vid varje kontroll skickar en sond fem ekobegäranden till värden, med en femtedels sekund mellan dem. Om minst ett svar kommer tillbaka är värden online, och sonden registrerar den genomsnittliga tur och retur-tiden som svarstid, tillsammans med paketförlusten, jittret och det snabbaste och långsammaste svaret. Om inget svar kommer tillbaka försöker sonden igen, upp till det antal återförsök du tillåter. Sedan kör OneUptime resultatet genom monitorns kriterier.

```mermaid title="En kontroll av en värd"
flowchart TB
    send["Skicka 5 ekobegäranden"] --> reply{"Något svar?"}
    reply -->|"Ja"| measure["Registrera tur och retur-tid,<br/>paketförlust och jitter"]
    reply -->|"Nej, återförsök kvar"| send
    reply -->|"Nej, inga återförsök kvar"| trace["Spåra nätverksvägen"]
    measure --> criteria["Kontrollera kriterierna"]
    trace --> criteria
```

När en kontroll misslyckas spårar sonden också vägen till värden och slår upp dess namn, och bifogar det den hittade till resultatet som **Nätverksväg vid felet**, så att du ser var vägen bröts.

> [!NOTE]
> Vissa värdleverantörer blockerar ICMP på de maskiner där en sond körs. En sond som inte kan skicka ping alls ansluter i stället till TCP-port `80` på värden. En värd som accepterar eller avvisar anslutningen är online, och en som slutar svara där är offline. Paketförlust och jitter mäts då inte.

En sond som har förlorat sin egen nätverksanslutning rapporterar inget resultat, så den kan inte markera din värd som offline.

## Innan du börjar

- **En roll som kan skapa monitorer**: Projektägare, Projektadministratör, Projektmedlem, Monitoradministratör eller Monitormedlem, eller en anpassad roll med behörigheten Create Monitor.
- **En sond som når värden**, med ICMP tillåtet på vägen. Projektets standardsonder väljs för varje ny monitor. Om en brandvägg står framför värden tillåter du ICMP-ekobegäranden från [OneUptime Clouds sond-IP-adresser](/docs/configuration/ip-addresses). En värd i ett privat nätverk behöver en [anpassad sond](/docs/probe/custom-probe) i det nätverket.

## Skapa en ping-monitor

:::steps
### Börja en ny monitor

Gå till **Monitorer** och klicka på **Skapa monitor**. Välj **Ping** under **Monitortyp**.

### Ange värden

Ange under **Värdnamn eller IP-adress** värdnamnet eller den IPv4- eller IPv6-adress som ska pingas, som `example.com` eller `192.168.1.1`. Ange bara värden, utan `http://` och utan port.

### Namnge den

**Namn** fylls i utifrån det du angav, som `example.com`. Behåll det eller ange ett eget, som `Core router`, och klicka sedan på **Nästa**.

### Testa den

Klicka på **Testa monitor**: testet börjar på en sond som kontrollerar monitorn. Välj en annan under **Välj sond** om du vill, och klicka sedan på **Kör test**. **Resultat av övervakningstest** visar de tur och retur-tider och den paketförlust som sonden såg. Det säger också vilket kriterium svaret uppfyller och vad som skulle följa: statusen, incidenten eller larmet, och vem som får besked.

### Gå igenom kriterierna

**Kriterier** börjar med [standardkriterierna](#standardkriterier): offline när värden inte svarar, online när den gör det. Ändra dem vid behov och klicka sedan på **Nästa**.

### Välj sonder och skapa

Behåll eller ändra **Sonder** och **Övervakningsintervall** (det börjar på **Var 5:e minut**) och klicka sedan på **Skapa monitor**. Monitorns sida öppnas.
:::

## Konfigurationsalternativ

| Fält | Standard | Vad du anger |
| --- | --- | --- |
| **Värdnamn eller IP-adress** | Ingen | Värden som ska pingas, som `example.com`, `192.168.1.1` eller `2001:db8::1`. Ett värdnamn slås upp vid varje kontroll, så monitorn följer DNS-ändringar. |
| **Begärandetimeout (sekunder)** (under **Fler fält**) | `5` | Hur länge det väntas på ett svar vid varje försök, efter dess sista ekobegäran. Maxvärdet är 60 sekunder. |
| **Återförsök vid misslyckande** (under **Fler fält**) | Sondens standard, oftast `3` | Hur många gånger ett misslyckat försök görs om. Maxvärdet är 3. |

**Återförsök vid misslyckande** räknar återförsök _efter_ det första försöket, så `0` kör kontrollen en gång och `2` upp till tre gånger. Lämnas fältet tomt används sondens standard: 3, om inte sondens `PROBE_MONITOR_RETRY_LIMIT` säger något annat. Varje fel görs om, tidsgränser inräknade, med en paus på en sekund mellan försöken. En lyckad kontroll vars svar tog längre än 10 sekunder kontrolleras också igen.

För att bevaka en fast IP-adress och aldrig ett värdnamn kan du i stället använda en [IP-monitor](/docs/monitor/ip-monitor). Den kör samma kontroll.

## Övervakningskriterier

Kriterier avgör när värden räknas som online, försämrad eller offline, och om det deklarerar en incident eller skapar ett larm. Varje kriterium kontrollerar ett eller flera filter:

| Filter | Villkor | Vad det kontrollerar |
| --- | --- | --- |
| **Är online** | **Sant**, **Falskt** | Om minst en ekobegäran fick svar. |
| **Svarstid (i ms)** | **Större än**, **Mindre än**, **Större än eller lika med**, **Mindre än eller lika med** | Svarens genomsnittliga tur och retur-tid. |
| **Paketförlust (i %)** | **Större än**, **Mindre än**, **Större än eller lika med**, **Mindre än eller lika med** | Andelen av de fem ekobegäranden som inte fick svar. |
| **Jitter (i ms)** | **Större än**, **Mindre än**, **Större än eller lika med**, **Mindre än eller lika med** | Standardavvikelsen för tur och retur-tiderna över paketen i en kontroll. |
| **Är begärandetimeout** | **Sant**, **Falskt** | Om pingen nådde tidsgränsen vid varje försök. Det gäller även en värd som rapporteras som onåbar, men inte en ping som sonden inte kunde skicka. |

Med två eller fler filter avgör **Matchningsvillkor** om **Alla** måste matcha eller om **Valfri** av dem räcker. Ett kriteriums **Åtgärder** avgör vad det gör: ändrar monitorns status, skapar ett larm, deklarerar en incident eller flera av dessa.

### Standardkriterier

En ny ping-monitor börjar med två kriterier:

- **Offline** — värden svarar inte på någon av ekobegärandena, eller kan inte nås alls, efter alla återförsök. Monitorn markeras som **Offline** och en incident som heter "_monitornamn_ är offline" skapas. Incidenten löser sig själv när värden svarar igen.
- **Uppe** — värden svarar. Monitorn markeras som **Fungerar**.

Kriterier kontrolleras uppifrån och ned, och det första som matchar avgör vad som händer. När inget matchar visar monitorn sin standardstatus: **Fungerar**, om du inte väljer en annan under **Fler fält** under kriterierna.

En värd som inte svarar på någon av ekobegärandena har en paketförlust på 100 %, så ett kriterium för **Paketförlust (i %)** matchar också. Sätt det under kriteriet för **Är online**, så att värden markeras som offline och inte bara som försämrad. Om det står ovanför kontrollerar OneUptime ändå kriteriet för **Är online** först när inget svar kommer tillbaka.

### Utvärdering över en tidsperiod

**Utvärdera dessa kriterier över en tidsperiod** är en kryssruta under ett filter, som erbjuds för **Är online**, **Svarstid (i ms)**, **Paketförlust (i %)**, **Jitter (i ms)** och **Är begärandetimeout**. Slå på den för att bedöma ett fönster av tidigare kontroller i stället för bara den senaste: välj en aggregering under **Utvärdera** och ett fönster från 2 minuter till 24 timmar under **Under de senaste**.

| Aggregering | Matchar när |
| --- | --- |
| **Genomsnitt**, **Summa**, **Maxvärde**, **Minvärde**, **Percentil** | Det värdet över fönstret uppfyller villkoret, till exempel p95-svarstiden. Bara numeriska filter. |
| **Alla värden** | Varje kontroll i fönstret uppfyller villkoret. |
| **Minst ett värde** | Minst en kontroll i fönstret uppfyller villkoret. |
| **Antal**, **Procentandel**, **Statusbyten** | Hur många kontroller som uppfyllde villkoret, deras andel eller hur ofta de växlade mellan att uppfylla det och inte, jämförs med talet som anges under. |
| **Föregående kontroll** | Den här kontrollen jämförd med sondens föregående kontroll, som angivet under **Förändring från föregående kontroll**: till exempel en svarstid som ligger mer än 50 % över den. Ett filter som är sant eller falskt matchar vid den kontroll som började uppfylla villkoret. |

**Alla värden** matchar först när fönstret verkligen täcks av data. En monitor som just skapats, eller en vars kontroller slutade registreras, har inte tillräcklig historik för att säga något om de senaste N minuterna, så kriteriet väntar i stället för att matcha på den enda mätning det har. **Minst ett värde** är inställningen för "säg till direkt när en enda kontroll går över gränsen" och utlöses fortfarande omedelbart.

**Är begärandetimeout** är inte ett tal som OneUptime registrerar. OneUptime registrerar därför om filtret matchade vid varje kontroll, och bedömer fönstret utifrån den registreringen med **Alla värden** eller **Minst ett värde**. Eller så räknar OneUptime den med **Antal**, **Procentandel** eller **Statusbyten**. Med **Föregående kontroll** matchar filtret vid den kontroll då det började matcha.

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
| Offline när värden inte kan nås | **Är online** | **Falskt** | — |
| Larma när latensen är hög | **Svarstid (i ms)** | **Större än** | `200` |
| Markera värden som försämrad på en länk med förluster | **Paketförlust (i %)** | **Större än** | `20` |
| Larma vid en instabil anslutning | **Jitter (i ms)** | **Större än** | `30` |

För att bara larma när latensen förblir hög slår du på **Utvärdera dessa kriterier över en tidsperiod** för svarstidsfiltret och väljer **Alla värden** över **5** minuter.

## Felsökning

:::details Värden är uppe, men monitorn säger offline
Värden, eller en brandvägg framför den, svarar inte på ICMP-ekobegäranden från sonden. Många servrar och molnnätverk släpper ping som standard. Tillåt ICMP-ekobegäranden från sonderna, eller bevaka i stället en tjänst på värden med en [portmonitor](/docs/monitor/port-monitor). **Nätverksväg vid felet** på den misslyckade kontrollen visar hur långt vägen nådde.

Om kontrollens resultat visar **Kontrolleras med** kunde sonden inte skicka ping och anslöt i stället till TCP-port `80`. En värd som har svarat där förut och nu är tyst visas som offline. Kör monitorn på en sond som kan skicka ping.
:::

:::details Ingen sond kan kontrollera den här monitorn
Ingen av dess sonder kan skicka ping, och värden svarar inte heller på TCP-port `80`, så ingenting säger om den är uppe. Monitorns status förblir den senast registrerade, och efter 15 minuter får ägarna besked. Sondens sida säger under **Självkontroller** varför den inte kan skicka ping. Kör monitorn på en sond som kan det, eller se till att den här sonden kan skicka ping igen: se [vad en sond behöver för att skicka ping](/docs/probe/custom-probe#vad-en-sond-behöver-för-att-pinga).
:::

:::details Kontrollen misslyckas med "This probe could not resolve" för värden
Sondens DNS-server känner inte till värdnamnet. Kontrollera namnet, eller ange IP-adressen i stället. Ett namn som bara slås upp inom ditt nätverk behöver en [anpassad sond](/docs/probe/custom-probe) där.
:::

:::details Paketförlust och jitter är tomma
Om bara jittret är tomt svarade värden inte på någon av ekobegärandena: paketförlusten är 100 %, och utan svar finns inget jitter.

Om båda är tomma skickade sonden inga ping. En sond som inte kan skicka ping kontrollerar i stället TCP-port `80`, som inte mäter någon av dem. Kör monitorn på en sond som får skicka ICMP.

Kontrollens resultat säger det under **Kontrolleras med**, med sondens orsak. För att ge en [anpassad sond](/docs/probe/custom-probe#vad-en-sond-behöver-för-att-pinga) tillbaka dess ping ger du dess container `CAP_NET_RAW` eller anger `net.ipv4.ping_group_range` och startar sedan om den; där dess nätverk blockerar ICMP tillåter du utgående ICMP från den. Sondens sida visar under **Självkontroller** om den kan skicka ping. En global sond körs av den som driver din OneUptime-server, inte av ditt projekt, så dess resultat ger ingen orsak: välj en annan sond under **Konfiguration → Sonder och intervall**, till exempel en anpassad sond som kan skicka ping.
:::

## Nästa steg

:::cards
- [IP-övervakning](/docs/monitor/ip-monitor): Bevaka en fast IPv4- eller IPv6-adress.
- [Portövervakning](/docs/monitor/port-monitor): Kontrollera en tjänst på värden, inte bara värden.
- [Anpassade sonder](/docs/probe/custom-probe): Pinga värdar i ditt eget nätverk.
- [Incidenter](/docs/incidents/index): Vad som händer efter att monitorn har deklarerat en.
:::
