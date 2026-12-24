# Laravel Cloud Domains

Let your customers connect their own domains to your multi-tenant application on [Laravel Cloud](https://cloud.laravel.com).

```php
$domain = $team->addCustomDomain('portal.example.com');

$domain->dnsRecords(); // What your customer has to publish
```

The package creates the domain on Laravel Cloud, shows your customer the DNS records that Cloud asks for, and follows the domain until it's ready. Your application then finds the right tenant for each request in its own database, without calling Laravel Cloud.

> [!NOTE]
> This is an early, community-maintained package. It isn't an official Laravel product, and its API may change before version 1.0. Connecting, moving and removing domains, and the [domain options](#choose-how-it-connects), have been tested on Laravel Cloud with all three packages.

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

If you upgrade from a version before 0.4, publish only the new migration:

```bash
php artisan vendor:publish --tag=cloud-domains-upgrade-0.4
php artisan migrate
```

Run it before the new version handles requests or jobs, because it needs the new columns. Your domains keep working as they did, and the previous version can still add domains until you replace it. Use the options only once every process runs the new version, because the previous one ignores them.

Old queue workers may still run for a while after a deployment, because Laravel Cloud [lets running processes complete](https://cloud.laravel.com/docs/deployments). If one of them creates a domain, Laravel Cloud never gets its options, although the domain still shows them. Remove the domain, wait for `DomainRemoved`, and add it again once the old workers have stopped.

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

Adding domains takes turns. If you add one inside a transaction of your own, keep it short, because other requests that add a domain wait until it ends. On MySQL and MariaDB, jobs that finish removing a domain may wait too, if you add it with `wildcard`.

### Choose how it connects

By default, a customer publishes one A record, and the domain connects after that. Pass `DomainOptions` to change that for a domain:

```php
use Xavizera\CloudDomains\DomainOptions;
use Xavizera\CloudDomains\Enums\Cloudflare;
use Xavizera\CloudDomains\Enums\WwwRedirect;

$team->addCustomDomain('example.com', new DomainOptions(
    zeroDowntime: true,
    cloudflare: Cloudflare::Proxy,
    wwwRedirect: WwwRedirect::WwwToRoot,
    wildcard: true,
));
```

| Option | What it does |
| --- | --- |
| `zeroDowntime` | Verifies the domain before your customer switches their DNS. Use it for a domain that already serves a live site. [See the steps](#move-a-live-site-without-downtime) |
| `cloudflare` | `Dns` if the customer's DNS is on Cloudflare, or `Proxy` if Cloudflare also proxies the domain. They get CNAME records instead of A records |
| `wwwRedirect` | Also connects the `www.` name, and redirects `WwwToRoot` or `RootToWww`. Both names resolve to the same domain |
| `wildcard` | Also connects every subdomain, such as `shop.example.com`. They all resolve to the same domain |

Options can't change later. Remove the domain and add it again instead. Adding a domain that the team already has returns it with the options it has.

With a `www` redirect or a wildcard, the domain becomes active only once every name is verified, so your customer has to publish all the records.

A wildcard belongs to one tenant. Nobody else can add a hostname below it, and adding it fails with `HostnameUnavailable` if another tenant already has one there. The same tenant can add `shop.example.com` as its own domain, which then wins over the wildcard. Deeper names, such as `a.shop.example.com`, don't resolve through a wildcard. A wildcard above one of your [reserved hostnames](#configuration), such as the host of `APP_URL`, is refused.

> [!WARNING]
> A tenant can add a wildcard for a name they don't own, even for a shared suffix such as `co.uk`. It won't connect, but nobody else can add a hostname below it until you remove it. If you don't trust every tenant, verify who owns a domain before you add a wildcard for it. You can also add shared suffixes to `reserved`, which doesn't stop anyone from adding `example.co.uk`.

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

`dnsRecords()` returns the records that Laravel Cloud asks for, usually one A record. Each has a `purpose`: `ownership`, `certificate` or `origin`. Tell your customers to keep the `certificate` records, because Laravel Cloud renews the certificate with them. On Cloudflare, those must be set to "DNS only", even if the domain itself is proxied.

The list is empty for a few seconds after you add a domain, while a job creates it there. The package checks every minute for the first 15 minutes, then every five minutes. Call `$domain->verify()` to check sooner, for example from a button.

### Move a live site without downtime

A domain with `zeroDowntime` takes two steps, so tell your customer when to do each:

1. While the domain is `PreVerifying`, `dnsRecords()` has only the records that prove ownership and issue the certificate. The customer publishes those, and their current site keeps running.
2. Once the domain is `PreVerified`, `DomainPreVerified` is dispatched and `dnsRecords()` has the origin records too. The customer switches to those.

```php
use Xavizera\CloudDomains\Events\DomainPreVerified;

Event::listen(function (DomainPreVerified $event) {
    $event->domain->owner->notify(new SwitchYourDns($event->domain));
});
```

A pre-verified domain already resolves, so your application can serve requests as soon as the customer's DNS changes. It becomes `Active` after that. [Laravel Cloud gives up](https://cloud.laravel.com/docs/domains) if the customer takes too long, about 12 hours for the first step and 48 more for the second. The domain then needs attention.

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
| `PreVerifying` | With `zeroDowntime`: waiting for the ownership and certificate records |
| `PreVerified` | With `zeroDowntime`: ready for the customer to switch their DNS. Resolves already |
| `PendingDns` | Waiting for the origin records |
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

These events are dispatched as things change: `DomainPreVerified`, `DomainActivated`, `DomainDeactivated`, `DomainNeedsAttention` and `DomainRemoved`.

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

Only active and pre-verified domains with an existing owner resolve. If your application limits its trusted hosts, allow your customers' domains there too.

### Remove a domain

```php
$domain->remove();
```

The domain stops resolving at once, and a job deletes it from Laravel Cloud. Remove a team's domains before you delete the team. Otherwise they stop resolving, but stay on Laravel Cloud:

```php
$team->customDomains->each->remove();
```

Don't make a customer's domain the primary domain of your environment. Laravel Cloud [refuses to remove a primary domain](https://cloud.laravel.com/docs/domains#managing-domains) until you unset it, so the package couldn't finish removing it.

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

Use `provision`, `preVerify`, `activate`, `fail` and `finishRemoval` to move a domain along.

## Limitations

- Enter international domains in their `xn--` form.
- The package learns about problems only from Laravel Cloud's API. If a customer changes or deletes their DNS record after connecting, Laravel Cloud may still report the domain as verified, so it stays `Active` here.
- Environments behind your own load balancer haven't been tested.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md). To report a vulnerability, see [SECURITY.md](SECURITY.md).

## License

[MIT](LICENSE)
