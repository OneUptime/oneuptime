# Update- und Sicherheitsprüfungen

Einmal am Tag fragt ein selbst gehostetes OneUptime bei GitHub nach, ob ein neueres Release erschienen ist und ob ein von OneUptime veröffentlichter Sicherheitshinweis die Version betrifft, die Sie betreiben. Betrifft ein solcher Hinweis Ihre Version, werden Ihre Master-Admins gebeten, ein Upgrade durchzuführen. Diese Seite beschreibt, was die Prüfung sendet, was Sie sehen und wie Sie sie abschalten.

:::cards
- [Was die Prüfung sendet](#was-die-prüfung-sendet): Three public questions, and nothing about your installation.
- [Was Sie sehen](#was-sie-sehen): Die Fußzeile, das Admin Dashboard und eine E-Mail pro Sicherheitshinweis.
- [Die Prüfung abschalten](#die-prüfung-abschalten): Für ein Netzwerk ohne Internetzugang oder um einen Spiegel zu nutzen.
:::

## Was die Prüfung sendet

The worker sends these requests to GitHub's API (`api.github.com`), without a token:

| Anfrage | Was sie erfragt |
| --- | --- |
| `GET /repos/OneUptime/oneuptime/releases/latest` | Welches OneUptime-Release das neueste ist |
| `GET /repos/OneUptime/oneuptime/releases` | Only while a newer release is out, and once for each latest release: the releases newer than the one you run, and the breaking changes each one's release notes list |
| `GET /repos/OneUptime/oneuptime/security-advisories?state=published` | Welche Sicherheitshinweise OneUptime veröffentlicht hat, welche Versionen jeder davon betrifft und welches Release ihn behebt |

Darin steht nichts über Ihre Installation: weder die Version, die Sie betreiben, noch ihre Adresse, noch irgendetwas über Ihre Benutzer, Projekte oder Monitoring-Daten. GitHub sieht, wie bei jeder Anfrage, die öffentliche IP-Adresse Ihres Servers und einen `User-Agent`, der OneUptime nennt. Ob ein Sicherheitshinweis Ihre Version betrifft, wird auf Ihrem Server ermittelt, und kein Browser ruft GitHub auf.

GitHub lists the releases newest first, 100 to a page, and the check reads the list until it reaches the version you run, at most 1,000 releases. Which releases lie between yours and the latest, and what their release notes list, is worked out on your server too.

On the stable channel, `APP_TAG=stable` with Docker Compose or `updateCheck.channel: stable` with Kubernetes, the check reads the list of releases for the latest release instead, every time: the newest release whose notes say it is a stable release. See [Upgrading](/docs/installation/upgrading) for the channels.

Die Prüfung läuft beim Start des Workers und danach einmal am Tag. Sie fragt GitHub höchstens alle 12 Stunden erneut und nach einer fehlgeschlagenen Anfrage höchstens einmal pro Stunde.

## Was Sie sehen

Informiert werden nur Master-Admins. Das sind diejenigen, die ein Upgrade durchführen können, und allen anderen mitzuteilen, dass auf dem Server eine Version mit einer bekannten Sicherheitslücke läuft, würde auf einen ungepatchten Server hinweisen.

- Ein neueres Release fügt der Fußzeile des Dashboards und des Admin Dashboards **Update verfügbar** hinzu. Ein Klick darauf öffnet die Upgrade-Anleitung.
  - When the releases between the version you run and the newer one list breaking changes, the pill's tooltip says how many, and the edition label lists each one, newest release first, as its release notes title it. Minor releases carry breaking changes too, and each title says what to do.
  - OneUptime Health in the Admin Dashboard names the newer release and those breaking changes. It warns while there are any, while an advisory affects your version, while it cannot tell what lies in between, or once a newer release has been out for more than 30 days. Otherwise it notes the release, without a warning.
  - On the stable channel, the newer release is the newest stable release. The pill's tooltip says the installation follows the stable channel, and the edition label says so too, with or without a newer release.
- Ein veröffentlichter Sicherheitshinweis, der die Version betrifft, die Sie betreiben, fügt dort stattdessen **Sicherheitsupdate** in Rot hinzu.
- Die erste Seite des Admin Dashboards listet dann jeden Sicherheitshinweis auf: seinen Schweregrad, die betroffenen Versionen, das Release, das ihn behebt, und einen Link zum Hinweis auf GitHub. Sie zeigt außerdem, wann die Prüfung die Sicherheitshinweise zuletzt gelesen hat und, falls die letzte Prüfung fehlgeschlagen ist, warum.
- Ihre Master-Admins und die Admin-Benachrichtigungs-E-Mail (**Einstellungen** > **E-Mails** im Admin Dashboard) erhalten zu jedem Sicherheitshinweis, der Ihre Version betrifft, eine E-Mail und nie eine zweite.

All das verschwindet, sobald Sie eine Version betreiben, die kein Sicherheitshinweis betrifft. Wie Sie aktualisieren, steht unter [Aktualisierung](/docs/installation/upgrading).

## Die Prüfung abschalten

In einem Netzwerk ohne Internetzugang oder wenn Ihr Server GitHub nicht kontaktieren soll, schalten Sie die Prüfung ab. Dann wird nichts angezeigt und keine E-Mail gesendet.

:::tabs
@tab Kubernetes
```yaml
updateCheck:
  disabled: true
```
@tab Docker Compose
```bash
DISABLE_UPDATE_CHECK=true
```
Tragen Sie das in `config.env` ein und führen Sie dann `npm start` aus.
:::

Um stattdessen gegen einen Spiegel in Ihrem Netzwerk zu prüfen, richten Sie die Prüfung auf ihn. Der Spiegel muss in den Formaten von GitHub antworten.

| Helm-Wert | Docker-Compose-Einstellung | Standard |
| --- | --- | --- |
| `updateCheck.url` | `LATEST_RELEASE_CHECK_URL` | `https://api.github.com/repos/OneUptime/oneuptime/releases/latest` |
| `updateCheck.securityAdvisoriesUrl` | `SECURITY_ADVISORIES_CHECK_URL` | `https://api.github.com/repos/OneUptime/oneuptime/security-advisories` |

The check reads the list of releases at the latest release's address without its `/latest`. A mirror whose address does not end in `/releases/latest` has no list to read: nothing then names the breaking changes in between, and OneUptime Health warns of each newer release, as it cannot tell which ones are routine.

On the stable channel, the check finds the newest stable release in that list: a mirror with no list has no stable release to offer, and the Admin Dashboard says the answer is not GitHub's.

## Wenn GitHub nicht erreichbar ist

In einem Netzwerk ohne Internetzugang ist eine fehlgeschlagene Anfrage zu erwarten und kein Fehler. Der Worker protokolliert sie auf Debug-Ebene, behält, was er zuletzt gelesen hat, und versucht es später erneut. Das Admin Dashboard zeigt, wann die Sicherheitshinweise zuletzt gelesen wurden und warum die letzte Prüfung fehlgeschlagen ist: die Ratenbegrenzung von GitHub, keine Route zu GitHub, eine Zeitüberschreitung oder eine Antwort, die nicht von GitHub stammt.

## Nächste Schritte

:::cards
- [Aktualisierung](/docs/installation/upgrading): Auf ein neueres Release aktualisieren, immer nur um eine Hauptversion.
- [Architektur](/docs/self-hosted/architecture): Jede Verbindung, die ein selbst gehostetes OneUptime aufbaut.
- [Hinter einem VPN oder einer Firewall](/docs/self-hosted/behind-a-firewall): Was Ihren Server von außen erreicht.
:::
