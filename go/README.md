# Laravel Cloud Domains for Laravel Go

Let your customers connect their own domains to your multi-tenant [Laravel Go](https://laravel.com/go) application on [Laravel Cloud](https://cloud.laravel.com).

```go
domain, err := clouddomains.Add(ctx, &team, "portal.example.com")

domain.DNSRecords // What your customer has to publish, once a job has created the domain
```

> [!NOTE]
> This is an early, community-maintained package. It isn't an official Laravel product, and its API may change before version 1.0. Connecting, moving and removing domains, and the [domain options](#choose-options), have been tested on Laravel Cloud.

## Requirements

- Go 1.27 and Laravel Go 0.5
- An application on Laravel Cloud, with the scheduler running, and a queue worker or a [managed queue](https://laravel.com/cloud/docs/queues)
- MySQL, MariaDB, PostgreSQL or SQLite

## Installation

```bash
go get github.com/xavizera/laravel-cloud-domains/go@v0.4.0
```

The import path ends in `/go`, so name the import. Add the package to `bootstrap/app.go`, and list the models that own domains in `Morphs`:

```go
import clouddomains "github.com/xavizera/laravel-cloud-domains/go"

laravel.Options{
	Packages: []laravel.Package{clouddomains.New()},
	Morphs:   []any{models.Team{}},
}
```

Give each of those models this method. Their keys may be integers, UUIDs or strings:

```go
func (*Team) OwnsDomains() {}
```

Then run `migrate`, which creates the `cloud_domains` and `cloud_domain_locks` tables.

### Upgrade

Run `migrate` when you upgrade to a version with [options](#choose-options), before the new code runs. It adds the options to `cloud_domains`, and creates `cloud_domain_locks`. The domains that you have keep working as they do now, and the previous version can still add domains until your deployment is done. Use the options only once every process runs the new version, because the previous one ignores them.

Old queue workers may still run for a while after a deployment, because Laravel Cloud [lets running processes complete](https://cloud.laravel.com/docs/deployments). If one of them creates a domain, Laravel Cloud never gets its options, although the domain still shows them. Remove the domain, wait for `DomainRemoved`, and add it again once the old workers have stopped.

### Connect Laravel Cloud

[Create an API token](../README.md#connect-laravel-cloud) and add it to your environment:

```ini
LARAVEL_CLOUD_API_TOKEN=""
```

On Laravel Cloud, the package finds the ID of the environment by itself. Set `LARAVEL_CLOUD_ENVIRONMENT_ID` only to use another environment, or if `cloud-domains:status` says that the ID is missing.

Check the connection by running your application's `cloud-domains:status` command. It lists the environment's domains once, which tests the token and the environment ID. It can't test the permission to create, edit or delete domains. It also shows how many domains are in each state, and the problems that you need to fix. It exits with an error if there are any, so that you can monitor it.

### Run the scheduler and a queue

The package checks domains from queued jobs. It also schedules `cloud-domains:sync` every hour, for checks that are more than 15 minutes away and for jobs that were lost. You don't have to schedule it yourself, but the scheduler has to run.

If your environment scales to zero, use a managed queue. The hourly sync wakes a sleeping environment, which then stays awake for its sleep timeout. Queued jobs don't wake it, but a managed queue runs on its own compute. With your own worker in a sleeping environment, checks wait until it wakes, at the latest for the hourly sync.

FIFO queues can't delay a job. If yours is one, set `CLOUD_DOMAINS_QUEUE` to the name of a standard queue. Otherwise, `Add` returns an error after it saved the domain.

If your application runs as more than one process, such as a web server and a queue worker, also set `CACHE_STORE` to a [store that they share](https://laravel.com/go/docs/cache), such as `database` or `redis`. By default, Laravel Go keeps the cache in each process's own memory. A worker then can't release the locks that another process takes, so jobs can be queued twice, and checks can run several minutes late.

## Usage

### Add a domain

```go
domain, err := clouddomains.Add(r, &team, form.Hostname)

switch {
case errors.Is(err, clouddomains.ErrInvalidHostname),
	errors.Is(err, clouddomains.ErrReservedHostname),
	errors.Is(err, clouddomains.ErrHostnameUnavailable):
	var invalid validation.Errors
	invalid.Add("hostname", err.Error())

	return web.InvalidErrors(invalid)
case err != nil:
	return web.Fail(err)
}
```

The package doesn't know who may manage a team's domains, so authorize the user first.

> [!WARNING]
> Laravel Cloud checks that a domain points to your application, but it can't tell which of your tenants owns it. If you don't trust every tenant, verify who owns a domain yourself before you call `Add`.

The first team to add a domain holds it until they remove it. [Read what can go wrong](../README.md#know-who-owns-a-domain) if you don't check.

Failed setups keep the hostname until someone removes them. The `cloud-domains:prune` command removes the domains that need attention, never connected, and haven't changed for 7 days. Use `--days=30` to choose another number.

The package never runs it by itself. To run it every day, add it to your schedule in `commands/schedule.go`:

```go
s.Command("cloud-domains:prune").Daily()
```

### Choose options

`AddWith` is `Add` with options. Leave out the ones you don't need:

```go
domain, err := clouddomains.AddWith(ctx, &team, "example.com", clouddomains.Options{
	ZeroDowntime: true,
	Cloudflare:   clouddomains.CloudflareProxy,
	WWWRedirect:  clouddomains.WWWToRoot,
	Wildcard:     true,
})
```

| Option | Use it when |
| --- | --- |
| `ZeroDowntime: true` | The domain already serves a site, and may not go down while it moves. [See the steps](#move-a-domain-without-downtime) |
| `Cloudflare: CloudflareDNS` | The customer's DNS is on Cloudflare, and the hostname isn't proxied |
| `Cloudflare: CloudflareProxy` | The customer's DNS is on Cloudflare, which also proxies the hostname |
| `WWWRedirect: RootToWWW` | `example.com` should redirect to `www.example.com` |
| `WWWRedirect: WWWToRoot` | `www.example.com` should redirect to `example.com` |
| `Wildcard: true` | The subdomains of the hostname should reach your application too |

Options can't change later. Adding the same hostname again returns the domain as it is. To change its options, remove it, wait for `DomainRemoved`, and add it again.

A domain with a redirect or a wildcard is active only once all of its names are verified. Show every record in `DNSRecords`, because each name has its own.

With a redirect, `www.example.com` belongs to the domain, so nobody can add it separately. The hostname that you add can't start with `www.` itself.

A wildcard reserves every subdomain for its owner:

- Other owners can't add a hostname below it, at any depth. Its owner can, and that domain then handles its own hostname.
- An owner can't add a wildcard while another owner has a hostname below it.
- It can't cover a reserved hostname. If `APP_URL` is `https://app.example.com`, nobody can add a wildcard for `example.com`.
- It resolves names one level below it, such as `shop.example.com`, but not `a.shop.example.com`.

> [!WARNING]
> A tenant can add a wildcard for a name they don't own, even for a shared suffix such as `co.uk`. It won't connect, but nobody else can add a hostname below it until you remove it. If you don't trust every tenant, verify who owns a domain before you add a wildcard for it. You can also add shared suffixes to `Reserved`, which doesn't stop anyone from adding `example.co.uk`.

`Resolve` returns the same domain for each of these names, so read the request's host if you need to know which one was used.

> [!IMPORTANT]
> `ZeroDowntime`, `Wildcard` and `CloudflareProxy` need `_acme-challenge` records for the certificate. Tell your customers to keep them published after the domain is active, because renewing the certificate needs them. On Cloudflare, these records must be "DNS only", even if the hostname itself is proxied.

`Add` and `AddWith` take turns, so that two owners can't add names that overlap. If you call them inside a transaction of your own, keep it short, because other owners can't add a domain until it ends. On MySQL and MariaDB, jobs that finish removing a domain may wait too, if you add it with `Wildcard`.

### Move a domain without downtime

With `ZeroDowntime`, Laravel Cloud verifies the domain while it still points to the old site:

1. Add the domain, and show its `DNSRecords`. While its state is `StatePreVerifying`, they are the ownership and certificate records, or only the certificate records for a hostname that Cloudflare proxies. The package leaves the origin records out, so that nobody switches too early.
2. Listen for `DomainPreVerified`. The state is now `StatePreVerified`, the domain resolves, and `DNSRecords` has the origin records too.
3. Show the records again, and ask the customer to replace their old A or CNAME record with the origin records. Laravel Cloud [waits 48 hours](https://cloud.laravel.com/docs/domains) for that. If it gives up, the domain needs attention and stops resolving.
4. `DomainActivated` follows once Laravel Cloud sees the switch.

```go
func AskToSwitch(ctx context.Context, e clouddomains.DomainPreVerified) error {
	for _, record := range e.Domain.DNSRecords {
		if record.Purpose == "origin" {
			// Tell the customer to publish this record now.
		}
	}

	return nil
}
```

Register it with `laravel.Listen(AskToSwitch)`.

### Show the DNS records

`domain.DNSRecords` lists the records that Laravel Cloud asks for, usually one A record. Each has a `Type`, `Name`, `Value`, and a `Purpose`: `ownership`, `certificate` or `origin`. It's empty for a few seconds after you add a domain, while a job creates it there.

The package checks every minute for the first 15 minutes, then every five minutes. To check sooner, for example from a button:

```go
err := clouddomains.Verify(ctx, domain)
```

### Follow its progress

| `domain.State` | Meaning |
| --- | --- |
| `StateProvisioning` | Creating the domain on Laravel Cloud |
| `StatePreVerifying` | Zero downtime only. Waiting for the ownership and certificate records |
| `StatePreVerified` | Zero downtime only. Verified, and waiting for the customer to switch their DNS. It already resolves |
| `StatePendingDNS` | Waiting for the origin records |
| `StatePendingTLS` | Waiting for the certificate |
| `StateActive` | Ready |
| `StateNeedsAttention` | Couldn't be connected, or is gone from Laravel Cloud |
| `StateRemoving` | No longer in use, being cleaned up |

`domain.Reason` says what went wrong, or is `nil`:

| Reason | What to do |
| --- | --- |
| `ReasonSetupFailed` | Laravel Cloud gave up on the domain, or no longer has it. Check the DNS records, then call `Verify` to start the setup again |
| `ReasonHostnameUnavailable` | The domain, or a wildcard that covers it, is in use elsewhere. Free it there, then call `Verify` |
| `ReasonNotReady` | Laravel Cloud reported that an active domain is no longer fully verified. It keeps resolving, but check its DNS records |

Listen for `DomainPreVerified`, `DomainActivated`, `DomainDeactivated`, `DomainNeedsAttention` and `DomainRemoved` to follow changes.

### Know when you have to act

`DomainNeedsOperator` is dispatched when a domain can't continue until you fix something, such as an expired token. Use it to alert yourself, and never show it to customers:

```go
func AlertOperator(ctx context.Context, e clouddomains.DomainNeedsOperator) error {
	slog.ErrorContext(ctx, "A custom domain needs you.",
		"hostname", e.Domain.Hostname,
		"problem", *e.Domain.OperatorError,
	)

	return nil
}
```

Register it with `laravel.Listen(AlertOperator)`. There is one event for each affected domain, so an expired token can cause many. The same problem isn't reported again until it's solved or another one replaces it. `cloud-domains:status` explains each problem.

### List a team's domains

```go
domains, err := clouddomains.For(&team).OrderBy("hostname").Get(ctx)
```

`For` returns a model query. Use it instead of a `morph_many` relationship, which PostgreSQL refuses for integer keys, because the package stores every kind of key as text.

### Find the tenant for a request

```go
domain, err := clouddomains.Resolve(r, r.Hostname())
if err != nil {
	return web.Fail(err)
}
if domain == nil {
	return web.Abort(http.StatusNotFound)
}

team, ok := domain.Owner.(*models.Team)
```

Or use the middleware, which never blocks a request by itself. `CustomDomain` returns the domain that it found, or `nil`:

```go
route.Get("/", home.Show).Middleware(clouddomains.ResolveCustomDomain{})
```

```go
func Show(r *web.Request) *web.Response {
	domain := clouddomains.CustomDomain(r)
	if domain == nil {
		return web.Abort(http.StatusNotFound)
	}

	// ...
}
```

Only active and pre-verified domains with an existing owner resolve. A pre-verified domain isn't active yet, so don't check `domain.IsActive()` here. On Laravel Cloud, Laravel Go accepts requests for your customers' domains by itself, unless you gave `TrustHosts` a list of your own.

### Remove a domain

```go
err := clouddomains.Remove(ctx, domain)
```

The domain stops resolving at once, and a job deletes it from Laravel Cloud. Remove a team's domains before you delete the team. Otherwise they stop resolving, but stay on Laravel Cloud.

Don't make a customer's domain the primary domain of your environment. Laravel Cloud [refuses to remove a primary domain](https://cloud.laravel.com/docs/domains#managing-domains) until you unset it, so the package couldn't finish removing it.

## Configuration

Change settings in code when you install the package:

```go
clouddomains.New(func(config *clouddomains.Config) {
	config.Reserved = []string{"example.com", "*.example.com"}
})
```

`Reserved` lists hostnames your customers may not add. The host of `APP_URL` and every `*.laravel.cloud` host are always reserved. `CLOUD_DOMAINS_QUEUE_CONNECTION` and `CLOUD_DOMAINS_QUEUE` choose where the package's jobs go.

If each tenant has its own database, pass the package a context that uses your central one.

## Testing

The `clouddomainstest` package replaces Laravel Cloud, so your tests need no network or token:

```go
import "github.com/xavizera/laravel-cloud-domains/go/clouddomainstest"

cloud := clouddomainstest.New(t, client)

domain, err := clouddomains.Add(client.Context(), &team, "portal.example.com")
cloud.Activate(domain)

client.Get("https://portal.example.com/").AssertOK()
```

Use `Provision`, `PreVerify`, `Activate`, `Fail` and `FinishRemoval` to move a domain along. `PreVerify` is for domains with `ZeroDowntime`. The fake works with every option.

## Limitations

The [limitations of the PHP package](../README.md#limitations) apply here too.

## License

[MIT](LICENSE)
