<?php

namespace Xavizera\CloudDomains\Tests;

use Illuminate\Http\Client\Request;
use Illuminate\Support\Facades\Artisan;
use Illuminate\Support\Facades\Event;
use Illuminate\Support\Facades\Http;
use PHPUnit\Framework\Attributes\DataProvider;
use PHPUnit\Framework\Attributes\Test;
use Xavizera\CloudDomains\CloudDomains;
use Xavizera\CloudDomains\Dns\DnsResolver;
use Xavizera\CloudDomains\Domain;
use Xavizera\CloudDomains\Exceptions\HostnameUnavailable;
use Xavizera\CloudDomains\Exceptions\InvalidHostname;
use Xavizera\CloudDomains\Testing\FakeDnsResolver;
use Xavizera\CloudDomains\Tests\Fixtures\Team;

/**
 * Runs every flow in shared/fixtures/scenarios.json.
 */
final class ScenariosTest extends TestCase
{
    /** @var array<string, list<mixed>> */
    private array $responses = [];

    /** @var list<string> */
    private array $requests = [];

    /** @var list<string> */
    private array $unexpected = [];

    /** @var array<string, true> */
    private array $keys = [];

    /** @var list<string> */
    private array $events = [];

    /** @var array<string, string> */
    private array $claims = [];

    private FakeDnsResolver $dns;

    /**
     * @return iterable<string, array{list<array<string, mixed>>}>
     */
    public static function scenarios(): iterable
    {
        foreach (self::fixture('scenarios.json')['scenarios'] as $scenario) {
            yield $scenario['name'] => [$scenario['steps']];
        }
    }

    /**
     * @param  list<array<string, mixed>>  $steps
     */
    #[Test]
    #[DataProvider('scenarios')]
    public function scenario(array $steps): void
    {
        config(['cloud-domains.environment' => self::fixture('scenarios.json')['environment']]);

        $this->travelTo('2026-01-01 00:00:00');
        $this->app->instance(DnsResolver::class, $this->dns = new FakeDnsResolver);

        Http::preventStrayRequests();
        Http::fake(fn (Request $request) => $this->respond($request));

        Event::listen('Xavizera\CloudDomains\Events\*', function (string $event) {
            $this->events[] = class_basename($event);
        });

        foreach ($steps as $index => $step) {
            $this->{'step'.ucfirst((string) key($step))}(current($step), 'Step '.($index + 1).': '.json_encode($step));

            $this->assertSame([], $this->unexpected, 'Requests without a queued response.');
        }

        $this->assertSame([], array_filter($this->responses), 'Unused responses.');
    }

    private function respond(Request $request): mixed
    {
        $path = (string) parse_url($request->url(), PHP_URL_PATH);

        $operation = match (true) {
            $request->method() === 'POST' && str_ends_with($path, '/verify') => 'verify',
            $request->method() === 'POST' => 'create',
            $request->method() === 'DELETE' => 'delete',
            str_starts_with($path, '/api/environments/') => 'list',
            default => 'get',
        };

        $this->requests[] = $operation;

        if ($operation === 'create') {
            $this->keys[$request->header('Idempotency-Key')[0]] = true;
        }

        if (($this->responses[$operation] ?? []) === []) {
            $this->unexpected[] = $operation;

            return Http::response(status: 500);
        }

        $response = array_shift($this->responses[$operation]);

        return match (true) {
            $response === 'timeout' => Http::failedConnection()($request),
            is_int($response) => Http::response(status: $response),
            default => Http::response(self::fixture("cloud/{$response}.json"), match (true) {
                $response === 'error-hostname' => 422,
                $response === 'error-key-unavailable' => 409,
                default => 200,
            }),
        };
    }

    /**
     * @param  array<string, string>  $add
     */
    private function stepAdd(array $add, string $message): void
    {
        $team = Team::query()->firstOrCreate(['id' => (int) explode(':', $add['owner'])[1]]);
        $error = null;

        try {
            $domain = $team->addCustomDomain($add['hostname']);

            if (isset($add['as'])) {
                $this->claims[$add['as']] = $domain->id;
            }
        } catch (HostnameUnavailable) {
            $error = 'hostname_unavailable';
        } catch (InvalidHostname $e) {
            $error = $e->reason;
        }

        $this->assertSame($add['error'] ?? null, $error, $message);
    }

    private function stepPublish(string $claim): void
    {
        $record = $this->claim($claim)->dnsRecords()[0];

        $this->dns->records[$record->name][] = $record->value;
    }

    private function stepUnpublish(string $claim): void
    {
        $domain = $this->claim($claim);
        $name = '_tenant-verify.'.$domain->hostname;

        $this->dns->records[$name] = array_values(array_diff($this->dns->records[$name] ?? [], [$domain->token]));
    }

    /**
     * @param  array<string, list<mixed>>  $responses
     */
    private function stepCloud(array $responses): void
    {
        foreach ($responses as $operation => $queue) {
            $this->responses[$operation] = [...$this->responses[$operation] ?? [], ...$queue];
        }
    }

    private function stepSync(): void
    {
        $this->assertSame(0, Artisan::call('cloud-domains:sync'));
        $this->work();
    }

    private function stepVerify(string $claim): void
    {
        $this->claim($claim)->verify();
        $this->work();
    }

    private function stepRemove(string $claim): void
    {
        $this->claim($claim)->remove();
        $this->work();
    }

    private function stepOrphan(string $owner): void
    {
        Team::query()->whereKey((int) explode(':', $owner)[1])->delete();
    }

    private function stepEnvironment(string $environment): void
    {
        config(['cloud-domains.environment' => $environment]);
    }

    private function stepTravel(int $minutes): void
    {
        $this->travel($minutes)->minutes();
    }

    /**
     * @param  array<string, mixed>  $expect
     */
    private function stepExpect(array $expect, string $message): void
    {
        if (isset($expect['same'])) {
            $this->assertCount(1, array_unique(array_map(fn (string $name) => $this->claims[$name], $expect['same'])), $message);

            return;
        }

        foreach ($expect['claims'] as $name => $claim) {
            $domain = Domain::query()->find($this->claims[$name]);

            $this->assertSame($claim, $domain ? [
                'state' => $domain->state->value,
                'reason' => $domain->reason?->value,
                'operator_error' => $domain->operator_error?->value,
            ] : null, "Claim {$name}. {$message}");
        }

        foreach ($expect['resolves_to'] as $hostname => $owner) {
            $domain = CloudDomains::resolve($hostname);

            $this->assertSame($owner, $domain ? 'team:'.$domain->owner_id : null, $message);
        }

        $this->assertSame($expect['events'], $this->events, $message);
        $this->assertSame($expect['requests'], $this->requests, $message);

        if (isset($expect['keys'])) {
            $this->assertCount($expect['keys'], $this->keys, $message);
        }

        $this->events = $this->requests = [];
    }

    private function claim(string $name): Domain
    {
        return Domain::query()->findOrFail($this->claims[$name]);
    }
}
