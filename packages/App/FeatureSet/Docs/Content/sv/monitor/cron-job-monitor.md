# Övervakning av cron-jobb

En cron-jobb-monitor övervakar ett schemalagt jobb. Du talar om för OneUptime när jobbet ska köras, och jobbet rapporterar varje körning till monitorns URL:er. OneUptime skapar en incident när en körning uteblir, misslyckas eller tar för lång tid, och löser den när nästa körning går bra.

Den bygger på [Övervakning av inkommande förfrågningar](/docs/monitor/incoming-request-monitor): den använder samma hemliga nyckel och samma `/heartbeat`-URL och lägger till ett schema, körtider och upptäckt av fel.

## Skapa en cron-jobb-monitor

Gå till **Monitorer** och klicka på **Skapa monitor**. Välj **Cron-jobb** under **Monitortyp**, ange ett **Namn** och ange sedan **Schema**: ett cron-uttryck med fem fält, till exempel `0 2 * * *` för varje dag kl. 02:00. Monitorns sida visar de URL:er som ska anropas.

Under **Fler fält** kan du också ange:

- **Tidszon**: Tidszonen som schemat läses i. Standard är UTC.
- **Respitperiod (minuter)**: Hur länge efter den schemalagda tiden en körning fortfarande får rapportera sig innan den räknas som utebliven.
- **Maximal varaktighet (minuter)**: Hur länge en körning får ta, från start-ping till slut. Lämna tomt för ingen gräns.

## Ping-URL:erna

Din monitor har tre URL:er, uppbyggda av dess hemliga nyckel:

```text
https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/start
https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/success
https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/fail
```

Ersätt `https://oneuptime.com` med URL:en till din OneUptime-instans om du driver den själv. Skicka **GET**- eller **POST**-förfrågningar.

- **start** markerar början på en körning. Den är valfri, men utan den kan OneUptime inte se hur lång tid en körning tog.
- **success** markerar en körning som slutade bra. En vanlig förfrågan till `/heartbeat/YOUR_SECRET_KEY` betyder detsamma.
- **fail** markerar en körning som slutade dåligt.

Lägg till `?exitCode=N` på någon av dem för att rapportera jobbets exitkod. En exitkod som inte är noll räknas som ett misslyckande, oavsett vilken URL som anropades. Det du skickar som body sparas som körningens logg och visas i monitorns loggar.

Om en ny körning startar medan en annan fortfarande pågår gäller den senaste starten. En framgångs-ping utan start-ping räknas som en körning med okänd varaktighet.

## Rapportera en körning

Omslut ditt jobb så att det rapporterar före och efter:

```bash
curl -fsS https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/start
/usr/local/bin/backup.sh
curl -fsS "https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/success?exitCode=$?"
```

Så skickar du slutet av jobbets utdata tillsammans med resultatet:

```bash
output=$(/usr/local/bin/backup.sh 2>&1); code=$?
echo "$output" | tail -c 10000 | curl -fsS --data-binary @- \
  "https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/success?exitCode=$code"
```

## Vad som räknas som ett misslyckande

- **Utebliven körning**: en schemalagd tid har passerat med mer än respitperioden och jobbet har inte hörts av sedan dess. Tider före monitorns skapande räknas aldrig. Medan en körning fortfarande pågår och en maximal varaktighet är satt räknas ingen körning som utebliven: en körning som hänger rapporteras i stället som för lång.
- **Misslyckad körning**: den senaste körningen slutade med en fel-ping eller en exitkod som inte är noll.
- **För lång körning**: den pågående körningen, eller den senaste, översteg maxvaraktigheten.

Monitorn kontrollerar schemat varje minut, så en utebliven eller för lång körning märks inom ungefär en minut.

## Kriterier

En ny cron-jobb-monitor startar med två kriterier. Monitorn går till **Offline** och en incident skapas när någon av dessa kontroller är sann: **Cron-jobbkörning uteblev**, **Cron-jobbkörning misslyckades**, **Cron-jobbkörning för lång**. Den går tillbaka till **Online** och incidenten löser sig själv när alla tre är falska.

Du kan redigera dessa kriterier som alla andra: ta till exempel bort **Cron-jobbkörning för lång** för att ignorera långsamma körningar, eller lägg till ett **JavaScript-uttryck**-filter på loggen som ditt jobb skickar.

> [!NOTE]
> Den hemliga nyckeln i URL:en är inloggningsuppgiften. Alla som känner till den kan rapportera körningar för monitorn, så behandla den som en hemlighet. För att ersätta den använder du **Återställ hemlig nyckel för inkommande begäran** på monitorns sida **Inställningar** och uppdaterar sedan jobbet.
