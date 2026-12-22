# Laravel Cloud Domains for Laravel Go

Let your customers connect their own domains to your multi-tenant [Laravel Go](https://laravel.com/go) application on [Laravel Cloud](https://cloud.laravel.com).

```go
domain, err := clouddomains.Add(ctx, &team, "portal.example.com")

domain.DNSRecords // What your customer has to publish, once a job has created the domain
```

> [!NOTE]
> This is an early, community-maintained package. It isn't an official Laravel product, and its API may change before version 1.0. Connecting, moving and removing domains has been tested on Laravel Cloud.

## Requirements

- Go 1.27 and Laravel Go 0.5
- An application on Laravel Cloud, with the scheduler running, and a queue worker or a [managed queue](https://laravel.com/cloud/docs/queues)
- MySQL, MariaDB, PostgreSQL or SQLite

## Installation

```bash
go get github.com/xavizera/laravel-cloud-domains/go@v0.2.0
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

Then run `migrate`, which creates the `cloud_domains` table.

[Create an API token](../README.md#connect-laravel-cloud) and set it along with the ID of the environment that serves your customers:

```ini
LARAVEL_CLOUD_API_TOKEN=""
LARAVEL_CLOUD_ENVIRONMENT_ID=
```

If the scheduler and the queue worker run as separate processes, or on several servers, also set `CACHE_STORE` to a [store that they share](https://laravel.com/go/docs/cache), such as `database` or `redis`. By default, Laravel Go keeps the cache in each process's own memory. A worker then can't release the locks that the scheduler takes, so checks can run up to 5 minutes late.

The `cloud-domains:status` command shows the problems that you need to fix, such as an expired token, and exits with an error so that you can monitor it.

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

### Show the DNS records

`domain.DNSRecords` lists the records that Laravel Cloud asks for, usually one A record. Each has a `Type`, `Name` and `Value`. It's empty for a few seconds after you add a domain, while a job creates it there.

The package checks every minute for the first 15 minutes, then every five minutes. To check sooner, for example from a button:

```go
err := clouddomains.Verify(ctx, domain)
```

### Follow its progress

| `domain.State` | Meaning |
| --- | --- |
| `StateProvisioning` | Creating the domain on Laravel Cloud |
| `StatePendingDNS` | Waiting for the A record |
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

Listen for `DomainActivated`, `DomainDeactivated`, `DomainNeedsAttention` and `DomainRemoved` to follow changes.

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

Only active domains with an existing owner resolve. On Laravel Cloud, Laravel Go accepts requests for your customers' domains by itself, unless you gave `TrustHosts` a list of your own.

### Remove a domain

```go
err := clouddomains.Remove(ctx, domain)
```

The domain stops resolving at once, and a job deletes it from Laravel Cloud. Remove a team's domains before you delete the team. Otherwise they stop resolving, but stay on Laravel Cloud.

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

Use `Provision`, `Activate`, `Fail` and `FinishRemoval` to move a domain along.

## Limitations

The [limitations of the PHP package](../README.md#limitations) apply here too.

## License

[MIT](LICENSE)
