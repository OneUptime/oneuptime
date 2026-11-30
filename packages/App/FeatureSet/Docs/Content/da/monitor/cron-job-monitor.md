# Cron-job-monitor

En cron-job-monitor overvåger et planlagt job. Du fortæller OneUptime, hvornår jobbet skal køre, og jobbet melder hver kørsel til monitorens URL'er. OneUptime opretter en hændelse, når en kørsel udebliver, fejler eller tager for lang tid, og løser den, når næste kørsel går godt.

Den bygger på [Indgående anmodning-monitor](/docs/monitor/incoming-request-monitor): den bruger den samme hemmelige nøgle og den samme `/heartbeat`-URL og tilføjer en tidsplan, kørselstider og registrering af fejl.

## Opret en cron-job-monitor

Gå til **Monitorer** og klik på **Opret monitor**. Vælg **Cron-job** under **Monitortype**, indtast et **Navn**, og angiv derefter **Tidsplan**: et cron-udtryk med fem felter, f.eks. `0 2 * * *` for hver dag kl. 02:00. Monitorens side viser de URL'er, der skal kaldes.

Under **Flere felter** kan du også angive:

- **Tidszone**: Tidszonen, som tidsplanen læses i. Standard er UTC.
- **Udsættelsesperiode (minutter)**: Hvor længe efter det planlagte tidspunkt en kørsel stadig må melde sig, før den tæller som udeblevet.
- **Maksimal varighed (minutter)**: Hvor længe en kørsel må tage, fra start-ping til afslutning. Lad feltet stå tomt for ingen grænse.

## Ping-URL'erne

Din monitor har tre URL'er, opbygget af dens hemmelige nøgle:

```text
https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/start
https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/success
https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/fail
```

Erstat `https://oneuptime.com` med URL'en til din OneUptime-instans, hvis du selv hoster. Send **GET**- eller **POST**-anmodninger.

- **start** markerer begyndelsen på en kørsel. Den er valgfri, men uden den kan OneUptime ikke se, hvor lang tid en kørsel tog.
- **success** markerer en kørsel, der endte godt. En almindelig anmodning til `/heartbeat/YOUR_SECRET_KEY` betyder det samme.
- **fail** markerer en kørsel, der endte dårligt.

Tilføj `?exitCode=N` til en af dem for at rapportere jobbets exitkode. En exitkode forskellig fra nul tæller som en fejl, uanset hvilken URL der blev kaldt. Det, du sender som body, gemmes som kørslens log og vises i monitorens logge.

Hvis en ny kørsel starter, mens en anden stadig kører, vinder den seneste start. Et succes-ping uden start-ping tæller som en kørsel med ukendt varighed.

## Rapportér en kørsel

Pak dit job ind, så det rapporterer før og efter:

```bash
curl -fsS https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/start
/usr/local/bin/backup.sh
curl -fsS "https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/success?exitCode=$?"
```

Sådan sender du slutningen af jobbets output sammen med resultatet:

```bash
output=$(/usr/local/bin/backup.sh 2>&1); code=$?
echo "$output" | tail -c 10000 | curl -fsS --data-binary @- \
  "https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/success?exitCode=$code"
```

## Hvad der tæller som en fejl

- **Udeblevet kørsel**: et planlagt tidspunkt er passeret med mere end udsættelsesperioden, og jobbet har ikke meldt sig siden. Tidspunkter før monitoren blev oprettet tæller aldrig. Mens en kørsel stadig er i gang, og der er sat en maksimal varighed, tæller ingen kørsel som udeblevet: en kørsel, der hænger, meldes i stedet som for lang.
- **Mislykket kørsel**: den seneste kørsel endte med et fejl-ping eller en exitkode forskellig fra nul.
- **For lang kørsel**: den igangværende kørsel, eller den seneste, overskred den maksimale varighed.

Monitoren tjekker tidsplanen hvert minut, så en udeblevet eller for lang kørsel opdages inden for omkring et minut.

## Kriterier

En ny cron-job-monitor starter med to kriterier. Monitoren skifter til **Offline**, og der oprettes en hændelse, når en af disse kontroller er sand: **Cron-job-kørsel udeblev**, **Cron-job-kørsel mislykkedes**, **Cron-job-kørsel for lang**. Den skifter tilbage til **Online**, og hændelsen løser sig selv, når alle tre er falske.

Du kan redigere disse kriterier som alle andre: fjern for eksempel **Cron-job-kørsel for lang** for at ignorere langsomme kørsler, eller tilføj et **JavaScript-udtryk**-filter på den log, dit job sender.

> [!NOTE]
> Den hemmelige nøgle i URL'en er legitimationen. Alle, der kender den, kan rapportere kørsler for monitoren, så behandl den som en hemmelighed. Du erstatter den med **Nulstil hemmelig nøgle for indgående anmodning** på monitorens side **Indstillinger** og opdaterer derefter jobbet.
