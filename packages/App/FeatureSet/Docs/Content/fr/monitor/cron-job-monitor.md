# Surveillance des tâches cron

Un moniteur de tâche cron surveille une tâche planifiée. Vous indiquez à OneUptime quand la tâche doit s'exécuter, et la tâche signale chaque exécution aux URL du moniteur. OneUptime déclare un incident lorsqu'une exécution est manquée, échoue ou dure trop longtemps, et le résout lorsque l'exécution suivante se passe bien.

Il s'appuie sur le [Surveillance des requêtes entrantes](/docs/monitor/incoming-request-monitor) : il utilise la même clé secrète et la même URL `/heartbeat`, et ajoute un calendrier, des durées d'exécution et la détection des échecs.

## Créer un moniteur de tâche cron

Allez dans **Moniteurs** et cliquez sur **Créer un moniteur**. Sous **Type de moniteur**, choisissez **Tâche cron**, saisissez un **Nom**, puis définissez la **Planification** : une expression cron à cinq champs, comme `0 2 * * *` pour tous les jours à 02:00. La page du moniteur affiche les URL à appeler.

Sous **Plus de champs**, vous pouvez aussi définir :

- **Fuseau horaire**: Le fuseau horaire dans lequel le calendrier est lu. UTC par défaut.
- **Délai de grâce (minutes)**: Délai pendant lequel une exécution peut encore se signaler après l'heure prévue avant d'être considérée comme manquée.
- **Durée maximale (minutes)**: Durée maximale d'une exécution, du ping de démarrage à la fin. Laissez vide pour ne pas limiter.

## Les URL de ping

Votre moniteur a trois URL, construites à partir de sa clé secrète :

```text
https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/start
https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/success
https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/fail
```

Remplacez `https://oneuptime.com` par l'URL de votre instance OneUptime si vous l'hébergez vous-même. Envoyez des requêtes **GET** ou **POST**.

- **start** marque le début d'une exécution. Il est facultatif, mais sans lui OneUptime ne peut pas savoir combien de temps une exécution a duré.
- **success** marque une exécution qui s'est bien terminée. Une simple requête vers `/heartbeat/YOUR_SECRET_KEY` a le même sens.
- **fail** marque une exécution qui s'est mal terminée.

Ajoutez `?exitCode=N` à l'une d'elles pour signaler le code de sortie de la tâche. Un code de sortie non nul compte comme un échec, quelle que soit l'URL appelée. Ce que vous envoyez dans le corps est conservé comme journal de l'exécution et apparaît dans les journaux du moniteur.

Si une nouvelle exécution démarre alors qu'une autre est encore en cours, le dernier démarrage l'emporte. Un ping de succès sans ping de démarrage compte comme une exécution de durée inconnue.

## Signaler une exécution

Encadrez votre tâche pour qu'elle signale avant et après :

```bash
curl -fsS https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/start
/usr/local/bin/backup.sh
curl -fsS "https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/success?exitCode=$?"
```

Pour envoyer la fin de la sortie de la tâche avec le résultat :

```bash
output=$(/usr/local/bin/backup.sh 2>&1); code=$?
echo "$output" | tail -c 10000 | curl -fsS --data-binary @- \
  "https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/success?exitCode=$code"
```

## Ce qui compte comme un échec

- **Exécution manquée** : une heure planifiée est dépassée de plus que le délai de grâce et la tâche n'a rien signalé depuis. Les heures antérieures à la création du moniteur ne comptent jamais. Tant qu'une exécution est en cours et qu'une durée maximale est définie, aucune exécution ne compte comme manquée : une exécution bloquée est signalée comme trop longue.
- **Exécution échouée** : la dernière exécution s'est terminée par un ping d'échec ou un code de sortie non nul.
- **Exécution trop longue** : l'exécution en cours, ou la dernière, a dépassé la durée maximale.

Le moniteur vérifie le calendrier chaque minute, si bien qu'une exécution manquée ou trop longue est repérée en une minute environ.

## Critères

Un nouveau moniteur de tâche cron démarre avec deux critères. Le moniteur passe **Hors ligne** et un incident s'ouvre lorsque l'une de ces vérifications est vraie : **Exécution de la tâche cron manquée**, **Exécution de la tâche cron échouée**, **Exécution de la tâche cron trop longue**. Il repasse **En ligne** et l'incident se résout de lui-même lorsque les trois sont fausses.

Vous pouvez modifier ces critères comme les autres : par exemple, supprimez **Exécution de la tâche cron trop longue** pour ignorer les exécutions lentes, ou ajoutez un filtre **Expression JavaScript** sur le journal envoyé par votre tâche.

> [!NOTE]
> La clé secrète de l'URL est l'identifiant. Toute personne qui la connaît peut signaler des exécutions pour le moniteur, traitez-la donc comme un secret. Pour la remplacer, utilisez **Réinitialiser la clé secrète des requêtes entrantes** sur la page **Paramètres** du moniteur, puis mettez à jour la tâche.
