# Guide de l'auto-hébergement

Suivez cette page de haut en bas pour passer d'un serveur vide à votre propre OneUptime, qui tourne en HTTPS, vous a envoyé un e-mail de test et peut vous alerter. Chaque étape se termine par la façon de savoir qu'elle a fonctionné, et renvoie aux pages plus longues pour le détail.

:::cards
- [Installer OneUptime](#installer-oneuptime): Docker Compose sur un serveur, ou le chart Helm sur Kubernetes.
- [Terminer la configuration du serveur](#terminer-la-configuration-du-serveur): L'e-mail, puis les SMS et les appels, chacun avec un test.
- [Vérifier votre installation](#vérifier-votre-installation): Une commande qui nomme ce qui ne va pas.
- [Démarrage rapide](/docs/introduction/quickstart): Votre premier moniteur, votre première politique d'astreinte et votre première page de statut.
:::

## Ce qu'il vous faut

- **Un serveur.** Pour Docker Compose, un serveur Linux avec 8 Go de mémoire, 4 cœurs et 20 Go de disque pour essayer OneUptime, ou 16 Go, 8 cœurs et 400 Go pour une équipe : voir [Dimensionnement et planification de la capacité](/docs/installation/sizing). Pour le chart Helm, un cluster Kubernetes.
- **Un nom de domaine** avec lequel on ouvrira OneUptime, comme `oneuptime.example.com`, avec un enregistrement DNS `A` qui pointe vers le serveur. Vous pouvez commencer avec l'adresse IP du serveur, mais un certificat de Let's Encrypt demande un nom de domaine.
- **Les ports 80 et 443** joignables depuis Internet, pour HTTPS.
- **Un moyen d'envoyer des e-mails** : un serveur de messagerie, comme celui de votre entreprise, Microsoft 365 ou Google Workspace, ou un compte chez Amazon SES, SendGrid, Mailgun, Postmark ou Resend.
- **Un compte Twilio**, pour être alerté par SMS et par appel téléphonique. L'e-mail et les notifications push n'en ont pas besoin.

**Cela a fonctionné quand** `dig +short oneuptime.example.com` affiche l'adresse IP du serveur.

## Installer OneUptime

:::tabs
@tab Docker Compose
Sur un nouveau serveur Ubuntu, Debian ou basé sur RHEL, une seule commande installe Docker, Git et Node.js là où ils manquent, clone OneUptime dans un dossier `oneuptime`, demande l'adresse qu'on utilisera et le démarre :

```bash
curl -fsSL https://oneuptime.com/install.sh | bash
```

Pour faire la même chose à la main, avec Docker, Git et Node.js installés :

```bash
git clone --depth 1 --single-branch --branch release https://github.com/OneUptime/oneuptime.git
cd oneuptime
cp config.example.env config.env
```

Ouvrez `config.env` et réglez `HOST`, son premier paramètre, sur votre nom de domaine ou votre adresse IP, sans `http://`. C'est le seul paramètre que vous devez changer : l'e-mail, les SMS et les appels se configurent dans l'Admin Dashboard, et tout ce qui se trouve sous `ADVANCED` fonctionne tel quel. Démarrez ensuite OneUptime :

```bash
npm start
```

**Cela a fonctionné quand** `npm start` se termine par **OneUptime is up!** et l'adresse à ouvrir. Le premier démarrage prend plusieurs minutes, pendant que Docker télécharge les images. Si `npm start` s'arrête avant, il dit quoi changer. [Docker Compose](/docs/installation/docker-compose) donne tous les détails.

Pour seulement essayer OneUptime, le [démarrage rapide autonome](/docs/installation/docker-compose#démarrage-rapide-autonome-sans-clonage-sans-nodejs) le démarre à partir d'un seul fichier, sans clonage ni Node.js, mais sans les scripts qui le mettent à jour, le sauvegardent et le vérifient.
@tab Kubernetes
Créez un `values.yaml` avec votre nom de domaine ou votre adresse IP, sans `http://` :

```yaml title="values.yaml"
host: oneuptime.example.com
```

Le chart garde ses données sur la classe de stockage par défaut de votre cluster. Si `kubectl get storageclass` n'en marque aucune `(default)`, ajoutez `global.storageClass` avec le nom de l'une d'elles. Installez ensuite le chart :

```bash
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install my-oneuptime oneuptime/oneuptime -f values.yaml
```

**Cela a fonctionné quand** `kubectl get pods` montre chaque pod `Running` et que l'adresse affichée par `helm install` ouvre OneUptime. Le [guide d'installation du chart](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/installation.md) donne tous les détails.
:::

## Activer HTTPS

Une fois que votre nom de domaine pointe vers le serveur, laissez OneUptime obtenir un certificat gratuit de Let's Encrypt. Il renouvelle lui-même le certificat.

:::tabs
@tab Docker Compose
Réglez ces valeurs dans `config.env`, puis relancez `npm start` :

```ini title="config.env"
HOST=oneuptime.example.com
PROVISION_SSL=true
HTTP_PROTOCOL=https
LETS_ENCRYPT_NOTIFICATION_EMAIL=ops@yourdomain.com
```

Vous avez déjà un reverse proxy, comme Caddy, Nginx ou un répartiteur de charge ? Gardez `PROVISION_SSL=false`, réglez `HTTP_PROTOCOL=https` et `TRUSTED_PROXY_HOPS=2`, et lisez [Utiliser votre propre reverse proxy](/docs/installation/docker-compose#utiliser-votre-propre-reverse-proxy).

Vous avez déjà un certificat, de votre propre autorité de certification, un certificat wildcard ou un certificat acheté ? Gardez `PROVISION_SSL=false`, et lisez [Utiliser votre propre certificat](/docs/installation/docker-compose#utiliser-votre-propre-certificat).
@tab Kubernetes
Réglez ces valeurs dans `values.yaml`, puis appliquez-les :

```yaml title="values.yaml"
host: oneuptime.example.com
httpProtocol: https
ssl:
  provision: true
```

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

Pour terminer TLS sur un contrôleur d'ingress à vous à la place, laissez `ssl.provision` désactivé, définissez `httpProtocol: https`, et définissez `ingress.enabled: true` avec la `ingress.className` de votre contrôleur. Le chart rend alors interne le Service de sa passerelle et définit `trustedProxyHops`, pour que OneUptime voie l'adresse propre de chaque visiteur.

Pour servir plutôt un certificat que vous avez déjà, laissez `ssl.provision` désactivé et nommez dans `ssl.certificate.existingSecret` un Secret `kubernetes.io/tls` qui le contient : voir [Use your own certificate](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#use-your-own-certificate).
:::

**Cela a fonctionné quand** `https://oneuptime.example.com` s'ouvre sans avertissement de certificat. Le premier certificat arrive en général en quelques minutes. Vous essayez OneUptime sur `localhost` ? Sautez cette étape : un certificat demande un nom de domaine. Dès lors, Santé OneUptime, dans l'Admin Dashboard, vérifie le certificat que les gens obtiennent à cette adresse, quel que soit celui qui le sert, et prévient les administrateurs principaux par e-mail quand les navigateurs le refusent ou qu'il est sur le point d'expirer. Un serveur qui ne peut pas ouvrir sa propre adresse, derrière un NAT en épingle (hairpin NAT) ou un DNS scindé (split DNS), indique qu'il n'a pas pu vérifier : un moniteur de certificat SSL sur l'adresse, dans n'importe quel projet, surveille alors le certificat depuis l'extérieur.

## Créer le compte administrateur

Ouvrez le lien d'inscription qui contient le jeton de configuration de votre serveur, et inscrivez-vous. Le premier compte d'un nouveau serveur en devient l'administrateur principal, qui peut ouvrir l'Admin Dashboard à `/admin`. Seul ce lien peut le créer : une inscription sans le jeton est refusée. Avec Docker Compose, `npm start` affiche le lien une fois OneUptime démarré, et `npm run status-check` l'affiche de nouveau. Avec le chart Helm, `helm install` affiche la commande qui le lit. Pour que OneUptime crée plutôt le compte à son démarrage, consultez [Docker Compose](/docs/installation/docker-compose) ou [Kubernetes et Helm](/docs/installation/kubernetes).

**Cela a fonctionné quand** `/admin` ouvre l'Admin Dashboard. Tant que l'e-mail, HTTPS ou le choix sur les inscriptions restent ouverts, il s'ouvre sur **Terminez la configuration de ce serveur**.

## Terminer la configuration du serveur

La page **Configuration du serveur** de l'Admin Dashboard, à `/admin/setup`, liste ce dont un nouveau serveur a besoin, le plus important d'abord. L'e-mail, HTTPS et qui peut s'inscrire sont obligatoires. L'authentification à deux facteurs pour chaque administrateur principal, les SMS et les appels, une sonde globale, les sauvegardes et les vérifications de mise à jour sont recommandés : chaque administrateur principal active l'authentification à deux facteurs dans son propre profil, dans le Dashboard, et d'ici là, la liste et la page Santé OneUptime nomment ceux qui ne l'ont pas encore fait. Ou exigez-la de chaque administrateur principal dans **Paramètres > Authentification** : la liste la marque alors comme faite, et chacun d'eux la configure à sa prochaine connexion. Chaque élément a un bouton qui ouvre l'endroit où il se règle, et `npm start` se termine en affichant l'adresse de cette page. Une fois par jour, et dans les cinq minutes qui suivent l'enregistrement de leurs paramètres, OneUptime demande aux fournisseurs d'e-mail, de SMS et d'appels, de WhatsApp et de Telegram s'ils acceptent toujours les identifiants de ce serveur, sans rien envoyer. Cette page, et celles des paramètres de WhatsApp et de Telegram, indiquent quand ils ont été vérifiés pour la dernière fois, et un canal dont le fournisseur les a refusés apparaît en échec, avec les mots du fournisseur, comme dans Santé OneUptime.

:::steps
### Configurer l'e-mail

Cliquez sur **Configurer l'e-mail**. Il ouvre **Paramètres > Notifications > E-mails**, où vous saisissez votre serveur de messagerie (la plupart utilisent le port `587`) ou votre fournisseur d'e-mail, et l'adresse d'où partent les e-mails. Enregistrez, puis cliquez sur **Envoyer un e-mail de test** et envoyez-en un à vous-même.

**Cela a fonctionné quand** l'e-mail arrive et que la liste marque l'e-mail comme fait. Si le test échoue, il montre ce que le serveur de messagerie a répondu : voir [SMTP](/docs/emails/smtp#dépannage).

### Choisir qui peut s'inscrire

Quiconque peut ouvrir votre adresse peut s'inscrire. Dès que votre serveur peut envoyer des e-mails, un nouveau compte ouvre le lien que OneUptime lui envoie avant de pouvoir se connecter, et une adresse qui a déjà un compte l'apprend par e-mail. Une fois que votre équipe a ses comptes, désactivez **Autoriser les inscriptions** sous **Paramètres > Authentification** : les personnes que vous invitez à un projet peuvent quand même le rejoindre. Pour empêcher les inscriptions depuis un domaine de messagerie, ajoutez-le au même endroit sous **Domaines de messagerie bloqués** : une personne que vous invitez à une adresse de l'un de ces domaines ne peut entrer que par l'authentification unique. Pour laisser les inscriptions ouvertes, cliquez sur **Laisser les inscriptions ouvertes**.

**Cela a fonctionné quand** la liste marque les inscriptions comme faites.

### Configurer les SMS et les appels, ou n'utiliser que l'e-mail et le push

Pour être alerté par SMS et par appel téléphonique, cliquez sur **Configurer les SMS et les appels** et ajoutez votre compte Twilio sous **Paramètres > Notifications > Appel et SMS** : [Intégration Twilio](/docs/self-hosted/twilio-integration) montre où trouver chaque valeur. Cliquez ensuite sur **Envoyer un SMS de test** et **Passer un appel de test**. Pour les envoyer plutôt par une passerelle à vous, voir [Passerelle SMS et appels](/docs/self-hosted/sms-and-call-gateway). Si l'e-mail et les notifications push suffisent, cliquez sur **N'utiliser que l'e-mail et les notifications push**.

**Cela a fonctionné quand** le SMS arrive et que votre téléphone sonne, ou que la liste montre votre choix.
:::

L'élément HTTPS est fait dès que [Activer HTTPS](#activer-https) fonctionne, et chaque élément recommandé dit quoi faire.

## Vérifier votre installation

:::tabs
@tab Docker Compose
Dans le dossier `oneuptime`, lancez le doctor :

```bash
npm run doctor
```

Il vérifie chaque conteneur, `config.env`, que `HOST` atteint ce serveur, le certificat et l'espace disque libre, et demande à OneUptime ce qu'il voit de lui-même, comme l'e-mail et les sondes. Chaque problème vient avec sa solution : voir [Vérifier votre installation](/docs/installation/docker-compose#vérifier-votre-installation).
@tab Kubernetes
Téléchargez le script de diagnostic du chart depuis votre OneUptime et lancez-le contre votre cluster, comme le montre [Vérifier votre installation](/docs/installation/kubernetes#vérifier-votre-installation). Il ne fait que lire, et se termine par un résumé de ce qu'il a trouvé, le plus grave d'abord.
:::

**Cela a fonctionné quand** le doctor se termine par **Everything looks right.** et sort avec `0`. Il sort avec `1` quand quelque chose est à corriger, et avec `2` quand il n'a pas pu faire ses vérifications. Sur Kubernetes, le script de diagnostic sort de la même façon : avec `0` quand son résumé n'a aucun constat `CRITICAL` et que chaque vérification a tourné, `1` quand quelque chose est à corriger, et `2` quand il n'a pas pu exécuter une vérification, que son résumé liste alors sous `COULD NOT CHECK`.

## Surveiller quelque chose et être alerté

Votre serveur peut maintenant envoyer des e-mails et alerter des personnes. Le [Démarrage rapide](/docs/introduction/quickstart) continue dans le produit : un moniteur pour votre site, une politique d'astreinte qui vous alerte quand il tombe, et une page de statut, en une quinzaine de minutes. Sa dernière partie déclare un incident de test, pour que vous voyiez l'alerte arriver.

## Dépannage

:::details npm start s'arrête et dit que HOST n'est pas encore une adresse
`HOST` dans `config.env` contient encore un espace réservé, comme `<your-address>`. Réglez-le sur votre nom de domaine ou votre adresse IP, sans `http://`, et relancez `npm start`.
:::

:::details L'e-mail de test échoue
Le message sous le bouton est ce que le serveur de messagerie a répondu. Vérifiez le nom d'hôte, le port, le nom d'utilisateur et le mot de passe, et que le serveur de messagerie vous laisse envoyer depuis l'adresse d'où partent les e-mails. Voir [SMTP](/docs/emails/smtp#dépannage).
:::

:::details Le navigateur avertit au sujet du certificat
Let's Encrypt a besoin des ports 80 et 443 joignables depuis Internet, et de votre nom de domaine pointant vers ce serveur. Attendez quelques minutes, puis lancez `npm run doctor` : il vérifie le certificat et dit ce qui ne va pas.
:::

## Prochaines étapes

:::cards
- [Démarrage rapide](/docs/introduction/quickstart): Un moniteur, une politique d'astreinte et une page de statut en quinze minutes.
- [Docker Compose](/docs/installation/docker-compose): Votre propre proxy, les sauvegardes, les mises à jour et la liste de contrôle pour la production.
- [Kubernetes et Helm](/docs/installation/kubernetes): Sauvegarder une installation Kubernetes et garder ses clés.
- [Mise à niveau](/docs/installation/upgrading): Passer à une nouvelle version, une version majeure à la fois.
- [Architecture](/docs/self-hosted/architecture): Comment les parties d'OneUptime s'assemblent.
:::
