# Custom Domains for Status Pages

Serve a status page, a dashboard or a form from your own domain, such as
`status.yourcompany.com`. Each domain is a CNAME record to a name of your
OneUptime. OneUptime checks that record before it serves the domain, and orders
no certificate for a domain whose record it has not verified.

## Name the CNAME target

Customers' CNAME records point at one name of yours, which reaches the address
people reach OneUptime on. Set it in `values.yaml`:

```yaml
statusPage:
  cnameRecord: domains.oneuptime.example.com
dashboard:
  cnameRecord: domains.oneuptime.example.com
```

| Parameter                | Description                                                        | Default |
|--------------------------|--------------------------------------------------------------------|---------|
| `statusPage.cnameRecord` | The name the CNAME records of status pages, and of forms, point at. The dashboard's **Custom Domain** dialog shows it, and OneUptime checks each domain's record against it. Empty: status pages take no custom domains. | `nil` |
| `dashboard.cnameRecord`  | The same, for dashboards. | `nil` |

Give that name an A record (and an AAAA record for IPv6) for the address that
custom domains reach OneUptime on, which the next section names. It can be
`host` itself, when `host` has such a record.

## Where custom domains reach OneUptime

Custom domains need ports 80 and 443 at that address. Let's Encrypt checks each
domain on port 80 before it issues its certificate.

### The gateway's LoadBalancer

With the gateway's own `LoadBalancer` Service (`exposure: loadBalancer`, the
chart's default), point the name at the Service's external address:

```bash
kubectl get service <release>-nginx --namespace <namespace> \
  --output jsonpath='{.status.loadBalancer.ingress[0].ip}{.status.loadBalancer.ingress[0].hostname}'
```

The gateway serves each custom domain on `nginx.ports.https` (443) with its
certificate: one OneUptime ordered from Let's Encrypt, or one uploaded for the
domain (see [Certificates](#certificates)). Nothing else is needed for a new
domain.

### An ingress controller of yours

With `ingress.enabled` (`exposure: ingress`), the Ingress has a rule for `host`
alone. Point the name at your controller's address, and add an entry without
`host` to `ingress.hosts`, which matches every other name:

```yaml
ingress:
  hosts:
    - host: oneuptime.example.com
    - paths:
        - path: /
          pathType: Prefix
```

HTTPS for custom domains then ends at your controller, which needs a
certificate for each of them. The certificates OneUptime orders are served on
the gateway's own HTTPS port, which the Ingress does not use. So either:

- upload a certificate for each domain (see [Certificates](#certificates)), or
  have your controller order one when a domain is first opened. A controller
  that can ask first should ask
  `http://<release>-nginx.<namespace>.svc.cluster.local/status-page-api/custom-domain-allowed?domain=<name>`:
  it answers `200` for a domain OneUptime has verified and `404` for any other
  name, so nobody can make the controller order certificates for names of their
  own; or
- keep custom domains off the controller: give the gateway's Service a public
  address of its own with `nginx.service.type: LoadBalancer`, point the CNAME
  target there, and turn on `letsEncrypt.enabled`. `host` still goes through
  your controller, and the gateway orders and serves each custom domain's
  certificate itself, as in [The gateway's LoadBalancer](#the-gateways-loadbalancer).

See [Use your own ingress controller](configuration.md#use-your-own-ingress-controller).

### A Gateway (Gateway API)

Behind a Gateway (`gatewayApi.enabled`), the same holds with
`gatewayApi.customDomains: true`, which adds a route without names, and a
listener of your Gateway that takes them. See
[Use Gateway API](configuration.md#use-gateway-api).

## Certificates

| How each custom domain gets its certificate | Values |
|---------------------------------------------|--------|
| OneUptime orders a free one from Let's Encrypt, once the domain is verified, and renews it | `ssl.provision: true`, or `letsEncrypt.enabled: true` when TLS for `host` ends in front of OneUptime |
| You upload one for the domain | none: upload it under the domain's **More fields** in the dashboard |
| Your ingress controller or proxy orders one | none: see [An ingress controller of yours](#an-ingress-controller-of-yours) |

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

Point your subdomain at the CNAME target, `statusPage.cnameRecord`, in your DNS
provider:

```
DNS Record Type: CNAME
Host: status.yourcompany.com
Value: <statusPage.cnameRecord>
```

### Step 2 — Add the domain to your project

In the OneUptime dashboard, click **More** in the nav bar, then **Project
Settings**, then **Custom Domain**. Add your custom domain and verify it — the
verification code is shown on that page.

### Step 3 — Add the domain to your status page

Open **Status Pages**, click **View Status Page**, go to the status page
settings, then **Custom Domain**, and add your domain there.

Once added, your status page is reachable at your custom domain.

## What the Status column says

Each domain's **Status** column in the dashboard says where it is on its way to
HTTPS: waiting for its CNAME record, waiting for its certificate, live, or why
its certificate could not be issued, with what to do. **Check now** in its
**DNS Setup** checks the record and orders the certificate again straight
away. See
[Reading the domain Status column](https://oneuptime.com/docs/status-pages/branding-and-domains#reading-the-domain-status-column).
