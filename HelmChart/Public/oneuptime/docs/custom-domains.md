# Custom Domains for Status Pages

Serve a status page from your own domain (e.g. `status.yourcompany.com`).

## Enable Let's Encrypt

With `ssl.provision: true`, custom domains get free Let's Encrypt certificates
already: OneUptime makes its Let's Encrypt account key and keeps it in
PostgreSQL, so there is no key to make. When a proxy or load balancer of your
own ends TLS for `host` (`ssl.provision: false`), turn them on with
`letsEncrypt.enabled: true`. Custom domains must then reach OneUptime's
gateway itself on ports 80 and 443.

| Parameter                | Description                                                        | Default | Change |
|--------------------------|--------------------------------------------------------------------|---------|:------:|
| `letsEncrypt.enabled`    | Free certificates for custom domains with `ssl.provision: false`.  | `false` |    |
| `letsEncrypt.accountKey` | Optional: a key of your own instead of the one OneUptime makes. A private key generated via `openssl`, then base64-encoded. | `` |    |
| `letsEncrypt.email`      | Email address registered with Let's Encrypt for notifications.     | `` | 🚨 |
| `letsEncrypt.customDomainCertificateEmails` | Email a project's owners when a certificate of one of its custom domains, free or uploaded, is about to stop working for a cause only they can fix. `false` sends no such email; the project's Setup Health says it anyway. | `true` |    |

With none of `ssl.provision`, `letsEncrypt.enabled` and `letsEncrypt.accountKey`,
OneUptime orders no certificates for custom domains: a domain is live as soon
as its record is verified, served with your own proxy's HTTPS or a certificate
uploaded for it.

> OneUptime must be hosted on a server that is publicly accessible for
> certificate provisioning and custom domains to work.

## Add a custom domain

### Step 1 — Add a CNAME record

Point your subdomain at your OneUptime host in your DNS provider:

```
DNS Record Type: CNAME
Host: status.yourcompany.com
Value: <your-oneuptime-host>
```

### Step 2 — Add the domain to your project

In the OneUptime dashboard, click **More** in the nav bar, then **Project
Settings**, then **Custom Domain**. Add your custom domain and verify it — the
verification code is shown on that page.

### Step 3 — Add the domain to your status page

Open **Status Pages**, click **View Status Page**, go to the status page
settings, then **Custom Domain**, and add your domain there.

Once added, your status page is reachable at your custom domain.

## Behind an ingress controller of your own

With `ingress.enabled`, the Ingress has a rule for `host` alone, so custom
domains reach OneUptime through your ingress controller only once
`ingress.hosts` has an entry without `host`, which matches every other name.
Their HTTPS then ends at your controller, which needs a certificate for each
of them. See
[Use your own ingress controller](configuration.md#use-your-own-ingress-controller).

Behind a Gateway (`gatewayApi.enabled`), the same holds with
`gatewayApi.customDomains: true`, which adds a route without names, and a
listener of your Gateway that takes them. See
[Use Gateway API](configuration.md#use-gateway-api).
