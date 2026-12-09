# Cronjob-monitor

Een cronjob-monitor bewaakt een geplande taak. Jij vertelt OneUptime wanneer de taak moet draaien, en de taak meldt elke run aan de URL's van de monitor. OneUptime opent een incident wanneer een run wordt gemist, mislukt of te lang duurt, en lost het op wanneer de volgende run goed gaat.

Hij bouwt voort op de [Inkomende-verzoek-monitor](/docs/monitor/incoming-request-monitor): hij gebruikt dezelfde geheime sleutel en dezelfde `/heartbeat`-URL, en voegt een schema, runduur en detectie van fouten toe.

## Een cronjob-monitor maken

Ga naar **Monitoren** en klik op **Monitor maken**. Kies onder **Monitortype** voor **Cronjob**, vul een **Naam** in en stel dan het **Schema** in: een cron-expressie met vijf velden, zoals `0 2 * * *` voor elke dag om 02:00. De pagina van de monitor toont de URL's die je moet aanroepen.

Onder **Meer velden** kun je ook instellen:

- **Tijdzone**: De tijdzone waarin het schema wordt gelezen. Standaard UTC.
- **Respijttijd (minuten)**: Hoe lang na de geplande tijd een run zich nog mag melden voordat deze als gemist telt.
- **Maximale duur (minuten)**: Hoe lang een run mag duren, van de start-ping tot het einde. Laat leeg voor geen limiet.

## De ping-URL's

Je monitor heeft drie URL's, opgebouwd uit zijn geheime sleutel:

```text
https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/start
https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/success
https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/fail
```

Vervang `https://oneuptime.com` door de URL van je OneUptime-instantie als je zelf host. Stuur **GET**- of **POST**-aanvragen.

- **start** markeert het begin van een run. Hij is optioneel, maar zonder hem kan OneUptime niet zien hoe lang een run duurde.
- **success** markeert een run die goed afliep. Een gewone aanvraag naar `/heartbeat/YOUR_SECRET_KEY` betekent hetzelfde.
- **fail** markeert een run die slecht afliep.

Voeg `?exitCode=N` toe aan een van deze om de exitcode van de taak te melden. Een exitcode ongelijk aan nul telt als mislukking, welke URL ook is aangeroepen. Wat je als body meestuurt, wordt bewaard als het logboek van de run en verschijnt in de logboeken van de monitor.

Als een nieuwe run begint terwijl een andere nog loopt, wint de laatste start. Een succes-ping zonder start-ping telt als een run met onbekende duur.

## Een run melden

Omhul je taak zodat hij ervoor en erna meldt:

```bash
curl -fsS https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/start
/usr/local/bin/backup.sh
curl -fsS "https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/success?exitCode=$?"
```

Zo stuur je het einde van de uitvoer van de taak mee met het resultaat:

```bash
output=$(/usr/local/bin/backup.sh 2>&1); code=$?
echo "$output" | tail -c 10000 | curl -fsS --data-binary @- \
  "https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/success?exitCode=$code"
```

## Wat telt als mislukking

- **Gemiste run**: een geplande tijd is met meer dan de respijttijd verstreken en de taak heeft sindsdien niets laten horen. Tijden van vóór het aanmaken van de monitor tellen nooit. Zolang een run nog bezig is en er een maximale duur is ingesteld, telt geen run als gemist: een run die blijft hangen wordt in plaats daarvan als te lang gemeld.
- **Mislukte run**: de laatste run eindigde met een mislukt-ping of een exitcode ongelijk aan nul.
- **Te lange run**: de lopende run, of de laatste, overschreed de maximale duur.

De monitor controleert het schema elke minuut, dus een gemiste of te lange run wordt binnen ongeveer een minuut opgemerkt.

## Criteria

Een nieuwe cronjob-monitor begint met twee criteria. De monitor gaat naar **Offline** en er wordt een incident geopend zodra een van deze controles waar is: **Cronjob-run gemist**, **Cronjob-run mislukt**, **Cronjob-run te lang**. Hij gaat terug naar **Online** en het incident lost zichzelf op wanneer alle drie onwaar zijn.

Je kunt deze criteria bewerken zoals alle andere: verwijder bijvoorbeeld **Cronjob-run te lang** om trage runs te negeren, of voeg een **JavaScript-expressie**-filter toe op het logboek dat je taak verstuurt.

> [!NOTE]
> De geheime sleutel in de URL is de inlogsleutel. Wie hem kent, kan runs voor de monitor melden, dus behandel hem als een geheim. Om hem te vervangen gebruik je **Geheime sleutel voor inkomende aanvraag opnieuw instellen** op de pagina **Instellingen** van de monitor en pas je daarna de taak aan.
