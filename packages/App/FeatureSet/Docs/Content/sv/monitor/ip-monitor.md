# IP-övervakning

En IP-monitor kontrollerar att en IPv4- eller IPv6-adress svarar på ping (ICMP-ekobegäranden) och mäter tur och retur-tiden, paketförlusten och jittret. Använd den för infrastruktur som du känner till via adressen, som en gateway, en lastbalanserares virtuella IP eller en server med fast adress.

:::cards
- [Skapa monitorn](#skapa-en-ip-monitor): Sex steg i instrumentpanelen.
- [Konfigurationsalternativ](#konfigurationsalternativ): Adressen, tidsgränsen och återförsök.
- [Övervakningskriterier](#övervakningskriterier): Nåbarhet, latens, paketförlust och jitter.
- [Felsökning](#felsökning): När adressen är uppe men monitorn säger offline.
:::

## Så fungerar det

En IP-monitor kör samma kontroll som en [ping-monitor](/docs/monitor/ping-monitor). Vid varje kontroll skickar en sond fem ekobegäranden till adressen, med en femtedels sekund mellan dem. Om minst ett svar kommer tillbaka är adressen online, och sonden registrerar den genomsnittliga tur och retur-tiden som svarstid, tillsammans med paketförlusten, jittret och det snabbaste och långsammaste svaret. Om inget svar kommer tillbaka försöker sonden igen, upp till det antal återförsök du tillåter. Sedan kör OneUptime resultatet genom monitorns kriterier.

```mermaid title="En kontroll av en IP-adress"
flowchart TB
    send["Skicka 5 ekobegäranden"] --> reply{"Något svar?"}
    reply -->|"Ja"| measure["Registrera tur och retur-tid,<br/>paketförlust och jitter"]
    reply -->|"Nej, återförsök kvar"| send
    reply -->|"Nej, inga återförsök kvar"| trace["Spåra nätverksvägen"]
    measure --> criteria["Kontrollera kriterierna"]
    trace --> criteria
```

När en kontroll misslyckas spårar sonden också vägen till adressen och bifogar det den hittade till resultatet som **Nätverksväg vid felet**, så att du ser var vägen bröts.

Vilken du ska använda:

| Monitor | Tar | Använd den när |
| --- | --- | --- |
| **IP** | Bara en IP-adress | Adressen i sig är det du bevakar, och den ändras inte. |
| [Ping](/docs/monitor/ping-monitor) | Ett värdnamn eller en IP-adress | Du känner till värden via namn; namnet slås upp vid varje kontroll, så monitorn följer DNS-ändringar. |

> [!NOTE]
> Vissa värdleverantörer blockerar ICMP på de maskiner där en sond körs. En sond som inte kan skicka ping alls ansluter i stället till TCP-port `80` på adressen. En adress som accepterar eller avvisar anslutningen är online, och en som slutar svara där är offline. Paketförlust och jitter mäts då inte.

En sond som har förlorat sin egen nätverksanslutning rapporterar inget resultat, så den kan inte markera din adress som offline.

## Innan du börjar

- **En roll som kan skapa monitorer**: Projektägare, Projektadministratör, Projektmedlem, Monitoradministratör eller Monitormedlem, eller en anpassad roll med behörigheten Create Monitor.
- **En sond som når adressen**, med ICMP tillåtet på vägen. Projektets standardsonder väljs för varje ny monitor. Om en brandvägg står framför den tillåter du ICMP-ekobegäranden från [OneUptime Clouds sond-IP-adresser](/docs/configuration/ip-addresses). En privat adress behöver en [anpassad sond](/docs/probe/custom-probe) i det nätverket, och en IPv6-adress behöver en sond med IPv6-anslutning.

## Skapa en IP-monitor

:::steps
### Börja en ny monitor

Gå till **Monitorer** och klicka på **Skapa monitor**. Klicka på **Fler monitortyper** under **Monitortyp** och välj **IP** under **Grundläggande övervakning**.

### Ange adressen

Ange under **IP-adress** den IPv4- eller IPv6-adress som ska kontrolleras, som `192.168.1.1` eller `2001:db8::1`. Ett värdnamn godtas inte: fältet visar ett fel. För att pinga en värd via namn använder du en [ping-monitor](/docs/monitor/ping-monitor).

### Namnge den

**Namn** fylls i utifrån det du angav, som `192.168.1.1`. Behåll det eller ange ett eget, som `Office gateway`, och klicka sedan på **Nästa**.

### Testa den

Klicka på **Testa monitor**: testet börjar på en sond som kontrollerar monitorn. Välj en annan under **Välj sond** om du vill, och klicka sedan på **Kör test**. **Resultat av övervakningstest** visar de tur och retur-tider och den paketförlust som sonden såg. Det säger också vilket kriterium svaret uppfyller och vad som skulle följa: statusen, incidenten eller larmet, och vem som får besked.

### Gå igenom kriterierna

**Kriterier** börjar med [standardkriterierna](#standardkriterier): offline när adressen inte svarar, online när den gör det. Ändra dem vid behov och klicka sedan på **Nästa**.

### Välj sonder och skapa

Behåll eller ändra **Sonder** och **Övervakningsintervall** (det börjar på **Var 5:e minut**) och klicka sedan på **Skapa monitor**. Monitorns sida öppnas.
:::

## Konfigurationsalternativ

| Fält | Standard | Vad du anger |
| --- | --- | --- |
| **IP-adress** | Ingen | En IPv4-adress, som `192.168.1.1`, eller en IPv6-adress, som `2001:db8::1`. Hakparenteser runt en IPv6-adress tas bort. |
| **Begärandetimeout (sekunder)** (under **Fler fält**) | `5` | Hur länge det väntas på ett svar vid varje försök, efter dess sista ekobegäran. Maxvärdet är 60 sekunder. |
| **Återförsök vid misslyckande** (under **Fler fält**) | Sondens standard, oftast `3` | Hur många gånger ett misslyckat försök görs om. Maxvärdet är 3. |

**Återförsök vid misslyckande** räknar återförsök _efter_ det första försöket, så `0` kör kontrollen en gång och `2` upp till tre gånger. Lämnas fältet tomt används sondens standard: 3, om inte sondens `PROBE_MONITOR_RETRY_LIMIT` säger något annat. Varje fel görs om, tidsgränser inräknade, med en paus på en sekund mellan försöken. En lyckad kontroll vars svar tog längre än 10 sekunder kontrolleras också igen.

## Övervakningskriterier

Kriterier avgör när adressen räknas som online, försämrad eller offline, och om det deklarerar en incident eller skapar ett larm. Varje kriterium kontrollerar ett eller flera filter:

| Filter | Villkor | Vad det kontrollerar |
| --- | --- | --- |
| **Är online** | **Sant**, **Falskt** | Om minst en ekobegäran fick svar. |
| **Svarstid (i ms)** | **Större än**, **Mindre än**, **Större än eller lika med**, **Mindre än eller lika med** | Svarens genomsnittliga tur och retur-tid. |
| **Paketförlust (i %)** | **Större än**, **Mindre än**, **Större än eller lika med**, **Mindre än eller lika med** | Andelen av de fem ekobegäranden som inte fick svar. |
| **Jitter (i ms)** | **Större än**, **Mindre än**, **Större än eller lika med**, **Mindre än eller lika med** | Standardavvikelsen för tur och retur-tiderna över paketen i en kontroll. |
| **Är begärandetimeout** | **Sant**, **Falskt** | Om pingen nådde tidsgränsen vid varje försök. Det gäller även en värd som rapporteras som onåbar, men inte en ping som sonden inte kunde skicka. |

Med två eller fler filter avgör **Matchningsvillkor** om **Alla** måste matcha eller om **Valfri** av dem räcker. Ett kriteriums **Åtgärder** avgör vad det gör: ändrar monitorns status, skapar ett larm, deklarerar en incident eller flera av dessa.

### Standardkriterier

En ny IP-monitor börjar med två kriterier:

- **Offline** — adressen svarar inte på någon av ekobegärandena, eller kan inte nås alls, efter alla återförsök. Monitorn markeras som **Offline** och en incident som heter "_monitornamn_ är offline" skapas. Incidenten löser sig själv när adressen svarar igen.
- **Uppe** — adressen svarar. Monitorn markeras som **Fungerar**.

Kriterier kontrolleras uppifrån och ned, och det första som matchar avgör vad som händer. När inget matchar visar monitorn sin standardstatus: **Fungerar**, om du inte väljer en annan under **Fler fält** under kriterierna.

En adress som inte svarar på någon av ekobegärandena har en paketförlust på 100 %, så ett kriterium för **Paketförlust (i %)** matchar också. Sätt det under kriteriet för **Är online**, så att adressen markeras som offline och inte bara som försämrad. Om det står ovanför kontrollerar OneUptime ändå kriteriet för **Är online** först när inget svar kommer tillbaka.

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
| Offline när adressen inte kan nås | **Är online** | **Falskt** | — |
| Larma när latensen är hög | **Svarstid (i ms)** | **Större än** | `100` |
| Markera adressen som försämrad på en länk med förluster | **Paketförlust (i %)** | **Större än** | `20` |
| Larma vid en instabil anslutning | **Jitter (i ms)** | **Större än** | `30` |

## Felsökning

:::details Adressen är uppe, men monitorn säger offline
Adressen, eller en brandvägg framför den, svarar inte på ICMP-ekobegäranden från sonden. Tillåt ICMP-ekobegäranden från sonderna, eller bevaka i stället en tjänst på den adressen med en [portmonitor](/docs/monitor/port-monitor). **Nätverksväg vid felet** på den misslyckade kontrollen visar hur långt vägen nådde.
:::

:::details Ingen sond kan kontrollera den här monitorn
Ingen av dess sonder kan skicka ping, och adressen svarar inte heller på TCP-port `80`, så ingenting säger om den är uppe. Monitorns status förblir den senast registrerade, och efter 15 minuter får ägarna besked. Sondens sida säger under **Självkontroller** varför den inte kan skicka ping. Kör monitorn på en sond som kan det, eller se till att den här sonden kan skicka ping igen: se [vad en sond behöver för att skicka ping](/docs/probe/custom-probe#vad-en-sond-behöver-för-att-pinga).
:::

:::details En IPv6-adress misslyckas alltid
Sonden som körde kontrollen saknar IPv6-anslutning; felet säger det. Kör monitorn på en sond med IPv6: se [Anpassade sonder](/docs/probe/custom-probe).
:::

:::details Paketförlust och jitter är tomma
Om bara jittret är tomt svarade adressen inte på någon av ekobegärandena: paketförlusten är 100 %, och utan svar finns inget jitter.

Om båda är tomma skickade sonden inga ping. En sond som inte kan skicka ping kontrollerar i stället TCP-port `80`, som inte mäter någon av dem. Kör monitorn på en sond som får skicka ICMP.
:::

## Nästa steg

:::cards
- [Ping-övervakning](/docs/monitor/ping-monitor): Pinga en värd via namn och följ DNS-ändringar.
- [Portövervakning](/docs/monitor/port-monitor): Kontrollera en tjänst på adressen, inte bara adressen.
- [Anpassade sonder](/docs/probe/custom-probe): Kontrollera privata adresser och IPv6-adresser från ditt eget nätverk.
- [Incidenter](/docs/incidents/index): Vad som händer efter att monitorn har deklarerat en.
:::
