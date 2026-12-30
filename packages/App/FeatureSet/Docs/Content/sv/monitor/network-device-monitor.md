# Nätverksenhets-övervakning

Övervaka switchar, routrar, brandväggar, accesspunkter, PDU:er, kameror och skrivare: allt som har en adress i ditt nätverk, oavsett om det talar SNMP eller inte.

Lägg till en enhet med dess adress och en sond, så pingar sonden den enligt ett schema: enheten får statusen uppe eller nere, en plats på nätverkskartan och en röst i sin plats hälsa. Ge den SNMP-autentiseringsuppgifter så gör samma sond också en SNMP-walk av den: gränssnitt och optiken i dem, hårdvaruinventarium, LLDP- och CDP-grannar och hälso-OID:er. Lägg till en monitor, eller en larmpolicy för en hel flotta, så skapar dess avsökningar och traps incidenter och larm.

:::cards
- [Lägg till en enhet](#lägg-till-en-nätverksenhet): Dess adress och en sond, på en sida.
- [Upptäck ett nätverk](#upptäck-enheter-med-en-nätverksskanning): Skanna ett adressintervall och importera det som svarar.
- [Läs enheter via SNMP](#snmp-autentiseringsuppgifter-och-autentiseringsprofiler): Gränssnitt, optik, inventarium och hälsa.
- [Få larm](#larm): En monitor för en enhet, en policy för en flotta.
- [Se kartan](#nätverkstopologi): Grannar ritade live, exporterade som PDF.
- [Lös ett problem](#felsökning): Enheter som väntar, walks som misslyckas, traps som inte kommer fram.
:::

## Så fungerar det

```mermaid title="Så bevakas en nätverksenhet"
flowchart TB
    Probe["Sond i enhetens<br/>nätverk"]
    Device["Nätverksenhet"]
    Data["Status, mätvärden,<br/>gränssnitt, karta"]
    Monitor["Nätverksenhetsmonitor"]
    Policy["Larmpolicy"]
    Incident["Incident eller larm"]
    Probe -->|"Ping, varje<br/>avsökning"| Device
    Probe -->|"SNMP-walk,<br/>med uppgifter"| Device
    Device -->|"SNMP-traps"| Probe
    Device --> Data
    Data --> Monitor
    Policy --->|"Skapar och underhåller"| Monitor
    Monitor -->|"Kriterium uppfyllt"| Incident
```

Enheten och monitorn gör olika jobb:

| Del | Vad den gör | När du behöver den |
| --- | --- | --- |
| Enheten | Dess sond avsöker den enligt enhetens eget schema. Varje avsökning registrerar nåbarhet, pingens svarstid och paketförlust; en avsökning med SNMP-autentiseringsuppgifter läser också enhetens identitet, gränssnitt, grannar och hälso-OID:er. | Alltid: enheten är det du lägger till. |
| En monitor | Utvärderar kriterier mot varje avsökningsresultat och varje trap från enheten, och skapar incidenter och larm. | Bara för incidenter och larm. Status, inventarium, diagram och kartan behöver ingen monitor. |

## Innan du börjar

- **En sond som kan nå enheten.** Sonden pingar och walkar enheten från sitt eget nätverk, så en enhet på en privat adress behöver en [anpassad sond](/docs/probe/custom-probe) inne i det nätverket: en sond på det publika internet kan inte nå den.
- **SNMP, för mer än ping.** Valfritt. En v1- eller v2c-community string, eller en SNMPv3-användare, inställd på enheten, med UDP 161 öppen från sonden. Utan det pingas enheten bara.
- **Traps, syslog och flöden.** Valfritt. Sonden tar emot SNMP-traps på UDP 162, syslog på UDP och TCP 5140, och flödesposter på UDP 2055, 4739 och 6343, så öppna dem från dina enheter till sonden.

## Nätverksöversikten

**Nätverk → Översikt** är där Nätverk-området öppnas, och den börjar med svaret: en mening som säger om ditt nätverk mår bra och, när det inte gör det, vad som är fel, de värsta nyheterna först.

| Vad det står | När |
| --- | --- |
| **3 enheter är nere** | En enhets sond eller monitor kan inte nå den. |
| **2 platser behöver uppmärksamhet** | Alla enheter svarar, men en plats hälsa är inte i drift. |
| **5 gränssnitt är nere** | Alla enheter svarar, men portar är mörka. |
| **2 enheter rapporterar inte sina detaljer** | De svarar på ping, men deras SNMP-walk misslyckas, så deras gränssnitt och hälsa uppdateras inte: oftast autentiseringsuppgifterna. |
| **Väntar på första kontrollen** | Enheter har lagts till och deras sond har inte kontrollerat dem än. |
| **Alla 40 enheter är uppe** | Alla enheter svarar. Enheter som fortfarande väntar på sin första kontroll räknas på en egen rad. |

Under den säger en rad om något skapar en incident när en enhet går ner: hur många [larmpolicyer](#larmpolicyer) som är påslagna, eller en länk **Konfigurera larm** när det inte finns någon. Knapparna **Lägg till enhet** och **Discover Devices** bredvid öppnar de formulären, och rutorna och listorna nedanför ger detaljerna: enheter och platser som behöver uppmärksamhet, flottan per tillverkare och de senaste skanningarna.

Innan något har lagts till leder översikten dig i stället genom tre steg. **Placera en sond i ditt nätverk**: en sond pingar och går igenom dina enheter inifrån deras nätverk, så **Lägg till en sond** namnger en, visar kommandot som startar den och följer när den ansluter. **Lägg till dina enheter**: **Upptäck enheter** skannar ett adressintervall så att du kan välja vad du vill lägga till, bäst för ett helt nätverk eller en ny plats, och **Lägg till en enda enhet** lägger till en via dess IP-adress eller värdnamn. **Få veta när en enhet går ner**: **Konfigurera larm** öppnar [larmpolicyerna](#larmpolicyer), där den rekommenderade policyn är ett klick bort. På OneUptime Cloud kräver det Growth-abonnemanget att [lägga till en sond](/docs/probe/custom-probe): under det säger steget det och länkar i stället till dina faktureringsinställningar, och OneUptimes egna sonder på internet kan fortfarande kontrollera enheter med en offentlig adress.

Nätverk-menyn håller det du öppnar varje dag synligt: **Översikt**, **Enheter**, **Platser**, **Karta**, **Trafik**, **Händelser** och **Identifiering**. Resten är hopfällt i avsnitt, och ett avsnitt fäller ut sig självt på var och en av sina sidor:

| Avsnitt | Sidor |
| --- | --- |
| **Topologi** | **Enhetstopologi**, **Upptäckta enheter**, **Latensmatris**, **Platslänkar**, **Enhetslänkar** |
| **Regler** | **Regler för automatisk import**, **Regler för platstilldelning**, **Namngivningsregler**, **Ägarregler**, **Etikettregler**, **Länkregler**, **Granskningsloggar** |
| **Inställningar** | **Larmpolicyer**, **SNMP-autentiseringsuppgifter**, **Enhetsroller**, **Platstyper**, **Adressnamn**, **Mallar för OID-insamling** |
| **Avancerad** | **SNMP-walk**, **Arkiverade enheter** |

## Lägg till en nätverksenhet

:::steps
### Öppna listan över enheter
Gå till **Nätverk → Enheter** och klicka på **Lägg till enhet**. **Lägg till enhet** på Nätverk-**Översikt** öppnar samma formulär.

### Skriv enhetens adress
Skriv dess IP-adress eller värdnamn i **Värdnamn**. Lämna **Namn** tomt för att namnge enheten efter dess värdnamn.

### Kontrollera platsen och sonden
Välj den **Plats** som enheten finns på, om du använder platser. **Sond** fyller i sig själv med platsens standardsond, eller med projektets enda anpassade sond; se till att det är en sond som kan nå enheten.

### Lägg till enheten
Klicka på **Lägg till enhet**. Inom ett par minuter pingar sonden enheten och dess status blir **Uppe** eller **Nere**. Med SNMP-autentiseringsuppgifter fylls även enhetens översikt i med dess identitet, gränssnitt och hälsa efter den första lyckade walken.
:::

Formuläret är en sida — värdnamnet, ett namn, platsen och sonden — med **SNMP** och **Fler fält** hopfällda nedanför. Det frågar inget om hur enheten övervakas: varje enhet du lägger till avsöks av sin sond, och [åsidosättningen med bunden monitor](#åsidosättningen-med-bunden-monitor) finns på enhetens sida **Inställningar** för de få enheter som behöver den.

En enhets uppgifter — namn, beskrivning, roll, plats, etiketter och adresser — redigeras efteråt på ett ställe: kortet **Device Settings** på dess sida **Inställningar**. Kortet **Enhetsinformation** på dess översikt visar dem, med en länk **Redigera i Inställningar**.

### Enheten

| Fält | Beskrivning | Obligatoriskt |
| --- | --- | --- |
| Värdnamn | IP-adressen eller värdnamnet som sonden pingar, och walkar via SNMP när enheten har autentiseringsuppgifter. | Ja |
| Namn | Ett lättläst namn, till exempel core-switch-01. Lämna det tomt så namnges enheten efter sitt värdnamn. API:et gör likadant: en enhet som skapas utan namn namnges efter sitt värdnamn. | Nej |
| Site | Den [nätverksplats](/docs/monitor/network-sites) som enheten finns på. Platsens hälsa sammanfattas från dess enheter och monitorer, och en plats med en standardsond fyller i sonden nedan. | Nej |
| Sond | Sonden som pingar enheten, walkar den via SNMP när den har autentiseringsuppgifter och tar emot dess traps, syslog och [flödesposter](/docs/monitor/network-traffic). Den måste nå enheten direkt: en sond på det publika internet kan inte nå en privat adress. | Ja |

**Sond** fyller i sig själv där den kan: ett projekt med exakt en anpassad sond börjar med den, och att välja en plats ersätter den med [platsens standardsond](/docs/monitor/network-sites#standardvärden-för-övervakning). Den skriver aldrig över en sond som du själv har valt. Sätt en standardsond på dina platser så kan en enhet läggas till med bara sin adress. Ett projekt utan egen sond får veta det under fältet: **Lägg till en sond** bredvid öppnar översiktens dialog i en ny flik, så att formuläret förblir som du lämnade det, och projektets egna sonder står först i listan under **Dina sonder**.

### Fler fält (hopfällda)

| Fält | Beskrivning | Obligatoriskt |
| --- | --- | --- |
| Beskrivning | Fritext. | Nej |
| Device Role | Kärnswitch, accessswitch, brandvägg och så vidare. Bestämmer enhetens nivå på kartan, formen och ikonen kartan ritar den med, och avgränsar larmpolicyer. | Nej |
| MAC-adress | Enhetens egen MAC. Kartan använder den för att placera en enhet som varken talar LLDP eller CDP på den switchport som lärde sig den; se [Enheter med bara ping och deras switchport](#enheter-med-bara-ping-och-deras-switchport). Lärs oftast in åt dig från en routers ARP-tabell. | Nej |
| Skapa även en Ping-monitor för incidenter | Sonden pingar redan enheten och ger den en status; en Ping-monitor är det som gör misslyckade pingar till en incident. Markera rutan så skapas en på värdnamnet, bunden till enheten, när du sparar. Den räknas mot din plan, och dess incidenter är avstängda tills du slår på dem från monitorns sida. | Nej |

När du markerar Ping-monitorn visas **Ping from probes**, monitorns egna sonder. De måste nå enhetens nätverk; lämna fältet tomt för att använda projektets standardsonder. Använd hellre [larmpolicyer](#larmpolicyer) för att varna om många enheter samtidigt.

### SNMP (hopfällt, valfritt)

Lämna det hopfällt så pingas enheten bara: det hopfällda avsnittet säger det i en mening. Enheten får fortfarande en status från sin första avsökning och finns fortfarande på sin plats och på kartan, men har inga gränssnitt, inget inventarium och inga hälso-OID:er förrän den har autentiseringsuppgifter. Fäll ut avsnittet för att skriva en community string eller en v3-användare, eller för att välja en sparad autentiseringsprofil.

:::tabs
@tab SNMP v1 / v2c
| Fält | Beskrivning | Obligatoriskt |
| --- | --- | --- |
| SNMP-version | V1, V2c eller V3. | Ja, börjar på V2c |
| SNMP Community String | v1- eller v2c-community string, till exempel `public`. | Nej: tomt betyder bara ping |
| SNMP Port | UDP-porten som agenten lyssnar på. Står den på 161 gäller porten i den inloggningsprofil som enheten använder. | Nej, 161 som standard |
| SNMP Credential Profile | En sparad uppsättning autentiseringsuppgifter som används i stället för att skriva uppgifter här. | Nej |
@tab SNMPv3
| Fält | Beskrivning | Obligatoriskt |
| --- | --- | --- |
| SNMP v3 Security Level | No Auth, No Priv; Auth, No Priv; eller Auth, Priv. | Ja |
| SNMP v3 Username | Säkerhetsnamnet (användaren) som är inställt på enheten. | Ja: tomt betyder bara ping |
| SNMP v3 Authentication Protocol | MD5, SHA, SHA-256 eller SHA-512. | Med autentisering |
| SNMP v3 Authentication Key | Lösenfrasen för autentisering. | Med autentisering |
| SNMP v3 Privacy Protocol | DES, AES eller AES-256. | Med sekretess |
| SNMP v3 Privacy Key | Lösenfrasen för sekretess (kryptering). | Med sekretess |
| SNMP v3 Context | Bara för en agent som svarar för flera enheter på en adress, var och en i sin egen kontext: `VF:128` för en logisk Brocade-switch. | Nej |
:::

Autentiseringsuppgifter som skrivs på enheten vinner över en autentiseringsprofil som valts bredvid dem, och enhetens plats kan också ha en standardprofil. Autentiseringsuppgifter i en profil är krypterade i vila. Autentiseringsuppgifter som skrivs på en enhet är också krypterade i vila och skyddas av samma läsbehörigheter.

## Ändra många enheter på en gång

En discovery-skanning av en kunds nätverk tar in dussintals enheter som hör till en plats, delar en roll och kommer från en tillverkare. Du öppnar dem inte en i taget: markera dem i listan **Enheter**, genom att bocka för rader eller markera alla enheter som filtren matchar, och öppna **Massåtgärder**.

| Åtgärd | Vad den gör |
| --- | --- |
| **Ange plats** / **Rensa plats** | Flyttar varje markerad enhet till den plats du väljer, där den räknas in i platsens hälsa; en enhet utan egen sond tar platsens standardsond. **Rensa plats** tar bort dem från deras platser. En enhet som en platstilldelningsregel matchar går tillbaka till regelns plats vid nästa avsökning, så för enheter som discovery fortsätter att hitta lägger du hellre till en regel under **Nätverk → Regler → Regler för platstilldelning**; dialogrutan **Ange plats** länkar dit. |
| **Ange enhetsroll** / **Rensa enhetsroll** | Ger varje markerad enhet samma roll, som de tjugo switchar som alla är "Access Switch". Rollerna är projektets egna, under **Nätverk → Inställningar → Enhetsroller**, som dialogrutan länkar till. **Rensa enhetsroll** härleder varje enhets roll från dess SNMP-identitet igen. |
| **Skapa monitorer** | Ger varje markerad enhet en monitor från den mall du väljer, som en import gör: monitorn från en mall för nätverksenheter läser enhetens avfrågningar, och monitorn från en Ping-, IP-, Port- eller NTP-mall kontrollerar enhetens egen adress. En enhet som redan har en monitor från den mallen, eller en av samma typ som kontrollerar samma sak, behåller den och får ingen till. |
| **Tillämpa tillverkarmall** | Lägger till en [tillverkarmalls](#tillverkarnas-hälsomallar) hälso-OID:er och SNMP-tabeller på varje markerad enhet. **Matcha varje enhets tillverkare**, dialogrutans första val, väljer varje enhets egen mall utifrån vad dess SNMP-walk rapporterar, så att ett blandat urval får rätt mall överallt; eller välj en mall för alla. |

Varje åtgärd är en dialogruta och en sparning för hela urvalet, och varje enhet går igenom samma kontroller som en redigering på dess egen sida Inställningar: behörigheter, din rolls etikett- och ägaromfattning och gränserna för vad en enhet får samla in.

**Tillämpa tillverkarmall** visar vad den kommer att göra innan den gör något: hur många enheter som får vilken mall, och hur många den lämnar orörda och varför. Den lägger till det som varje enhet redan samlar in och tar inte bort något, och en enhet som redan har allt i mallen skrivs inte om. Den lämnar orörd en enhet med bunden monitor (inget avsöker den), en enhet som är kopplad till en [OID Collection Template](#mallar-för-oid-insamling) (mallen bestämmer vad den samlar in, så lägg till tillverkarens OID:er där) och, vid matchning, en enhet som ännu inte har walkats via SNMP eller vars tillverkare saknar mall.

**Skapa monitorer** körs på servern, upp till 5 000 enheter i taget, och den stoppas inte när du stänger dialogrutan. Dialogrutan räknar monitorerna allteftersom var och en skapas, redan finns där eller misslyckas, och **Stoppa** stoppar körningen efter den enhet som just nu får sin monitor. **Försök igen** försöker bara igen med de enheter som misslyckades, och att köra den igen på samma enheter skapar ingenting två gånger. En enhet som får sin status från en monitor som är bunden till den får ingen nätverksenhetsmonitor, eftersom inget avsöker den. Varje monitor räknas mot din plan: en plan utan plats kvar vägrar att starta, och när den fylls upp halvvägs listas de återstående enheterna bland dem som inte tilldelades någon monitor, med orsaken, så att de kan försökas igen när det finns plats.

När en åtgärd är klar listar den hur många enheter som ändrades, vilka som misslyckades och varför — en enhet som din roll inte får redigera, en lista över sin gräns — och vilka den inte ändrade och varför: en enhet som redan fanns på den platsen eller hade den rollen, eller en som tillverkarmallen lämnar orörd.

De övriga massåtgärderna beskrivs där de hör hemma: **Set OID Collection Template** under [OID Collection Templates](#mallar-för-oid-insamling), **SNMP-walk** under [Walk av många enheter på en gång](#walk-av-många-enheter-på-en-gång), **Set SNMP Credential Profile**, **Switch to Probe Polling** och **Create Ping Monitors** under [I bulk](#i-bulk), och **Shorten Names to Hostname** under [Så namnges upptäckta enheter](#så-namnges-upptäckta-enheter).

## Vad en avsökning faktiskt gör

Varje avsökning av en sondavsökt enhet är en ping. När enheten har användbara SNMP-autentiseringsuppgifter kör sonden också en fullständig SNMP-walk. De två körs sida vid sida och walken väntar aldrig på pingen, så SNMP-utrustning bakom en ACL som kastar ICMP rapporterar ändå **Uppe**.

Sonden pingar de IPv4-enheter vars avsökningar startar samtidigt från en enda `fping`-process, med de två ekona med en sekunds mellanrum som `ping` skulle skicka till var och en. En enhet som inte svarar på något av dem pingas en gång till med operativsystemets `ping`, som rapporterar varför. Enheter som anges med ett värdnamn eller en IPv6-adress, och alla enheter på en sond utan `fping`, pingas med `ping`, vilket kostar sonden mer CPU.

En sond som inte kan skicka ping ansluter i stället till enhetens TCP-port `80`. En enhet som godtar eller avvisar anslutningen är **Uppe**, och en som har svarat där förut och nu är tyst är **Nere**. Tystnaden från en enhet som aldrig har svarat där säger ingenting, eftersom ingen har pingat den: med SNMP-autentiseringsuppgifter avgör walken ensam, och utan dem behåller enheten den status den hade, dess monitorer bedöms inte och efter 15 minuter får deras ägare besked. Utan ping mäts varken tur och retur-tid eller paketförlust. Se [Vad en sond behöver för att pinga](/docs/probe/custom-probe#vad-en-sond-behöver-för-att-pinga).

| Resultat | Enhet med bara ping | Enhet med SNMP-autentiseringsuppgifter |
| --- | --- | --- |
| Status (Up eller Down) | Från pingen | Från pingen eller walken: det räcker att någon av dem svarar |
| Pingens svarstid och paketförlust | Registreras som enhetsmätvärden | Registreras som enhetsmätvärden |
| SNMP-svarstid | — | Walkens tid, aldrig pingens |
| Gränssnitt, grannar, slutpunkter | — | Från en lyckad walk |
| Systemidentitet, tillverkare, modell, serienummer | — | Från en lyckad walk |
| Hälso-OID:er och SNMP-tabeller | — | Från en lyckad walk |

Användbara autentiseringsuppgifter är en v1- eller v2c-uppsättning med en community string, eller en v3-uppsättning med ett användarnamn, som hittas via [kedjan av autentiseringsuppgifter](#snmp-autentiseringsuppgifter-och-autentiseringsprofiler). En tom uppsättning hoppas över, så en enhet walkas aldrig med en gissad standard-community.

Paketförlusten återanvänder [Ping-monitorns](/docs/monitor/ping-monitor) serie, så den läses likadant i hela produkten. Svarstiden har en egen serie, `oneuptime.monitor.ping.round.trip.time`, eftersom den vanliga svarstiden på en nätverksenhet är SNMP-walkens. Enhetens sida **Mätvärden** visar gränssnittsutnyttjande och hälso-OID:er i diagram; svarstiden för den senaste timmen ritas i enhetens panel på kartan.

### Enheter per plats i diagram

Varje mätvärde för en enhet, även för dess portar, OID:er och SNMP-tabeller, har dessa attribut:

| Attribut | Vad det anger |
| --- | --- |
| `networkDeviceId`, `deviceName` | Enheten |
| `probeId` | Sonden som avsökte den |
| `siteId`, `siteName` | Den [plats](/docs/monitor/network-sites) som enheten finns på |
| `siteCode` | Platsens kod, när den har en |

Därmed kan ett diagram jämföra dina platser, och en plats du lägger till senare kommer med av sig själv. Välj `siteName` under **Gruppera efter** i [Mätvärdesutforskaren](/docs/telemetry/metrics-explorer) eller i ett diagram på en instrumentpanel, eller skriv det i [PromQL](/docs/telemetry/promql):

```text title="PromQL"
# Average round-trip time of each site's devices
avg by (siteName) (oneuptime_monitor_ping_round_trip_time)
```

En enhet du flyttar räknas på sin nya plats från nästa avsökning, och en plats du byter namn på fortsätter som en ny linje under sitt nya namn. `siteId` förblir densamma, så filtrera på den där ett namn kan ändras. En enhet utan plats har ingen av de tre.

### "SNMP failing" är inte "Down"

En enhet som svarar på ping men vars walk misslyckas är **Uppe**, markerad med **SNMP failing**, och båda halvorna spelar roll:

- Den är uppe eftersom något svarar på den adressen. Att färga den röd skulle lägga en enhet som fungerar utmärkt i din incidentstatistik.
- Den är SNMP failing eftersom dess gränssnitt, inventarium och hälso-OID:er har slutat uppdateras, nästan alltid på grund av autentiseringsuppgifter, en avstängd SNMP-agent eller en ACL. Inget annat på sidan skulle tala om för dig att siffrorna har frusit.

En enhet vars ping och walk båda misslyckas är helt enkelt **Nere**, så markeringen visas bara någonsin bredvid en grön status.

Monitorer skiljer de två åt på samma sätt. **Enhet är nåbar (ICMP)** bedömer avsökningens ping för sig, och en ny nätverksenhetsmonitor utlöser ett larm, inte en incident, och förblir online när SNMP misslyckas på en enhet som svarar på ping: se [En ny monitors kriterier](#en-ny-monitors-kriterier).

### Läsa en enhets status

Varje ställe som visar en enhet — listan Enheter, en plats Enheter-sida, översikten, kartan — använder samma tre utslag och samma tillägg bredvid dem.

| Utslag | Betyder |
| --- | --- |
| **Uppe** | Den senaste avsökningen (ping eller SNMP), eller den bundna monitorn, nådde enheten. |
| **Nere** | Den senaste avsökningen (ping eller SNMP), eller den bundna monitorn, kunde inte nå enheten. |
| **Väntar** | Inget utslag: aldrig avsökt, avsökning avstängd, ingen sond tilldelad, ingen monitor bunden, eller så är den bundna monitorn avstängd eller arkiverad. |

| Tillägg | Visas när | Vad du gör |
| --- | --- | --- |
| **Inaktuell** | Ingen avsökning har försökts på betydligt längre tid än enhetens intervall. | Kontrollera att enhetens sond är online och hinner med sin flotta. Medan dess sond ligger efter behåller enhetens monitorer sin status tills dess avsökning kommer. |
| **Avfrågning avstängd** | Enhetens avsökning är avstängd, så inget kontrollerar den: den har ingen status, och dess plats räknar inte med den. | Slå på **Polling Enabled** igen; enheten har en status igen efter sin nästa avsökning. |
| **Ingen sond** | Enheten avsöks av en sond men har ingen. | Tilldela en sond som kan nå den; inget avsöker den förrän dess. |
| **Ingen övervakning** | Enheten använder [åsidosättningen med bunden monitor](#åsidosättningen-med-bunden-monitor) och inget är bundet. | Bind en monitor, eller byt tillbaka den till avsökning via sond. |
| **SNMP failing** | Uppe på ping, men den senaste SNMP-walken misslyckades. | Kontrollera autentiseringsuppgifterna, SNMP-agenten eller en ACL. |
| **Övervakning avstängd** | Övervakningen av den bundna monitorn är avstängd, så enheten visar **Väntar** i stället för den status monitorn lämnades i. | Slå på övervakningen av monitorn igen, eller bind en annan monitor. |
| **Övervakning arkiverad** | Den bundna monitorn är arkiverad, så enheten visar **Väntar** i stället för den status monitorn lämnades i. | Återställ monitorn från arkivet, eller bind en annan monitor. |

Listan **Enheter** har ett filter **SNMP** med tre värden: **OK** (den senaste walken lyckades), **Misslyckas** (den senaste walken misslyckades) och **Not configured** (bara ping, inga autentiseringsuppgifter eller aldrig avsökt). "Vilka enheter har autentiseringsuppgifter som har slutat fungera" är ett klick bort. Listans kolumn **Gränssnitt (uppe / nere)** visar **Ingen SNMP** i stället för `0 / 0` för en enhet som pingas och aldrig walkas: noll fungerande portar vore ett annat påstående, och ett felaktigt. Den visar **Inte läst** när **Walk Interfaces** är avstängt, och ett streck när ingen avsöker enheten.

## SNMP-autentiseringsuppgifter och autentiseringsprofiler

En enhet walkas med den första användbara uppsättning autentiseringsuppgifter som hittas i den här ordningen, och sökningen stannar vid första träffen:

```mermaid title="Vilka autentiseringsuppgifter en walk använder"
flowchart TB
    Own{"Uppgifter<br/>skrivna på<br/>enheten?"}
    Profile{"En autentiseringsprofil<br/>på enheten?"}
    Site{"En standardprofil<br/>på dess plats?"}
    WalkOwn["Walk med<br/>enhetens egna"]
    WalkProfile["Walk med<br/>den profilen"]
    WalkSite["Walk med<br/>platsens profil"]
    PingOnly["Bara ping"]
    Own --->|"Ja"| WalkOwn
    Own -->|"Nej"| Profile
    Profile --->|"Ja"| WalkProfile
    Profile -->|"Nej"| Site
    Site --->|"Ja"| WalkSite
    Site -->|"Nej"| PingOnly
```

Platssteget läser enhetens egen plats och inget längre: en enhet i en Unit tar inte en profil som är satt på Region ovanför den. En plats standardsond når däremot ned genom trädet, eftersom en sond kopieras till enheten en gång medan autentiseringsuppgifter läses om vid varje avsökning; [Nätverksplatser](/docs/monitor/network-sites#standardvärden-för-övervakning) har detaljerna.

**SNMP Port** hör till enheten, inte till dess autentiseringsuppgifter, så den gäller vilka av dem enheten än walkas med. En enhet vars port står på 161 walkas på porten i den profil som dess autentiseringsuppgifter kommer från, och på 161 utan en profil. Dess sida **Inställningar** säger vilken port det är.

### Sidan SNMP-autentiseringsuppgifter

**Nätverk → Inställningar → SNMP-autentiseringsuppgifter** innehåller projektets autentiseringsprofiler. En profil är en namngiven uppsättning — en v1- eller v2c-community string, eller en v3-användare med sin säkerhetsnivå, sina protokoll och nycklar — som hur många enheter och platser som helst pekar på. Inget kopieras till enheterna, så att byta en community string är en redigering här, och varje enhet som använder profilen tar det nya värdet vid sin nästa avsökning.

Hemligheter i en profil är krypterade i vila, och bara roller som får läsa en enhets egna autentiseringsuppgifter får läsa dem. En enhet eller plats som visar sin profil visar profilens namn och version, aldrig dess hemligheter.

En profil som en enhet eller plats fortfarande pekar på kan inte tas bort: borttagningen nekas med en räkning av det som står i vägen. Flytta de enheterna och platserna till en annan profil, eller rensa profilen på dem, och ta sedan bort den.

### Gör en enhet till bara ping igen

På enhetens sida **Inställningar** har **Redigera inställningar** en kryssruta **Ping only — clear this device's own SNMP credentials** i steget **SNMP-autentiseringsuppgifter**. Den rensar enhetens egen community string och v3-användarnamn när du sparar. Den finns eftersom det inte är självklart vilket fält som ska tömmas: en v3-enhet går fortfarande att walka så länge dess användarnamn finns kvar, vad du än tömmer i övrigt.

Att rensa enhetens egna autentiseringsuppgifter rensar inte en profil. Om enheten eller dess plats fortfarande anger en, fortsätter enheten att walkas med den; rensa även profilen för att enheten bara ska pingas.

### I bulk

Markera enheter i listan **Enheter** och använd:

- **Set SNMP Credential Profile** / **Clear SNMP Credential Profile**: koppla en profil till ett urval, eller ta bort den.
- **Switch to Probe Polling**: för enheter med åsidosättningen med bunden monitor. Välj en sond, så pingas varje markerad enhet enligt sitt schema från och med då, och walkas när den har autentiseringsuppgifter. En monitor som redan är bunden förblir bunden; enhetens status kommer nu från sonden.
- **Create Ping Monitors**: för enheter med åsidosättningen med bunden monitor; skapar en Ping-monitor på varje enhets värdnamn och binder den, så att enheten visar Up eller Down.

Sidan **Enheter** visar en banderoll när projektet har enheter med åsidosättningen med bunden monitor där inget är bundet — enheter som inget avsöker och som inget rapporterar om — och länkar till det urval som åtgärdar dem.

### SNMPv3-kontexter

En agent kan svara för flera enheter på en adress, var och en i sin egen SNMPv3-kontext: ett Brocade-chassi med Virtual Fabrics svarar för varje logisk switch i kontexten `VF:` och dess fabric-ID. Lägg till en enhet per logisk switch på den adressen, med SNMP v3, och ange för var och en dess **SNMP v3-kontext** på dess sida **Inställningar**; en enhet utan kontext frågas i agentens standardkontext. Kontexten hör till enheten, inte till dess inloggningsuppgifter, så den gäller med vilken inloggningsprofil enheten än använder. Detsamma gäller dess **SNMP Port**, om den inte står på 161.

En sond från före SNMPv3-kontexter skulle fråga standardkontexten i stället, så tills den är uppdaterad pingar den bara en sådan enhet. Varje SNMPv3-trap nämner också sin kontext och utlöses bara på den enhet som frågas i den kontexten; en trap i en kontext där ingen enhet frågas loggas som omatchad.

## Platsens standardvärden för övervakning

En [nätverksplats](/docs/monitor/network-sites#standardvärden-för-övervakning) har två standardvärden för enheterna i den. Dess **Standardsond** kopieras till en enhet som skapas på platsen, eller flyttas dit, utan egen sond. Dess **Standardprofil för SNMP-autentisering** läses vid varje avsökning av en enhet på platsen som inte har egna autentiseringsuppgifter. Sätt båda på en plats så kan en enhet där läggas till med bara sin adress, och pingas och walkas från sin första avsökning. Guiden om platser beskriver hur långt ned i platsträdet varje standardvärde når.

## Åsidosättningen med bunden monitor

Viss utrustning kan ingen sond nå eller pinga på ett meningsfullt sätt: en enhet bakom en NAT, en appliance vars hälsa bättre bedöms med en HTTP-kontroll, en tjänst vars verkliga signal är en portkontroll. För dem har **Redigera inställningar** på enhetens sida **Inställningar** en **Övervakningsmetod**:

| Metod | Vad den betyder |
| --- | --- |
| **Sond** | Standard. Pingas av den tilldelade sonden enligt dess schema, och walkas via SNMP när den har autentiseringsuppgifter. |
| **Bunden monitor** | En befintlig monitors status är den här enhetens status. |

Att byta en enhet till **Bunden monitor** stoppar avsökningen av den. Sonden, intervallet och avsökningsreglaget försvinner från kortet **Polling & Data Collection**, enhetens gamla avsökningsresultat rensas och dess status kommer från den monitor du binder. Att binda en är valfritt: tills du gör det visar enheten **Väntar**, markerad med **Ingen övervakning**.

Att byta tillbaka till **Sond** återställer avsökningen och ber om en sond. En monitor som var bunden förblir bunden och fortsätter att varna; den bestämmer bara inte längre enhetens status.

De flesta enheter behöver inte det här. Varje sondavsökt enhet har redan en nåbarhetsstatus, så du behöver inte binda en Ping-monitor för att få en; bind en monitor när du vill ha den monitorns incidenter.

## Avsökning och datainsamling

Avsökningen finns på enhetens sida **Inställningar**, på kortet **Polling & Data Collection** (**Redigera Hämtning**). Standardvärdena passar en ny enhet, så den behöver ingen finjustering:

| Inställning | Beskrivning | Standard |
| --- | --- | --- |
| Sond | Sonden som avsöker enheten. | Sätts när enheten läggs till |
| Polling Enabled | Sonden avsöker enheten enligt schemat nedan. Stäng av det för att pausa avsökningen utan att ta bort enheten. Medan det är av har enheten ingen status, och dess plats räknar inte med den. | På |
| Polling Interval (Minutes) | Hur ofta sonden avsöker enheten. Minst 1 minut. | 5 |
| Walk Interfaces | Walkar gränssnittstabellerna (IF-MIB) vid varje avsökning: status, bandbredd, utnyttjande och fel för varje port, plus LLDP- och CDP-grannar för kartan. Medan det är av har enheten inga gränssnittsantal. | På |
| Collect Connected Endpoints | Walkar även ARP- och bridge-vidarebefordringstabellerna för att hitta det som är anslutet till enheten: kortterminaler, skrivare, telefoner, bärbara datorer. Från en ARP-tabell fyller den också i MAC-adressen för enheter som är registrerade på de adresserna. Kostar extra walks per avsökning. | Av |
| OID Collection Template | En delad, namngiven OID-lista som enheten samlar in. Att redigera mallen ändrar varje kopplad enhet vid dess nästa avsökning. | Ingen |
| Device-Specific Health OIDs | Extra OID:er som bara den här enheten samlar in, utöver mallens. | Inga |
| Auto-Apply Vendor Health Template | När enhetens tillverkare känns igen och dess egen OID-lista är tom, fylls listan från tillverkarens mall vid nästa avsökning. | Av; på för enheter som discovery importerar |
| Device-Specific SNMP Tables | Extra [SNMP-tabeller](#snmp-tabeller) som bara den här enheten walkar, utöver mallens. En tabell med samma nyckel som en malltabell ersätter den på den här enheten. | Inga |

Allt från **Walk Interfaces** och nedåt kräver SNMP-autentiseringsuppgifter: på en enhet med bara ping behålls de inställningarna och har ingen walk att tillämpas på.

En sond avfrågar upp till `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` enheter samtidigt, 25 som standard, och ber om fler så snart den har plats, så varje enhet avfrågas med sitt intervall, hur stor flottan än är. En enhets nästa avfrågning räknas från en halv minut före den förra, så den står på tur när sonden frågar så många minuter senare, oavsett när i minuten sonden frågar. När fler enheter står på tur än sonden hinner avfråga visar dess **Status** **Ligger efter**, och dess sida visar **Avfrågningar av nätverksenheter**: [En sond ligger efter](/docs/probe/custom-probe#en-sond-ligger-efter) säger vad som får den att komma ikapp. Sonden avsöker först de enheter som har väntat längst, och en enhet som väntar på sin tur kallas inte offline: dess monitorer behåller sin status tills dess avsökning kommer (se [En enhet i taget](#en-enhet-i-taget)).

### Walk av gränssnitt

Med **Walk Interfaces** påslaget och autentiseringsuppgifter hittade följer varje avsökning varje gränssnitts drifts- och administrativa status, bitar in och ut, utnyttjande och fel. Samma walk samlar in LLDP- och CDP-grannarna för kartan. Grannarna, och den modell, det serienummer och den firmware som läses från ENTITY-MIB, ändras bara när någon flyttar en kabel eller byter hårdvara, så sonden läser dem vid en enhets första avsökning, sedan en gång i timmen, och igen vid den första avsökningen efter att enheten har startats om eller svarar med ett annat systemnamn, en annan beskrivning eller ett annat `sysObjectID`; avsökningarna däremellan behåller det den senast läste. En enhet med **Collect Connected Endpoints** påslaget läser sina grannar vid varje avsökning.

Tysta ett gränssnitt på enhetens sida **Gränssnitt**, för en labbport eller en länk som är urkopplad med flit, så stannar det i inventariet men lämnar larm och mätvärden. En misslyckad walk rensar aldrig halva det insamlade: den senaste ögonblicksbilden av gränssnitten ligger kvar, och enheten markeras med **SNMP failing** så att ingen tar den för en aktuell.

### Tillverkarnas hälsomallar

I redigeraren **Health OIDs** tillämpar **Vendor Health Template** en färdig uppsättning OID:er för enhetens tillverkare. Många mallar levererar också [SNMP-tabeller](#snmp-tabeller), som läggs till med **Add a Vendor's Tables** i redigeraren **SNMP-tabeller**.

| Tillverkarmall | Hälso-OID:er | SNMP-tabeller |
| --- | --- | --- |
| Generic (Host Resources MIB) | CPU-belastning, totalt och tillgängligt RAM, belastningsgenomsnitt | CPU-kärnor (en rad per kärna, hur plattformen än numrerar dem) |
| Arista EOS | CPU-belastning, belastningsgenomsnitt, totalt och tillgängligt RAM | — |
| Brocade Fabric OS (SAN switches) | Switchens tillstånd, firmwareversion, CPU, minne | Switchens status, sensorer (temperatur, fläktar, nätaggregat), utbytbara enheter (FRU:er) |
| Cambium Networks cnMatrix | CPU, RAM, flash, temperatur, matningsspänning | Fläktar, PoE-portar, redundant nätaggregat |
| Cambium Networks Enterprise Wi-Fi (cnPilot, XV, XE, XH) | CPU, ledigt minne, Wi-Fi-klienter, anslutning till cnMaestro | Wi-Fi-radior (band, kanal, bredd, sändeffekt, klienter, brusgolv, airtime, tillstånd), SSID:er |
| Cisco IOS / IOS-XE | CPU, använt och ledigt minne, temperatur, fläkttillstånd, nätaggregatstillstånd | — |
| Cisco MDS 9000 (SAN switches) | CPU, minne | Nätaggregat, moduler, fläktlådor, VSAN:er |
| Dell Force10 / OS9 | CPU, minne | — |
| Extreme Networks EXOS / Switch Engine | CPU, temperatur, larm för övertemperatur, strömtillstånd | Nätaggregat, fläktar, minne per kortplats, stackmedlemmar |
| Extreme Networks Fabric Engine / VOSS | vIST-session, antal I-SID:er | Fabric-adjacencies (IS-IS) namngivna efter grannen, CPU och minne per kortplats, temperatursensorer, fläktar, nätaggregat |
| Extreme Networks IQ Engine (HiveOS) Access Points | CPU, minne, Wi-Fi-klienter, temperatur | Wi-Fi-radior (kanal, sändeffekt, brusgolv), SSID:er |
| Extreme Networks Wireless Controller (XIQ-C, ExtremeWireless) | Accesspunkter, aktiva accesspunkter, Wi-Fi-klienter | Accesspunkter (tillstånd, klienter, adress, programvara), Wi-Fi-radior (band, kanal, bredd, brusgolv, upptagen airtime), WLAN:er (SSID, klienter) |
| Fortinet FortiGate | CPU, minne, disk | — |
| HPE / Aruba ProCurve | CPU, totalt och ledigt minne | — |
| HPE Aruba Instant (AOS 8) | Klusternamn, firmwareversion, conductor | Accesspunkter (status, modell, CPU, minne), Wi-Fi-radior namngivna efter accesspunkt (kanal, sändeffekt, brusgolv, utnyttjande, klienter, tillstånd), SSID:er (klienter) |
| HPE Aruba Mobility Controller (AOS 8) | Accesspunkter, Wi-Fi-klienter, kontrollerns roll | Accesspunkter (status, modell, AP-grupp), Wi-Fi-radior namngivna efter accesspunkt (band, kanal, sändeffekt, utnyttjande, klienter, läge), SSID:er (klienter, accesspunkter uppe och nere), processorer, minne |
| Huawei VRP | CPU, minne, temperatur | — |
| Juniper Junos | CPU, minnesbuffert, temperatur | — |
| MikroTik RouterOS | CPU-belastning, temperatur, spänning | — |
| Palo Alto PAN-OS | Hanterings-CPU, sessionsutnyttjande, aktiva sessioner | — |
| Sophos Firewall (SFOS / XGS) | Minne, disk, swap, HA-tillstånd och peerns tillstånd, IPsec-tjänst, CPU-temperatur (SFOS v22 och senare) | IPsec-tunnlar (status kräver SFOS v20 och senare), CPU-kärnor |
| TP-Link Omada Access Points (EAP) | Wi-Fi-klienter | — |
| Ubiquiti EdgeOS / EdgeSwitch / UniFi Switches | CPU-belastning, totalt och tillgängligt RAM | — |
| Ubiquiti UniFi Access Points | Isolerat tillstånd, belastningsgenomsnitt, totalt och tillgängligt RAM | Wi-Fi-radior (band, airtime), SSID:er (band, kanal, klienter, sändeffekt, anslutningskvalitet), CPU-kärnor |

Mallens OID:er kopieras till enhetens egen lista, där du kan beskära eller utöka dem. När den första walken har identifierat tillverkaren erbjuder enhetens översikt den matchande mallen så länge den skulle lägga till något, och **Lägg till hälsokontroller** lägger till den med ett klick. Matchningen läser enhetens `sysObjectID`, och dess `sysDescr` där ett enterprisenummer rymmer två operativsystem: Extreme Fabric Engine på universell hårdvara rapporterar samma enterprisenummer (1916) som EXOS, och bara dess beskrivning (`…-FabricEngine (9.0.4.0)`) skiljer dem åt. UniFi-accesspunkter skiljs från Ubiquitis routrar på samma sätt (`U6-Pro 6.6.50.15098`), även när äldre firmware svarar med Net-SNMP:s gren, och IQ Engine-accesspunkter från de Aerohive-switchar som delar deras gren (`AP230, HiveOS 8.2r1`).

Enheter med **Auto-Apply Vendor Health Template** påslaget får mallens OID:er och tabeller vid sin första avsökning: enheter som en regel för automatisk import tar in, och enheter som importeras från **Granska resultat** med reglaget för tillverkarmall påslaget, vilket det är om du inte stänger av det. För att ge många enheter deras mall på en gång, som en upptäckt flotta från tiden innan reglaget fanns, markerar du dem i listan **Enheter** och använder **Tillämpa tillverkarmall** (se [Ändra många enheter på en gång](#ändra-många-enheter-på-en-gång)).

Att tillämpa en tillverkarmall är en engångskopia, så inget sprids när mallen ändras. Använd hellre en **OID Collection Template** för allt utöver en enskild enhet; tillverkarmallarna erbjuds som utgångspunkt när du skapar en.

### Mallar för OID-insamling

En **OID Collection Template** (**Nätverk → Inställningar → Mallar för OID-insamling**) är en namngiven OID-lista, oftast namngiven efter en enhetstyp som "Cisco Catalyst 9300", som hur många enheter som helst kopplas till. Kopplingen är levande, inte en kopia: en enhets OID-lista sätts ihop vid varje avsökning, så att redigera en mall ändrar vad varje kopplad enhet samlar in vid sin nästa avsökning, utan något synkroniseringssteg.

Innan du bygger en, kontrollera att du behöver den. Bitar in och ut per port, driftstatus, utnyttjande och fel per sekund samlas in för varje port vid varje avsökning utan några OID:er alls (se [Walk av gränssnitt](#walk-av-gränssnitt)), och de kan redan ge larm per port. Mallar är till för det som inte är per port: CPU, minne, temperatur, fläktar, nätaggregat, BGP-peers.

Om du kommer från Zabbix:

| Zabbix | OneUptime |
| --- | --- |
| Template | OID Collection Template |
| Item | En OID i den mallen |
| Discovery-regeln "Network interfaces by SNMP" med item-prototyper | Inbyggt och alltid på för gränssnittsräknarna: inget att skriva |
| Trigger | Monitorkriterier |
| Trigger-prototyp, en per upptäckt gränssnitt | Ett kriterium med **Gränssnitt** satt till `*`, som sprids ut per port |
| Discovery-regel över någon annan SNMP-tabell (tunnlar, radior, fläktar) med item-prototyper | En [SNMP-tabell](#snmp-tabeller) i mallen |
| Trigger-prototyp på en sådan tabell | Ett kriterium SNMP Table Value eller SNMP Table Row Is Unhealthy med **Row** satt till `*` |
| Värdgrupp | Etiketter |
| Åtgärden "Link template on host discovery" | En regels **OID Collection Template** för automatisk import |
| Åtgärd på en värdgrupp ("varna för varje switch") | En [larmpolicy](#larmpolicyer) |

En OID i en mall samlas in som den är skriven, så en OID som anger en rad i en tabell (`…ifSpeed.3`) samlar bara in den raden, vad som än finns på index 3 den dag som avsöks. Allt som är en lista — tunnlar, radior, fläktar, grannar — hör hemma i en [SNMP-tabell](#snmp-tabeller), som walkar varje rad och följer rader när de kommer och går. Gränssnittsdata per port behöver ingetdera: gränssnittswalken registrerar driftstatus, bitar in och ut per sekund, utnyttjande och en sammanlagd felfrekvens per sekund som serier. Fel per riktning, kasserade paket, administrativ status och länkhastighet går till enhetens gränssnittsinventarium, men är inte serier och kan inte ge larm.

Det finns tre sätt att koppla enheter, och i en flotta som discovery fortsätter att hitta spelar det tredje störst roll:

- En enhet i taget, på enhetens kort **Polling & Data Collection**.
- I bulk, genom att markera enheter i listan **Enheter** och använda **Set OID Collection Template**. Listans kolumn **Mall** visar vilka enheter som är kopplade till vad.
- Automatiskt, genom att sätta en OID Collection Template på en regel för automatisk import, så att varje enhet som en skanning importerar kopplas i samma ögonblick som den skapas.

En enhet samlar först in mallens OID:er och sedan sina egna **Device-Specific Health OIDs**. När båda anger samma OID samlas den in en gång, med enhetens namn och beskrivning som vinnare, och mallens poster behåller sin plats, så enhetsspecifika tillägg kan aldrig tränga undan dem.

| Gräns | Värde |
| --- | --- |
| Hälso-OID:er som en enhet avsöker | 200 |
| OID:er i en mall | 150 |
| En kopplad enhets egna OID:er | 50 |
| En okopplad enhets egna OID:er | 200 |

Gränserna läggs ihop, så en kopplad enhet kan aldrig avsöka mer än 200 OID:er. Att gå över är ett valideringsfel när du sparar, aldrig en tyst avkortning vid avsökningen, och att koppla en enhet som redan har fler än 50 egna nekas med ett meddelande som säger hur många som måste tas bort.

En mall som enheter fortfarande är kopplade till kan inte tas bort. Koppla bort dem först, till exempel med massåtgärden **Clear OID Collection Template**, så att en borttagning aldrig i tysthet stoppar insamlingen i en hel flotta.

### Egna OID:er

Lägg till de OID:er du vill samla in vid varje avsökning, i en mall eller som enhetsspecifika tillägg:

| Fält | Beskrivning | Obligatoriskt |
| --- | --- | --- |
| OID | Den numeriska OID:n, till exempel 1.3.6.1.2.1.1.1.0. | Ja |
| Namn | Ett lättläst namn för OID:n, till exempel sysDescr. | Nej |
| Beskrivning | Vad OID:n representerar. | Nej |

Insamlade värden visas i diagram på enhetens sida **Mätvärden**, och kriterierna **SNMP OID-värde**, **SNMP OID finns** och **SNMP OID-takt (per sekund)** varnar för dem. En räknare (Counter32 eller Counter64) växer bara, så varna för hur snabbt den har vuxit sedan förra avsökningen. OID-väljaren i de kriterierna listar de OID:er som den valda enheten samlar in, mallens och dess egna, så det finns inget att skriva.

Långa OID-listor delas upp på flera SNMP GET-förfrågningar så att varje får plats i ett UDP-datagram. Om du höll dina OID-listor korta för att en äldre version rapporterade en enhet som svarade `tooBig` som offline, behöver du inte det längre.

### Hitta OID:er med en SNMP-walk

En enhets sida **SNMP-walk**, under **Mer** i dess meny, visar varje OID som enheten svarar på, med typ, värde och, där OneUptime känner MIB:en, namn. Det är den `snmpwalk` du annars skulle köra från sondens nätverk, körd av enhetens egen sond med de autentiseringsuppgifter som OneUptime sparar för den, och som aldrig når din webbläsare.

Skriv en numerisk OID under **Start-OID**, eller tryck på en av startpunkterna under det: **Allt**, **System**, **Gränssnitt**, **Värdresurser** eller **Leverantörsspecifik**. Tryck sedan på **Starta walk**. Sonden plockar upp walken inom tio sekunder och skickar en förfrågan i taget, högst 1 000 OID:er på högst 45 sekunder, så att en walk aldrig översvämmar enheten. Finns det mer att läsa läser **Fortsätt walk** nästa 1 000 från där den stannade. En enhet har en walk åt gången, och dess walkar sparas i två dagar.

Varje rad säger var dess OID är känd: ett värde som en leverantörs hälsomall samlar in, en kolumn i en leverantörsmalls SNMP-tabell, en räknare som gränssnittswalken redan visar i diagram för varje port, eller en OID under leverantörens MIB. Från en rad:

- **Samla in** lägger till OID:n i enhetens **Device-Specific Health OIDs**: varje avsökning samlar in den från och med nästa, och enhetens sida **Mätvärden** visar den i ett diagram. På en enhet som är kopplad till en OID Collection Template kan radens meny i stället lägga till den i mallen, för varje enhet som använder den.
- **Skapa larm** visas när OID:n samlas in och öppnar en ny nätverksenhetsmonitor för enheten med ett kriterium på OID:n. En räknare börjar på **SNMP OID-takt (per sekund)** och en mätare på **SNMP OID-värde**, båda över ett tröskelvärde du själv anger; en drifttid varnar under tio minuter (enheten startade om), allt annat när det ändras från det lästa värdet.
- **Kopiera OID**, i radens meny, kopierar OID:n.

**Ladda ner**, bredvid walkens sammanfattning, sparar det walken läste som en fil: **snmpwalk-text (.txt)**, en OID per rad så som `snmpwalk -On` skriver ut den, som alla SNMP-verktyg och all leverantörssupport kan läsa, eller **CSV-kalkylblad (.csv)** med varje OID:s namn, MIB, typ och värde. Filen innehåller varje OID som walken läste, fortsatta walkar inräknade, oavsett vad filtret visar, och har namn efter enheten, underträdet och tiden då den sparades. Alla som kan läsa enhetens senaste walk kan ladda ner den.

En walk som misslyckas säger varför, och vad du ska kontrollera: en enhet som inte svarar (SNMP avstängt, UDP 161 blockerad eller, för v1 och v2c, en felaktig community-sträng, som en agent ignorerar utan ett ord), en SNMPv3-användare, ett lösenord eller ett protokoll som enheten avvisade, eller en del av trädet som autentiseringsuppgifternas SNMP-vy utelämnar. En walk som stannar halvvägs behåller det den har läst. En walk kräver behörigheten **Create Network Device Diagnostic** och en sond som är ny nog för SNMP-walk: med en äldre ber sidan dig att uppdatera den.

### Walk av många enheter på en gång

När ett värde spelar roll i en hel flotta, till exempel CPU:n på varje router eller temperaturen på varje switch på en plats, kör du en walk av enheterna tillsammans i stället för en enhetssida i taget. Markera dem i listan **Enheter**, genom att bocka för rader eller markera alla enheter som filtren matchar, och använd **SNMP-walk** i **Massåtgärder**. Eller tryck på **Jämför med andra enheter** i en OID:s meny på en enhets egen sida **SNMP-walk**: sidan öppnas med den enheten vald och den OID:n att starta vid, och du lägger till resten. Sidan finns också under **Nätverk → Avancerad → SNMP-walk**, där du väljer enheter en och en eller alla enheter med en etikett.

Varje enhet walkas på samma sätt som på sin egen sida: av sin egen sond, med de SNMP-autentiseringsuppgifter som OneUptime sparar för den (v1, v2c eller v3, från enheten, dess autentiseringsprofil eller dess plats), högst 1 000 OID:er per enhet. Upp till 50 enheter walkas åt gången. Starta vid en OID för att kontrollera det värdet på varje enhet, eller vid ett underträd för att jämföra vad enheterna exponerar under det. Varje enhets svar visas så snart det kommer in, och sidan väntar upp till fem minuter på den långsammaste sonden.

Resultatet listar varje OID som någon enhet svarade på, en OID per rad:

- **Besvarad av** anger hur många av de enheter vars walk nådde OID:n som svarar på den, och öppnar varje enhets eget värde. En enhet vars walk stoppade vid sin gräns före OID:n räknas aldrig som en enhet utan den.
- Ett värde som alla enheter läser likadant visas en gång; tal som skiljer sig visas som det lägsta och det högsta, och text som skiljer sig som hur många olika värden det finns.
- **Bara OID:er som vissa enheter inte svarar på**, bredvid filtret, behåller bara de OID:er som en del av flottan saknar.
- **Samla in på 12 enheter** lägger till OID:n på varje enhet som svarar på den och inte redan samlar in den, så som **Samla in** gör på en enhet: en gång per enhet, aldrig två gånger, och en enhet som vägrar, till exempel för att dess lista är full, nämns med orsaken medan de andra går vidare. När de enheterna är kopplade till en OID Collection Template kan radens meny i stället lägga till OID:n i mallen, för varje enhet som använder den.

Ovanför resultatet listas varje enhet som inte walkades fullständigt, med orsaken och vad som ska åtgärdas: ingen sond, inga SNMP-autentiseringsuppgifter, avvisade autentiseringsuppgifter, inget svar eller ingen rapport från dess sond. En enhets namn öppnar enhetens egen sida **SNMP-walk** med just den här walken, där **Fortsätt walk** läser vidare och **Skapa larm** startar en monitor. **Ladda ner CSV** sparar varje OID från varje enhet i en fil, med enhetens namn i första kolumnen. Sidans adress behåller enheterna och OID:n, så att en omladdning eller en delad länk öppnar samma walk, och walkarna sparas i två dagar.

### SNMP-tabeller

En del av det en enhet vet är en lista: en rad per IPsec-tunnel, Wi-Fi-radio, SSID, fabric-granne, fläkt eller nätaggregat. En SNMP-tabell definieras av sina kolumner, och varje rad walkas vid varje avsökning, så en tunnel som läggs till, byter namn eller tas bort följs utan att någon redigerar något.

| Fält | Vad det gör |
| --- | --- |
| Namn och nyckel | Vad tabellen heter. Nyckeln (bokstäver, siffror och understreck, skapad från namnet när den lämnas tom) är det som kriterier, mätvärden och mallvariabler använder, så att byta namn på en tabell bryter aldrig ett larm. |
| Typ | Vad raderna är: VPN-tunnlar, Wi-Fi-accesspunkter, Wi-Fi-radior, Wi-Fi-SSID:er, routinggrannar, hårdvara eller generiskt. Wi-Fi-typerna matar enhetens [Wi-Fi-sida](#fliken-wi-fi). |
| Kolumner | Kolumn-OID:erna som ska samlas in (tabellpostens OID plus kolumnnumret, till exempel `1.3.6.1.4.1.2604.5.1.6.1.1.1.1.9` för en Sophos-tunnels status), var och en med ett namn och eventuellt en enhet, en roll (status, band, kanal, kanalbredd, sändeffekt, klienter, brusgolv, utnyttjande, SSID), värdeetiketter och friska värden. |
| Radnamn | Valfria kolumner vars värden namnger varje rad, till exempel en tunnels anslutningsnamn. Utan dem namnges rader efter sitt index. Ett namn kan komma från en syskontabell som delar indexet (Fabric Engine namnger IS-IS-adjacencies från `rcIsisAdjHostName`), eller från en överordnad tabell vars index inleder den här tabellens (Aruba Instant namnger varje radio efter dess accesspunkt). En tabell som indexeras efter ett namn (ArubaOS indexerar sina SSID:er efter SSID) namnges efter sitt avkodade index. |
| Radgräns | Hur många rader som behålls: 100 som standard, högst 250. |

Tal läses som tal, och text som börjar med ett tal läses som det talet (`"36"`, `"-95 dBm"`, `"80MHz"`), eftersom många tillverkare lägger tal i strängar. Sätt en kolumns värdetyp till **Text only** för värden som bara ser numeriska ut. **Value labels** gör koder till ord (`0=inactive, 1=active`): det råa värdet är fortfarande det som visas i diagram och jämförs, etiketten är det som visas. **Healthy values** (`1`) anger vilka värden som betyder att allt är bra: de färgar raden på enhetens sida **SNMP-tabeller** och driver kriteriet **SNMP-tabellrad är ej felfri**.

Vissa kolumner i tillverkarmallar **justerar** också talet de läser, för MIB:ar som håller ett värde i en egen enhet: ArubaOS rapporterar sändeffekten fördubblad (läses × 0.5), Aruba Instant brusgolvet utan tecken (× −1), Aerohive brusgolvet plus 256 (− 256) och Extremes kontroller kanalbredden i steg om 20 MHz (× 20). Det justerade talet är det som visas, ritas i diagram och jämförs, så **Noise Floor Större än -80** betyder samma sak hos varje tillverkare, och tabellredigeraren visar beräkningen under kolumnen.

Tabeller kommer från en [OID Collection Template](#mallar-för-oid-insamling), delad av varje kopplad enhet (upp till 10 tabeller), eller från enheten själv under **Device-Specific SNMP Tables** (upp till 10 till). De slås ihop efter nyckel vid varje avsökning, mallen först, och en enhetstabell med samma nyckel ersätter mallens. Båda redigerarna erbjuder **Add a Vendor's Tables**.

Sonden walkar varje kolumn som ett underträd, inom en budget på 30 sekunder som alla tabeller på enheten delar. En tabell som inte kan walkas säger varför och får aldrig avsökningen att misslyckas: enhetens sida **SNMP-tabeller** behåller sina senaste bra rader och säger att den senaste walken misslyckades, medan kriterier bara bedömer det som den här walken producerade, så en timeout läses aldrig som en tom tabell. Varje numerisk cell registreras som mätvärdet `oneuptime.monitor.snmp.table.value`, med attributen `snmpTableKey`, `snmpTableName`, `snmpTableColumn`, `snmpTableColumnOid`, `snmpTableRow` och `snmpTableRowIndex`, så en instrumentpanel kan visa varje tunnels status eller varje radios sändeffekt i ett diagram, och en mätvärdesmonitor kan gruppera efter `snmpTableRow`.

### Fliken Wi-Fi

En enhet vars walk innehåller en Wi-Fi-tabell — accesspunkter, radior eller SSID:er, så som Wi-Fi-tillverkarmallarna tar med dem — får en sida **Wi-Fi**. Den öppnas med accesspunkter uppe (på en kontroller), radior påslagna, klienter och SSID:er, och listar sedan varje accesspunkt som en kontroller hanterar med dess tillstånd, radior och klienter; varje radio med band, kanal, frekvens, kanalbredd, sändeffekt, klienter, brusgolv och airtime; och varje SSID med dess band och klienter. Kolumner hittas efter sin roll, så alla tillverkares tabeller som märker sina kolumner visas på samma sätt.

Tillverkare delar upp dessa uppgifter olika, och sidan sätter ihop dem igen:

- Frekvensen beräknas från bandet och kanalen med 802.11-kanalplanen (2.4, 5 och 6 GHz). En kontroller som rapporterar frekvensen där dess MIB säger kanal (Extremes) läses tvärtom.
- En radio som inte rapporterar något band placeras efter sin kanal: 1 till 14 är 2.4 GHz, 32 till 177 är 5 GHz, och ett nummer som bara 6 GHz använder (37, 53, 181…) är 6 GHz.
- UniFi rapporterar kanal, sändeffekt och klienter per SSID: en radio hämtar dem från SSID:erna på sitt band.
- Aruba räknar klienter per radio: en accesspunkts klienter är dess radiors.
- Ett gränssnitt som inte sänder något nätverk (IQ Engine listar varje gränssnitt, med N/A för dem) listas inte som SSID.
- Ett nätverk som en accesspunkt kör för egen del är inget SSID, så det varken listas eller räknas: UniFis trådlösa mesh-länk (`vwire-…`) och dess nätverk för att adoptera nya UniFi-enheter (`element-…`), samt en Extreme-kontrollers WDS- och mesh-tjänster. Ett dolt SSID som du själv har skapat listas som alla andra.

På en enhet som inte rapporterar Wi-Fi än nämner sidan dess tillverkares mall, matchad från den senaste avsökningen på samma sätt som automatisk tillämpning matchar den, och tillämpar den med **Tillämpa mall**; radiorna dyker upp efter nästa avsökning.

### Wi-Fi-tillverkare som stöds

Vad varje Wi-Fi-tillverkare rapporterar via SNMP, och vad bara dess moln har:

| Tillverkare | Accesspunkter och kontroller | Tillverkarmall | Läses via SNMP | Kräver tillverkarens moln-API (inte byggt) |
| --- | --- | --- | --- | --- |
| Cambium Networks | Enterprise Wi-Fi-accesspunkter (cnPilot, XV, XE, XH) | Cambium Networks Enterprise Wi-Fi (cnPilot, XV, XE, XH) | Varje radios band, kanal, bredd, sändeffekt, klienter, brusgolv, airtime och tillstånd; SSID:er; CPU, minne | Flottvyer i cnMaestro |
| Ubiquiti UniFi | UniFi-accesspunkter (UAP, U6, U7, UK) | Ubiquiti UniFi Access Points | Varje radios band och airtime; varje SSID:s kanal, klienter och sändeffekt; CPU per kärna, minne | Data per klient och vyer per site i UniFi Network-applikationen |
| HPE Aruba | Instant-kluster (AOS 8), via deras virtuella kontroller | HPE Aruba Instant (AOS 8) | Varje accesspunkts status, CPU och minne; varje radios kanal, sändeffekt, brusgolv, utnyttjande, klienter och tillstånd; SSID:er med klienter | — |
| HPE Aruba | Mobility Controllers (AOS 8) | HPE Aruba Mobility Controller (AOS 8) | Varje hanterad accesspunkts status; varje radios band, kanal, sändeffekt, utnyttjande och klienter; SSID:er med klienter; kontrollerns CPU och minne | — |
| HPE Aruba | Accesspunkter på AOS 10, hanterade av Aruba Central | — | Nåbarhet (ping) | Radior, SSID:er och klienter: Aruba Central-API:et |
| Extreme Networks | IQ Engine-accesspunkter (HiveOS) | Extreme Networks IQ Engine (HiveOS) Access Points | Varje radios kanal, sändeffekt och brusgolv; SSID:er; CPU, minne, klienter, temperatur | Klient- och flottvyer i ExtremeCloud IQ |
| Extreme Networks | ExtremeCloud IQ Controller (tidigare Extreme Campus Controller) och ExtremeWireless-kontroller | Extreme Networks Wireless Controller (XIQ-C, ExtremeWireless) | Varje accesspunkts tillstånd och klienter; varje radios band, kanal, bredd, brusgolv och upptagen airtime; WLAN:er med klienter | — |
| TP-Link | Omada-accesspunkter (EAP) | TP-Link Omada Access Points (EAP) | Antalet klienter, på firmware med TP-Links EAP-klient-MIB | Radior, kanaler och SSID:er: Omada Controller-API:et |
| Juniper | Mist-accesspunkter | — | Nåbarhet (ping); accesspunkter som går upp och ner, via Mists webhooks | Allt annat: Mists moln-API |

Mallarna matchas från varje enhets `sysObjectID` och `sysDescr`, så automatisk tillämpning, **Matcha varje enhets tillverkare** i massåtgärden **Tillämpa tillverkarmall** och Wi-Fi-sidan väljer dem utan att någon säger till, utom TP-Links, som du tillämpar själv. Så slår du på SNMP, per tillverkare:

- **Cambium**: i cnMaestro ställs SNMP in per AP-grupp (Configuration → Wi-Fi Profiles → AP Groups → Management → SNMP), med en v2c-community eller en v3-användare. Lägg till varje accesspunkt.
- **Ubiquiti UniFi**: slå på SNMP i UniFi Network-applikationen, som ställer in det på de enheter den hanterar. Lägg till varje accesspunkt.
- **HPE Aruba Instant**: slå på SNMP för klustret och lägg till dess virtuella kontrollers adress som en enhet; den svarar för varje accesspunkt.
- **HPE Aruba Mobility Controller**: lägg till kontrollern; campus-accesspunkter svarar inte på SNMP själva.
- **Extreme IQ Engine**: slå på SNMP i den nätverkspolicy som ExtremeCloud IQ skickar till accesspunkterna, och lägg till varje accesspunkt.
- **Extreme Wireless Controller**: slå på SNMP i kontrollerns administrationsinställningar och lägg till kontrollern.
- **TP-Link Omada**: slå på SNMP för siten i Omada Controller (Network Config → SNMP), lägg till accesspunkterna och tillämpa mallen från deras sida Inställningar eller med **Tillämpa tillverkarmall**.
- **Juniper Mist**: Mist-accesspunkter svarar inte på SNMP. Lägg till dem som enheter med bara ping för nåbarheten, och skicka Mists webhook `device-updowns` till en [monitor för inkommande förfrågningar](/docs/monitor/incoming-request-monitor) för att göra en accesspunkt som går offline till en incident.

En kontrollers tabell behåller upp till 250 rader: på en kontroller med fler än 250 accesspunkter eller radior listas inte resten, och tabellen säger det. Dess antal accesspunkter och klienter är hälso-OID:er, så de räknar allt.

### Transceivrar

SFP-, SFP+-, SFP28- och QSFP-optiken i en enhets portar läses vid varje avsökning som walkar gränssnitt: det finns inget att slå på och ingen mall att tillämpa. För varje optikmodul behåller OneUptime:

- Vad den är: tillverkare, artikelnummer, serienummer, revision, typ och våglängd, så som modulen rapporterar dem. Tredjepartsmoduler (FS.com, FLEXOPTIX, Carritech och resten) läses likadant som switchtillverkarens egna.
- Dess mätningar: temperatur, matningsspänning, laserns biasström samt sänd och mottagen effekt, från dess digitala optiska övervakning (DOM, även kallad DDM). En QSFP rapporterar effekt och bias per lane.
- Enhetens egna tröskelvärden: de låga och höga varnings- och larmgränser som switchen rapporterar för varje mätning. En modul bedöms mot dem och inget annat; OneUptime hittar aldrig på egna gränser.
- En månads mottagen effekt: dygnsgenomsnittet för den svagaste lanen under de senaste 30 dagarna. En smutsig kontakt, en böjd fiber eller en modul som slits syns här veckor innan länken faller.

Enhetens sida **Gränssnitt** öppnas med ett kort **Transceivrar**: problemen först, sedan en rad per modul med dess port, vad den är, en status i ord och dess mätningar. En mätning över ett tröskelvärde färgas och namnges (**Lågt larm**, **Hög varning**), och ett litet diagram över månadens mottagna effekt står bredvid RX-värdet; en QSFP:s rad visar dess sämsta lane. Klicka på en rad för att se varje lane mot varje tröskelvärde, trenden för mottagen effekt med den bästa dagen och modulens identitet. En enhet som inte rapporterar någon optik, med bara kopparportar eller en agent som inte exponerar dem, visar inget kort alls.

| Status | Betyder |
| --- | --- |
| Frisk | Varje mätning som enheten har tröskelvärden för ligger innanför dem. |
| Varning | En mätning ligger vid eller över ett varningströskelvärde. |
| Larm | En mätning ligger vid eller över ett larmtröskelvärde, eller enheten flaggar signalförlust eller sändarfel. |
| Inte identifierad | Porten hade en modul och rapporterar inte längre någon, medan porten fortfarande är aktiverad. Sidan nämner fortfarande vad som satt där. |
| Inga tröskelvärden | Modulen rapporterar mätningar, men enheten rapporterar inga gränser att bedöma dem mot. Varna för dem med **SNMP-transceiver-mätvärde**. |
| Identifierad | Modulen rapporterar ingen diagnostik alls: vanligt för koppar-SFP:er och direct-attach-kablar. |
| Port avaktiverad | Porten är avstängd, så dess laser är släckt med avsikt: dess mätningar visas men bedöms aldrig. |

Enhetens `sysObjectID` väljer var mätningarna kommer ifrån: tillverkarens egen tabell först, där den innehåller det som standardtabellen saknar, och ENTITY-SENSOR-MIB som reserv.

| Enheter | Läses från | Tröskelvärden |
| --- | --- | --- |
| Cisco | CISCO-ENTITY-SENSOR-MIB, matchad till portar via ENTITY-MIB | Ja |
| Arista | ENTITY-SENSOR-MIB, med tröskelvärden från ARISTA-ENTITY-SENSOR-MIB | Ja |
| Juniper | JUNIPER-DOM-MIB, med mätningar per lane för moduler med flera lanes | Ja |
| HPE Comware och H3C | HH3C-TRANSCEIVER-INFO-MIB | Ja |
| HPE Aruba ProCurve / ArubaOS-Switch | HP-ICF-TRANSCEIVER-MIB | Ja |
| MikroTik RouterOS | MIKROTIK-MIB (`mtxrOpticalTable`), med flaggor för signalförlust och sändarfel | Nej |
| Cambium Networks cnMatrix (4.5 och senare) | CAMBIUM-NETWORKS-TRANSCEIVER-MIB | Nej |
| Brocade Fabric OS | FA-EXT-MIB (`swSfpStatTable`), läst som text: `-inf` betyder inget ljus | Nej |
| Alla andra enheter | ENTITY-SENSOR-MIB (RFC 3433), matchad till portar via ENTITY-MIB | Nej |

Den första avsökningen läser allt. Senare avsökningar läser bara det som ändras — mätningarna, och de serienummer som avslöjar en utbytt modul — och resten (tröskelvärden, identitet, vilken modul som sitter i vilken port) läses om när en modul sätts i, tas ut eller byts, och minst en gång i timmen. En enhet utan någon av dessa MIB:ar kostar en förfrågan per provad MIB. Läsningen har en egen budget på 20 sekunder, och en läsning som får timeout eller avbryts behåller enhetens senaste bra moduler i stället för att rapportera dem som borta.

En modul som saknas i en aktiverad port visas direkt som **Inte identifierad** på sidan, och räknas som saknad för larm efter två avsökningar i rad, så en agent som svarar tomt en gång kallar inte ut någon. En modul som dras ur en avstängd port glöms helt enkelt bort, och ett tystat gränssnitt behåller sin modul på sidan men ger aldrig larm.

Varje mätning är också ett enhetsmätvärde, en serie per port och lane, i de enheter som sidan visar: `oneuptime.monitor.snmp.transceiver.temperature` (°C), `oneuptime.monitor.snmp.transceiver.voltage` (V), `oneuptime.monitor.snmp.transceiver.bias.current` (mA), `oneuptime.monitor.snmp.transceiver.tx.power` och `oneuptime.monitor.snmp.transceiver.rx.power` (dBm), med attributen `interfaceName`, `interfaceIndex` och `lane`. En instrumentpanel kan visa en länks ljus över månader, och en mätvärdesmonitor kan varna för det.

En utredning av OneUptime AI av en incident eller larm från en nätverksenhetsmonitor börjar med optiken i de berörda portarna: fortfarande identifierad eller inte, varje mätning mot enhetens tröskelvärden och de senaste veckornas mottagna effekt. AI:n kan också läsa vilken enhets optik som helst när du frågar om den.

### Enhetsidentitet

Efter den första lyckade walken läser OneUptime SNMPv2-systemgruppen och, där enheten stöder det, ENTITY-MIB, och fyller i enhetens post: systemnamn, beskrivning, placering, kontakt, drifttid, tillverkare, modell, serienummer och firmwareversion. På FortiGate-, Juniper-, MikroTik- och Sophos-enheter läser ytterligare en förfrågan det som ENTITY-MIB lämnar tomt från tillverkarens egen MIB. Tillverkarens enterprise-OID (`sysObjectID`) är enhetens fingeravtryck: den namnger tillverkaren och väljer den matchande tillverkarmallen. Samma uppgifter visas i [inventariet](/docs/inventory/cmdb-sync#tillgångsattribut-för-nätverksenheter) tillsammans med alla dina andra tillgångar.

En enhet med bara ping behåller det namn och den adress som du, eller en discovery-skanning, gav den. Det som dess egen pollning inte har läst hämtar den från discovery:

- Det systemnamn, den beskrivning, `sysObjectID`, plats, kontakt, modell, serienummer, firmware och programvaruversion som den senaste [discovery-skanningen](#upptäck-enheter-med-en-nätverksskanning) av dess adress läste över SNMP, och de omvända DNS-namn och NetBIOS-namn som den hittade.
- Dess MAC-adress, från ARP-tabellen i en genomgången router på dess plats, eller annars från den första Ethernet-port som den skanningen läste.
- För en enhet som pollas på ett DNS-namn, adressen som dess sond slog upp namnet till.

De sparas bredvid enhetens egna fält, skrivs aldrig in i dem, och varje skanning, router-walk eller pollning som läser något av dem igen uppdaterar det. En skanning läser en värds MAC-adress, modell, serienummer, firmware och programvaruversion med några fler förfrågningar efter dess systemgrupp, i högst fem sekunder per värd. En värd som slutar svara på dem räknas ändå som en värd som har svarat, och det som skanningen inte kunde läsa behåller sitt senaste värde. Enhetens översikt och dess objekt i inventariet visar vilken skanning, router eller sond som läste varje värde, och när. Ett värde som du har sparat på enheten ersätts aldrig. När en skanning hittar en annan maskin på enhetens adress, till exempel ett DHCP-lån som har flyttat, säger översikten det, och inget av det som den skanningen läste där används. Kolumnen **Vendor / Model** i listan **Enheter** visar den tillverkare som enhetens uppgifter anger, och listans filter **Leverantör** och kolumnens sortering hittar varje enhet efter den tillverkare som kolumnen visar, oavsett om den sparats på enheten, lästs av dess pollning eller en skanning, eller angetts av dess nätverkskontroller eller listan över upptäckta enheter.

En Meraki-switch, en Meraki-åtkomstpunkt eller en Meraki-appliance ger varken serienummer eller firmware över SNMP: när enheten pollas direkt svarar den på systemgruppen och gränssnittstabellerna, som ger dess modell och dess MAC-adress, och inget mer. När en [Meraki-anslutning](/docs/monitor/network-traffic#cisco-meraki-utan-netflow) läser dess organisation hämtar enheten dem, och allt annat som dess pollning lämnar tomt, från Meraki-dashboarden, och dess kort **Inventarie** nämner anslutningen på en rad **Meraki**.

För att läsa en enhet igen nu trycker du på **Uppdatera** på dess kort **Inventarie**. Dess sond pollar den inom en minut, och dess Meraki-anslutning läser organisationen igen. Kortet säger när den nya avläsningen har kommit in, eller att sonden inte kunde nå enheten. **Uppdatera** finns för den som får redigera nätverksenheter, på en enhet som en sond pollar eller som en Meraki-anslutning beskriver. När den nya avläsningen har kommit in visar även enhetens status och dess kort **Enhetsinformation** den. Om bara Meraki-dashboarden fortfarande inte har lästs tre minuter senare säger kortet det, med en länk till Meraki-anslutningen på nätverkets sida **Trafik**, där raden säger varför.

## Upptäck enheter med en nätverksskanning

I stället för att lägga till enheter en i taget kan du skanna ett adressintervall från en sond och importera det som svarar.

```mermaid title="Från en skanning till avsökta enheter"
flowchart TB
    Scan["Discovery-skanning<br/>på en sond"]
    Ping["Pinga varje adress<br/>i intervallet"]
    Check{"Skanningsmetod?"}
    Read["Läs varje värds namn och<br/>tillverkare via SNMP"]
    Found["Hittade värdar"]
    Review["Review Results:<br/>välj och importera"]
    Rules["Regler för automatisk import:<br/>importerar själva"]
    Devices["Enheter, avsökta av<br/>skanningens sond"]
    Scan --> Ping
    Ping --> Check
    Check -->|"SNMP"| Read
    Check -->|"ICMP"| Found
    Read --> Found
    Found --> Review
    Found --> Rules
    Review --> Devices
    Rules --> Devices
```

:::steps
### Öppna Identifiering
Gå till **Nätverk → Identifiering** och klicka på **Starta skanning**. **Discover Devices** på Nätverk-**Översikt** öppnar samma formulär.

### Ange vad som ska skannas
Skriv intervallet i **Skanningsmål**, kontrollera **Sond** och välj **Skanningsmetod**: **ICMP (ping)**, som en ny skanning börjar på, eller **SNMP**.

### Lägg till autentiseringsuppgifter att prova
Bara en SNMP-skanning ber om autentiseringsuppgifter: väljer du **SNMP** tillkommer steget **SNMP-autentiseringsuppgifter**, med de uppsättningar autentiseringsuppgifter som ska provas. En [ICMP-skanning](#icmp-skanningar) har inget andra steg, och **Starta skanning** finns på första sidan.

### Starta skanningen
Klicka på **Starta skanning**. Sonden skannar intervallet och rapporterar hur många värdar den skannade och hur många som svarade: hur många som svarade på SNMP, eller, vid en ICMP-skanning, hur många som svarade på ping. Om du vill skanna intervallet igen senare klickar du på **Kör igen** på skanningen.

### Importera det den hittade
Klicka på **Granska resultat** på skanningen, välj de värdar som ska importeras och klicka på **Nästa**. Välj hur ofta de kontrolleras och om var och en får en monitor, och importera dem sedan; se [Import av det en skanning hittade](#import-av-det-en-skanning-hittade).
:::

| Fält | Beskrivning | Obligatoriskt |
| --- | --- | --- |
| Skanningsmål | Adresserna som ska skannas, i [CIDR- eller oktettintervallnotation](#notation-för-skanningsmål). | Ja |
| Sond | Sonden som kör skanningen. Den måste nå intervallet direkt. På OneUptime Cloud måste det vara en egen sond: OneUptimes sonder på internet kör inga skanningar. Ett projekt med exakt en anpassad sond börjar med den. Ett projekt utan egen sond får veta det, med **Lägg till en sond** bredvid fältet. | Ja |
| Skanningsmetod | **ICMP (ping)** pingar varje adress i intervallet och listar det som svarar, utan autentiseringsuppgifter: en [ICMP-skanning](#icmp-skanningar). **SNMP** pingar också och frågar sedan varje värd som svarar om dess namn och tillverkare. En ny skanning börjar på **ICMP (ping)**; **Redigera** ändrar det senare, och skanningen körs igen. | Ja |
| Autentiseringsuppgifter att prova | Det andra steget i en SNMP-skanning: de uppsättningar autentiseringsuppgifter som ska provas, i ordning. Varje värd tillfrågas med varje uppsättning tills en svarar, så lägg till en uppsättning per grupp av enheter som delar version och community eller v3-användare. **Lägg till fler autentiseringsuppgifter** lägger till en. | När metoden är SNMP |

Hopfällda under **Fler fält** i första steget, för de skanningar som behöver dem:

| Fält | Beskrivning | Standard |
| --- | --- | --- |
| Namn | Vad skanningen är till för, så att du kan skilja den från andra skanningar. Listan visar skanningsmålet när detta är tomt. | Tomt |
| Slå upp Windows-namn (NetBIOS) | Fråga varje värd som saknar SNMP-systemnamn efter dess NetBIOS-namn, dess Windows-datornamn, via UDP 137. Det namnet vinner över värdens omvända DNS-namn. Bara privata adresser och anpassade sonder; se [Så namnges upptäckta enheter](#så-namnges-upptäckta-enheter). | På |
| Namnge enheter efter deras korta värdnamn | Namnge importerade enheter efter första delen av ett fullständigt kvalificerat värdnamn: `core-sw-01` i stället för `core-sw-01.corp.example.com`. | Av |
| Upprepa den här skanningen | Kör skanningen igen med ett intervall, **Intervall för ny skanning (minuter)**, på minst 15 minuter, för att hålla discovery igång; se [regler för automatisk import](#importera-automatiskt-med-regler-för-automatisk-import). Värdar som en upprepad skanning hittar väntar på din granskning om inte en regel för automatisk import matchar dem. Avstängd visar skanningen **Vid behov** och körs igen varje gång du klickar på **Kör igen**. | Av |

### Notation för skanningsmål

Skanningsmålet tar två notationer, båda bara IPv4. CIDR är ett sammanhängande subnät:

```text
192.168.1.0/24
10.0.5.0/28
```

Nätverks- och broadcastadresserna hoppas över, så ett `/24` skannar 254 värdar. `/31` och `/32` har ingen nätverks- eller broadcastadress att hoppa över, så varje adress i dem skannas.

I ett oktettintervall får vilken som helst av de fyra oktetterna vara ett inkluderande intervall `low-high` i stället för ett enda tal:

```text
10.16-22.0-255.51-66
10.48-50.0-255.51-66
192.168.1.10-40
10.0.0.5
```

Varje adress i resultatet skannas, och ingen behandlas som en nätverks- eller broadcastadress, eftersom det inte finns någon prefixlängd att härleda den ur: `10.0.0.0-255` innefattar `10.0.0.0` och `10.0.0.255`.

- Varje oktett är ett tal från 0 till 255, eller ett intervall vars nedre gräns kommer först. `10.22-16.0.1` nekas som ett omvänt intervall i stället för att i tysthet skanna ingenting.
- En ensam adress (`10.0.0.5`) skannar exakt den värden.
- En skanning täcker högst 32 768 adresser. Ett större mål nekas när du sparar skanningen: dela upp det i flera skanningar, eller smalna av intervallen.

Mål kontrolleras när skanningen sparas, så ett skrivfel syns i formuläret i stället för minuter senare som en misslyckad skanning.

Oktettintervall finns för nätverk som inte är formade som CIDR-block. `10.16-22.0-255.51-66` skannar `.51` till `.66` i varje `/24` från `10.16` till `10.22`: 28 672 adresser. Skrivet i CIDR kräver det 1 792 skanningar, och det minsta CIDR-block som innehåller det (`10.16.0.0/13`) är 512k adresser, varav 95 % inte är värda att sondera.

### Vad en skanning importerar

Varje värd som en skanning hittar importeras som en sondavsökt enhet, med skanningens sond tilldelad och avsökningen påslagen, så den har en status från sin första avsökning. Det som skiljer sig mellan värdarna är vad de har med sig:

- Värdar som svarade på SNMP importeras med adressen som svarade som värdnamn, namnet valt enligt nedan och de autentiseringsuppgifter som svarade, så en v3-skanning importerar enheter som är redo att walkas via v3 och som genast börjar samla in gränssnitt och inventarium.
- Värdar som svarade på ping men inte på SNMP — varje värd som en [ICMP-skanning](#icmp-skanningar) hittar, och de värdar som en SNMP-skanning inte kunde identifiera — importeras utan autentiseringsuppgifter. Sonden pingar dem enligt deras schema; lägg till autentiseringsuppgifter senare, på enheten eller som en profil på den eller dess plats, så börjar samma sond också walka dem.

En värd som redan är registrerad som enhet är markerad **Redan tillagd** och importeras aldrig två gånger. En värd matchas mot den enhet som skanningens sond känner till: en enhet den avsöker, annars den enda med adressen på en plats där den avsöker enheter eller är standardsond. Varje filial kan ha sin egen `10.0.0.5`, så en enhet på en annan plats med samma adress gör inte att en värd visar **Redan tillagd**. En sond som inte avsöker något och inte är standardsond för någon plats matchar den enda enheten i projektet med adressen. När mer än en enhet har adressen säger värdens rad vilken den är och varför, eller varför sonden inte kan skilja dem åt, med länkar till enheterna. När sonden inte kan avgöra vilken av två enheter med adressen den hittade visar värden **Redan tillagd** och kan inte väljas: ge rätt enhet dess monitor från enhetens egen sida. Avsökningen ger varje importerad enhet en status; för att få veta när en går ner ger du den en monitor: välj **En övervakning för varje enhet** när du importerar, eller låt en [larmpolicy](#larmpolicyer) ge en till varje enhet den täcker. En registrerad värd som redan har en monitor visar i stället **Redan övervakad**, med en länk till monitorn. En som saknar monitor kan väljas igen för att ge den en: importen ger enheten mallens monitor och ändrar inget annat med den.

När värdarna du importerar omfattar SNMP-värdar erbjuder importens steg **Övervakning** reglaget **Tillämpa varje SNMP-värds tillverkarmall vid första avsökningen (rekommenderas)**, påslaget som standard: varje importerad SNMP-enhet får den [tillverkarmall](#tillverkarnas-hälsomallar) som passar det dess första walk rapporterar, dess hälso-OID:er och SNMP-tabeller, precis som enheter som en regel för automatisk import tar in. En enhet vars tillverkare saknar mall lämnas som den är. Stäng av reglaget för en batch som ska börja utan.

### Import av det en skanning hittade

**Granska resultat** öppnar skanningens värdar, de som hittats hittills om den fortfarande pågår, i en dialogruta som importerar dem i tre steg:

1. Steget **Välj enheter** visar varje värd under det namn dess enhet får, med adress och tillverkare; alla värdar som inte lagts till ännu är markerade från början, och en värd som redan lagts till utan monitor kan också markeras för att ge den en: den visar då **Får en övervakning**. Sök på namn, DNS-namn, adress eller tillverkare, eller skriv ett subnät (`10.48.11.0/24`) eller ett oktettintervall (`10.48.11-12.0-255`) för att visa värdarna i det. **Svar** (**SNMP** eller **Ingen SNMP**) och **Namn** (**Namngivna** eller **Endast adress**) smalnar av listan ytterligare. Kryssrutan ovanför listan markerar eller avmarkerar alla värdar som visas, på alla sidor, och bara de markerade värdar som listan visar importeras.
2. Steget **Övervakning** frågar med **Kontrollera var** hur ofta skanningens sond kontrollerar enheterna, vilket blir varje enhets **Polling Interval (Minutes)**, och vem som får veta när en går ner. **Endast status** importerar dem med en status och utan monitor. **En övervakning för varje enhet** ger var och en en monitor från den mall du väljer under **Övervakningsmall**: monitorn från en mall för nätverksenheter läser enhetens avfrågningar, monitorn från en Ping-, IP-, Port- eller NTP-mall kontrollerar enhetens egen adress från skanningens sond enligt mallens schema, och monitorn från en Webbplats-, API- eller SSL-certifikatmall kontrollerar mallens URL på samma sätt, med varje enhets adress som värd och med protokoll, port, sökväg och frågesträng som de är skrivna. Mallar av andra typer kan inte kontrollera en enhet och visas inte; **Hantera mallar** öppnar dina mallar i en ny flik, och en mall du lägger till där finns i listan när du kommer tillbaka. Före importen visar steget vad var och en av mallens kontroller utlöser: en incident, ett larm eller bara monitorns status. Kontrollerna i en mall för nätverksenheter som läser en SNMP-walk står under **Endast SNMP-enheter**, eftersom värdar som bara svarade på ping pingas, men walkas inte, förrän de har SNMP-autentiseringsuppgifter; när alla värdar bara svarade på ping ryms de kontrollerna på en rad. Mallen **Network device alert pack (recommended)** erbjuds först, och ett projekt som inte har den ännu får den när du importerar. Sammanfattningen bredvid valen säger vad importen kommer att skapa, även hur många enheter din plan inte har plats att övervaka, och räknar de enheter som redan lagts till och får en monitor separat från de nya.
3. Steget **Importera** räknar enheter och monitorer var för sig, allteftersom var och en skapas, redan finns eller misslyckas. I slutet länkar det till det som skapades och visar under orsaken varje värd det inte importerade och varje enhet det importerade utan dess monitor. Ett nytt försök provar bara de misslyckade värdarna igen och skapar aldrig något två gånger. **Stoppa importen** stannar efter värden som importeras nu och behåller det som skapades.

Importen körs på servern och agerar för din räkning: varje enhet och varje monitor skapas med dina behörigheter, och det du inte får skapa listas med orsaken. Du kan stänga dialogrutan när som helst: skanningens rad visar hur långt importen har kommit, och **Visa förlopp** öppnar den igen. **Importera fler enheter** börjar om med de värdar som är kvar. En import tar upp till 5 000 värdar; importera en större skanning i delar, per subnät eller efter vad värdarna svarade på. Ett projekts importer körs en i taget: en som begärs medan en annan körs väntar på den.

### Köra en skanning igen

En skanning är inte förbrukad efter sin första körning. Om du vill skanna samma intervall igen, till exempel efter att nya enheter har installerats, klickar du på **Kör igen** på skanningens rad, under när den senast kördes. Samma skanning körs igen med sitt eget mål, sin sond, sin skanningsmetod och sina autentiseringsuppgifter, så ingen andra skanning skapas: dess rad visar **I kö**, sedan **Skannar**, och den nya körningens resultat ersätter de tidigare allteftersom de kommer. Enheter som du redan har importerat förblir som de är. En skanning som inte upprepas visar **Vid behov** i listan och körs varje gång du klickar på **Kör igen**.

**Kör igen** visas så snart en körning är slut, slutförd eller misslyckad: så länge en skanning står i kö eller pågår står dess förlopp där knappen annars står, och en andra körning avvisas. En körning avvisas också så länge skanningens sond inte är ansluten till OneUptime, så att skanningen behåller sina senaste resultat; starta sonden, eller välj en annan sond under **Redigera**. En skanning som upprepas behåller sitt schema: den upprepas lika ofta som förut, och dess nästa körning räknas från när den här är klar. Att köra en skanning kräver behörighet att redigera identifieringsskanningar; dess rad visar vem som körde den senast, och granskningsloggarna registrerar varje körning som den personens. En API-nyckel med den behörigheten kan också köra en skanning, med `POST /api/network-device-discovery-scan/<scan ID>/run`.

### Så namnges upptäckta enheter

En upptäckt värd namnges efter det första av dessa som den har:

1. Dess SNMP-systemnamn (`sysName`), det namn som enheten rapporterar för sig själv. En platshållare som `localhost`, eller en IP-adress, räknas inte.
2. Dess NetBIOS-namn, det datornamn som en Windows- eller Samba-värd rapporterar för sig själv, när skanningen har **Slå upp Windows-namn (NetBIOS)** påslaget. Det behåller värdens versaler och gemener: `WB0024KDS03`.
3. Dess omvända DNS-namn, den PTR-post som sonden slår upp efter skanningen.
4. Dess IP-adress.

Enhetens egna namn kommer först eftersom det är de namn som dess ägare använder: en Windows-värd som heter `WB0024KDS03` behåller det namnet även när dess omvända zon kallar den `wb-0024-kds03.wbhq.com`. Det omvända DNS-namnet behålls också: **Granska resultat** visar det bredvid adressen, och enheten behåller det som sitt **DNS-namn**. NetBIOS kortar ett datornamn till 15 tecken, så ett NetBIOS-namn som är början på ett längre omvänt DNS-namn (`WB-0024-KITCHEN` för `wb-0024-kitchen-display-03.wbhq.com`) får ge vika för det omvända DNS-namnet.

**Granska resultat** visar det namn en enhet kommer att få, och den får samma namn oavsett om du importerar den där eller om en [regel för automatisk import](#importera-automatiskt-med-regler-för-automatisk-import) gör det. Enhetens värdnamn är alltid dess IP-adress. Så länge en enhets namn fortfarande är det som discovery gav den, visar dess översikt var namnet kom ifrån som **Namnkälla**.

**Namnge enheter efter deras korta värdnamn** kortar ett fullständigt kvalificerat namn till dess första etikett: `core-sw-01.corp.example.com` importeras som `core-sw-01`. Det gäller ett omvänt DNS-namn och ett `sysName` som är ett fullständigt kvalificerat värdnamn; allt annat (`Core Switch`, `ubuntu-22.04`, en IP-adress) lämnas som det är. Det ändrar bara vad enheter heter, så ingen ny skanning behövs: **Granska resultat** och regler för automatisk import använder det nästa gång de namnger en värd, och enheter som redan är importerade behåller sina namn.

En enhet som importeras från en värd med ett omvänt DNS-namn behåller hela namnet som sitt **DNS-namn**, oavsett om skanningen använder korta namn. Det visas på enhetens översikt, sökningen i listan **Enheter** hittar det, och platstilldelningsregler matchar värdnamnsmönster mot det, så en regel `*.store-0660.corp.example.com` fortsätter att placera en enhet vars namn har förlorat sin domän. Ett NetBIOS-namn lagras aldrig som DNS Name: värden rapporterar det om sig själv, och det är inte en DNS-post.

> [!WARNING]
> Etikett- och ägarregler matchar på enhetens namn. Ett mönster som är skrivet för DNS-namn (`*.wbhq.com`) eller fullständiga namn (`*.corp.example.com`) matchar inte en enhet som är namngiven efter sitt eget namn eller sitt korta namn. Platstilldelningsregler provar också DNS Name, så de fortsätter att matcha.

För att korta enheter som du redan har importerat markerar du dem i listan **Enheter** och använder **Shorten Names to Hostname**. Bekräftelsen visar hur många enheter som byter namn, med exempel. En enhet utan DNS Name behåller sitt fullständiga namn som DNS Name, om inte det namnet också är dess SNMP-systemnamn eller är tillräckligt långt för att ha kortats vid importen. En enhet hoppas över när en annan enhet redan har dess korta namn, när två markerade enheter skulle få samma korta namn, eller när dess namn har ändrats efter att du markerade den. Platstilldelningsregler körs igen för varje enhet som byter namn; etikett- och ägarregler gör det inte, så använd [Run Now](/docs/configuration/run-rules-now) på en regel som matchar enhetsnamn. Befintliga Ping-monitorer behåller sina namn, och mätvärdesserier märkta med enhetsnamnet börjar en ny serie under det nya namnet.

:::details NetBIOS-namn: så fungerar uppslagningen
Windows- och Samba-värdar saknar ofta SNMP-agent, så utan detta listas de med ett omvänt DNS-namn som deras ägare kanske inte använder, eller med sin adress. Med **Slå upp Windows-namn (NetBIOS)** påslaget frågar sonden efter skanningen varje värd som saknar SNMP-systemnamn efter dess NetBIOS-namn, med en NBSTAT-förfrågan till UDP 137, värdar utan omvänt DNS-namn först. Alternativet är påslaget för nya skanningar och avslaget för skanningar som skapades innan det fanns; att slå på eller av det behåller skanningens resultat och börjar gälla nästa gång skanningen körs. Det görs efter bästa förmåga:

- Bara värdar på privata adresser (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`) och carrier-grade NAT-adresser (`100.64.0.0/10`) tillfrågas. Publika adresser aldrig.
- Globala sonder skickar aldrig förfrågningarna, vad skanningen än säger. Kör skanningen från en [anpassad sond](/docs/probe/custom-probe) inne i nätverket, och tillåt UDP 137 från sonden och svaren tillbaka.
- Namnet behåller värdens versaler och gemener (`FILESRV01`), och används bara när det är 1 till 15 tecken, en giltig värdnamnsetikett och innehåller en bokstav.
- Uppslagningen frågar högst 2 000 värdar per skanning och lägger till upp till ungefär en minut i slutet av skanningen. En anpassad sond kan höja antalet värdar med `PROBE_DISCOVERY_NETBIOS_MAX_HOSTS`. När gränsen eller tidsgränsen stoppar den i förtid säger skanningens statusmeddelande hur många värdar som inte tillfrågades, och en värd som inte svarar behåller sitt omvända DNS-namn, eller sin adress, som namn.
- NBSTAT-förfrågningar till många värdar kan utlösa regler för intrångsdetektering. Stäng av alternativet för skanningar av nätverk där det spelar roll, eller säg till ditt säkerhetsteam först.
:::

:::details När en värd saknar namn
En värd som listas med sin adress i **Granska resultat** visar **Inget namn hittades** och ett (i) bredvid. Håll muspekaren över (i), eller ge den fokus, för att se vad varje sätt att namnge den gav:

- SNMP: skanningen kontrollerade inte SNMP, värden svarade inte, eller den svarade utan systemnamn eller med ett som inte kan vara ett namn, som `localhost` eller en IP-adress.
- NetBIOS: alternativet är avslaget för skanningen, skanningen kördes på en global sond, adressen tillfrågades inte (en publik adress, eller värd- eller tidsgränsen nåddes), eller värden svarade inte på UDP 137.
- Omvänd DNS: sondens DNS-server har ingen PTR-post för adressen, returnerade en som inte är ett giltigt värdnamn, svarade inte i tid, misslyckades (SERVFAIL), nekade förfrågan eller gick inte att nå; eller så slogs adressen aldrig upp, eftersom skanningen fick slut på tid för namnuppslagningar eller DNS-servern inte svarade alls.

Sonden slår upp namn via sina egna DNS-servrar, de i `/etc/resolv.conf` där den körs: värdens för de medföljande Docker Compose-sonderna, klustrets DNS för en sond i Kubernetes. De är kanske inte de servrar som din arbetsstation frågar, så när en värd som du vet har en PTR-post inte visar någon, kör `oneuptime lookup <address>` [inne i sondens container eller pod](/docs/probe/custom-probe#testa-inifrån-sonden) för att se vad var och en av dess DNS-servrar svarar. En uppslagning som får timeout eller misslyckas görs om en gång så länge skanningens tid för namnuppslagningar räcker, där varje konfigurerad namnserver tillfrågas i tur och ordning (upp till tre), och bara den första namnserverns "ingen PTR-post" är slutgiltigt. När uppslagningar fortsätter att misslyckas säger skanningens statusmeddelande för hur många värdar, och en ny skanning försöker igen. Namn i sondens `/etc/hosts` används innan DNS tillfrågas.
:::

:::details Bättre namn som hittas senare
En skanning hittar inte alltid en värds bästa namn första gången. De delresultat som en pågående skanning laddar upp har inga namn, eftersom omvända DNS- och NetBIOS-namn slås upp en gång, efter skanningen, så en värd som importeras från dem — av en regel för automatisk import, eller från **Granska resultat** medan skanningen fortfarande pågår — namnges först efter sin IP-adress. Ett NetBIOS-svar kan gå förlorat, och en värd kan få en SNMP-agent efter att den har importerats.

Därför kommer en enhet som discovery har namngett ihåg var dess namn kom ifrån. När en färdig skanning av dess adress hittar ett bättre namn — dess SNMP-systemnamn eller NetBIOS-namn i stället för dess omvända DNS-namn, vilket namn som helst i stället för dess IP-adress — byter enheten namn till det namn som en import skulle ge den nu, och dess DNS Name fylls i om den saknar ett. Om en annan enhet redan har det namnet namnges enheten med sin adress inom parentes (`FILESRV01 (10.0.0.5)`), och om även det är upptaget behåller den sitt namn. En skanning ändrar bara den enhet som skanningens sond känner till på adressen, alltså den som gör att en värd visar **Redan tillagd**: en enhet på en annan plats med samma adress behåller sitt namn och sina uppgifter, och när sonden inte kan säga vilken av flera enheter den hittade ändras ingen av dem.

Ett namn blir bara bättre: en enhet behåller sitt namn när dess DNS-post ändras, eller när en senare skanning inte får något NetBIOS-svar. En enhet med ett DNS-namn byter bara namn genom en skanning som hittar samma DNS-namn på dess adress, så när adressen nu tillhör en annan maskin (ett DHCP-lån som har flyttat, till exempel) tar enheten inte den maskinens namn. En enhet som du har bytt namn på — på dess sida Inställningar, via API:et eller med **Shorten Names to Hostname** — byter aldrig namn genom en skanning, och det gör inte heller en enhet som en [namngivningsregel](#namnge-enheter-enligt-din-namngivningskonvention) har namngett. Enheter som importerades innan discovery registrerade var namn kom ifrån behåller sina namn, utom en som en fortfarande pågående skanning importerade med dess IP-adress; den byter namn när skanningen är klar.
:::

### Namnge enheter enligt din namngivningskonvention

När dina enheter följer en egen namngivningskonvention — `UN1216MNUPLR01` är menyspelaren i filial 1216 — skriver du ner den som **namngivningsregler** under **Nätverk → Regler → Namngivningsregler**, så namnger discovery enheterna efter den i stället för efter det den hittar. En regel anger vilka enheter (ett IP-intervall, det upptäckta namnet, MAC-adressen, tillverkaren och platsen, med samma villkor som i alla nätverksregler) och vad de heter: ett **namnmönster**, text där de delar som skiljer sig från enhet till enhet står inom klammerparenteser.

| Platshållare | Ersätts med | Exempel |
| --- | --- | --- |
| `{site.code}` | **Platskod** för enhetens plats (ange den i platsens inställningar) | `1216` |
| `{site}` | Namnet på enhetens plats | `Unit 1216` |
| `{discoveredName}` | Namnet som discovery hittade, enligt beskrivningen ovan | `dmb-5` |
| `{ip}`, `{ip.1}` … `{ip.4}` | IP-adressen, eller en av dess fyra delar | `51` |
| `{mac}` | MAC-adressen, 12 siffror och bokstäver | `00050BB07FFC` |
| `{vendor}` | Enhetens tillverkare | `SICOM Systems` |
| `{lookup}` | Värdet som regelns uppslagstabell ger enheten | `MNUPLR01` |
| `{n}`, `{nn}`, `{nnn}` | Det lägsta nummer som gör namnet unikt: `1`, `01`, `001` | `01` |

En platshållare kan följas av filter, det ena efter det andra: `upper`, `lower`, `first:N`, `last:N`, `digits` och `nospaces`. `{vendor|first:3|upper}` blir `SIC`, och `{site|digits}` blir `1216` för en plats som heter "Unit 1216". Regelformuläret erbjuder varje platshållare som en knapp och visar medan du skriver vad en exempelenhet skulle heta.

Vissa konventioner är en tabell snarare än en formel: i varje filials subnät är enheten på `.51` menyspelaren `MNUPLR01` och den på `.151` den vänstra skärmen `MNUSCR01`. Öppna **Uppslagstabell** i regelns steg **Namn**, välj vad den har som nyckel — den sista delen av IP-adressen, IP-adressen, MAC-adressen eller det upptäckta namnet — och skriv in raderna, klistra in två kolumner från ett kalkylark eller importera en CSV-fil (**Exportera CSV** sparar ut den igen). Sedan namnger `UN{site.code}{lookup}` varje filials menytavlor med en enda regel.

Reglerna provas uppifrån i listan, och du drar dem för att ändra ordningen. Den första aktiverade regeln som matchar en enhet, och som har alla värden som dess mönster behöver, namnger den. En enhet som en regel inte kan namnge — dess plats saknar kod, dess adress saknar rad i uppslagstabellen — lämnas åt nästa regel. Enhetsnamn är unika i ett projekt, så ett mönster med ett nummer tar det lägsta nummer som fortfarande är ledigt — `UN{site.code}DRTPLR{nn}` räknar från `01` i varje filial — och ett mönster utan nummer, vars namn en annan enhet redan har, lämnar enheten kvar med sitt upptäckta namn.

Reglerna namnger en enhet när den importeras: från **Granska resultat**, från **Upptäckta enheter** med **Lägg till i övervakning** och av regler för automatisk import. **Granska resultat** visar under varje värd det namn den kommer att skapas med — **Får namnet** `UN1216DRTPLR02` — eller varför en regel inte kan namnge den, och **Lägg till i övervakning** visar namnen på samma sätt. En enhet som en regel namnger behåller det namn som discovery hittade som sitt **Upptäckt namn**, och skapas på den plats som platstilldelningsreglerna ger den, så dess namn och dess plats stämmer alltid överens. En senare skanning byter aldrig namn på den, inte ens när den hittar ett bättre namn. En enhet som fortfarande har det namn som discovery gav den, till exempel en som importerades under sin IP-adress medan skanningen fortfarande pågick, namnges av reglerna när en färdig skanning hittar ett bättre namn på den.

För att få de enheter du redan har i linje med reglerna trycker du på **Tillämpa på befintliga enheter** på sidan Namngivningsregler, eller markerar enheter i listan **Enheter** och använder **Tillämpa namngivningsregler**. Inget byter namn förrän du bekräftar: förhandsvisningen visar varje enhet vars namn inte följer reglerna, med det namn den skulle få, de enheter som en regel ännu inte kan namnge, med orsaken, och räknar de enheter som redan följer dem. Enheter som har namngetts av discovery eller av en regel är förbockade; enheter vars namn någon har skrivit in visas utan bock, så ett namn som en person har valt ändras bara när du bockar för det. En enhet som redan har ett nummer enligt sitt mönster behåller det numret. Att tillämpa reglerna kräver behörighet att redigera namngivningsreglerna och att redigera alla nätverksenheter i projektet.

### Importera automatiskt med regler för automatisk import

Att granska varje skanning för hand skalar inte förbi de första subnäten. **Nätverk → Regler → Regler för automatisk import** är där du skriver ner importen en gång: en regel anger vilka upptäckta värdar den gör anspråk på (ett IP-intervall och valfria mönster för systemnamn, beskrivning och `sysObjectID`) och, valfritt, vilken monitormall och vilken [OID Collection Template](#mallar-för-oid-insamling) de enheter den importerar får. Monitorn från en mall för nätverksenheter läser varje enhets avfrågningar, monitorn från en Ping-, IP-, Port- eller NTP-mall kontrollerar varje enhets egen adress, och monitorn från en Webbplats-, API- eller SSL-certifikatmall kontrollerar mallens URL med varje enhets adress som värd. En enhet som projektet redan har får också mallens monitor, om den inte redan har en: en monitor från samma mall, eller en av samma typ som kontrollerar samma sak, som har skapats för den, är kopplad till den, är bunden till den eller bevakar den. En monitor av en annan typ, eller en nätverksenhetsmonitor från en annan mall eller utan mall, hindrar det aldrig, så en enhet får aldrig samma monitor två gånger och går aldrig miste om den som regeln ger. En monitor som regeln har skapat räknas fortfarande efter att någon har flyttat den till en annan mall eller avlänkat den, så regeln skapar den aldrig igen. En regel som är markerad som undantag gör inte anspråk på något och lägger in veto mot de andra: så skärs skrivare och telefoner ut ur en bred subnätsregel.

Pekar du en regel mot en annan mall av samma slag erbjuder formuläret att först flytta dess enheters monitorer dit, och det är det rekommenderade valet. Regelns övriga ändringar sparas direkt, monitorerna flyttas på servern, var och en med sitt namn, sin historik, sina etiketter, ägare och incidenter i behåll, och regeln använder den nya mallen när var och en av dem finns på den, så att den aldrig ger en enhet en andra monitor. Sidan visar flyttens förlopp, med **Stoppa** och **Försök igen**. **Spara utan att flytta** pekar regeln mot den nya mallen direkt och låter monitorerna vara som de är: varje enhet behåller sin monitor och får den nya mallens bredvid.

I en regel bestämmer **Kontrollera var** hur ofta skanningens sond avsöker varje enhet som regeln importerar, precis som **Kontrollera var** när du importerar från **Granska resultat**; tomt är det var 5:e minut. En regel med **Ta med värdar med bara ping** påslaget importerar också värdar som bara svarade på ping, bland dem varje värd som en [ICMP-skanning](#icmp-skanningar) hittar, och ger även dem sin monitormall: sonden pingar dem, så mallens kontroller av om en enhet är uppe och av de traps den skickar fungerar för dem direkt, och dess kontroller som läser en SNMP-walk så snart enheten har autentiseringsuppgifter.

Regler har inget eget schema och behöver inget. Aktiverade regler körs själva mot varje skannings resultat när de kommer in, inklusive de delresultat som en lång skanning laddar upp medan den fortfarande pågår, så värdar importeras inom en minut efter att de hittats i stället för i slutet av intervallet. Slå på **Upprepa den här skanningen** på en discovery-skanning så blir paret ett stående arrangemang: skanningen skannar sitt intervall igen med ditt intervall, och varje ny värd den hittar importeras utan att någon trycker på något.

Att spara en regel tillämpar den också på resultat som projektet redan har: en regel som du skriver eller aktiverar i dag når värdar som upptäckts under de senaste 24 timmarna inom ungefär en minut, så en regel som skrivs efter en skanning blir inte stående och väntar på att skanningen körs igen. Äldre resultat lämnas orörda, eftersom att importera en miljö som upptäcktes förra månaden är ett beslut, inte en bieffekt av att spara en regel. Om du vill importera det som ett intervall innehåller i dag klickar du på **Kör igen** på dess skanning: de nya resultaten är färska, och reglerna importerar dem inom en minut efter att de kommit. Om du vill importera de gamla resultaten som de är använder du regelns två knappar, som når varje skanning i projektet, hur gammal den än är:

- **Provkörning** utvärderar varje färdig skanning och rapporterar vad regeln skulle importera och övervaka. Inget skrivs, så det är det säkra sättet att se vad en regel skulle göra anspråk på innan du aktiverar den i en miljö i drift. En avaktiverad regel kan provköras; bara en riktig körning kräver att den är aktiverad, och därför börjar en regel som skapas i instrumentpanelen med **Aktiverad** avslaget: gör en provkörning och slå sedan på den.
- **Kör regel** gör samma utvärdering och utför importen.

**Vem får köra en regel.** En körning når varje skanning i projektet, så att trycka på **Provkörning** eller **Kör regel** kräver behörigheter som når hela projektet: behörighet att redigera regeln, att skapa nätverksenheter och - när regeln har en monitormall - att skapa monitorer, var och en med omfattning över alla resurser i projektet. En behörighet som är begränsad till etiketter eller till ägda enheter räcker inte, och ett teams blockering med etiketter på att skapa enheter eller monitorer nekar körningen. **Kör nu** för en platstilldelningsregel eller en regel för enhetsetiketter kräver behörighet att redigera regeln och att redigera nätverksenheter, med omfattning över hela projektet på samma sätt (se [Köra regler på befintliga resurser](/docs/configuration/run-rules-now#innan-du-börjar), som namnger varje behörighet).

Stora miljöer importeras i avvägda batcher. Att skapa en enhet eller en monitor kör hela pipelinen — platstilldelning, ägare, etiketter och, för monitorer, planen, statusen och arbetet med statussidor — så en körning skapar några hundra av varje åt gången i stället för tiotusentals på en gång. Ett tryck på **Kör regel** driver så många batcher som miljön behöver och rapporterar totalen, så en skanning av 900 routrar är ett tryck. Om en körning stannar med arbete kvar säger rapporten exakt hur mycket ("Stopped at the run cap with 409 active monitors still to create"), och att trycka på knappen igen fortsätter: värdar som redan är importerade och monitorer som redan är skapade hoppas över, så att köra igen lägger aldrig till två gånger.

Enheter och monitorer är separat arbete med separata gränser: en regel som får en monitormall efter att dess enheter har importerats skapar inga enheter alls, bara monitorer, och dess rapport säger det.

### ICMP-skanningar

Med **ICMP (ping)** som **Skanningsmetod**, som en ny skanning börjar på, är skanningen en enkel ICMP-skanning: den pingar varje adress i intervallet, rapporterar dem som svarade och skickar inga SNMP-paket alls. Formuläret har inget steg för SNMP-autentiseringsuppgifter, så det är en sida med **Starta skanning** på, och ingen version, community string eller v3-autentiseringsuppgift efterfrågas eller lagras på skanningen.

Du kan ändra metoden senare, under skanningens **Redigera**. En ändrad metod kör skanningen igen: värdarna som den senaste körningen hittade rensas, och enheter som du redan har importerat förblir som de är.

Ta till en när:

- Du inte har några SNMP-autentiseringsuppgifter för intervallet: ett labb, en hyresgästs nätverk, ett subnät som du har ärvt. En ICMP-skanning talar om vad som lever där utan att du först måste gissa en community string.
- Du vill ha en inventarieskanning snarare än en identitetskontroll: vad som svarar i det här intervallet, inte vilken modell det är. Den är också den snabbaste av de två, eftersom den hoppar över SNMP-förfrågan och dess timeout per värd på värdar som svarar på ping men inte vill prata SNMP med dig.

Två saker att veta innan du kör en:

- Sonden behöver en körmiljö som tillåter ICMP. Skanningen pingar med `fping`, en process för tusentals adresser, och ger varje adress de två ekona med en sekunds mellanrum som `ping` skulle ge den. När `fping` saknas eller misslyckas kör den i stället operativsystemets `ping` en gång per adress, vilket kostar sonden mer CPU. Båda behöver kapabiliteten `NET_RAW` eller ett `net.ipv4.ping_group_range` som omfattar sondens användare (`fping` från version 5.2). OneUptimes egna driftsättningar har det ena eller det andra: `docker-compose.base.yml` lägger till kapabiliteten, Helm-chartet sätter intervallet, och sondens avbildning har båda programmen. Ett fel här betyder oftast att en härdad Kubernetes-`securityContext` hindrar sonden från att pinga, eller att en anpassad sondavbildning har utelämnat både `fping` och `ping`. En ICMP-skanning har då inget mer att prova, så den misslyckas med ett meddelande som säger det, i stället för att rapportera ett tomt intervall. Om ping slutar fungera halvvägs behåller skanningen de värdar den redan har bekräftat och säger att intervallet inte kontrollerades helt.
- Allt den hittar importeras som en sondavsökt enhet utan autentiseringsuppgifter, som pingas av skanningens sond från sin första avsökning. Lägg till autentiseringsuppgifter, på enheten eller som en profil på den eller dess plats, när du har dem, så börjar sonden också walka enheten.

En ICMP-skanning hittar bara värdar som svarar på ICMP-eko. Värdar som kastar ping (Windows-värdar som standard, och ofta hanterings-VLAN:er) förblir osynliga för den även när de svarar på SNMP. En SNMP-skanning täcker det fallet: när dess pingomgång inte hittar någon SNMP-svarare alls går den tillbaka och frågar även de tysta adresserna via SNMP. Så om du förväntar dig hanterade enheter i ett intervall och en ICMP-skanning kommer tillbaka tom, byter du dess **Skanningsmetod** till **SNMP**.

## Larm

Avsökning ger dig status, inventarium och diagram. Incidenter, larm och utkallningar behöver en monitor, och det finns två sätt att få en: en larmpolicy som håller en monitor på varje enhet i en uppsättning, eller en monitor som du skapar för en enhet.

### Larmpolicyer

**Nätverk → Inställningar → Larmpolicyer** är där en flottas larm skrivs ner en gång. En policy anger vilka enheter (en omfattning av platser, enhetsroller och etiketter) och vad de varnar för (en monitormall för nätverksenheter), så "varje lagerswitch skapar en incident när den blir onåbar" är en rad i stället för tvåhundra monitorer.

```mermaid title="Vad en larmpolicy underhåller"
flowchart TB
    Scope["Omfattning: platser, roller<br/>och etiketter"]
    Template["Monitormall för<br/>nätverksenheter"]
    Match["Varje sondavsökt enhet<br/>som matchar omfattningen"]
    Monitors["En monitor per enhet,<br/>namngiven efter den"]
    Alerts["Incidenter och larm"]
    Scope --> Match
    Match --> Monitors
    Template --> Monitors
    Monitors -->|"Kriterium uppfyllt"| Alerts
```

OneUptime håller sedan en nätverksenhetsmonitor per matchande enhet, skapad från mallen, allt eftersom enheter läggs till, flyttas mellan platser, får nya etiketter, arkiveras och tas bort; switch nummer tvåhundraett täcks i samma ögonblick som den upptäcks. En ändring av några få enheter tillämpas direkt, och en omgång var femte minut tar in större ändringar, som att flytta tusen enheter till en plats.

- **Omfattning** är OCH mellan typer och ELLER inom en typ: en enhet måste matcha platserna och rollerna och etiketterna, där "på plats A eller plats B" uppfylls av vilken som helst av dem. En tom typ matchar allt, så en policy med varje typ tom täcker varje enhet i projektet, och tabellen visar **Alla enheter** bredvid den.
- Bara sondavsökta enheter som har en sond täcks. En enhet med åsidosättningen med bunden monitor har redan en egen monitor, och en arkiverad enhet lämnas utanför.
- Skapade monitorer namnges efter enheten och hålls i takt med mallen: redigera mallens kriterier så följer varje monitor med; redigera en skapad monitor för hand så skriver nästa synkronisering över den. Att avaktivera en policy vilar dess monitorer utan att ta bort dem; att ta bort en policy tar bort de monitorer den har skapat.
- Det någon slår på eller av för hand förblir så. En skapad monitor som någon har stängt av förblir avstängd tills någon slår på den igen, vad som än ändras i policyn eller på enheten: att aktivera en avaktiverad policy igen slår bara på de monitorer som avaktiveringen stängde av. En monitor som någon slår på medan policyn är avaktiverad fortsätter att köra.
- En skapad monitor som någon flyttar till en annan mall, eller avlänkar från policyns mall, är deras från och med då: policyn släpper den, ersätter eller tar aldrig bort den och ger inte dess enhet någon annan monitor. Se [Monitormallar](/docs/monitor/monitor-templates).
- Pekar du en policy mot en annan mall flyttas dess monitorer dit i stället för att ersättas. Innan den sparar anger formuläret hur många monitorer som flyttas: var och en får den nya mallens kriterier, intervall och sondöverensstämmelse, behåller sitt namn, sin historik, sina etiketter, ägare och incidenter och hör fortfarande till policyn. Flytten körs på servern med förloppet på sidan, och en monitor som någon har flyttat eller avlänkat under tiden förblir som de valde.
- En mall kan bara bära en policy, och kan inte samtidigt väljas av en regel för automatisk import, eftersom en skapad monitor tillhör en enhet och en mall. Formuläret nekar de valen med en mening. En policy överlever sin mall: den behåller sitt namn och sin omfattning, skapar inget förrän en annan mall väljs och visas utan mall i tabellen.

> [!IMPORTANT]
> Varje monitor som en policy skapar räknas mot din plan. En policy över en stor miljö är många monitorer från en sparning, så bekräftelsen av den rekommenderade policyn anger projektets antal enheter innan den skapar något.

Tabellens kolumn **Covered Devices** visar **Inte räknat ännu** fram till policyns första synkronisering, och **Senaste synkronisering** säger när den var, eller varför den misslyckades.

Utan några policyer ännu erbjuder sidan **Create the recommended policy**: en monitormall **Network device alert pack (recommended)**, som bär det [rekommenderade larmpaketet](#rekommenderat-larmpaket), och en policy **Alert on every device** som tillämpar den på hela projektet. Mallen hittas igen via en markör i dess beskrivning, så åtgärden skapar aldrig en andra kopia, och det är en monitormall som du också kan använda för monitorer du skapar själv. Smalna av policyns omfattning efteråt om hela projektet är för mycket.

### En enhet i taget

Öppna enhetens sida och klicka på **Skapa monitor** på kortet **Monitors alerting on this device**. Monitorformuläret öppnas med typen Nätverksenhet och enheten valda, och det [rekommenderade larmpaketet](#rekommenderat-larmpaket) ifyllt: granska det, ange allvarlighetsgrader och jourpolicyer och spara.

De flesta switchar, routrar, brandväggar och skrivare har också ett webbgränssnitt på sin egen adress. **Övervaka webbgränssnitt**, på samma kort, öppnar en **Webbplats**-monitor för det: `https://` på enhetens adress, med **Tillåt självsignerade certifikat** påslaget, eftersom en enhets webbgränssnitt nästan alltid har ett, kontrollerad från enhetens egen sond och med namn efter enheten. Ändra URL:en om gränssnittet svarar på `http`, på en annan port eller under en sökväg, och spara sedan. Kortet visar monitorn så länge dess namn innehåller enhetens namn och dess URL ligger på enhetens adress; den ändrar inte enhetens status.

För att i stället skapa en från **Monitorer**:

1. Gå till **Monitorer** och klicka på **Skapa monitor**.
2. Välj **Nätverksenhet** som monitortyp.
3. Välj den nätverksenhet som ska varnas för. Allt som rör insamling av data — värdnamn, autentiseringsuppgifter, schema, gränssnittswalks, hälso-OID:er — kommer från enheten; monitorn väljer bara vad som ska varnas för, genom sina kriterier.

En nätverksenhetsmonitor har inget eget intervall: den utvärderas varje gång enhetens avsökningsresultat kommer in, och varje gång en trap från enheten kommer in.

När avsökningarna slutar utvärderas monitorn ändå. När en enhet har gått tre avsökningsintervall, och minst tio minuter, utan avsökning utvärderas dess monitorer en gång, varje gång avsökningarna slutar, som en avsökning som inte nådde den (en kontroll körs var femte minut): ett kriterium som matchar att **SNMP-enhet är online** eller **Enhet är nåbar (ICMP)** är False, till exempel **Device unreachable**, utlöses, och incidenten säger varför ingen avsökning kom, till exempel att sonden är nere eller att enheten saknar sond. En enhet med avsökning avstängd, eller med [åsidosättningen med bunden monitor](#åsidosättningen-med-bunden-monitor), lämnas i fred. Nästa avsökning utvärderar monitorn som vanligt. En sond som ligger efter är dock inte en enhet som är nere: den avsöker först de enheter som har väntat längst, och resten väntar på sin tur, så medan en enhets sond är ansluten och ligger efter får enheten gå så mycket längre utan avsökning som sonden ligger efter, plus fem minuter. Ligger sonden 20 minuter efter har en enhet som avsöks var 5:e minut 40 minuter på sig. Fram till dess behåller dess monitorer statusen från sin senaste avsökning och larmar ingen, och den avsökning som når enheten utvärderar dem, så en enhet som är nere öppnar sin incident först då. En enhet som går längre utan avsökning än sondens eftersläpning förklarar utvärderas som onåbar, och incidenten säger att eftersläpningen inte förklarar väntan. Första gången en sond håller tillbaka sina enheters monitorer medan den ligger efter får dess ägare, eller Projektägare om den saknar ägare, besked en gång, som när den tappar anslutningen, med hur långt efter den ligger och hur många av dess enheter som väntar. Använd en sondstatusmonitor för att larma någon varje gång en sond hamnar efter. En sond som har tappat anslutningen ligger inte efter: dess enheter utvärderas som onåbara efter tre avsökningsintervall, som ovan.

En monitor som du skapar för en enhet är kopplad till den: en som du skapar från kortet, och en som du skapar från **Monitorer** på adressen till en enhet som dess sonder känner till, hittad så som värdarna från en skanning: en enhet de avsöker, annars den enda med adressen på en plats där de avsöker enheter eller är standardsond. Sonder som inte avsöker något och inte är standardsond för någon plats kopplar den bara till en enhet utan plats som är den enda i projektet med adressen, så att en monitor aldrig kopplas till en enhet på en annan plats på en gissning. I alla andra fall väljer du enheten under **Nätverksenhet** i formulärets **Fler fält**, eller ändrar den senare på monitorns kort **Detaljer**. **Lägg till befintlig monitor**, på enhetens kort, kopplar en monitor som du har skapat tidigare till enheten. En kopplad monitor visas på enhetens sidor, det den utlöser länkas till enheten, och en import eller en regel för automatisk import räknar med den, så att enheten aldrig får en andra monitor av samma slag. **Ta bort**, på raden för en kopplad monitor, tar bort kopplingen när du bekräftar: den visas inte längre på enheten, det den utlöser från och med då länkas inte till enheten, och importer och regler för automatisk import slutar räkna med den. Själva monitorn fortsätter att kontrollera, oförändrad. En monitor som enheten visar av ett annat skäl, till exempel en som en import har skapat för den eller monitorn som enheten är bunden till, har ingen **Ta bort**. När en monitors sonder ändras räknar OneUptime ut dess koppling på nytt på samma sätt. En monitor som inte är kopplad till någon enhet kopplas till den enhet som dess sonder nu ser. En koppling som OneUptime har gjort flyttas till den enheten, eller tas bort när de inte ser någon eller inte kan skilja två åt. En koppling som du själv har gjort eller tagit bort förblir som du lämnade den, och det gör även en koppling från innan OneUptime började registrera vem som gjorde den. Varje ändring noteras i monitorns flöde. Under enhetens egna monitorer listar dess kort de monitorer som kontrollerar dess adress men inte är kopplade till någon enhet. **Lägg till** kopplar en vars sonder ser den här enheten. En vars sonder inte kan skilja den från en annan enhet med adressen, eller som inte avsöker någon enhet och inte är standardsond för någon plats, säger varför och nämner de andra enheterna: om den kontrollerar den här enheten kopplar du den med **Lägg till befintlig monitor**.

### En enhets incidenter och larm

En incident eller ett larm kan handla om en nätverksenhet. Välj enheten under **Andra påverkade resurser** när du deklarerar en incident eller skapar ett larm, eller låt en monitor länka den: det en monitor utlöser länkas till enheten den rapporterar om — enheten som en nätverksenhetsmonitor övervakar, enheten som monitorn är bunden till, enheten som en discovery-import skapade monitorn för och enheten som en monitor du har skapat är kopplad till.

Enhetens sidor **Incidenter** och **Larm**, under **Aktivitet** i dess meny, listar det som är länkat till den, och menyn och enhetens översikt räknar de öppna. **Deklarera incident** och **Skapa larm** på de sidorna börjar med enheten vald.

### Standardvärden för anpassade fält

Om ditt projekt definierar anpassade monitorfält — tillverkare, konfigurationsobjekt, ansvarig tjänst, vad din CMDB än behöver — kan en monitormall fylla i dem. Öppna mallen från **Monitorer → Inställningar → Mallar** och ange dess **Standardvärden för anpassade fält**.

Varje monitor som därefter skapas från den mallen får de värdena: de som du skapar med **Skapa övervakning från mall**, och de som en regel för automatisk import eller en larmpolicy skapar när en [discovery-skanning](#upptäck-enheter-med-en-nätverksskanning) tar in tusen enheter på en gång.

- Ett fält som lämnas tomt i mallen är inget standardvärde: varje monitor fortsätter att fylla i det själv, så en mall kan sätta tillverkaren för en hel switchflotta medan konfigurationsobjektet förblir per enhet.
- Standardvärden gäller när en monitor skapas, inte för monitorer som redan finns. **Synkronisera anpassade fält till länkade monitorer**, på samma kort, för ut dem till de befintliga monitorerna. Den skriver över de fält som mallen anger, inklusive värden som skrivits för hand, och dess bekräftelse namnger de fälten först; fält som mallen lämnar tomma rörs aldrig.

En vanlig **Synkronisera från mall** lämnar anpassade fält orörda: att föra ut kriterier eller ett intervall skriver aldrig om värdena på dina monitorer.

## Övervakningskriterier

Kriterier kontrollerar varje avsökningsresultat och varje trap, och skapar incidenter eller larm.

### Tillgängliga filtertyper

| Filtertyp | Vad den kontrollerar | Vid en avsökning med bara ping |
| --- | --- | --- |
| SNMP Device Is Online | Om enheten går att nå, via ping eller SNMP: samma utslag som dess status. Trots namnet är en enhet som svarar på ping online medan dess SNMP misslyckas. | Utvärderas |
| Device Is Reachable (ICMP) | Om enheten svarade på sin sonds ping vid den här avsökningen, oavsett vad SNMP gjorde. | Utvärderas |
| ICMP Response Time (in ms) | Den genomsnittliga tur-och-retur-tiden för avsökningens ping. Inget utslag vid en avsökning vars ping inte fick något eko tillbaka. | Utvärderas |
| ICMP Packet Loss (in %) | Andelen av pingens ekon som enheten inte besvarade. | Utvärderas |
| SNMP Walk Is Succeeding | Om den senaste SNMP-walken lyckades. Falskt är tillståndet "SNMP failing": nåbar, men gränssnitt och inventarium har slutat uppdateras. | Utvärderas inte |
| SNMP Response Time (in ms) | Walkens svarstid i millisekunder, aldrig pingens. | Utvärderas inte |
| SNMP OID Value | Värdet som en OID returnerade. | Utvärderas inte |
| SNMP OID Exists | Om en OID returnerar ett värde. | Utvärderas inte |
| SNMP OID Rate (per second) | Hur snabbt en räknar-OID har vuxit per sekund sedan förra avsökningen: en räknare växer bara, så varna för detta och inte för dess värde. Inget utfall förrän den har lästs två gånger. | Utvärderas inte |
| SNMP Interface Is Down | Sant när ett administrativt aktiverat gränssnitt är nere i drift, eller när enheten inte längre listar det gränssnitt som kriteriet anger. | Utvärderas inte |
| SNMP Interface Utilization (in %) | Länkutnyttjandet på det mest belastade gränssnittet. | Utvärderas inte |
| SNMP Interface Errors (per second) | Felfrekvensen på det sämsta gränssnittet. | Utvärderas inte |
| SNMP Fibre Channel Counter (per second) | En Fibre Channel-räknare för en SAN-switchs portar — CRC-fel, kasserade ramar, kreditförlust och resten — per sekund, på den sämsta porten i omfånget; `*` utlöser ett larm per port. | Utvärderas inte |
| SNMP Transceiver Not Detected | Sant när en port som hade en modul inte har rapporterat någon under två avsökningar i rad, medan porten är aktiverad. | Utvärderas inte |
| SNMP Transceiver Past Alarm Threshold | Sant när en moduls mätning ligger vid eller över ett larmtröskelvärde som enheten rapporterar, eller enheten flaggar signalförlust eller sändarfel. | Utvärderas inte |
| SNMP Transceiver Past Warning Threshold | Samma sak vid varningströskelvärdena; en modul över ett larmtröskelvärde räknas också. | Utvärderas inte |
| SNMP Transceiver RX Power Drop (in dB) | Hur långt under sitt bästa dygnsgenomsnitt för de senaste 30 dagarna en moduls mottagna effekt ligger. | Utvärderas inte |
| SNMP Transceiver Reading | En mätning — RX- eller TX-effekt (dBm), temperatur (°C), matningsspänning (V) eller biasström (mA) — mot ett eget värde, för enheter som inte rapporterar tröskelvärden. Uppfyllt när någon lane på någon modul inom omfattningen matchar. | Utvärderas inte |
| SNMP Table Value | En kolumn i en [SNMP-tabell](#snmp-tabeller), rad för rad. Uppfyllt när någon rad inom omfattningen matchar; Row `*` ger ett larm per rad. | Utvärderas inte |
| SNMP Table Row Is Unhealthy | Sant när en rad inom omfattningen har en status utanför kolumnens friska värden. Row `*` ger ett larm per rad. | Utvärderas inte |
| SNMP Table Row Count | Hur många rader en tabell, eller raderna inom omfattningen, har. | Utvärderas inte |
| SNMP Trap Received (Trap OID) | Uppfyllt när en trap med den angivna OID:n kommer in från enheten. | Drivs av traps |
| SNMP Trap Varbind Value | De värden som en trap bär, eller en varbind i den. | Drivs av traps |

Vid en avsökning där ingen walk kördes ger kriterierna markerade "Utvärderas inte" inget utslag i stället för ett negativt. Ett kriterium som skapar en incident när SNMP-svarstiden är för hög kan inte utlösas på en enhet som bara pingas, så en enhet med bara ping som bevakas av walkbaserade kriterier ger aldrig falsklarm. En avsökning som inte kunde läsa enhetens gränssnitt eller en tabell, eller som inte fick svar över SNMP, ger inte heller något utslag om dem: en incident som är öppen för ett av dem förblir öppen tills en avsökning läser det igen.

ICMP-kontrollerna läser den ping som varje avsökning redan skickar från enhetens sond, bredvid dess SNMP-walk, så de behöver ingen Ping-monitor och ingen uppdatering av sonden. De kan bedömas över ett tidsintervall, precis som svarstidskontrollerna. En avsökning från en sond som är för gammal för att pinga ger inget utslag för dem.

Gränssnittskontrollerna kräver **Walk Interfaces** påslaget i enhetens avsökningsinställningar, vilket det är som standard. OID-kontrollerna läser enhetens konfigurerade hälso-OID:er. Administrativt avaktiverade gränssnitt är nere med avsikt och räknas aldrig som fel.

**SNMP-gränssnittsanvändning (i %)** tar också **Onormalt hög**, **Onormalt låg** och **Avvikande**, med **Känslighet** och **Baslinjefönster** som på en [Metrikövervakning](/docs/monitor/metrics-monitor). Varje gränssnitt i omfattningen jämförs med sitt eget utnyttjande under samma timme i veckan tidigare dagar, så som det här steget i monitorn har avsökt det, så en reservlänk som går fullt varje natt bedöms efter sina egna nätter, inte efter de lugna portarna bredvid. Incidenten eller larmet nämner det gränssnitt som ligger längst utanför sitt intervall, och hur många fler som ligger utanför sina. Ett gränssnitt lär sig fortfarande, och utlöser ingenting, tills den timmen i veckan har två veckors historik för det.

Utnyttjande som avsöktes innan varje steg fick sin egen historik hör inte till något steg. En monitor med ett steg läser det som sitt eget, så den behöver inte lära sig om; en monitor med flera steg utelämnar det, och varje steg lär sig av sina egna avsökningar. Ett gränssnitts historik når så långt tillbaka som monitormetriker sparas: 30 dagar, om inte en självhostad installation ändrar det. Sparas de kortare än två veckor jämför en monitor med ett steg varje gränssnitt med intervallet för alla dess gränssnitt tillsammans, och en monitor med flera steg fortsätter att lära sig.

Kriterier för SNMP-tabeller väljer en tabell, en kolumn (för SNMP Table Value) och en radomfattning. Tomt bedömer varje rad som ett sammanslaget larm; `*` ger ett separat larm för varje rad, som var och en löses för sig och är namngiven efter sin rad; allt annat namnger en rad efter namn eller index. Tal jämförs som tal, och text jämförs både med det råa värdet och med dess etikett, så Inte lika med `active` och Inte lika med `1` fångar båda en Sophos-tunnel som är nere. En tabell vars walk misslyckades vid den här avsökningen utvärderas inte i stället för att läsas som tom, och tabellkriterier bedömer bara den aktuella walken, inte ett tidsintervall.

Transceiverkriterier har omfattning som gränssnittskontrollerna: tomt bedömer varje modul som ett sammanslaget larm, `*` ger ett separat larm för varje port med en modul (var och en löses för sig och är namngiven efter sin port), och allt annat namnger en port efter namn eller alias. De bedömer enhetens [transceivrar](#transceivrar) så som de är vid den här avsökningen, som redan bär sin historik — hur många avsökningar en modul har saknats, en månads mottagen effekt — så inte heller de utvärderas över ett tidsintervall. En avsökning vars läsning av transceivrar misslyckades låter dem bedöma den senaste bra läsningen, så ett öppet larm löses inte vid en avsökning som inte kunde titta.

### En ny monitors kriterier

En ny nätverksenhetsmonitor börjar med tre kriterier. De kontrolleras i ordning, och det första som matchar sätter monitorns status:

| Kriterium | Matchar när | Status | Utlöser |
| --- | --- | --- | --- |
| Offline | Enheten svarar varken på ping eller SNMP: **SNMP-enhet är online** är Falskt. | Offline | En incident |
| SNMP misslyckas | Enheten svarar på ping, **Enhet är nåbar (ICMP)** är Sant, medan dess walk misslyckas, **SNMP-walk lyckas** är Falskt. | Online | Ett larm med projektets varningsgrad |
| Online | Enheten svarar på ping eller SNMP. | Online | Inget |

Att SNMP misslyckas betyder inte att enheten är offline. En ändrad community string, en stoppad SNMP-agent eller en ACL stoppar walken på varje enhet den berör, medan var och en av dem fortfarande svarar på ping och vidarebefordrar trafik. Ett problem med autentiseringsuppgifter över 3 000 switchar blir 3 000 larm som säger att SNMP misslyckas, med en sak att åtgärda, i stället för 3 000 enheter som är nere på dina statussidor. Larmet löses vid den första avsökningen vars walk lyckas.

Kriteriet "SNMP misslyckas" sätter själv statusen till Online, så en enhet som var offline under en avsökning och kom tillbaka med SNMP som fortfarande misslyckades står som Online vid den avsökningen, med larmet.

Offline kräver att båda misslyckas, inte bara pingen, eftersom utrustning bakom en ACL som blockerar ICMP från sonden fortfarande svarar på SNMP och är uppe. Om alla enheter du bevakar svarar på ping kan du i stället låta ditt Offline-kriterium vara **Enhet är nåbar (ICMP)** är Falskt, och lägga till kriterier med **ICMP-svarstid (i ms)** eller **ICMP-paketförlust (i %)** för en långsam länk eller en länk med paketförlust. För en enhet som bara pingas meddelas det aldrig att dess SNMP misslyckas: utan walk utvärderas inte det kriteriet.

Monitorer som skapades före detta behåller de kriterier de har. För att ge en av dem de nya kriterierna lägger du till dem i monitorns kriterieformulär, eller i mallen som monitorerna skapas från, och använder **Synkronisera från mall**.

### Rekommenderat larmpaket

Klicka på **Add Recommended Alerts** i kriterieformuläret för att lägga till en färdig uppsättning kriterier: de larm som de flesta nätverksoperatörer vill ha, utan att bygga dem för hand varje gång. Paketet fylls i när du skapar en monitor från enhetens sida, och det är det som mallen i den rekommenderade larmpolicyn bär.

| Kriterium | Utlöses när | Skapar |
| --- | --- | --- |
| Device unreachable | Enheten slutar svara på ping och SNMP. | Incident |
| SNMP walk failing | Enheten svarar på ping men dess SNMP-walk misslyckas. Den håller monitorn online. | Larm |
| Interface down | Ett administrativt aktiverat gränssnitt går ner i drift. | Incident |
| Interface saturated | Ett gränssnitt går över 80 % utnyttjande. | Larm |
| Interface errors | Ett gränssnitt registrerar mer än 1 fel per sekund. | Larm |
| Transceiver not detected | En modul identifieras inte längre i en port som fortfarande är aktiverad, under två avsökningar i rad. | Larm |
| Transceiver past its alarm threshold | En moduls mätning ligger över ett larmtröskelvärde som enheten rapporterar, eller enheten flaggar signalförlust eller sändarfel. | Larm |
| Transceiver RX power dropping | En modul tar emot minst 2 dB mindre ljus än på sin bästa dag under de senaste 30. | Larm |

När enheten walkar [SNMP-tabeller](#snmp-tabeller) som anger friska värden lägger paketet också till ett kriterium **SNMP-tabellrad är ej felfri** per sådan tabell, med Row `*`: en incident per rad för tunnlar, routinggrannar och en kontrollers accesspunkter ("IPsec Tunnels: row unhealthy", eller "Access Points: row unhealthy" för en accesspunkt som har försvunnit från sin kontroller), och ett larm per rad för hårdvarutabeller och radior.

SNMP walk failing är med avsikt ett larm och inte en incident: enheten är inte nere, så att väcka någon klockan 2 på natten för det vore fel, men dess inventarium har slutat uppdateras och någon borde rätta autentiseringsuppgifterna. Den utlöses aldrig på en enhet med bara ping, eftersom kriteriet inte utvärderas när ingen walk kördes, och inte heller på en enhet som inte svarar på något, vilket är **Device unreachable**: den kontrollerar också **Enhet är nåbar (ICMP)**.

Den sätter också monitorns status till online när den matchar. Dess larm löses vid den första avsökningen vars walk lyckas.

Paketets andra larm ändrar ingen status, och ett kriterium som inte ändrar någon status avgör ingen: statusen kommer från de kriterier som ändrar den, Device unreachable, Interface down och tabellernas incidenter, och när inget av dem matchar står monitorn på sin standardstatus, online. En enhet som missade en avsökning och kom tillbaka med en port över 80 %, en port som loggar fel, en modul över sin tröskel eller en fläkt som har gått sönder är därför online vid den avsökningen, med larmet öppet. Tidigare förblev den offline så länge något av de larmen fortsatte att matcha, med sin incident löst och sin statussida röd: bara det första kriteriet som matchade avgjorde statusen. Monitorer som tidigare skapats från paketet behöver ingen ändring för detta. För att hålla **SNMP walk failing** tyst på en enhet som inte svarar på något lägger du till **Enhet är nåbar (ICMP)** är Sant i det kriteriet på en mall eller monitor som tidigare skapats från paketet, och använder sedan **Synkronisera från mall** på mallens monitorer; en larmpolicys monitorer följer dess mall av sig själva.

Vart och ett av paketets kriterier kontrollerar något eget, så vart och ett öppnar sitt eget larm eller sin egen incident, oavsett vad mer som matchar vid samma avsökning: en port över 80 % och en port som loggar fel vid en avsökning är **Interface saturated** och **Interface errors**, två larm som vart och ett löses när dess eget problem försvinner. Ett kriterium som du lägger till och som kontrollerar samma sak som ett av paketets med en annan tröskel, till exempel en kritisk nivå över 95 % för **Interface saturated**, är en nivå av det: enheten eller porten får ett larm, från det av de två som kommer först i listan.

De tre transceiverkriterierna ger ett larm per port (`*`), och är larm i stället för incidenter av samma skäl: en mörk modul tar redan ner sitt gränssnitt, och Interface down kallar ut jouren för det, medan dessa säger varför, eller varnar innan det händer. 2 dB är ungefär en tredjedel av ljuset borta: långt över de få tiondelar av en dB som en frisk länk svajar med från dag till dag, och tidigt nog att rengöra en kontakt innan länken förlorar sin marginal. Ingen av dem kan utlösas på en enhet som inte rapporterar någon optik.

När du har lagt till paketet väljer du allvarlighetsgrader och jourpolicyer för varje kriterium som vanligt; tröskelvärdena går att redigera som för alla kriterier du bygger själv.

## SNMP-traps

Avsökning fångar ett problem vid nästa avsökning; traps fångar det inom sekunder. Varje sond kör en SNMP-trapmottagare som tar emot v1-, v2c- och v3-traps och -informs och vidarebefordrar dem till OneUptime. Den kvitterar varje inform som den tar emot, så att enheten slutar skicka den igen.

```mermaid title="Från en trap till en incident"
flowchart TB
    Device["Nätverksenhet"]
    Probe["Sondens trapmottagare<br/>UDP 162"]
    Match["OneUptime matchar<br/>käll-IP:n mot en enhet"]
    Monitors["Enhetens nätverks-<br/>enhetsmonitorer"]
    Incident["Incident eller larm"]
    Device -->|"Trap"| Probe
    Probe -->|"Vidarebefordrad"| Match
    Match --> Monitors
    Monitors -->|"Kriterium uppfyllt"| Incident
```

### Slå på trapmottagaren

Mottagaren är påslagen som standard och lyssnar på UDP 162. Konfigurera den på sonden med miljövariabler:

| Miljövariabel | Beskrivning | Standard |
| --- | --- | --- |
| `PROBE_SNMP_TRAP_RECEIVER_ENABLED` | Sätt till `false` för att stänga av trapmottagaren. | `true` |
| `PROBE_SNMP_TRAP_RECEIVER_PORT` | UDP-porten som mottagaren lyssnar på. | `162` |
| `PROBE_SNMP_TRAP_RATE_LIMIT_PER_MINUTE` | Hur många traps den vidarebefordrar per minut innan den kastar resten. | `300` |
| `PROBE_SNMP_ENGINE_ID` | Sondens SNMPv3-motor-ID i hex (5 till 32 oktetter). Ange det bara för att behålla motor-ID:t för en mottagare som den här sonden ersätter. | Härlett från sondens ID |

Gränsen gäller för alla enheter tillsammans. När den är förbrukad kommer traps från en enhet som skickat mindre än en tiondel av den fortfarande fram, upp till lika många till för alla sådana enheter, så att en enda högljudd enhet inte tystar de andra. Sonden kastar resten och loggar hur många, och vilken adress som skickade flest. Den kvitterar inte en inform som den kastar, så enheten skickar den igen.

Med värdnätverk, som varje installation på sidan [Anpassade sonder](/docs/probe/custom-probe) använder, tar sonden emot traps på värdens egen adress. Utan det publicerar du UDP-porten så att traps kan nå den:

```bash
docker run ... -p 162:162/udp oneuptime/probe
```

Utanför Docker kräver en port under 1024 förhöjda behörigheter: kör sonden med dem, eller sätt `PROBE_SNMP_TRAP_RECEIVER_PORT` till en port över 1024 och skicka dina enheters traps dit. En misslyckad bindning loggas och påverkar aldrig avsökningen. Sondens sida anger en port som den inte kan öppna, och sonden försöker igen var 30:e sekund.

`probe-1`, sonden som en självhostad OneUptime kör med Docker Compose, använder serverns eget nätverk och tar emot traps på dess port 162. Om ett annat program på servern använder den porten sätter du `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_PORT=1162` i `config.env`, kör `npm start` och skickar dina enheters traps till port 1162. `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_ENABLED=false` stänger av dess trapmottagare.

Peka sedan dina enheters trapdestination mot sonden; på Cisco IOS till exempel:

```text
snmp-server host <probe-ip> traps version 2c <community>
```

### SNMPv3-traps och -informs

En SNMPv3-trap är signerad, och oftast krypterad, med en användares nycklar, så en sond tar bara emot en från en användare som den känner till: SNMPv3-autentiseringsuppgifterna för de enheter som är tilldelade den, och standardautentiseringsprofilen för varje plats som den är **Standardsond** för. Varje enhets egna SNMP-autentiseringsuppgifter, dess autentiseringsprofil och dess plats standard räknas alla, så en enhet som avsöks över v2c kan ändå skicka sina traps som platsens SNMPv3-användare, och en enhet som inte har lagts till än kan skicka sina traps som sin plats användare. Inget ställs in på sonden:

1. Ge enheten, dess autentiseringsprofil eller dess plats den SNMPv3-användare som enheten skickar sina traps som: användarnamn, säkerhetsnivå samt autentiserings- och sekretessprotokoll med sina lösenfraser (se [SNMP-autentiseringsuppgifter och autentiseringsprofiler](#snmp-autentiseringsuppgifter-och-autentiseringsprofiler)).
2. Rikta enhetens SNMPv3-traps mot sonden. På Cisco IOS till exempel:

   ```text
   snmp-server group TRAPS v3 priv
   snmp-server user san-monitor TRAPS v3 auth sha <auth-passphrase> priv aes 128 <priv-passphrase>
   snmp-server host <probe-ip> traps version 3 priv san-monitor
   ```

OneUptime ger varje sond dess SNMPv3-användare var trettionde sekund, så ändrade autentiseringsuppgifter, en ändrad profil eller en enhet som flyttas till en annan sond gäller inom en minut, medan mottagaren fortsätter att lyssna. Autentiseringsuppgifterna förblir krypterade i vila, som vid avsökning, och sonden håller dem bara i minnet och loggar dem aldrig.

Varje användare kommer med adresserna till de enheter som bär den, och sonden provar först användarna för de enheter som har källadressen för en trap, sedan de andra, högst 64 användare med samma namn per trap. En enhet som lagts till med sitt DNS-namn tar med sig den adress som dess namn slås upp till, uppslagen på nytt var femte minut, så dess användare provas först hur många enheter som än delar dess användarnamn, som när en användare för hela flottan har en lösenfras per plats.

**Vilka nycklar som når vilken sond.** En sond får exakt dessa SNMPv3-användare och inga andra:

| Autentiseringsuppgifter | Ges till |
| --- | --- |
| En enhets egna SNMPv3-autentiseringsuppgifter | Den sond som enheten är tilldelad. |
| Den autentiseringsprofil som en enhet anger | Den sond som enheten är tilldelad. |
| En plats standardautentiseringsprofil | Sonden för varje enhet på platsen, och platsens egen **Standardsond**, redan innan en enhet på platsen har lagts till. |

Ett projekts övriga autentiseringsprofiler, en annan plats standard och standarden för en plats som bara ärver sin sond från en överordnad plats når ingen sond. Ett projekts användare når aldrig ett annat projekts sond. En global sond får användarna från varje projekt som använder den, var och en med de projekt som har den, och en trap som är signerad med en av dem sparas bara i ett projekt vars egna autentiseringsuppgifter signerade den: ett projekts enheter får aldrig ett annat projekts traps, oavsett vilken adress de skickar från.

Mottagaren tar emot de protokoll som avsökningen använder: MD5-, SHA-1-, SHA-256- och SHA-512-autentisering och DES-, AES-128- och AES-256-sekretess. En trap måste komma med minst den säkerhet som dess användare är inställd för: en authPriv-användares traps avvisas om de kommer oautentiserade eller okrypterade.

**Traps, informs och sondens motor-ID.** En trap autentiseras med enhetens eget SNMP-motor-ID, så det finns inget att ställa in. En inform autentiseras med sondens motor-ID, som de flesta enheter hittar själva. Vissa behöver få det inskrivet: på Cisco IOS anger du `snmp-server engineID remote <probe-ip> <engine-id>` innan du skapar användaren. Öppna **Monitorer → Inställningar → Sonder** och välj sonden: dess kort **SNMP-traps** visar motor-ID:t att kopiera. En global sonds står i kolumnen **SNMPv3-motor-ID** i listan **Globala sonder** på samma ställe, och på sidan **Loggar** för varje enhet på den. Det härleds från sondens ID och förblir därför detsamma över omstarter, uppgraderingar och mellan repliker av sonden; ange `PROBE_SNMP_ENGINE_ID` för att välja ett annat.

Informs kvitteras, både för v2c och v3. En inform som skickas igen för att dess kvittens gick förlorad kvitteras igen och registreras en gång.

**Tidsfönstret.** Precis som `snmptrapd` från Net-SNMP avvisar mottagaren en trap vars motor-boots och -tid går mer än 150 sekunder bakåt jämfört med enhetens senaste trap: en uppspelad eller fördröjd kopia, eller en enhet som startade om utan att räkna omstarten i sina motor-boots. En inform måste ligga inom 150 sekunder från sondens egen tid.

**Avvisade SNMPv3-traps** vidarebefordras aldrig, och inget av det de innehöll sparas eller loggas: bara varifrån de kom, vilken användare de skickades som och varför. Sondens kort **SNMP-traps** visar dem från det senaste dygnet, till exempel ”12 SNMPv3-traps från 10.20.0.5 misslyckades: okänd användare ”san-monitor””, var och en med de enheter den kom från, med länkar till deras sidor, och vad som ska ändras. Kortet nämner bara de enheter som du får läsa, så den som får läsa sonden men inte dess enheter ser varje avvisning under dess adress. En enhets sidor **Översikt** och **Loggar** säger samma sak om de traps som kom från enheten: från dess värdnamn, från en av dess **Övriga adresser** eller från den adress som dess DNS-namn slås upp till, vilket OneUptime gör när det matchar traps mot enheter. Där visar en inform som skickats till ett annat motor-ID sondens motor-ID tillsammans med den, att kopiera. En trap som tas emot från den adressen som den användaren tar bort det.

En sond som kör flera repliker har en trap-mottagare i var och en, och var och en ser bara de traps som når den. Kortet visar dem alla tillsammans: avvisningarna från varje replik, räknade över alla, när någon av dem senast tog emot en trap, och varför en inte kan lyssna, om någon inte kan. En replik som slutar rapportera, till exempel en pod som har ersatts, försvinner inom två minuter.

En global sond betjänar många projekt, så den har inget sådant kort. Det den avvisar delas upp per projekt när det kommer in, och varje projekt ser bara avvisningarna från sina egna enheters adresser, inskrivna eller uppslagna från deras DNS-namn, på de enheternas sidor. En avvisning från en adress som ingen enhet på sonden har, eller som enheter från mer än ett projekt har, hur var och en än har den, visas inte för något projekt: ett DNS-namn som slås upp till en adress som en enhet i ett annat projekt har visar avvisningen för ingen av dem. En trap som skickats som ett användarnamn som ditt projekt inte har visas som en okänd användare, oavsett vad sonden annars hittade, eftersom det är det som ditt projekt skulle ändra.

| Orsak | Vad som ska ändras |
| --- | --- |
| Okänd användare | Ingen enhet på sonden har en SNMPv3-användare med det namnet. Lägg till den i enhetens autentiseringsuppgifter, dess autentiseringsprofil eller dess plats standard, eller rätta namnet på enheten. |
| Fel lösenfras eller protokoll för autentisering | Gör enhetens lösenfras och protokoll för autentisering lika med dem som OneUptime har för användaren. |
| Fel lösenfras eller protokoll för sekretess | Gör enhetens lösenfras och protokoll för sekretess lika med dem som OneUptime har för användaren. |
| Utanför tidsfönstret | Enhetens motorklocka gick bakåt. Dess traps tas emot igen så snart den räknar en omstart i sina motor-boots. |
| Skickad till ett annat motor-ID | En inform skickades till ett annat motor-ID än sondens. Ge enheten sondens motor-ID. |
| Lägre säkerhet än användaren är inställd för | Ställ in enhetens säkerhetsnivå för traps till den som OneUptime har för användaren. |

I trap-historiken säger en SNMPv3-trap vad som kom, bredvid dess OID och varbinds: version 3, användaren den autentiserades som, om den också var krypterad och motor-ID:t för enheten som skickade den.

### Så kopplas traps till monitorer

Traps matchas via enhetsinventariet:

1. En trap kommer in till en sonds mottagare, som väntar upp till en sekund på fler och vidarebefordrar dem tillsammans till OneUptime, i den ordning den tog emot dem.
2. OneUptime letar efter de nätverksenheter som är tilldelade den sonden vars värdnamn, eller någon av vars **Övriga adresser**, är trapens käll-IP-adress, eller vars DNS-namn slås upp till den.
3. Trapen loggas i enhetens traphistorik, och varje nätverksenhetsmonitor på en matchande enhet utvärderar den mot sina kriterier, oftast ett filter **SNMP-trap mottagen (trap-OID)**. På en egen server med telemetriinsamling avstängd (`DISABLE_TELEMETRY_INGESTION=true`) loggas inte traps, men monitorerna utvärderar dem fortfarande och skapar incidenter och larm. Loggen av en trap går genom projektets [drop-filter och scrub-regler](/docs/telemetry/drop-filters-and-scrub-rules) och dess [loggpipelines](/docs/telemetry/log-pipelines) som alla andra loggar; monitorerna utvärderar själva trapen, även när dess logg släpps.

Matchningen sker på adress, inte på autentiseringsuppgifter, så en enhet med bara ping kan ändå ta emot v1- och v2c-traps: en enhet som du saknar läsuppgifter för kan ändå skicka dem. En SNMPv3-trap behöver dessutom den användare den är signerad med (se [SNMPv3-traps och -informs](#snmpv3-traps-och-informs)), och matchas sedan också på sin adress, och på vem som signerade den när enheter delar adressen. Registrera enheten med den adress som den skickar traps från, eller lägg till den adressen i dess **Övriga adresser** på dess sida **Inställningar**. Generiska SNMPv1-traps (coldStart, linkDown, linkUp och så vidare) omvandlas till sina standard-SNMPv2-notifierings-OID:er, så linkDown matchar trap-OID `1.3.6.1.6.3.1.1.5.3` oavsett SNMP-version.

En enhet som lagts till med sitt DNS-namn matchas på den adress där dess sond senast avsökte den, och på den adress som dess namn slås upp till, vilket OneUptime gör med serverns egen resolver när ingen enhet har trapens adress som värdnamn eller bland sina **Övriga adresser**. Det slår upp en sonds namn två åt gången, så resten av servern väntar aldrig på dem. Varje svar sparas i fem minuter och slås sedan upp på nytt i bakgrunden medan det fortfarande gäller, och så länge DNS inte svarar fortsätter det senaste svaret att gälla i upp till ett dygn. Ett namn som inte får något svar frågas igen efter trettio sekunder. En trap som kan vara från en enhet vars namn ännu inte har fått svar väntar på svaret i upp till tio minuter, och de traps som kommer efter den från samma adress väntar bakom den, så att de utvärderas i ordning. Syslogmeddelanden och flödesposter som sonden vidarebefordrar matchas på samma sätt, men väntar högst fem sekunder; namn som inte har fått svar till dess fortsätter att slås upp för dem som följer.

**Enheter som skickar från en och samma adress.** Vissa enheter skickar sina traps från en adress som de delar: bladservrar från chassits hanteringsadress, klustermedlemmar från en virtuell adress, enheter bakom en NAT. En v1- eller v2c-trap bär inget annat än den adressen och går till varje enhet som har den, så en monitor för var och en av dem kan skapa en incident. En SNMPv3-trap är signerad och går till den enhet den kom från. Av de enheter som har dess adress går den bara till dem i ett projekt vars autentiseringsuppgifter signerade den, sedan till den vars avsökningar läser det motor-ID den skickades från, sedan till den som bär de autentiseringsuppgifter som signerade den. En enhets **Översikt** visar dess eget **SNMPv3-motor-ID** så snart en avsökning läser det, oavsett vilken SNMP-version enheten avsöks med: en SNMPv3-avsökning får det från enhetens agent, och en v1- eller v2c-avsökning ber agenten om dess `snmpEngineID` via enhetens community eller, när communityns SNMP-vy utelämnar det, via SNMPv3-motorupptäckt på enhetens adress, som inte kräver några autentiseringsuppgifter. Bara enhetens egen avsökning sätter det, aldrig en trap. Ge därför varje enhet en egen SNMPv3-användare, eller låt dess avsökningar läsa dess motor-ID: enheter som delar en plats standardanvändare skiljs åt så snart alla utom en har avsökts. En trap som inget skiljer ut går till varje enhet som har adressen, precis som en v2c-trap.

**En enhet som inte har lagts till än.** En trap från en adress som inte är någon enhets sparas som från en okänd källa, och nätverkets sida **Händelser** listar adressen under **Skickar syslog eller SNMP-traps, ännu inte en enhet**, oavsett om trapen är en händelse eller en leverantörs egen trap som bara finns i Loggar. **Lägg till som enhet** där, eller på dess händelse, öppnar formuläret med adressen och sonden ifyllda. På ett projekts egen sond sparas varje sådan trap. På en global sond sparas bara en SNMPv3-trap som är signerad med ett projekts autentiseringsuppgifter, i det projektet, så länge det har en enhet på sonden eller en plats som den är standardsond för: en v1-, v2c- eller oautentiserad trap kan komma från vem som helst och sparas ingenstans. En trap som är signerad med en plats standardautentiseringsprofil fyller också i den platsen, så att den nya enheten avsöks av platsens standardsond med den profilen, precis som dess grannar.

#### Exempel: skapa en incident vid linkDown

- **Filtertyp**: SNMP Trap Received (Trap OID)
- **Filtervillkor**: Lika med
- **Värde**: `1.3.6.1.6.3.1.1.5.3`

Filtret erbjuder också Innehåller, Börjar med och Slutar med, så ett kriterium kan matcha en familj av enterprise-traps efter OID-prefix.

#### Exempel: skilj åt händelser som delar en trap-OID

Vissa tillverkare skickar varje händelse som samma trap och lägger händelsen i en text-varbind: varje avisering från en Sophos Firewall är `sfosNotification` (`1.3.6.1.4.1.2604.5.1.8.1.1`) med meddelandet i `sfosTrapMessage` (`1.3.6.1.4.1.2604.5.1.8.1.2`). Kombinera de två i ett kriterium:

- **SNMP-trap mottagen (trap-OID)**: Lika med `1.3.6.1.4.1.2604.5.1.8.1.1`
- **Varbind-värde i SNMP-trap**: varbind-OID `1.3.6.1.4.1.2604.5.1.8.1.2`, Innehåller `IPSec`

Ett negativt filter (Innehåller inte, Inte lika med, Är tom) är bara uppfyllt när ingen varbind inom omfattningen matchar dess positiva form. Lämna varbind-OID:n tom för att söka i varje varbind som trapen bär.

## Mallvariabler för larm

Incident- och larmmallar på en nätverksenhetsmonitor kan använda dessa variabler:

| Variabel | Beskrivning |
| --- | --- |
| `{{isOnline}}` | Om enheten går att nå via ping eller SNMP (true eller false) |
| `{{responseTimeInMs}}` | SNMP-walkens tid i millisekunder |
| `{{failureCause}}` | Felmeddelandet när SNMP-walken misslyckades |
| `{{isTimeout}}` | Om SNMP-walken fick timeout (true eller false) |
| `{{oidResponses}}` | OID-svaren, som en array |
| `{{OID_NAME}}` | En OID:s värde, efter dess namn: `{{sysUpTime}}` |
| `{{sysName}}` | Enhetens namn från SNMP-systemgruppen |
| `{{sysDescr}}` | Enhetens beskrivning från SNMP-systemgruppen |
| `{{sysObjectId}}` | Tillverkarens enterprise-OID (enhetens fingeravtryck) |
| `{{sysLocation}}` | Enhetens placering från SNMP-systemgruppen |
| `{{downInterfaces}}` | De gränssnitt som är administrativt uppe men nere i drift, vart och ett med `name`, `alias` och `interfaceIndex` |
| `{{interfacesTotal}}` | Hur många gränssnitt som walkades |
| `{{interfacesUp}}` | Gränssnitt som är uppe både administrativt och i drift |
| `{{interfacesDown}}` | Gränssnitt som är administrativt uppe men nere i drift |
| `{{interfaceWalkFailure}}` | Felmeddelandet när gränssnittswalken misslyckades |
| `{{trapOid}}` | Trapens OID, vid kontroller som en trap utlöste |
| `{{trapSourceIp}}` | Adressen som trapen kom från, vid kontroller som en trap utlöste |
| `{{trapVarbinds}}` | De varbinds som trapen bar, var och en med `oid` och `value` |
| `{{trapInterface}}` | Gränssnittet som en trap gäller: namnet den har med sig, eller det som enhetens genomgång registrerade för dess index |
| `{{trapAlarmCounter}}` / `{{trapAlarmDirection}}` | Vid ett RMON-larm (ett MDS-port-monitor-larm) räknaren som passerade sitt tröskelvärde, och `rising` eller `falling` |
| `{{trapAlarmValue}}` / `{{trapAlarmThreshold}}` | Vid ett RMON-larm räknarens värde och tröskelvärdet den passerade |
| `{{tables.<key>.rowCount}}` | Raderna som walkades i en [SNMP-tabell](#snmp-tabeller), efter dess nyckel: `{{tables.ipsec_tunnels.rowCount}}` |
| `{{tables.<key>.unhealthyRowCount}}` / `{{tables.<key>.unhealthyRows}}` | Raderna med en status utanför sina friska värden, var och en med `name`, `index` och `values.<column>` |
| `{{tables.<key>.rows}}` | Varje rad (upp till 50), var och en med `name`, `index` och `values.<column>`, med kolumnnamn i gemener och mellanslag som `_` |
| `{{snmpTable}}` / `{{snmpTableRow}}` | Vid ett larm per rad (Row `*`), tabellen och raden som det gäller |

`{{isOnline}}` fylls i vid varje avsökning. Alla andra variabler kommer från SNMP-walken, så vid en avsökning med bara ping är de alla tomma: skriv mallar som inleds med `{{isOnline}}` och enhetens namn om en policys omfattning kan omfatta enheter utan autentiseringsuppgifter. Gränssnitts- och systemvariablerna kräver också att gränssnittswalk är påslaget, och trapvariablerna sätts bara när en trap utlöste kontrollen. En incidenttitel som den här:

```text
{{downInterfaces.0.name}} on {{sysName}} is down
```

blir "Gi0/1 on core-switch-01 is down". [Mallar för incidenter och larm](/docs/monitor/incident-alert-templating) förklarar mallar i allmänhet.

## Nätverkstopologi

**Nätverk → Topologi → Enhetstopologi** är en levande karta över ditt nätverk, byggd från de LLDP-grannar som gränssnittswalks samlar in, med CDP tillagt i Cisco-miljöer. Hanterade enheter är fyllda och ohanterade LLDP-peers är ihåliga; en nods färg är dess enhets status, och ett klick på en hanterad enhet öppnar den.

För att kartan ska fyllas i:

- Ge enheterna SNMP-autentiseringsuppgifter. Granntabeller kommer från walken, så en enhet med bara ping syns på kartan men rapporterar inga egna grannar.
- Håll **Walk Interfaces** påslaget i enheternas avsökningsinställningar: granntabellerna walkas tillsammans med gränssnitten.
- Slå på LLDP, eller CDP på Cisco-enheter, på enheterna själva.
- Anslut instrumentpanelen på ett Meraki-nätverk. En [Meraki-anslutning](/docs/monitor/network-traffic#cisco-meraki-utan-netflow) ritar kablarna som Meraki känner till, även de till en MX som bara svarar på ping.

Klicka på en ohanterad peer så registrerar **Lägg till i övervakning** den som en sondavsökt enhet. Den tar den sond som dess grannar är överens om, så den pingas från sin första avsökning, och du kan lägga till autentiseringsuppgifter senare om den visar sig ha SNMP.

### Former och ikoner för enhetsroller

Varje enhetsroll har en form och kan ha en ikon ritad inuti, båda inställda under **Nätverk → Inställningar → Enhetsroller**. Formen säger var en enhet sitter i nätverket och ikonen vad den är, så roller som delar form, som en skrivare, en kiosk och en kassa, kan skiljas åt med en blick.

Välj en ikon bland de 29 som OneUptime ritar: **På kartan** visar rollen som kartan kommer att rita den, och **Ta bort ikon** ger rollen bara sin form. En ny roll börjar på ikonen som dess namn föreslår, så "Lobby Kiosk" börjar på kiosken. De inbyggda rollerna har ikoner, och roller som skapades före ikonerna fick den ikon som deras namn föreslår, när det föreslår någon.

Kartan ritar ikonen så snart du zoomar in tillräckligt för att läsa namn, i stället för antalet gränssnitt, som finns kvar i knappbeskrivningen och i panelen. Ikonen finns också i teckenförklaringen, i PDF-exporten, i enhetslistan och på varje enhets sidor. Ikonerna ritas av OneUptime och laddas inte upp, så de får enhetens statusfärg, förblir skarpa vid varje zoomnivå och skrivs ut som de visas.

Via API:t tar en rolls `topologyIcon` en av dessa nycklar: `router`, `switch`, `firewall`, `wireless-access-point`, `load-balancer`, `modem`, `cellular`, `internet`, `cloud`, `server`, `virtual-machine`, `storage`, `desktop`, `laptop`, `mobile-phone`, `tablet`, `ip-phone`, `printer`, `camera`, `display`, `speaker`, `barcode-scanner`, `pos-terminal`, `kiosk`, `ups`, `power`, `sensor`, `iot-device` och `door-access`. Versaler och gemener spelar ingen roll, ett tomt värde tar bort ikonen och alla andra värden avvisas.

### Upptäckta enheter

**Nätverk → Topologi → Upptäckta enheter** visar varje enhet som dina switchar, routrar och nätverkskontroller har sett, övervakad eller inte. Listan öppnas på **Inte övervakad**, de enheter som ännu inte är bestämda; **Övervakad**, **Dold på kartan** och **Alla** visar resten. Kartans knapp **Upptäckta enheter** öppnar den och säger hur många enheter som inte övervakas; på en plats karta öppnar den platsens lista. En enhets **Namn** är klassificeringen du gav den med **Redigera klassificering**, annars dess värdnamn, IP-adress eller MAC-adress, aldrig dess tillverkare. Bredvid står **IP-adress**, **MAC-adress**, **Leverantör**, **Sedd på** (switchen, dess port och VLAN:et), **Senast sedd** och **Tillstånd**: **Övervakad**, med en länk till enheten, **Endast upptäckt**, **Dold på kartan** eller **Inte sedd nyligen**. Sökningen hittar en enhet på dess namn, IP-adress, leverantör eller MAC-adress, med eller utan avgränsare. **Senast sedd** säger när en enhet senast fanns där.

Välj enheter, eller varje enhet som matchar sökningen, och sedan:

- **Lägg till i övervakning** importerar dem så som värdarna från en skanning importeras (se [Import av det en skanning hittade](#import-av-det-en-skanning-hittade)), med samma val: hur ofta de kontrolleras och om var och en får en monitor från en monitormall. En **Enhetsroll** säger vad de är, och en **SNMP-autentiseringsprofil** avsöker dem; utan profil pingas en enhet och avsöks med platsens standardprofil när platsen har en. Varje enhet hamnar på platsen där den sågs, behåller MAC-adressen den sågs med och avsöks av sonden för switchen som såg den. En enhet som redan har lagts till men ännu inte har någon monitor får en från mallen du väljer, och inget annat ändras på den: fönstret nämner de nya enheterna och de som får en monitor var för sig, och öppnas på **En övervakning för varje enhet** när alla valda enheter redan har lagts till. En enhet som redan har en monitor lämnas utanför, och likaså en enhet som ännu inte har någon IP-adress, tills en routers ARP-tabell eller en nätverkskontroller rapporterar en: fönstret nämner båda, med skälet. Inget läggs till två gånger: en enhet vars MAC-adress redan tillhör en enhet i projektet, eller vars IP-adress redan tillhör en enhet på dess plats, visar **Redan tillagd**. Importen körs på servern, så du kan stänga fönstret: listan visar importen tills den är klar.
- **Dölj på kartan** tar bort dem från topologikartan för alla i projektet när du har bekräftat. Inget raderas, och en övervakad enhet döljs aldrig: kartan ritar den som den enhet den är, och dess övervakning ändras inte. **Visa på kartan** sätter tillbaka dem, och **Visa dem** vid kartans antal dolda noder visar alla dolda noder i projektet igen på en gång.

En rads egna knappar gör samma sak för en enhet. På kartan står en nods IP-adress under dess namn, och sökningen hittar också en nod på dess IP-adress eller MAC-adress, hur en switch än skrev den. Klicka på en upptäckt enhet på kartan, så erbjuder dess panel **Lägg till i övervakning**, som lägger till den på samma sätt, och **Dölj på kartan**.

En enhet som inte har setts på 30 dagar tas bort från listan och kartan, om den inte övervakas, är klassificerad eller har lagts till eller ändrats av någon. Raden under listan säger hur länge enheter finns kvar; Projektägare och Projektadministratörer ändrar det under **Fler inställningar → Osedda enheter → Ta bort efter**: 7, 14, 30, 60, 90, 180 eller 365 dagar, eller **Aldrig**. Listan kontrolleras varje timme, och inget som en switch eller kontroller har sett tas bort medan den inte rapporterar något. En borttagen enhet som ses igen kommer tillbaka som ny och visas på kartan, även om den var dold tidigare. Borttagna enheter finns kvar i databasen i 30 dagar och raderas sedan permanent, på alla installationer, även självhostade.

### Välj layouten som kartan öppnas med

**Map options → Arrange the map** ordnar kartan som **Automatiskt**, **By network layer**, **Concentric**, **Hub and spoke** eller **Parent and child**. Kartan öppnas med layouten som är märkt **Standard**: **Automatiskt** för alla enheter och **By network layer** för en plats, om inte ditt projekt har valt en layout för alla. Alla kan byta layout medan de tittar; nästa gång öppnas kartan med standarden igen.

Projektägare och Projektadministratörer väljer standarden: byt till en layout och välj **Make default for everyone**. Därefter öppnas varje vy av enhetskartan med den: **Enhetstopologi**, en plats på **Karta** och fliken **Nätverk** under **Topologi**. På standardlayouten skickar **Clear default** tillbaka varje karta till dess egen standard. Flyttade positioner sparas för varje layout i din webbläsare, så kartan öppnas med den placering du gjorde i den layouten.

### Hitta rätt i ett stort nätverk

I layouten **Parent and child** ritar en enhet med sex eller fler enheter som inte har något under sig dem som ett kompakt rutnät under sig i stället för en lång rad, förbundna med rätvinkliga linjer som inte korsar någon enhet eller något namn. Layouten väljer den rutnätsform som får hela kartan att få plats på skärmen i största möjliga storlek.

En enhet med något under sig har en knapp `−` under namnet: välj den för att fälla ihop grenen till enheten och antalet enheter den innehåller, till exempel `+24`, och välj antalet för att fälla ut den igen. **Fäll ihop alla grenar** och **Fäll ut alla grenar**, bredvid zoomknapparna, fäller ihop kartan till en översikt och ut igen. Din webbläsare kommer ihåg hopfällda grenar för varje plats.

Om du vill se en gren för sig klickar du på dess enhet och väljer **Visa bara den här grenen**. Kartan visar då enheten och allt under den, med vägen från nätverkets topp överst: välj ett steg för att vidga vyn till den enhetens gren, eller **Visa hela kartan** för att se allt igen.

Sökningen flyttar kartan till enheterna den hittar. Pilarna bredvid antalet träffar, eller Enter i sökrutan, går till varje träff i tur och ordning och markerar den med en ring. I layouten **Parent and child** förblir vägen från nätverkets topp ned till varje träff markerad, och en träff i en hopfälld gren räknas också, med en knapp som öppnar grenarna den finns i.

När du har dragit enheter växlar en knapp överst på kartan mellan **Anpassad layout · 2 flyttade** och **Ursprunglig layout**: den ursprungliga layouten är kartan som OneUptime ordnar den, och din anpassade layout sparas tills du växlar tillbaka. **Reset layout** tar bort den.

### Exportera kartan som PDF

**Exportera PDF**, överst på kartan, laddar ner kartan som du tittar på som en PDF som du kan bifoga en bedömning, en ändringsbegäran eller en incidentgenomgång, eller läsa offline. Varje vy av enhetskartan har den: **Enhetstopologi**, en plats på **Karta** och fliken **Nätverk** under **Topologi**.

PDF:en innehåller:

- Hela kartan, inte bara delen på skärmen, ritad som vektorer så att den förblir skarp vid varje zoomnivå. Varje enhet har sitt namn, formen för sin typ med sin rolls ikon inuti och färgen för sin status (Up, Down eller Unknown). Varje länk ritas i sitt tillstånd, och enheter utan länkar grupperas under **Not linked to anything**.
- Din vy av den: den layout du valde, de enheter du drog och dina filter — dolda nodtyper, slutpunkternas VLAN, ett hälsofilter eller en sökning, som tonar ner de enheter som inte matchar. Sidhuvudet säger vilka filter som var påslagna.
- Teckenförklaringen och ett sidhuvud med projektet, platsen och tidpunkten för exporten.
- Två tabeller: varje enhet (typ, sort, status, tillverkare och modell, adress, gränssnitt och antal länkar), och varje anslutning (porten i varje ände, dess tillstånd, dess utnyttjande och hur den hittades).

En liten plats får plats på en A4-sida. Ett större nätverk får en större första sida, så att enhetsnamnen förblir läsbara när du zoomar in, och tabellerna följer på A4-sidor. PDF:en är alltid ljus, oavsett vilket tema du använder, och skapas i din webbläsare från kartan på skärmen. Dess text är på engelska: namn i skriftsystem som dess inbyggda typsnitt inte kan rita, som kinesiska, japanska eller kyrilliska, ersätts, och PDF:en säger det.

### Ping och traceroute från kartan

Ett klick på en hanterad enhet på kartan öppnar dess panel, och panelens avsnitt **Anslutning** svarar på de två frågor som brukar följa på "är den uppe?": hur har den mått, och kan jag nå den just nu.

- **Round-trip time, past hour** är ett litet diagram över enhetens pingsvarstid från dess egna avsökningar, med det aktuella, genomsnittliga och högsta värdet under och timmens värsta paketförlust bredvid. **Öppna mätvärden** öppnar enhetens sida **Mätvärden**. En enhet som inte har pingats den senaste timmen visar **No ping data in the last hour.**
- **Ping** skickar fem ICMP-ekoförfrågningar till enheten och rapporterar om den svarade, lägsta, genomsnittliga och högsta svarstid, jitter och paketförlust. En enhet som svarar på några av dem rapporteras som nåbar, med paketförlust.
- **Traceroute** rapporterar vägen från sonden till enheten hopp för hopp — hoppets nummer, värden som svarade och dess svarstid — med hopp utan svar markerade `* * *` och, när rutten inte nådde enheten, det hopp där den bröts.

Båda körs från enhetens tilldelade sond, inte från OneUptime-servern, så svaret är utsikten från där enheten faktiskt övervakas. Sonden hämtar förfrågan inom ungefär tio sekunder och resultatet visas så snart den rapporterar tillbaka. Om sonden inte har svarat inom två minuter säger panelen det och föreslår att du kontrollerar att sonden är online och kör en version som stöder diagnostik. En enhet utan sond visar en anteckning som pekar på dess sida **Inställningar** i stället för knapparna. Att köra en diagnostik kräver behörigheten **Create Network Device Diagnostic**, som Projektmedlemmar har; utan den är knapparna dolda, men svarstidsdiagrammet visas fortfarande.

Resultaten sparas i två dagar och tas sedan bort. Samma verktyg finns på enhetens översikt, på kortet **Anslutning** direkt under dess status och dess öppna incidenter och larm, för när du kommer till enheten i stället för till kartan. **Ping** och **Traceroute** sitter i kortets rubrikrad, och bredvid svarstidsdiagrammet visar **Senaste kontrollen** enhetens senaste ping eller traceroute under den senaste timmen, din eller en kollegas: hur länge sedan den kördes, vem som körde den och vad den hittade. En kontroll som fortfarande väntar på sin sond plockas upp när sidan öppnas, och resultatet visas så snart sonden rapporterar tillbaka. Utan behörigheten är knapparna dolda, men den senaste kontrollen visas fortfarande.

### Enheter med bara ping och deras switchport

En kassa, en handenhet, en kiosk eller en kamera talar varken LLDP eller CDP, så inget som de rapporterar kan placera dem på kartan. Deras switch vet dock: varje walkad switch rapporterar sin vidarebefordringstabell, vilken MAC den lärde sig på vilken port, och kartan använder det för att rita enhetens kabel, från switchen till enhetens egen nod, med den port och det VLAN som den lärdes in på. Länken härleds från den senaste walken varje gång kartan läses in, så när enheten flyttar till en annan port eller switch följer kartan med vid nästa avsökning.

För det måste kartan veta vilken inlärd MAC som är enhetens. Det finns två sätt, och du behöver sällan något av dem för hand:

- Från en ARP-tabell: när en router på platsen, eller vilken walkad enhet som helst vars walk returnerar en ARP-tabell, har **Collect Connected Endpoints** påslaget, binder tabellen varje adress till en MAC, och en registrerad enhet vars värdnamn är den adressen får sin **MAC-adress** ifylld. En MAC som har lärts in så rättas när en senare walk binder adressen till en annan MAC; en MAC som du har skrivit rörs aldrig. Enheter som registreras efter IP-adress, som discovery importerar dem, behöver inget annat.
- Genom att skriva den: ange **MAC-adress** på enheten, på dess sida **Inställningar** eller kortet på översikten, när dess värdnamn är ett DNS-namn eller ingen router på platsen walkas. Alla vanliga skrivsätt accepteras.

Switchen som enheten hänger på behöver också **Collect Connected Endpoints** påslaget: det är därifrån porten kommer. Adresser matchas inom enhetens plats, eftersom varje filial har en `10.0.0.5`; en MAC matchar oavsett plats.

En [Meraki-anslutning](/docs/monitor/network-traffic#cisco-meraki-utan-netflow) gör allt detta utan att något behöver slås på. Merakis klientlista visar vilken switch och port varje klient är på, så en enhet placeras så snart den switchen är en nätverksenhet här, på samma plats. Listan ger också enheten dess MAC-adress, och det Meraki kallar en klient är enhetens namn under **Upptäckta enheter** och på kartan, om du inte ger den en egen klassificering. Den läses varannan timme, så en ny enhet kan ta så lång tid på sig att dyka upp. Så länge Meraki rapporterar en klient går dess port före en genomgången vidarebefordringstabell, eftersom Meraki kan skilja en accessport från en upplänk. En Wi-Fi-klient placeras på sin accesspunkt bara när den är en enhet här: telefonerna på ett gästnätverk hålls utanför kartan.

Enhetens översikt har ett kort **Ansluten till** som namnger switchen, porten och VLAN:et. En switch, router eller brandvägg som rapporterar sina grannar via LLDP eller CDP visar dem där i stället: sin egen port, grannen (en länk när den är en enhet här) och porten i andra änden, med **Öppna kartan** bredvid. På kartan visar enhetens panel samma sak under **Ansluten till**, och länkens panel säger att den lärdes in från switchens vidarebefordringstabell. Parent-Child-vyn ritar enheten under dess switch. En länk som du har ritat för hand under **Enhetslänkar** för samma par slås ihop med den inlärda i stället för att dubbleras: den inlärda porten ersätter en felskriven, och en förälder som du har satt på den handritade länken behålls.

![Parent-Child-topologivy som ritar en kassa med bara ping under dess switch via en inlärd länk](/docs/static/images/NetworkTopologyLearnedLink.png)

![Länkens panel förklarar att switchen lärde sig enhetens MAC-adress på port Gi0/4](/docs/static/images/NetworkTopologyLearnedLinkDrawer.png)

![Kortet Connected to på en enhets översiktssida namnger switchen, porten och VLAN:et](/docs/static/images/NetworkDeviceConnectedToCard.png)

## Bästa praxis

- **Registrera allt, lägg till autentiseringsuppgifter där du kan.** En enhet utan SNMP-autentiseringsuppgifter har ändå en status, en plats och en plats på kartan, så utelämna inget medan du letar efter en community string.
- **Ange standardvärden för övervakning på dina platser.** En standardsond och en standardautentiseringsprofil per plats betyder att en ny enhet kan läggas till med bara sin adress, och att ett byte av autentiseringsuppgifter för en hel plats är en redigering.
- **Föredra autentiseringsprofiler framför autentiseringsuppgifter per enhet, och SNMPv3 framför v2c.** Att byta en community string berör då en profil i stället för hundratals enheter, och v3 lägger till autentisering och kryptering.
- **Upptäck, importera sedan.** En discovery-skanning är snabbare och mindre felbenägen än att lägga till enheter för hand, och allt den hittar avsöks från det ögonblick det importeras.
- **Skriv ner en flottas larm som en policy.** En policy täcker de enheter du är på väg att upptäcka såväl som dem du har; monitorer som byggs för hand täcker bara dem du hade.
- **Registrera enheter med den adress som de skickar traps från**, eller ange den adressen under **Övriga adresser**: traps matchas på käll-IP.
- **Håll gränssnittswalk påslaget för switchar och routrar, och slå på Collect Connected Endpoints på varje plats switchar och router.** Gränssnittswalken driver gränssnittslarm, utnyttjande och kartan; slutpunktswalkarna placerar varje enhet med bara ping på den port den är ansluten till.
- **Reservera åsidosättningen med bunden monitor för utrustning som ingen sond kan nå.** Den stänger av avsökningen, och med den gränssnitt, inventarium och enhetens egna mätvärden.

## Felsökning

:::details En enhet står kvar som Väntar
En enhet visar **Väntar** så länge inget har rapporterat om den ännu. Läs tillägget bredvid statusen:

- **Avfrågning avstängd**: slå på **Polling Enabled** igen. Inget avsöker enheten förrän du gör det.
- **Ingen sond**: tilldela en sond. Inget avsöker enheten förrän du gör det.
- **Ingen övervakning**: enheten har [åsidosättningen med bunden monitor](#åsidosättningen-med-bunden-monitor) utan något bundet. Bind en monitor, eller använd **Switch to Probe Polling** så att dess sond pingar den.
- Inget tillägg alls: enheten har en sond och väntar på sin första avsökning. I en stor flotta delar en sond ut ett begränsat antal enheter per cykel, så den första avsökningen kan ta längre tid än enhetens intervall.

En enhet som bara pingas står också kvar som Väntar när dess sond inte kan skicka ping och enheten inte heller svarar på TCP-port `80`. Sondens sida säger under **Självkontroller** om den kan, och varför inte.

Om en enhet med bara ping står kvar som Väntar i timmar medan enheter med autentiseringsuppgifter på samma sond fungerar, kontrollera den sondens version. En sond från tiden före avsökning med ping först kan inte pinga en enhet, och att ge den en enhet utan autentiseringsuppgifter skulle få den att walka med en standard-community och rapportera en frisk enhet som Down. Därför håller servern tillbaka enheter med bara ping från en gammal sond och loggar en varning per batch som namnger sonden och hur många enheter den höll tillbaka. De enheterna står kvar som Väntar, synligt väntande och aldrig felaktigt Down, tills sonden uppgraderas; då rapporterar de vid nästa cykel utan att något annat behöver göras.
:::

:::details En enhet är Up men markerad med "SNMP failing"
Enheten svarar på ping och dess SNMP-walk gör det inte. I sannolikhetsordning:

- Autentiseringsuppgifterna är fel eller har bytts. Kontrollera [kedjan av autentiseringsuppgifter](#snmp-autentiseringsuppgifter-och-autentiseringsprofiler): enhetens egna autentiseringsuppgifter vinner över dess profil, som vinner över dess plats.
- SNMP är inte aktiverat på enheten, eller agenten har stannat.
- En ACL eller brandvägg blockerar UDP 161 från sonden.
- För v3 matchar inte användarnamnet, autentiseringsprotokollet eller -nyckeln, sekretessprotokollet eller -nyckeln eller säkerhetsnivån enheten.

Enheten behåller under tiden sina senaste gränssnitt och sitt senaste inventarium: de är frusna, inte rensade, vilket är precis vad markeringen säger.
:::

:::details Kolumnen Interfaces visar "No SNMP"
Enheten avsöktes och ingen walk försöktes, eftersom inga användbara autentiseringsuppgifter hittades någonstans i dess kedja. Lägg till autentiseringsuppgifter på enheten, peka den mot en autentiseringsprofil eller ange en standardprofil på dess plats. Det är ett normalt tillstånd för en telefon, en kamera eller en PDU: inte varje enhet behöver walkas.
:::

:::details Gränssnitt visas inte på en enhet med autentiseringsuppgifter
- Kontrollera att **Walk Interfaces** är påslaget i enhetens avsökningsinställningar.
- Kontrollera mallvariabeln `{{interfaceWalkFailure}}` och monitorns loggar: enheten kanske begränsar IF-MIB-underträdet för dina autentiseringsuppgifter.
:::

:::details En enhet med bara ping är inte kopplad till sin switch
Kartan ritar kabeln för en enhet med bara ping från dess switchs vidarebefordringstabell, och för det måste tre saker stämma:

- Switchen samlar in slutpunkter: **Collect Connected Endpoints** påslaget i dess avsökningsinställningar, med autentiseringsuppgifter som låter walken lyckas. Enhetens översikt visar ett kort **Ansluten till** så snart en switch har lärt sig den.
- Enhetens MAC är känd: dess **MAC-adress** är angiven, eller så samlar en router på platsen in slutpunkter och enhetens värdnamn är den adress som routerns ARP-tabell binder. En enhet som är registrerad efter DNS-namn utan MAC kan inte matchas, så skriv in MAC:en.
- Samma plats: en adress matchas bara mot en enhet på samma plats som switchen som lärde sig den. En enhet utan plats matchas bara på adress när den switchen inte heller har någon plats; om switchen finns på en plats, lägg enheten på samma. En MAC matchar oavsett plats.

Enhetens panel på kartan visar vad av detta som saknas. På ett Meraki-nätverk ersätter Merakis klientlista de två första: kontrollera att switchen är en nätverksenhet här, på samma plats, och räkna med två timmar innan en ny enhet dyker upp.

Om enheten sitter bakom en ohanterad switch eller en hubb lär sig den hanterade switchen varje MAC bakom den på en port, och det är den port som kartan ritar: den fysiska sanningen så som den hanterade switchen ser den.
:::

:::details Bara några av de upptäckta enheterna importerades
En import från **Granska resultat** svarar på det i sitt sista steg: varje värd den inte importerade och varje enhet den importerade utan dess monitor står under orsaken, och ett nytt försök provar bara de misslyckade värdarna igen. För att se den senare klickar du på **Granska resultat** på skanningen och sedan på **Visa resultat**.

För en regel för automatisk import svarar körningsrapporten på det, i dialogrutan som öppnas när en körning är klar, inte i en logg. En körning som stannade vid sin batchgräns säger det och namnger vad som återstår: tryck på **Kör regel** igen så fortsätter den där den stannade. En körning som blev klar men gjorde anspråk på färre värdar än du väntade dig säger vart resten tog vägen: stoppad av en undantagsregel, redan registrerad på den adressen, eller inte matchad av regelns kriterier.

När enheterna finns där men inte monitorerna: enheter och monitorer är separat arbete, så en regel som fick sin monitormall efter att dess enheter hade importerats rapporterar inga importerade enheter och bara skapade monitorer. Det är regeln som gör precis det arbete som återstod, inte en misslyckad import; se [Importera automatiskt med regler för automatisk import](#importera-automatiskt-med-regler-för-automatisk-import).
:::

:::details En SNMP-tabell visar inga rader
- Enheten returnerade inget under de kolumn-OID:erna. Walka en av dem från sondens nätverk (`snmpwalk -v2c -c <community> <device> <column OID>`): en kolumn som enheten inte implementerar har inga rader.
- Den SNMP-vy som dina autentiseringsuppgifter använder kanske inte innefattar det underträdet; en begränsad v3-användare ser ofta bara systemgruppen och IF-MIB.
- Sophos tunnelstatus kräver SFOS v20 eller senare; Cambiums klientantal visar 0 före firmware 6.5.3.
- En Wi-Fi-tabell förblir tom tills SNMP slås på där tillverkaren ställer in det (se [Wi-Fi-tillverkare som stöds](#wi-fi-tillverkare-som-stöds)); Juniper Mist-accesspunkter och Aruba Centrals AOS 10-accesspunkter svarar inte på SNMP alls.
- En tabell som listas under **Waiting for the first walk** har inte walkats än; den visas efter enhetens nästa lyckade SNMP-avsökning.
:::

:::details Kortet Transceivrar visas inte
- Enheten rapporterar ingen optik, eller ingen som den exponerar via SNMP. Walka ENTITY-SENSOR-MIB från sondens nätverk (`snmpwalk -v2c -c <community> <device> 1.3.6.1.2.1.99.1.1.1.1`): inga rader betyder att agenten inte rapporterar sensorer på det sättet.
- **Walk Interfaces** är avslaget i enhetens avsökningsinställningar: transceivrar läses med gränssnittswalken och matchas mot de portar den hittar.
- Den SNMP-vy som dina autentiseringsuppgifter använder kanske inte innefattar ENTITY-MIB eller tillverkarens transceivertabell; en begränsad v3-användare ser ofta bara systemgruppen och IF-MIB.
- En Cambium cnMatrix-switch rapporterar sina transceivrar från firmware 4.5.
:::

:::details Traps kommer inte fram
- Publicera och tillåt UDP 162 hela vägen till sonden, eller porten i `PROBE_SNMP_TRAP_RECEIVER_PORT`.
- Kontrollera att enhetens värdnamn, eller någon av dess **Övriga adresser**, är den adress som den skickar traps från: det är så traps matchas mot enheter.
- Kontrollera sondens sida och loggar efter bindningsfel: porten används redan, eller behörighet saknas för en port under 1024.
:::

:::details SNMPv3-traps avvisas
- Öppna **Monitorer → Inställningar → Sonder** och välj sonden: dess kort **SNMP-traps** visar varje avvisad källa med orsak och vad som ska ändras.
- SNMPv3-användaren måste höra till en enhet som är tilldelad den sonden: dess egna autentiseringsuppgifter, dess autentiseringsprofil eller dess plats standard. En användare på en enhet som är tilldelad en annan sond räknas inte.
- En inform behöver dessutom sondens motor-ID, som visas på samma kort. En enhet som har fått ett felaktigt listas som att den skickar till ett annat motor-ID.
- På en global sond finns inget sådant kort: varje enhets sidor **Översikt** och **Loggar** listar de avvisningar som kom från den, även för en enhet som lagts till med sitt DNS-namn.
- Efter en ändring tar sonden de nya användarna i bruk inom en minut.
:::

:::details Testa SNMP från sondens nätverk
Innan du lägger till autentiseringsuppgifter på en enhet, testa dem med kommandoradsverktygen från sondens eget nätverk:

:::tabs
@tab SNMP v2c
```bash
snmpget -v2c -c public 192.168.1.1 1.3.6.1.2.1.1.1.0
```
@tab SNMPv3
```bash
snmpget -v3 -u username -l authPriv -a SHA -A authpassword -x AES -X privpassword 192.168.1.1 1.3.6.1.2.1.1.1.0
```
:::

Ett svar med enhetens beskrivning betyder att sonden kan walka den med de autentiseringsuppgifterna.

När enheten har lagts till kör dess sida **SNMP-walk** det testet åt dig från sonden, med de autentiseringsuppgifter som OneUptime sparar för den, och visar allt som enheten svarar på: se [Hitta OID:er med en SNMP-walk](#hitta-oider-med-en-snmp-walk).
:::

## Nästa steg

:::cards
- [Nätverksplatser](/docs/monitor/network-sites): Gruppera enheter i platser och sammanfatta deras hälsa uppåt i trädet.
- [Nätverkstrafik](/docs/monitor/network-traffic): Se vem som pratar med vem utifrån dina enheters flödesposter.
- [Nätverkshändelser](/docs/monitor/network-events): Se vad dina enheter rapporterar i sin syslog, och få larm om det.
- [Guider per nätverksleverantör](/docs/monitor/network-vendor-guides): Sophos, Extreme och Cambium, från början till slut.
- [Paketinspelning](/docs/probe/packet-capture): Spela in paket på en enhets sond för Wireshark.
:::
