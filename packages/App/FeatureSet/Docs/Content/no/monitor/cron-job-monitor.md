# Cron-jobb-monitor

En cron-jobb-monitor overvåker en planlagt jobb. Du forteller OneUptime når jobben skal kjøre, og jobben melder hver kjøring til monitorens URL-er. OneUptime oppretter en hendelse når en kjøring uteblir, feiler eller tar for lang tid, og løser den når neste kjøring går bra.

Den bygger på [Innkommende forespørsel-monitor](/docs/monitor/incoming-request-monitor): den bruker den samme hemmelige nøkkelen og den samme `/heartbeat`-URL-en, og legger til en tidsplan, kjøretider og oppdagelse av feil.

## Opprett en cron-jobb-monitor

Gå til **Monitorer** og klikk på **Opprett monitor**. Velg **Cron-jobb** under **Monitortype**, skriv inn et **Navn**, og angi deretter **Tidsplan**: et cron-uttrykk med fem felt, for eksempel `0 2 * * *` for hver dag kl. 02:00. Monitorens side viser URL-ene som skal kalles.

Under **Flere felt** kan du også angi:

- **Tidssone**: Tidssonen tidsplanen leses i. Standard er UTC.
- **Utsettelsesperiode (minutter)**: Hvor lenge etter det planlagte tidspunktet en kjøring fortsatt kan melde seg før den regnes som utebleven.
- **Maksimal varighet (minutter)**: Hvor lenge en kjøring kan ta, fra start-ping til slutt. La stå tomt for ingen grense.

## Ping-URL-ene

Monitoren din har tre URL-er, bygget opp av den hemmelige nøkkelen:

```text
https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/start
https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/success
https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/fail
```

Bytt ut `https://oneuptime.com` med URL-en til OneUptime-instansen din hvis du hoster selv. Send **GET**- eller **POST**-forespørsler.

- **start** markerer starten på en kjøring. Den er valgfri, men uten den kan ikke OneUptime se hvor lang tid en kjøring tok.
- **success** markerer en kjøring som endte bra. En vanlig forespørsel til `/heartbeat/YOUR_SECRET_KEY` betyr det samme.
- **fail** markerer en kjøring som endte dårlig.

Legg til `?exitCode=N` på en av dem for å rapportere jobbens exitkode. En exitkode som ikke er null, teller som en feil, uansett hvilken URL som ble kalt. Det du sender som body, lagres som kjøringens logg og vises i monitorens logger.

Hvis en ny kjøring starter mens en annen fortsatt pågår, vinner den siste starten. Et suksess-ping uten start-ping teller som en kjøring med ukjent varighet.

## Rapportere en kjøring

Pakk jobben inn slik at den rapporterer før og etter:

```bash
curl -fsS https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/start
/usr/local/bin/backup.sh
curl -fsS "https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/success?exitCode=$?"
```

Slik sender du slutten av jobbens utdata sammen med resultatet:

```bash
output=$(/usr/local/bin/backup.sh 2>&1); code=$?
echo "$output" | tail -c 10000 | curl -fsS --data-binary @- \
  "https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/success?exitCode=$code"
```

## Hva som teller som en feil

- **Utebleven kjøring**: et planlagt tidspunkt er passert med mer enn utsettelsesperioden, og jobben har ikke meldt seg siden. Tidspunkter før monitoren ble opprettet teller aldri. Mens en kjøring fortsatt pågår og en maksimal varighet er satt, teller ingen kjøring som utebleven: en kjøring som henger, meldes i stedet som for lang.
- **Mislykket kjøring**: den siste kjøringen endte med et feil-ping eller en exitkode som ikke er null.
- **For lang kjøring**: den pågående kjøringen, eller den siste, overskred maksimal varighet.

Monitoren sjekker tidsplanen hvert minutt, så en utebleven eller for lang kjøring oppdages i løpet av omtrent ett minutt.

## Kriterier

En ny cron-jobb-monitor starter med to kriterier. Monitoren går til **Offline**, og en hendelse opprettes, når en av disse kontrollene er sann: **Cron-jobb-kjøring uteble**, **Cron-jobb-kjøring mislyktes**, **Cron-jobb-kjøring for lang**. Den går tilbake til **Online**, og hendelsen løser seg selv, når alle tre er usanne.

Du kan redigere disse kriteriene som alle andre: fjern for eksempel **Cron-jobb-kjøring for lang** for å ignorere trege kjøringer, eller legg til et **JavaScript-uttrykk**-filter på loggen jobben din sender.

> [!NOTE]
> Den hemmelige nøkkelen i URL-en er legitimasjonen. Alle som kjenner den, kan rapportere kjøringer for monitoren, så behandle den som en hemmelighet. For å erstatte den bruker du **Tilbakestill hemmelig nøkkel for innkommende forespørsel** på monitorens side **Innstillinger**, og oppdaterer deretter jobben.
