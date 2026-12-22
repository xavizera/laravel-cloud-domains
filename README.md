# Laravel Cloud Domains

Let your customers connect their own domains to your multi-tenant application on [Laravel Cloud](https://cloud.laravel.com).

```php
$domain = $team->addCustomDomain('portal.example.com');

$domain->dnsRecords(); // What your customer has to publish
```

The package asks each customer to prove that they own their domain, creates it on Laravel Cloud, and follows it until it's ready. Your application then finds the right tenant for each request with one database query.

> [!NOTE]
> This is an early, community-maintained package. It isn't an official Laravel product, and its API may change before version 1.0. Connecting, moving and removing domains has been tested on Laravel Cloud.

| Language | Status |
| --- | --- |
| Laravel (PHP) | In development, documented below |
| Laravel Go | Planned |
| Laravel Rust | Planned |

## Requirements

- PHP 8.3 or newer, and Laravel 12 or 13
- An application on Laravel Cloud, with a queue worker and the scheduler running
- MySQL, MariaDB, PostgreSQL or SQLite

## Installation

The package isn't on Packagist yet. Until the first release, add the repository to your `composer.json`:

```bash
composer config repositories.cloud-domains vcs https://github.com/xavizera/laravel-cloud-domains
composer require xavizera/laravel-cloud-domains:dev-main
```

Publish the migration and run it. If your tenants have UUID or ULID keys, change `morphs` in the migration first.

```bash
php artisan vendor:publish --tag=cloud-domains-migrations
php artisan migrate
```

### Connect Laravel Cloud

Create an API token in your organization's settings. Limit it to one environment and to these permissions:

- `environment.view`
- `environment_domain.create`
- `environment_domain.edit`
- `environment_domain.delete`

Then add it to your environment, along with the ID of the environment that serves your customers:

```ini
LARAVEL_CLOUD_API_TOKEN=""
LARAVEL_CLOUD_ENVIRONMENT_ID=
```

Keep the quotes around the token, because it contains a `|`.

Tokens expire. When one does, the domains that are already active keep working, but new ones stop connecting until you replace it. `php artisan cloud-domains:status` tells you when that happens, and exits with an error so that you can monitor it.

Laravel Cloud may charge for custom domains. Check [its pricing](https://cloud.laravel.com/pricing) before you offer them to your customers.

## Usage

Add the trait to the model that owns domains:

```php
use Xavizera\CloudDomains\HasCustomDomains;

class Team extends Model
{
    use HasCustomDomains;
}
```

### Add a domain

```php
use Xavizera\CloudDomains\Exceptions\HostnameUnavailable;
use Xavizera\CloudDomains\Exceptions\InvalidHostname;

Gate::authorize('update', $team);

try {
    $domain = $team->addCustomDomain($request->string('hostname'));
} catch (InvalidHostname|HostnameUnavailable $e) {
    throw ValidationException::withMessages(['hostname' => $e->getMessage()]);
}
```

The package doesn't know who may manage a team's domains, so authorize the user first.

### Show the DNS records

Your customer publishes two records, one after the other: a TXT record that proves they own the domain, then an A record that points it to your application.

```blade
@foreach ($domain->dnsRecords() as $record)
    <tr>
        <td>{{ $record->type }}</td>
        <td>{{ $record->name }}</td>
        <td>{{ $record->value }}</td>
    </tr>
@endforeach
```

`dnsRecords()` returns what they need to publish now. The package checks every five minutes. Call `$domain->verify()` to check sooner, for example from a button.

### Follow its progress

| `$domain->state` | Meaning |
| --- | --- |
| `AwaitingOwnership` | Waiting for the TXT record |
| `Provisioning` | Creating the domain on Laravel Cloud |
| `PendingDns` | Waiting for the A record |
| `PendingTls` | Waiting for the certificate |
| `Active` | Ready |
| `NeedsAttention` | Couldn't be connected |
| `Removing` | No longer in use, being cleaned up |

`$domain->reason` says what went wrong:

| Reason | What to do |
| --- | --- |
| `SetupFailed` | Check the DNS records, then call `verify()` to start the setup again |
| `HostnameUnavailable` | The domain, or a wildcard that covers it, is in use elsewhere. Free it there, then call `verify()` |
| `NotReady` | An active domain is no longer fully verified. It keeps resolving, but check its DNS records |

A domain that nobody proves is removed after 48 hours.

These events are dispatched as things change: `OwnershipVerified`, `DomainActivated`, `DomainDeactivated`, `DomainNeedsAttention` and `DomainRemoved`.

### Find the tenant for a request

```php
use Xavizera\CloudDomains\CloudDomains;

$team = CloudDomains::resolve($request->getHost())?->owner;
```

Or use the middleware, which never blocks a request by itself:

```php
use Xavizera\CloudDomains\Http\Middleware\ResolveCustomDomain;

Route::middleware(ResolveCustomDomain::class)->group(function () {
    Route::get('/', function (Request $request) {
        $team = $request->attributes->get('customDomain')?->owner ?? abort(404);

        // ...
    });
});
```

Only active domains with an existing owner resolve. If your application limits its trusted hosts, allow your customers' domains there too.

### Remove a domain

```php
$domain->remove();
```

The domain stops resolving at once, and a job deletes it from Laravel Cloud. Remove a team's domains before you delete the team. Otherwise they stop resolving, but stay on Laravel Cloud:

```php
$team->customDomains->each->remove();
```

## Configuration

```bash
php artisan vendor:publish --tag=cloud-domains-config
```

- **`reserved`:** hostnames your customers may not add, such as your own. The host of `APP_URL` and every `*.laravel.cloud` host are always reserved.
- **`expires_after`:** how many hours a customer has to prove ownership.
- **`database`** and **`queue`:** the connections to use. If each tenant has its own database, use your central one.

## Testing

`CloudDomains::fake()` replaces DNS and Laravel Cloud, so your tests need no network or token:

```php
$fake = CloudDomains::fake();

$domain = $team->addCustomDomain('portal.example.com');

$fake->activate($domain);

$this->get('https://portal.example.com')->assertOk();
```

Use `verifyOwnership`, `activate`, `fail` and `finishRemoval` to move a domain along.

## Limitations

- Wildcard domains and `www` redirects aren't supported. Add `www.example.com` as its own domain.
- Enter international domains in their `xn--` form.
- The package learns about problems only from Laravel Cloud's API, which may not show every DNS or certificate problem of an active domain.
- Environments behind your own load balancer haven't been tested.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md). To report a vulnerability, see [SECURITY.md](SECURITY.md).

## License

[MIT](LICENSE)
