# Skapa en monitor

En monitor kontrollerar något du driver, som en webbplats, ett API, en värd eller ett Kubernetes-kluster, och säger till när det slutar fungera. **Skapa monitor** frågar först vad som ska övervakas, sedan vad som ska kontrolleras och därefter hur ofta. Allt utom typen, namnet och vad som ska kontrolleras börjar med standardvärden som passar de flesta monitorer.

För en webbplats eller ett API leder en guidad installation dig i stället från adressen till ett testlarm: klicka på **Guidad installation** i den tomma listan **Monitorer** eller under **Så fungerar det**. **Skapa monitor** erbjuder den också, så snart du väljer **Webbplats** eller **API**. Se [Få veta när din webbplats eller ditt API går ner](/docs/guides/website-down).

> [!NOTE]
> För att skapa en monitor behöver du rollen Projektägare, Projektadministratör, Projektmedlem, Monitoradministratör eller Monitormedlem, eller en anpassad roll med behörigheten Create Monitor.

## Vad som ska övervakas

Det första steget frågar vad som ska övervakas, var det finns och vad monitorn ska heta.

:::steps
### Öppna Skapa monitor

Gå till **Monitorer** och klicka på **Skapa monitor**. Formuläret öppnas på sitt första steg, **Vad som ska övervakas**.

### Välj monitortyp

Den första frågan är **Monitortyp**: vad vill du övervaka?

- De sex typer som flest skapar kommer först: **Webbplats**, **API**, **Ping**, **Port**, **SSL-certifikat** och **Inkommande begäran**, för heartbeats från cron-jobb och webhooks.
- **Fler monitortyper** listar alla andra typer under sin kategori, som **Infrastruktur** (Kubernetes, Docker, värd) och **Telemetri** (loggar, mätvärden, spår). **Manuell**, en monitor vars status du själv sätter, och **Sondstatus**, som säger till när en sond tappar anslutningen, finns under **Annat**.
- Eller skriv i sökrutan. Den känner till orden du redan använder, som `k8s`, `postgres`, `heartbeat` eller `tls`, och **Enter** väljer den första träffen.

Den valda typen krymper till en rad. Klicka på **Ändra** för att välja en annan; tryck på **Escape** medan du väljer för att behålla den typ du hade.

### Ange var det finns

En typ vars kontroll gäller en adress frågar efter den direkt efter typen: **Webbplats-URL** för en webbplats eller ett SSL-certifikat, **API-URL** för ett API, värden eller IP-adressen att pinga, en värd och dess **Port**, eller en NTP-server. Rutan visar ett exempel. Under adressen till en webbplats eller ett API visar **Kringgå cacheminnen vid varje kontroll** hur du lägger in ett värde som ändras vid varje kontroll. Andra typer frågar i nästa steg var det ska letas, som domänen för en DNS-monitor eller anslutningen till en databas.

### Namnge monitorn

Fyll i **Namn**. Efter en adress fylls det i av sig självt, till exempel med `example.com`, tills du skriver ett eget. Det används i larm och i incidenternas rubriker. **Beskrivning** och **Etiketter** är valfria och väntar under **Fler fält**. I ett projekt som använder Nätverk finns även **Nätverksplats** där: den säger var monitorn är, och [platsens hälsa räknar med den](/docs/monitor/network-sites#monitorer-på-en-plats).

En **Manuell**-monitor behöver inget mer, så **Skapa monitor** finns på det här steget. För alla andra typer klickar du på **Nästa**.
:::

## Kriterier

Det andra steget frågar vad som ska kontrolleras och avgör vad som räknas som ett problem.

:::steps
### Ange vad som ska kontrolleras

Det här steget öppnas på resten av det som kontrollen läser. En monitor för en adress visar den under **Monitor-mål**, med det den mer behöver, som ett API:s förfrågningsmetod; andra typer frågar här efter en domän, en fråga, ett kluster eller ett loggfilter. Inställningar som de flesta monitorer aldrig ändrar, som tidsgränser och återförsök, är hopfällda under **Fler fält**.

För en monitor som sonder kontrollerar kör **Testa monitor** kontrollen en gång innan du sparar, på en sond som kontrollerar monitorn: klicka på **Kör test**, eller välj först en annan sond under **Välj sond**. **Resultat av övervakningstest** säger vilket kriterium svaret uppfyller och vad som skulle följa (statusen, incidenten eller larmet och vem som får besked), och visar sedan vad sonden hittade.

### Gå igenom kriterierna

Nedanför avgör **Kriterier** när monitorn byter status, deklarerar en incident eller skapar ett larm. En ny monitor börjar med kriterier som passar de flesta monitorer, vart och ett hopfällt till en rad som säger vad det kontrollerar och vad det gör. En ny webbplatsmonitor markeras till exempel som offline och deklarerar en incident när webbplatsen inte svarar eller svarar med en felstatuskod.

Klicka på ett kriterium för att öppna och ändra det. **Lägg till kriterier** lägger till ett, öppet och redo att fyllas i. För att ändra ordningen drar du ett kriterium i handtaget till vänster om det.

En logg-, spårnings-, undantags- eller metrikmonitor frågar i stället vad den ska berätta om, och ställer in en enda regel med vanliga ord: vad som ska bevakas, **När det ska larmas** och **Vad som händer**, med ett diagram över vad regeln skulle ha fångat. Se [Loggövervakning](/docs/monitor/logs-monitor#skapa-en-loggmonitor).

### Gå till nästa steg

Klicka på **Nästa**. Inget på det här steget markeras som saknat förrän du klickar på **Nästa**.
:::

### Så utvärderas kriterier

Resultatet av varje kontroll går igenom kriterierna uppifrån och ned, och det första som matchar avgör vad som händer. Det kriteriet kan ändra monitorns status, deklarera en incident, skapa ett larm eller valfri kombination av de tre. Ett som inte ändrar någon status avgör ingen: det första kriteriet under det som matchar och ändrar statusen sätter den. När inget matchar visar monitorn sin **Standardstatus för övervakning**, som ställs in under **Fler fält** under kriterierna (**Fungerar**, om du inte väljer en annan).

```mermaid title="Från en kontroll till en status, en incident eller ett larm"
flowchart TB
    check["Resultatet av en kontroll"] --> criteria{"Första kriterium<br/>som matchar"}
    criteria -->|"Inget matchar"| fallback["Standardstatus för övervakning"]
    criteria -->|"Ett matchar"| actions
    subgraph actions["Vad det kriteriet gör"]
        direction LR
        status["Ändra statusen"]
        incident["Deklarera<br/>en incident"]
        alert["Skapa<br/>ett larm"]
    end
```

Incidenter och larm som är inställda på att lösas automatiskt, som standardkriteriernas, löser sig själva så snart deras kriterium slutar matcha. En monitor som kontrolleras av mer än en sond ändras bara när sonderna är överens: som standard måste varje sond som är påslagen och ansluten komma fram till samma resultat. För att kräva färre ställer du in **Sondöverensstämmelse** på monitorns sida **Konfiguration → Sonder och intervall**. Allt ett kriterium kan innehålla, och de statusar en monitor kan visa, finns i [Kriterier och statusar](/docs/monitor/criteria-and-statuses).

## Sonder och intervall

Monitorer som sonder kontrollerar avslutas med det här steget: Webbplats, API, Ping, IP, Port, SSL-certifikat, DNS, DNSSEC, NTP, Domän, SQL-fråga, Databashälsa, Syntetisk monitor, Anpassad JavaScript-kod och Extern statussida. **Sonder** är maskinerna som kör kontrollerna, och projektets standardsonder är förvalda. **Övervakningsintervall** börjar på **Var 5:e minut**.

:::steps
### Välj sonderna

Behåll de valda **Sonder** eller välj andra. En monitor utan sonder kontrolleras aldrig. För att kontrollera något i ett privat nätverk kör du en [anpassad sond](/docs/probe/custom-probe) i det nätverket och väljer den här.

### Välj hur ofta kontrollen körs

Välj ett **Övervakningsintervall**, från **Varje minut** till **Varje vecka**. Monitorer av typen Syntetisk monitor, Anpassad JavaScript-kod och SSL-certifikat erbjuds intervall på 5 minuter eller längre. En sond ger varje kontroll 90 % av intervallet: ett misslyckat försök görs om bara när det finns tid kvar för ett lika långt, och ett försök i en kontroll av typen Webbplats, API, Ping, IP, Port eller SSL-certifikat får bara den tid som är kvar när dess timeout är längre. En sond kontrollerar aldrig en monitor två gånger samtidigt: när en kontroll pågår längre än intervallet börjar nästa så snart den är klar. Varje monitor kontrolleras i sin egen minut av sitt intervall, så att en sond inte har alla att kontrollera på en gång: se [När sonder kontrollerar](/docs/monitor/criteria-and-statuses#när-sonder-kontrollerar).

### Skapa monitorn

Klicka på **Skapa monitor**. Den nya monitorns sida öppnas. Slack och Microsoft Teams får veta om monitorn när dess ägare och etiketter är på plats, så att en aviseringsregel som frågar vem som äger en monitor, eller vilka etiketter den har, publicerar dess skapandemeddelande, och dess första status kommer efter det meddelandet. För att ändra dess sonder eller intervall senare öppnar du **Konfiguration → Sonder och intervall** på den sidan.
:::

Alla andra typer utom Manual skapas från steget **Kriterier**.

## Börja från en mall eller en länk

En monitormall, och de länkar som skapar en monitor på andra ställen i OneUptime (på ett mätvärdesdiagram, en nätverksenhet eller en detekteringsregel), öppnar **Skapa monitor** med typen vald och resten ifylld. Klicka på **Ändra** för att välja en annan typ. En malls formulär använder samma typväljare: se [Monitormallar](/docs/monitor/monitor-templates).

För att skapa en monitor till, lik en du har, klickar du på **Duplicera** i menyn på dess rad under **Monitorer**, eller på **Duplicera Monitor** på dess sida **Inställningar**. Kopian har originalets inställningar, beroenden och sonder, var och en på eller av som där. Den börjar med övervakningen avstängd, så att den inte larmar två gånger om samma problem. Ägare och kopplingen till en mall stannar hos originalet, och det gör även åtkomsten till [övervakningshemligheter](/docs/monitor/monitor-secrets): välj också kopian på varje hemlighet som dess kontroller använder.

Varje monitortyp har en egen sida med sina inställningar, sina standardkriterier och exempel. Bra ställen att fortsätta till:

:::cards
- [Webbplatsövervakning](/docs/monitor/website-monitor): Kontrollera att en sida laddas och vad den svarar.
- [API-övervakning](/docs/monitor/api-monitor): Anropa en slutpunkt med en metod, huvuden och en kropp.
- [Kriterier och statusar](/docs/monitor/criteria-and-statuses): Vad som sätter varje monitors status.
- [Monitormallar](/docs/monitor/monitor-templates): Skapa många monitorer från en konfiguration och håll dem lika.
- [Monitorgrupper](/docs/monitor/monitor-groups): Samla flera monitorer i en status.
- [Incidenter](/docs/incidents/index): Vad som händer efter att en monitor har deklarerat en incident.
:::
