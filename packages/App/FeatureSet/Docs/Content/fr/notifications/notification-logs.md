# Journaux de notification

Les journaux de notification listent chaque message que OneUptime a envoyé pour votre projet, un onglet par canal, et ce qu'il est devenu : s'il est parti, s'il est arrivé et, sinon, pourquoi. Ouvrez-les sous **Paramètres du projet → Notifications → Journaux de notification**, ou sous **Journaux de notification** sur un incident, une alerte, un événement de maintenance, une page de statut ou une politique d'astreinte, pour ce qui a été envoyé à son sujet. Dans le message d'une alerte d'astreinte, `[link]` remplace les liens qui la prennent en compte et l'escaladent : ils sont réservés à la personne à qui elle a été envoyée.

:::cards
- [Lire un statut](#lire-un-statut): Sa couleur indique où en est le message, et le pointer indique ce qu'il signifie.
- [SMS](#sms): Envoi en cours, puis Envoyé, puis Livrés, selon ce que l'opérateur signale.
- [Appels](#appels): Appel en cours, puis la façon dont l'appel s'est terminé.
- [WhatsApp et Telegram](#whatsapp-et-telegram): Ce que chaque application signale après avoir pris un message.
- [E-mail, push, webhooks et espaces de travail](#e-mail-push-webhooks-et-espaces-de-travail): Succès, ou Erreur et pourquoi, et si un e-mail a rebondi.
- [Quand un SMS reste Envoyé](#quand-un-sms-reste-envoyé): Les opérateurs qui ne répondent jamais, et les rapports qui n'arrivent jamais.
:::

## Lire un statut

Chaque statut est une pastille dont la couleur indique où en est le message :

| Couleur | Où en est le message |
| --- | --- |
| Gris | Transmis, ou retenu en vue d'un résumé, et rien n'est encore revenu, comme **Envoi en cours**. |
| Bleu | Le fournisseur l'a, et doit encore dire comment il s'est terminé, comme **Envoyé** pour un SMS ou **Appel en cours** pour un appel. |
| Vert | Il a atteint la personne, comme **Livrés**, ou c'est le dernier statut qu'il aura. |
| Jaune | Il a atteint le téléphone et personne n'a répondu, comme **Appel manqué**, il est parti avec un avertissement, ou il a été retenu puis n'a plus été nécessaire. |
| Rouge | Il n'a pas atteint la personne, comme **Non livré**, **Échec**, **Erreur** ou **Solde insuffisant**. |

Pointez un statut, touchez-le ou atteignez-le avec la touche Tab : il indique ce qu'il signifie et ce qui vient ensuite. **Voir le message de statut**, dans le menu de la ligne, montre ce que le fournisseur a répondu, comme l'identifiant du message ou la raison de son échec. Le filtre **Statut** de chaque onglet liste tous les statuts que l'onglet peut afficher, dans l'ordre où un message les traverse. Les onglets SMS, appels, WhatsApp, Telegram et webhooks peuvent aussi afficher une colonne **Tentatives** : combien de tentatives il a fallu pour transmettre le message. Une tentative qui n'a jamais atteint le fournisseur, parce que son nom n'a pas été résolu ou qu'il a refusé la connexion, est refaite une seconde ou deux plus tard. Une tentative qui a pu l'atteindre n'est jamais refaite : aucun message n'est donc envoyé deux fois.

La carte **Qui a été prévenu**, dans la vue d'ensemble d'un incident ou d'une alerte, le résultat d'un appel de test et vos **Journaux d'astreinte** affichent le statut de chaque message de la même façon, dans les mêmes couleurs : un appel qui sonne encore y apparaît aussi comme **Appel en cours**, jamais comme **Envoyé**, un SMS que son opérateur a livré apparaît comme **Livrés**, et un message WhatsApp qui a été ouvert apparaît comme **Lu**. Sous un message qui a échoué ou auquel personne n'a répondu, la carte « Qui a été prévenu » et le résultat d'un appel de test disent pourquoi dans votre langue : ce que signifie son code d'erreur et que faire, avec le code lié à la page de Twilio, ou comment l'appel s'est terminé.

## SMS

```mermaid title="Les statuts d'un SMS, de OneUptime au téléphone"
flowchart TB
    sending["Envoi en cours :<br/>en route<br/>vers l'opérateur"] --> sent["Envoyé :<br/>l'opérateur l'a"]
    sent --> delivered["Livrés :<br/>il a atteint<br/>le téléphone"]
    sent --> undelivered["Non livré :<br/>l'opérateur n'a pas<br/>pu le livrer"]
    sending --> failed["Échec :<br/>il n'a pas pu<br/>être envoyé"]
```

| Statut | Ce qu'il signifie |
| --- | --- |
| **Envoi en cours** | OneUptime a remis le SMS à Twilio, qui le transmet à l'opérateur. |
| **Envoyé** | L'opérateur a accepté le SMS. Il passe à **Livrés** ou **Non livré** dès que l'opérateur répond. |
| **Livrés** | L'opérateur a confirmé que le SMS a atteint le téléphone. C'est le dernier statut d'un SMS arrivé. |
| **Non livré** | L'opérateur n'a pas pu le livrer. **Code d'erreur** en donne la raison, et ce que signifie le code. |
| **Échec** | Twilio n'a pas pu l'envoyer. **Code d'erreur** en donne la raison. |
| **Erreur** | Il n'a pas été envoyé, par exemple parce que les SMS sont désactivés pour le projet, ou que Twilio a refusé le numéro. **Voir le message de statut** en donne la raison. |
| **Solde insuffisant** | Il n'a pas été envoyé : le solde du projet était insuffisant pour le payer. |
| **Succès** | Il a été envoyé avant que OneUptime ne suive la livraison, et Twilio l'a accepté. |
| **Retenu** | La personne avait atteint la [limite](/docs/on-call/policies#limiter-les-sms-et-les-appels-pendant-une-tempête-dalertes) du projet, il n'a donc pas été envoyé seul. Un seul résumé part à la place de tous ceux qui sont retenus : **Voir le message de statut** indique quand. |
| **Envoyé dans un résumé** | Il a été retenu, et un seul résumé a informé la personne de tous ceux qui l'étaient. **Voir le message de statut** indique quand. |
| **Non envoyé** | Il a été retenu, et aucun résumé n'a eu à en parler : plus personne n'en avait besoin, ou l'alerte elle-même est partie à la place. |

Un SMS que la passerelle SMS et appels du serveur a pris reste **Envoyé**, en vert : la passerelle ne signale pas la livraison, c'est donc son dernier statut.

Twilio signale chaque changement à OneUptime dès qu'il se produit, signé avec le jeton d'authentification du compte qui a envoyé le SMS, et OneUptime refuse tout rapport qui ne vient pas de Twilio. Pour cela, Twilio doit pouvoir joindre votre serveur : voir [Intégration Twilio](/docs/self-hosted/twilio-integration).

### Codes d'erreur

Chaque code sous **Code d'erreur** ouvre la page que Twilio lui consacre, qui liste ce qui peut le provoquer. Sous les codes avec lesquels un SMS échoue le plus souvent, le journal dit en une ligne ce qu'ils signifient, et la carte « Qui a été prévenu » et le résultat d'un appel de test disent aussi que faire :

| Code | Ce qu'il signifie | Que faire |
| --- | --- | --- |
| `20003` | Twilio n'a pas accepté les identifiants du compte. | Vérifiez le SID de compte et le jeton d'authentification du compte Twilio utilisé pour l'envoi. |
| `21211` | Le numéro n'est pas un numéro de téléphone valide. | Vérifiez le numéro, avec son indicatif pays, dans les méthodes de notification du destinataire. |
| `21408` | Le compte Twilio n'est pas autorisé à envoyer des SMS vers ce pays. | Activez les SMS vers ce pays dans les autorisations géographiques du compte Twilio. |
| `21606` | Le numéro de l'expéditeur ne peut pas envoyer de SMS pour ce compte Twilio. | Envoyez depuis un numéro du compte Twilio qui peut envoyer des SMS. |
| `21608` | Un compte d'essai Twilio ne peut envoyer qu'aux numéros vérifiés dans ce compte. | Vérifiez le numéro dans le compte Twilio ou mettez le compte à niveau. |
| `21610` | Le destinataire a répondu STOP : Twilio ne lui envoie donc plus de SMS depuis ce numéro. | Le destinataire peut répondre START au numéro de l'expéditeur pour recevoir de nouveau des SMS de ce numéro. |
| `21612` | Le numéro de l'expéditeur ne peut pas joindre ce numéro. | Envoyez depuis un numéro qui peut joindre celui-ci, par exemple un numéro du même pays. |
| `21614` | Le numéro n'est pas un numéro mobile, mais par exemple une ligne fixe. | Utilisez un numéro mobile pour les SMS ou joignez le destinataire par appel téléphonique. |
| `30001` | Trop de SMS ont été envoyés en même temps, et la file d'attente de Twilio a débordé. | Réessayez dans un instant ou envoyez moins de SMS à la fois. |
| `30002` | Le compte Twilio a été suspendu avant l'envoi du SMS. | Demandez à Twilio de rétablir le compte. |
| `30003` | Le téléphone est éteint ou injoignable. | Joignez le destinataire autrement ou réessayez une fois le téléphone rallumé. |
| `30004` | La réception du SMS est bloquée pour ce numéro. | Demandez au destinataire de débloquer le numéro de l'expéditeur ou joignez-le autrement. |
| `30005` | Le numéro est inconnu et n'existe peut-être plus. | Vérifiez le numéro dans les méthodes de notification du destinataire. |
| `30006` | Le numéro ne peut pas recevoir de SMS, par exemple parce que c'est une ligne fixe. | Utilisez un numéro mobile pour les SMS ou joignez le destinataire par appel téléphonique. |
| `30007` | Twilio ou l'opérateur a filtré le SMS comme spam. | Enregistrez le numéro de l'expéditeur auprès de Twilio pour le pays de destination, afin que les opérateurs lui fassent confiance. |
| `30008` | L'opérateur n'a pas pu livrer le SMS et n'a pas dit pourquoi. | Réessayez. Si l'échec persiste, contactez le support de Twilio. |
| `30032` | Le numéro gratuit de l'expéditeur n'est pas encore vérifié. | Vérifiez le numéro gratuit dans la console Twilio. |
| `30034` | Le numéro de l'expéditeur n'est pas enregistré pour A2P 10DLC, ce qu'exigent les opérateurs américains. | Enregistrez le numéro de l'expéditeur pour A2P 10DLC dans la console Twilio. |

Un code qui ne vient pas de Twilio, comme le statut HTTP qu'a renvoyé votre passerelle SMS et appels, est affiché tel quel.

## Appels

| Statut | Ce qu'il signifie |
| --- | --- |
| **Appel en cours** | Le fournisseur a passé l'appel. Le statut change dès que le fournisseur indique comment l'appel s'est terminé. |
| **Succès** | L'appel a été décroché, et **Voir le message de statut** indique sa durée. Un appel que la passerelle SMS et appels du serveur a pris est **Succès** dès que la passerelle l'accepte, sauf si la passerelle indique comment les appels se terminent. |
| **Appel manqué** | L'appel a sonné sans réponse : personne n'a décroché. |
| **Occupé** | La ligne était occupée, ou l'appel a été refusé. |
| **Messagerie vocale** | La messagerie vocale a répondu à un appel d'astreinte. **Voir le message de statut** indique si un message a été laissé. |
| **Erreur** | L'appel n'a pas pu être passé ou connecté. |
| **Solde insuffisant** | Il n'a pas été passé : le solde du projet était insuffisant pour le payer. |
| **Retenu** | La personne avait atteint la [limite](/docs/on-call/policies#limiter-les-sms-et-les-appels-pendant-une-tempête-dalertes) du projet, l'appel n'a donc pas été passé seul. Un seul résumé part à la place de tous ceux qui sont retenus : **Voir le message de statut** indique quand. |
| **Envoyé dans un résumé** | Il a été retenu, et un seul résumé a informé la personne de tous ceux qui l'étaient. **Voir le message de statut** indique quand. |
| **Non envoyé** | Il a été retenu, et aucun résumé n'a eu à en parler : plus personne n'en avait besoin, ou l'alerte elle-même est partie à la place. |

## WhatsApp et Telegram

Un message WhatsApp est **En file d'attente** pendant que OneUptime le transmet, **Envoyé** dès que WhatsApp l'accepte, **Livrés** dès qu'il atteint le téléphone, et **Lu** dès qu'il est ouvert, si la personne partage les confirmations de lecture. **Échec** est un message que WhatsApp n'a pas pu livrer, et **Avertissement** un message qu'il a envoyé avec un avertissement : **Voir le message de statut** indique ce que WhatsApp a signalé. **Erreur** et **Solde insuffisant** signifient qu'il n'a pas été envoyé, comme pour un SMS.

Telegram ne signale plus rien après avoir pris un message, donc le statut **Envoyé** d'un message Telegram est vert : Telegram l'a publié dans la conversation, et c'est son dernier statut.

## E-mail, push, webhooks et espaces de travail

Ces onglets indiquent **Succès** ou **Erreur**, et un e-mail peut en dire plus, comme ci-dessous. **Succès** signifie que le serveur de messagerie a accepté l'e-mail, que le service push a accepté la notification, que l'adresse du webhook a répondu qu'elle avait pris la requête, ou que l'espace de travail a fait ce qui était demandé ; une notification push passe à **Erreur** si le service push signale plus tard qu'elle n'a pas été livrée.

Là où le serveur lit les rebonds et les plaintes pour spam de son service de messagerie (voir [Lire les rebonds et les plaintes pour spam](/docs/emails/email-providers#lire-les-rebonds-et-les-plaintes-pour-spam)), un e-mail envoyé par les propres paramètres du serveur va au-delà de **Succès** : vers **Livrés** une fois que le serveur de messagerie du destinataire le prend, vers **Rebondi** si ce serveur l'a refusé définitivement, ou vers **Marqué comme spam** si le destinataire l'a signalé ainsi. Un e-mail que le service de messagerie n'a pas envoyé, ou qu'il a cessé d'essayer de livrer, passe à **Erreur**. Ailleurs, et pour un e-mail envoyé par le propre serveur de messagerie de votre projet, **Succès** est son dernier statut.

**Voir le message de statut** indique pourquoi un message est en **Erreur** ou **Rebondi**, comme **Motif** sur l'onglet **Espace de travail**.

## Quand un SMS reste Envoyé

**Envoyé** signifie que l'opérateur a le SMS et n'a pas encore répondu. La plupart des opérateurs répondent en quelques secondes ou minutes, mais certains ne le font jamais : Twilio garde alors lui aussi le SMS à `sent`, comme le montrent ses journaux de messages, et OneUptime ne peut pas savoir s'il est arrivé.

Un SMS qui reste **Envoi en cours** est une autre affaire : les rapports de Twilio n'atteignent pas OneUptime. Vérifiez que Twilio peut joindre votre serveur, et cherchez dans le journal du serveur les lignes qui commencent par `Twilio callback refused` : voir [Intégration Twilio](/docs/self-hosted/twilio-integration).

## Étapes suivantes

:::cards
- [Intégration Twilio](/docs/self-hosted/twilio-integration): Connecter Twilio, et laisser ses rapports de livraison atteindre OneUptime.
- [Passerelle SMS et appels](/docs/self-hosted/sms-and-call-gateway): Envoyer les SMS et les appels par une passerelle à vous.
- [Métriques de distribution des notifications](/docs/self-hosted/notification-delivery-metrics): Compter ce qui a été livré dans toute l'installation.
:::
