# Laravel Cloud Domains

Let your customers connect their own domains to your multi-tenant application on [Laravel Cloud](https://cloud.laravel.com).

```php
$domain = $team->addCustomDomain('portal.example.com');

$domain->dnsRecords(); // What your customer has to publish
```

The package creates the domain on Laravel Cloud, shows your customer the DNS records that Cloud asks for, and follows the domain until it's ready. Your application then finds the right tenant for each request in its own database, without calling Laravel Cloud.

> [!NOTE]
> This is an early, community-maintained package. It isn't an official Laravel product, and its API may change before version 1.0. Connecting, moving and removing domains has been tested on Laravel Cloud with all three packages.

| Language | Guide |
| --- | --- |
| Laravel (PHP) | Below |
| Laravel Go | [Laravel Go](go/README.md) |
| Laravel Rust | [Laravel Rust](rust/README.md) |

## Requirements

- PHP 8.3 or newer, and Laravel 12 or 13
- An application on Laravel Cloud, with the scheduler running, and a queue worker or a [managed queue](https://laravel.com/cloud/docs/queues)
- MySQL, MariaDB, PostgreSQL or SQLite

## Installation

```bash
composer require xavizera/laravel-cloud-domains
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

Then add it to your environment:

```ini
LARAVEL_CLOUD_API_TOKEN=""
```

Keep the quotes around the token, because it contains a `|`.

On Laravel Cloud, the package finds the ID of the environment by itself. Set `LARAVEL_CLOUD_ENVIRONMENT_ID` only to use another environment, or if `cloud-domains:status` says that the ID is missing.

Check the connection:

```bash
php artisan cloud-domains:status
```

This lists the environment's domains once, which tests the token and the environment ID. It can't test the permission to create, edit or delete domains. It also shows how many domains are in each state, and the problems that you need to fix. It exits with an error if there are any, so that you can monitor it.

Tokens expire. When one does, the domains that are already active keep working, but new ones stop connecting until you replace it. To hear about that, [listen for `DomainNeedsOperator`](#know-when-you-have-to-act).

### Run the scheduler and a queue

The package checks domains from queued jobs. It also schedules `cloud-domains:sync` every hour, for checks that are more than 15 minutes away and for jobs that were lost. You don't have to schedule it yourself, but the scheduler has to run.

If your environment scales to zero, use a managed queue. The hourly sync wakes a sleeping environment, which then stays awake for its sleep timeout. Queued jobs don't wake it, but a managed queue runs on its own compute. With your own worker in a sleeping environment, checks wait until it wakes, at the latest for the hourly sync.

FIFO queues can't delay a job. If yours is one, set `CLOUD_DOMAINS_QUEUE` to the name of a standard queue.

### Check the price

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

> [!WARNING]
> Laravel Cloud checks that a domain points to your application, but it can't tell which of your tenants owns it. If you don't trust every tenant, verify who owns a domain yourself before you call `addCustomDomain`.

[Read what can go wrong](#know-who-owns-a-domain) if you don't check.

### Show the DNS records

```blade
@foreach ($domain->dnsRecords() as $record)
    <tr>
        <td>{{ $record->type }}</td>
        <td>{{ $record->name }}</td>
        <td>{{ $record->value }}</td>
    </tr>
@endforeach
```

`dnsRecords()` returns the records that Laravel Cloud asks for, usually one A record. It's empty for a few seconds after you add a domain, while a job creates it there. The package checks every minute for the first 15 minutes, then every five minutes. Call `$domain->verify()` to check sooner, for example from a button.

### Know who owns a domain

The package leaves ownership checks to you. The first tenant to add a domain holds it until they remove it, and other tenants get `HostnameUnavailable`. That means:

- A tenant can add a domain that isn't theirs. It won't connect unless its DNS points to your application, but its real owner can't add it until you remove it.
- If a customer removes a domain but leaves its DNS record in place, another tenant can add it and serve their own site there. Ask customers to delete the record too.

Reserve your own domains in the [configuration](#configuration).

Failed setups keep the hostname until someone removes them. This command removes the domains that need attention, never connected, and haven't changed for 7 days. Use `--days` to choose another number:

```bash
php artisan cloud-domains:prune --days=30
```

The package never runs it by itself. To run it every day, schedule it in `routes/console.php`:

```php
use Illuminate\Support\Facades\Schedule;

Schedule::command('cloud-domains:prune')->daily();
```

### Follow its progress

| `$domain->state` | Meaning |
| --- | --- |
| `Provisioning` | Creating the domain on Laravel Cloud |
| `PendingDns` | Waiting for the A record |
| `PendingTls` | Waiting for the certificate |
| `Active` | Ready |
| `NeedsAttention` | Couldn't be connected, or is gone from Laravel Cloud |
| `Removing` | No longer in use, being cleaned up |

`$domain->reason` says what went wrong:

| Reason | What to do |
| --- | --- |
| `SetupFailed` | Laravel Cloud gave up on the domain, or no longer has it. Check the DNS records, then call `verify()` to start the setup again |
| `HostnameUnavailable` | The domain, or a wildcard that covers it, is in use elsewhere. Free it there, then call `verify()` |
| `NotReady` | Laravel Cloud reported that an active domain is no longer fully verified. It keeps resolving, but check its DNS records |

If Laravel Cloud can't be reached or gives no clear answer, active domains keep resolving and the package tries again later. A domain stops resolving only when you remove it, or when Laravel Cloud confirms that it's gone. Active domains are checked once a day, so that can take a day to notice.

These events are dispatched as things change: `DomainActivated`, `DomainDeactivated`, `DomainNeedsAttention` and `DomainRemoved`.

### Know when you have to act

`DomainNeedsOperator` is dispatched when a domain can't continue until you fix something, such as an expired token. Use it to alert yourself, and never show it to customers:

```php
use Xavizera\CloudDomains\Events\DomainNeedsOperator;

Event::listen(function (DomainNeedsOperator $event) {
    Log::critical('A custom domain needs you.', [
        'hostname' => $event->domain->hostname,
        'problem' => $event->domain->operator_error?->value,
    ]);
});
```

There is one event for each affected domain, so an expired token can cause many. The same problem isn't reported again until it's solved or another one replaces it. `php artisan cloud-domains:status` explains each problem.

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

- **`environment`:** the ID of the environment that serves your customers. If you published this file before the package could find the ID by itself, replace that line:

  ```php
  'environment' => filled(env('LARAVEL_CLOUD_ENVIRONMENT_ID'))
      ? env('LARAVEL_CLOUD_ENVIRONMENT_ID')
      : env('LARAVEL_CLOUD_ENV_UUID'),
  ```
- **`reserved`:** hostnames your customers may not add, such as your own. The host of `APP_URL` and every `*.laravel.cloud` host are always reserved.
- **`database`** and **`queue`:** the connections to use. If each tenant has its own database, use your central one.

## Testing

`CloudDomains::fake()` replaces Laravel Cloud, so your tests need no network or token:

```php
$fake = CloudDomains::fake();

$domain = $team->addCustomDomain('portal.example.com');

$fake->activate($domain);

$this->get('https://portal.example.com')->assertOk();
```

Use `provision`, `activate`, `fail` and `finishRemoval` to move a domain along.

## Limitations

- Wildcard domains and `www` redirects aren't supported. Add `www.example.com` as its own domain.
- Enter international domains in their `xn--` form.
- The package learns about problems only from Laravel Cloud's API. If a customer changes or deletes their DNS record after connecting, Laravel Cloud may still report the domain as verified, so it stays `Active` here.
- Environments behind your own load balancer haven't been tested.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md). To report a vulnerability, see [SECURITY.md](SECURITY.md).

## License

[MIT](LICENSE)
