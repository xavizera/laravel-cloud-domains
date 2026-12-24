<?php

namespace Xavizera\CloudDomains\Tests;

use Illuminate\Console\Scheduling\Schedule;
use Illuminate\Database\Events\QueryExecuted;
use Illuminate\Http\Client\Request;
use Illuminate\Queue\Events\JobProcessing;
use Illuminate\Support\Carbon;
use Illuminate\Support\Facades\Artisan;
use Illuminate\Support\Facades\DB;
use Illuminate\Support\Facades\Event;
use Illuminate\Support\Facades\Http;
use Illuminate\Support\Facades\Route;
use Illuminate\Support\ServiceProvider;
use InvalidArgumentException;
use PHPUnit\Framework\Attributes\DataProvider;
use PHPUnit\Framework\Attributes\Test;
use PHPUnit\Framework\Attributes\TestWith;
use Xavizera\CloudDomains\Cloud\Action;
use Xavizera\CloudDomains\Cloud\CloudClient;
use Xavizera\CloudDomains\CloudDomains;
use Xavizera\CloudDomains\CloudDomainsServiceProvider;
use Xavizera\CloudDomains\Domain;
use Xavizera\CloudDomains\DomainLifecycle;
use Xavizera\CloudDomains\DomainOptions;
use Xavizera\CloudDomains\Enums\Cloudflare;
use Xavizera\CloudDomains\Enums\DomainReason;
use Xavizera\CloudDomains\Enums\DomainState;
use Xavizera\CloudDomains\Enums\OperatorError;
use Xavizera\CloudDomains\Enums\WwwRedirect;
use Xavizera\CloudDomains\Events\DomainActivated;
use Xavizera\CloudDomains\Events\DomainDeactivated;
use Xavizera\CloudDomains\Events\DomainNeedsOperator;
use Xavizera\CloudDomains\Events\DomainPreVerified;
use Xavizera\CloudDomains\Events\DomainRemoved;
use Xavizera\CloudDomains\Exceptions\HostnameUnavailable;
use Xavizera\CloudDomains\Exceptions\InvalidHostname;
use Xavizera\CloudDomains\Exceptions\MissingConfiguration;
use Xavizera\CloudDomains\Http\Middleware\ResolveCustomDomain;
use Xavizera\CloudDomains\Jobs\WakeDomains;
use Xavizera\CloudDomains\Tests\Fixtures\Account;

final class DomainTest extends TestCase
{
    #[Test]
    public function a_domain_goes_from_added_to_removed(): void
    {
        $fake = CloudDomains::fake();
        Event::fake([DomainActivated::class, DomainDeactivated::class, DomainRemoved::class]);

        $team = $this->team();
        $domain = $team->addCustomDomain('Portal.Example.com');

        $this->assertSame('portal.example.com', $domain->hostname);
        $this->assertSame(DomainState::Provisioning, $domain->state);
        $this->assertSame([], $domain->dnsRecords());
        $this->assertTrue($team->customDomains->first()->is($domain));

        $fake->provision($domain);

        $this->assertSame(DomainState::PendingDns, $domain->state);
        $this->assertSame('A', $domain->dnsRecords()[0]->type);
        $this->assertNull(CloudDomains::resolve('portal.example.com'));

        $fake->activate($domain);

        $this->assertTrue($domain->isActive());
        $this->assertTrue(CloudDomains::resolve('PORTAL.example.com.')?->owner->is($team));
        Event::assertDispatchedTimes(DomainActivated::class, 1);

        $domain->remove();

        $this->assertSame(DomainState::Removing, $domain->state);
        $this->assertNull(CloudDomains::resolve('portal.example.com'));
        Event::assertDispatchedTimes(DomainDeactivated::class, 1);

        $fake->finishRemoval($domain);

        $this->assertModelMissing($domain);
        Event::assertDispatched(DomainRemoved::class, fn (DomainRemoved $event) => $event->id === $domain->id
            && $event->ownerType === $team->getMorphClass()
            && (string) $event->ownerId === (string) $team->id);

        // Removing twice is harmless.
        $domain->remove();
    }

    #[Test]
    public function pruning_removes_only_old_setups_that_never_connected(): void
    {
        $this->freezeSecond();

        $domain = fn (string $name, array $changes = []) => tap(
            $this->team()->addCustomDomain("{$name}.example.com"),
            fn (Domain $domain) => $domain->forceFill($changes + [
                'state' => DomainState::NeedsAttention,
                'next_check_at' => null,
                'updated_at' => now()->subDays(7),
            ])->save(),
        );

        $old = $domain('old');
        $recent = $domain('recent', ['updated_at' => now()->subDays(7)->addSecond()]);
        $connected = $domain('connected', ['activated_at' => now()->subYear()]);
        $pending = $domain('pending', ['state' => DomainState::PendingDns]);

        $this->artisan('cloud-domains:prune', ['--days' => '3650'])->expectsOutputToContain('Removed 0 domains.')->assertSuccessful();
        $this->artisan('cloud-domains:prune')->expectsOutputToContain('Removed 1 domain.')->assertSuccessful();

        $states = fn () => array_map(fn (Domain $domain) => $domain->fresh()?->state, [$old, $recent, $connected, $pending]);
        $this->assertSame([DomainState::Removing, DomainState::NeedsAttention, DomainState::NeedsAttention, DomainState::PendingDns], $states());

        $this->artisan('cloud-domains:prune', ['--days' => '6'])->expectsOutputToContain('Removed 1 domain.')->assertSuccessful();
        $this->artisan('cloud-domains:prune', ['--days' => '1'])->expectsOutputToContain('Removed 0 domains.')->assertSuccessful();

        $this->assertSame([DomainState::Removing, DomainState::Removing, DomainState::NeedsAttention, DomainState::PendingDns], $states());

        // Nothing was created on Laravel Cloud, so the normal removal only has to free the hostname.
        $pending->delete();
        $this->work();
        $this->assertModelMissing($old);
    }

    #[Test]
    public function pruning_keeps_a_setup_that_was_retried_after_it_was_selected(): void
    {
        $fake = CloudDomains::fake();
        $domain = $fake->fail($this->team()->addCustomDomain('portal.example.com'));
        $this->travel(8)->days();

        $retried = false;
        DB::listen(function (QueryExecuted $query) use ($domain, &$retried) {
            if (! $retried && str_contains($query->sql, 'activated_at')) {
                $retried = true;
                $domain->verify();
            }
        });

        $this->artisan('cloud-domains:prune')->expectsOutputToContain('Removed 0 domains.')->assertSuccessful();

        $this->assertTrue($retried);
        $this->assertSame(DomainState::Provisioning, $domain->refresh()->state);
    }

    #[Test]
    #[TestWith(['0'])]
    #[TestWith(['-1'])]
    #[TestWith(['1.5'])]
    #[TestWith(['week'])]
    #[TestWith([''])]
    #[TestWith(['3651'])]
    #[TestWith(['9223372036854775807'])]
    public function pruning_needs_a_whole_number_of_days(string $days): void
    {
        $domain = CloudDomains::fake()->fail($this->team()->addCustomDomain('portal.example.com'));
        $this->travel(1)->year();

        $this->artisan('cloud-domains:prune', ['--days' => $days])
            ->expectsOutputToContain('--days must be a whole number from 1 to 3650.')
            ->assertFailed();

        $this->assertSame(DomainState::NeedsAttention, $domain->refresh()->state);
    }

    #[Test]
    public function a_failed_setup_starts_again_when_asked(): void
    {
        $fake = CloudDomains::fake();
        $domain = $fake->fail($this->team()->addCustomDomain('portal.example.com'));

        $this->assertSame([DomainState::NeedsAttention, DomainReason::SetupFailed], [$domain->state, $domain->reason]);

        $domain->verify();
        $this->work();

        $domain->refresh();
        $this->assertSame([DomainState::PendingDns, null, 2], [$domain->state, $domain->reason, $domain->attempt]);
        $this->assertTrue($fake->activate($domain)->isActive());
    }

    #[Test]
    public function reserved_and_invalid_hostnames_are_refused(): void
    {
        config(['cloud-domains.reserved' => ['*.saas.example']]);

        foreach (['app.example.net' => 'reserved_hostname', 'x.saas.example' => 'reserved_hostname', 'x.laravel.cloud' => 'reserved_hostname', 'localhost' => 'invalid_hostname'] as $hostname => $reason) {
            try {
                $this->team()->addCustomDomain($hostname);
                $this->fail("{$hostname} was accepted.");
            } catch (InvalidHostname $e) {
                $this->assertSame($reason, $e->reason);
            }
        }
    }

    /**
     * @return iterable<string, array{array<string, mixed>, array<string, mixed>}>
     */
    public static function requests(): iterable
    {
        foreach (self::fixture('options.json')['requests'] as $case) {
            yield (string) json_encode($case['options']) => [$case['options'], $case['body']];
        }
    }

    /**
     * @param  array<string, mixed>  $options
     * @param  array<string, mixed>  $body
     */
    #[Test]
    #[DataProvider('requests')]
    public function the_create_request_matches_the_specification(array $options, array $body): void
    {
        Http::fake(['*' => Http::response(self::fixture('cloud/domain-pending.json'))]);

        $this->app->make(CloudClient::class)->create('env-1', 'portal.example.com', self::domainOptions($options), 'claim-1');

        Http::assertSent(function (Request $request) use ($body) {
            $this->assertSame('https://cloud.laravel.com/api/environments/env-1/domains', $request->url());
            $this->assertSame(['claim-1'], $request->header('Idempotency-Key'));
            $this->assertSame(['Bearer secret-api-token'], $request->header('Authorization'));
            $this->assertSame($body, $request->data());

            return true;
        });
    }

    #[Test]
    #[DataProvider('unreadable')]
    public function an_unreadable_response_is_tried_again(mixed $body): void
    {
        Http::fake(['*' => Http::response($body)]);

        $client = $this->app->make(CloudClient::class);

        $this->assertSame(Action::Retry, $client->list('env-1')->action);
        $this->assertSame(Action::Retry, $client->create('env-1', 'portal.example.com', new DomainOptions, 'key')->action);
    }

    /**
     * @return iterable<string, array{mixed}>
     */
    public static function unreadable(): iterable
    {
        yield 'html' => ['<html></html>'];
        yield 'empty' => [''];
        yield 'no data' => [['message' => 'ok']];
        yield 'a domain without an ID' => [['data' => [['attributes' => []]]]];
    }

    #[Test]
    public function retry_after_is_respected(): void
    {
        $this->freezeSecond();

        CloudDomains::fake()->provision($domain = $this->team()->addCustomDomain('portal.example.com'));

        $this->app->forgetInstance(CloudClient::class);
        Http::fake(['*' => Http::response(status: 429, headers: ['Retry-After' => '900'])]);

        $this->artisan('cloud-domains:sync')->assertSuccessful();
        $this->work();

        $this->assertEquals(now()->addSeconds(900), $domain->refresh()->next_check_at);
    }

    #[Test]
    public function secrets_stay_out_of_jobs_and_json(): void
    {
        $domain = $this->team()->addCustomDomain('portal.example.com');

        $payload = (string) DB::table('jobs')->value('payload');

        $this->assertStringContainsString($domain->id, $payload);
        $this->assertStringNotContainsString('secret-api-token', $payload);

        $domain->forceFill(['operator_error' => OperatorError::Unauthorized]);

        $this->assertArrayNotHasKey('operator_error', $domain->toArray());
    }

    #[Test]
    public function the_middleware_shares_the_domain(): void
    {
        $domain = CloudDomains::fake()->activate($this->team()->addCustomDomain('portal.example.com'));

        Route::middleware(ResolveCustomDomain::class)->get('/', fn (\Illuminate\Http\Request $request) => [
            'id' => $request->attributes->get('customDomain')?->id,
        ]);

        $this->get('https://portal.example.com/')->assertExactJson(['id' => $domain->id]);
        $this->get('https://other.example.com/')->assertExactJson(['id' => null]);
        $this->get('https://app.example.net/')->assertExactJson(['id' => null]);
    }

    #[Test]
    public function only_cloud_hosts_resolve_to_nothing_without_a_query(): void
    {
        $domain = CloudDomains::fake()->activate($this->team()->addCustomDomain('portal.example.com'));
        config(['cloud-domains.reserved' => ['*.example.com']]);

        DB::enableQueryLog();

        foreach (['my-app.laravel.cloud', 'MY-APP.laravel.cloud.', 'localhost'] as $hostname) {
            $this->assertNull(CloudDomains::resolve($hostname));
        }

        $this->assertSame([], DB::getQueryLog());

        // This one connected before the application reserved it.
        $this->assertTrue(CloudDomains::resolve('portal.example.com')?->is($domain));

        // This one connected before it became the host of APP_URL.
        config(['cloud-domains.reserved' => [], 'app.url' => 'https://portal.example.com']);
        $this->assertTrue(CloudDomains::resolve('portal.example.com')?->is($domain));
    }

    #[Test]
    public function the_sync_runs_hourly_and_needs_configuration(): void
    {
        $events = collect($this->app->make(Schedule::class)->events())
            ->filter(fn ($event) => str_contains((string) $event->command, 'cloud-domains:sync'));

        $this->assertSame(['0 * * * *'], $events->pluck('expression')->values()->all());

        config(['cloud-domains.token' => null]);

        $this->artisan('cloud-domains:sync')->assertFailed();
    }

    #[Test]
    #[DataProvider('settings')]
    public function missing_configuration_is_reported_before_anything_is_saved(string $setting, ?string $value): void
    {
        config([$setting => $value]);

        $this->artisan('cloud-domains:sync')->assertFailed();
        $this->artisan('cloud-domains:status')->expectsOutputToContain('Missing')->assertFailed();

        try {
            $this->team()->addCustomDomain('portal.example.com');
            $this->fail('The domain was added.');
        } catch (MissingConfiguration) {
            $this->assertSame([0, 0], [DB::table('cloud_domains')->count(), DB::table('jobs')->count()]);
        }
    }

    #[Test]
    #[TestWith([null, 'env-1', 'Set LARAVEL_CLOUD_API_TOKEN.'])]
    #[TestWith(['token', ' ', 'Set LARAVEL_CLOUD_ENVIRONMENT_ID.'])]
    #[TestWith(['', null, 'Set LARAVEL_CLOUD_API_TOKEN and LARAVEL_CLOUD_ENVIRONMENT_ID.'])]
    public function errors_name_only_the_missing_settings(?string $token, ?string $environment, string $message): void
    {
        $domain = $this->team()->addCustomDomain('portal.example.com');
        config(['cloud-domains.token' => $token, 'cloud-domains.environment' => $environment]);
        $lifecycle = $this->app->make(DomainLifecycle::class);

        foreach ([
            fn () => $this->team()->addCustomDomain('other.example.com'),
            fn () => $lifecycle->process($domain),
            fn () => $lifecycle->refresh($domain),
            fn () => $lifecycle->poll(),
            fn () => (new WakeDomains(0))->handle($lifecycle),
        ] as $callback) {
            try {
                $callback();
                $this->fail('Nothing was reported.');
            } catch (MissingConfiguration $e) {
                $this->assertSame($message, $e->getMessage());
            }
        }

        $this->assertSame(1, Artisan::call('cloud-domains:sync'));
        $this->assertSame("ERROR  {$message}", trim(Artisan::output()));
    }

    #[Test]
    #[TestWith(['env-1', 'env-2', 'env-1'])]
    #[TestWith([null, 'env-2', 'env-2'])]
    #[TestWith(['', 'env-2', 'env-2'])]
    #[TestWith([" \t ", 'env-2', 'env-2'])]
    #[TestWith(['env-1', null, 'env-1'])]
    #[TestWith([null, null, null])]
    public function the_environment_id_has_a_fallback(?string $id, ?string $uuid, ?string $expected): void
    {
        $before = $_SERVER;
        unset($_SERVER['LARAVEL_CLOUD_ENVIRONMENT_ID'], $_SERVER['LARAVEL_CLOUD_ENV_UUID']);
        $_SERVER += array_filter(['LARAVEL_CLOUD_ENVIRONMENT_ID' => $id, 'LARAVEL_CLOUD_ENV_UUID' => $uuid], is_string(...));

        try {
            $this->assertSame($expected, (require __DIR__.'/../config/cloud-domains.php')['environment']);
        } finally {
            $_SERVER = $before;
        }
    }

    #[Test]
    #[DataProvider('settings')]
    public function jobs_change_nothing_when_configuration_is_missing(string $setting, ?string $value): void
    {
        $lifecycle = $this->app->make(DomainLifecycle::class);
        $provisioning = $this->team()->addCustomDomain('new.example.com');
        $pending = $this->team()->addCustomDomain('pending.example.com');
        $pending->update(['state' => DomainState::PendingDns, 'cloud_id' => 'domain-1']);
        $before = DB::table('cloud_domains')->orderBy('id')->get();

        Http::fake();
        config([$setting => $value]);

        foreach ([
            fn () => $lifecycle->process($provisioning),
            fn () => $lifecycle->refresh($pending),
            fn () => $lifecycle->poll(),
        ] as $job) {
            try {
                $job();
                $this->fail('The job ran.');
            } catch (MissingConfiguration) {
                $this->assertEquals($before, DB::table('cloud_domains')->orderBy('id')->get());
            }
        }

        Http::assertNothingSent();
    }

    /**
     * @return iterable<string, array{string, string|null}>
     */
    public static function settings(): iterable
    {
        foreach (['token', 'environment'] as $setting) {
            yield $setting => ["cloud-domains.{$setting}", null];
            yield "blank {$setting}" => ["cloud-domains.{$setting}", " \t "];
        }
    }

    #[Test]
    public function a_list_that_exceeds_the_page_limit_needs_operator_attention(): void
    {
        $domain = $this->team()->addCustomDomain('portal.example.com');
        $domain->update(['state' => DomainState::Active, 'cloud_id' => 'domain-1']);
        Http::fake(['*' => Http::response(['data' => [], 'links' => ['next' => 'more']])]);

        $this->app->make(DomainLifecycle::class)->poll();

        Http::assertSentCount(100);
        $this->assertTrue($domain->refresh()->isActive());
        $this->assertSame(OperatorError::PaginationLimitExceeded, $domain->operator_error);
        $this->artisan('cloud-domains:status')->expectsOutputToContain('100 pages')->assertFailed();
    }

    #[Test]
    public function a_partial_list_cannot_confirm_removal(): void
    {
        $domain = $this->team()->addCustomDomain('portal.example.com');
        $domain->update(['state' => DomainState::Removing, 'cloud_id' => 'domain-1']);
        Http::fake([
            '*/domains/domain-1' => Http::response(status: 404),
            '*' => Http::response(['data' => [], 'links' => ['next' => 'more']]),
        ]);

        $this->app->make(DomainLifecycle::class)->process($domain);

        Http::assertSent(fn (Request $request) => $request->method() === 'DELETE');
        Http::assertSentCount(101);
        $this->assertSame(DomainState::Removing, $domain->refresh()->state);
        $this->assertSame(OperatorError::PaginationLimitExceeded, $domain->operator_error);
        $this->expectException(HostnameUnavailable::class);
        $this->team()->addCustomDomain($domain->hostname);
    }

    #[Test]
    public function a_list_can_end_on_page_100(): void
    {
        Http::fake([
            '*page=100' => Http::response(['data' => []]),
            '*' => Http::response(['data' => [], 'links' => ['next' => 'more']]),
        ]);

        $this->assertTrue($this->app->make(CloudClient::class)->list('env-1')->ok());
        Http::assertSentCount(100);
    }

    #[Test]
    public function the_status_command_shows_problems_to_the_operator(): void
    {
        Http::fake(['*' => Http::response(['data' => []])]);
        $domain = $this->team()->addCustomDomain('portal.example.com');

        $this->artisan('cloud-domains:status')->assertSuccessful();

        $domain->update(['operator_error' => OperatorError::Unauthorized]);

        $this->artisan('cloud-domains:status')
            ->expectsOutputToContain('portal.example.com')
            ->doesntExpectOutputToContain('secret-api-token')
            ->assertFailed();

        $domain->update(['operator_error' => OperatorError::EnvironmentMismatch]);

        $this->artisan('cloud-domains:status')
            ->expectsOutputToContain('This domain belongs to another environment than the one your application uses.')
            ->assertFailed();
    }

    #[Test]
    #[TestWith([200, 'Connected', 0])]
    #[TestWith([401, 'Laravel Cloud refused the request. Check the token\'s expiry and permissions, and your organization\'s billing.', 1])]
    #[TestWith([403, 'Laravel Cloud refused the request. Check the token\'s expiry and permissions, and your organization\'s billing.', 1])]
    #[TestWith([404, 'The token can\'t reach the environment.', 1])]
    #[TestWith([422, 'Laravel Cloud rejected the request. Update this package, or report the problem.', 1])]
    #[TestWith([429, 'No answer. Try again later.', 0])]
    #[TestWith([500, 'No answer. Try again later.', 0])]
    #[TestWith([null, 'No answer. Try again later.', 0])]
    public function the_status_command_tests_the_connection(?int $status, string $text, int $exit): void
    {
        $this->team()->addCustomDomain('portal.example.com');
        $before = [DB::table('cloud_domains')->get(), DB::table('jobs')->get()];

        Event::fake([DomainNeedsOperator::class]);
        Http::fake(['*' => $status === null ? Http::failedConnection() : Http::response(['data' => []], $status)]);

        $this->assertSame($exit, Artisan::call('cloud-domains:status'));
        $this->assertMatchesRegularExpression('/^ *Laravel Cloud \.* '.preg_quote($text, '/').' *$/m', Artisan::output());

        Http::assertSentCount(1);
        Http::assertSent(fn (Request $request) => $request->method() === 'GET'
            && str_starts_with($request->url(), 'https://cloud.laravel.com/api/environments/env-1/domains'));
        Event::assertNotDispatched(DomainNeedsOperator::class);
        $this->assertEquals($before, [DB::table('cloud_domains')->get(), DB::table('jobs')->get()]);
    }

    #[Test]
    #[DataProvider('settings')]
    public function the_status_command_sends_nothing_when_a_setting_is_missing(string $setting, ?string $value): void
    {
        Http::fake();
        config([$setting => $value]);

        $this->artisan('cloud-domains:status')->expectsOutputToContain('Not checked')->assertFailed();

        Http::assertNothingSent();
    }

    #[Test]
    public function the_first_owner_to_add_a_hostname_holds_it_until_removal(): void
    {
        $fake = CloudDomains::fake();
        [$first, $second] = [$this->team(), $this->team()];
        $domain = $first->addCustomDomain('portal.example.com');

        $this->assertTrue($first->addCustomDomain('PORTAL.example.com')->is($domain));
        $this->assertUnavailable(fn () => $second->addCustomDomain('portal.example.com'));

        $fake->provision($domain);
        $domain->remove();

        $this->assertUnavailable(fn () => $second->addCustomDomain('portal.example.com'));

        $fake->finishRemoval($domain);

        $this->assertEquals($second->id, $second->addCustomDomain('portal.example.com')->owner_id);
    }

    #[Test]
    public function owners_of_another_kind_with_the_same_key_stay_apart(): void
    {
        $team = $this->team();
        $account = Account::query()->findOrFail($team->id);
        $team->addCustomDomain('example.com', new DomainOptions(wildcard: true));

        $this->assertUnavailable(fn () => $account->addCustomDomain('example.com'));
        $this->assertUnavailable(fn () => $account->addCustomDomain('shop.example.com'));
        $this->assertSame(0, $account->customDomains()->count());
    }

    #[Test]
    public function every_migration_is_published_only_once(): void
    {
        $published = [];

        foreach (array_keys(ServiceProvider::pathsToPublish(CloudDomainsServiceProvider::class)) as $path) {
            array_push($published, ...(is_dir($path) ? (array) glob($path.'/*.php') : [$path]));
        }

        $names = array_values(array_filter(array_map(basename(...), $published), fn (string $name) => $name !== 'cloud-domains.php'));

        $this->assertSame(array_map(basename(...), (array) glob(__DIR__.'/../database/migrations/*.php')), $names);
    }

    #[Test]
    public function domains_that_overlap_are_refused(): void
    {
        foreach (self::fixture('options.json')['overlaps'] as $case) {
            foreach (['same_owner', 'other_owner'] as $who) {
                Domain::query()->delete();
                $first = $this->team();
                $first->addCustomDomain($case['existing']['hostname'], self::domainOptions($case['existing']['options']));

                $error = null;

                try {
                    ($who === 'same_owner' ? $first : $this->team())
                        ->addCustomDomain($case['added']['hostname'], self::domainOptions($case['added']['options']));
                } catch (HostnameUnavailable) {
                    $error = 'hostname_unavailable';
                }

                $this->assertSame($case[$who], $error, $who.': '.json_encode($case));
                $this->assertSame($error === null ? 2 : 1, Domain::query()->count());
            }
        }
    }

    #[Test]
    public function a_host_resolves_to_the_closest_domain_that_covers_it(): void
    {
        $fake = CloudDomains::fake();

        foreach (self::fixture('options.json')['resolving'] as $case) {
            Domain::query()->delete();
            $team = $this->team();

            foreach ($case['claims'] as $claim) {
                $fake->activate($team->addCustomDomain($claim['hostname'], self::domainOptions($claim['options'])));
            }

            foreach ($case['matches'] as $host => $hostname) {
                $this->assertSame($hostname, CloudDomains::resolve($host)?->hostname, $host.': '.json_encode($case['claims']));
            }
        }
    }

    #[Test]
    public function a_wildcard_never_replaces_an_exact_domain_whose_owner_is_gone(): void
    {
        $fake = CloudDomains::fake();
        [$wildcard, $exact] = [$this->team(), $this->team()];

        // Both belong to one owner when they are added, as the rules require.
        $fake->activate($wildcard->addCustomDomain('example.com', new DomainOptions(wildcard: true)));
        $domain = $fake->activate($wildcard->addCustomDomain('shop.example.com'));
        $domain->update(['owner_id' => $exact->id]);
        $exact->delete();

        $this->assertNull(CloudDomains::resolve('shop.example.com'));
        $this->assertTrue(CloudDomains::resolve('other.example.com')?->owner->is($wildcard));
    }

    #[Test]
    public function a_zero_downtime_domain_resolves_once_it_is_pre_verified(): void
    {
        $fake = CloudDomains::fake();
        Event::fake([DomainPreVerified::class, DomainActivated::class, DomainDeactivated::class]);

        $domain = $fake->provision($this->team()->addCustomDomain('portal.example.com', new DomainOptions(zeroDowntime: true)));

        $this->assertSame(DomainState::PreVerifying, $domain->state);
        $this->assertSame(['ownership', 'certificate'], array_column($domain->dnsRecords(), 'purpose'));
        $this->assertNull(CloudDomains::resolve('portal.example.com'));

        $fake->preVerify($domain);

        $this->assertSame(DomainState::PreVerified, $domain->state);
        $this->assertContains('origin', array_column($domain->dnsRecords(), 'purpose'));
        $this->assertTrue(CloudDomains::resolve('portal.example.com')?->is($domain));
        Event::assertDispatchedTimes(DomainPreVerified::class, 1);

        $domain->remove();

        $this->assertNull(CloudDomains::resolve('portal.example.com'));
        Event::assertNotDispatched(DomainActivated::class);
        Event::assertNotDispatched(DomainDeactivated::class);
    }

    #[Test]
    public function the_fake_supports_every_option(): void
    {
        $fake = CloudDomains::fake();
        $options = new DomainOptions(true, Cloudflare::Proxy, WwwRedirect::RootToWww, true);
        $domain = $this->team()->addCustomDomain('portal.example.com', $options);

        $this->assertSame(DomainState::PreVerified, $fake->preVerify($domain)->state);
        $this->assertTrue($fake->activate($domain)->isActive());
        $this->assertSame(
            ['_acme-challenge.portal.example.com', 'portal.example.com', '_acme-challenge.www.portal.example.com', 'www.portal.example.com', '*.portal.example.com'],
            array_column($domain->dnsRecords(), 'name'),
        );

        $this->expectException(InvalidArgumentException::class);
        $fake->preVerify($this->team()->addCustomDomain('example.org'));
    }

    #[Test]
    public function asking_for_a_check_works_before_the_switch(): void
    {
        $domain = $this->team()->addCustomDomain('portal.example.com', new DomainOptions(zeroDowntime: true));
        $domain->update(['state' => DomainState::PreVerifying, 'cloud_id' => 'domain-1', 'next_check_at' => null]);
        DB::table('jobs')->delete();

        Http::fake(['*/domains/domain-1/verify' => Http::response(self::fixture('cloud/domain-pre-verified.json'))]);
        $domain->verify();
        $this->artisan('queue:work', ['--once' => true]);

        $this->assertSame(DomainState::PreVerified, $domain->refresh()->state);
    }

    #[Test]
    public function adding_a_domain_again_keeps_its_options(): void
    {
        $team = $this->team();
        $domain = $team->addCustomDomain('portal.example.com', new DomainOptions(wildcard: true));

        $again = $team->addCustomDomain('portal.example.com');

        $this->assertTrue($again->is($domain));
        $this->assertTrue($again->wildcard);
    }

    #[Test]
    public function adding_a_domain_creates_it_without_waiting_for_the_sync(): void
    {
        CloudDomains::fake();
        $domain = $this->team()->addCustomDomain('portal.example.com');

        $this->work();

        $this->assertSame(['A'], array_column($domain->refresh()->dnsRecords(), 'type'));
    }

    #[Test]
    public function a_new_domain_is_due_again_at_the_next_sync(): void
    {
        $this->travelTo('2026-01-01 00:00:20');

        $domain = CloudDomains::fake()->provision($this->team()->addCustomDomain('portal.example.com'));
        $this->app->make(DomainLifecycle::class)->poll();

        $this->assertSame('00:01:00', $domain->refresh()->next_check_at?->toTimeString());
    }

    #[Test]
    #[TestWith(['00:00:20', '00:00:20', '00:01:01'])]
    #[TestWith(['00:00:20', '00:01:00', '00:01:01'])]
    #[TestWith(['00:00:20', '00:01:01', '00:02:01'])]
    #[TestWith(['00:01:00', '00:01:00', '00:02:01'])]
    #[TestWith(['00:05:20', '00:01:00', '00:06:01'])]
    #[TestWith(['00:00:01', '00:15:00', '00:15:01'])]
    #[TestWith(['00:00:00', '00:15:00', null])]
    #[TestWith(['00:00:30', '00:15:30', null])]
    #[TestWith(['00:00:30', '01:00:30', null])]
    public function a_wake_runs_just_after_a_minute_starts_and_never_waits_over_15_minutes(string $now, string $due, ?string $runs): void
    {
        $this->travelTo("2026-01-01 {$now}");

        WakeDomains::arm(Carbon::parse("2026-01-01 {$due}"));

        $this->assertSame($runs === null ? [] : [$runs], $this->wakes());
    }

    #[Test]
    public function wakes_for_the_same_minute_are_queued_once(): void
    {
        $this->travelTo('2026-01-01 00:00:01');
        WakeDomains::arm(Carbon::parse('2026-01-01 00:15:00'));

        // The lock lasts as long as the longest delay.
        $this->travelTo('2026-01-01 00:14:59');
        WakeDomains::arm(Carbon::parse('2026-01-01 00:15:00'));
        $this->assertSame(['00:15:01'], $this->wakes());

        $this->travelTo('2026-01-01 00:15:00');
        $this->work();
        $this->assertSame(['00:15:01'], $this->wakes());

        // A late worker still runs it. Nothing is due, so it queues nothing.
        $this->travelTo('2026-01-01 00:40:00');
        $this->work();
        $this->assertSame(0, DB::table('jobs')->count());
    }

    #[Test]
    public function a_wake_that_finds_work_queues_the_next_one(): void
    {
        $this->travelTo('2026-01-01 00:00:20');
        Http::fake(['*' => Http::response(status: 500)]);

        $this->team()->addCustomDomain('a.example.com');
        $this->team()->addCustomDomain('b.example.com');
        $this->assertSame(['00:01:01'], $this->wakes());

        // The jobs that adding queued are lost.
        DB::table('jobs')->where('payload', 'like', '%ProcessDomain%')->delete();
        $this->travel(6)->minutes();
        $this->work();

        // The checks failed, so they are due again in five minutes.
        Http::assertSentCount(2);
        $this->assertSame(['00:07:01', '00:12:01'], $this->wakes());

        $this->travelTo('2026-01-01 00:07:01');
        $this->work();
        $this->assertSame(['00:12:01'], $this->wakes());
    }

    #[Test]
    public function a_wake_is_queued_only_after_the_callers_transaction_commits(): void
    {
        $this->travelTo('2026-01-01 00:00:20');

        DB::beginTransaction();
        $this->team()->addCustomDomain('portal.example.com');
        $this->assertSame([], $this->wakes());
        DB::rollBack();

        $this->assertSame([], $this->wakes());

        // The rollback left no lock behind.
        DB::beginTransaction();
        $domain = $this->team()->addCustomDomain('portal.example.com');
        $this->assertSame([], $this->wakes());
        DB::commit();

        $this->assertSame(['00:01:01'], $this->wakes());

        DB::table('jobs')->delete();
        $this->travel(1)->minute();

        DB::transaction(function () use ($domain) {
            $domain->remove();
            $this->assertSame([], $this->wakes());
        });

        $this->assertSame(['00:02:01'], $this->wakes());
    }

    #[Test]
    public function asking_for_a_check_queues_a_wake(): void
    {
        $this->travelTo('2026-01-01 00:00:20');
        $domain = CloudDomains::fake()->activate($this->team()->addCustomDomain('portal.example.com'));
        DB::table('jobs')->delete();
        $this->travelTo('2026-01-01 01:00:20');

        $domain->verify();

        $this->assertSame(['01:01:01'], $this->wakes());
    }

    #[Test]
    public function a_connection_that_ignores_delays_does_not_loop(): void
    {
        config(['queue.default' => 'sync']);
        $this->travelTo('2026-01-01 00:00:20');

        $wakes = 0;
        Event::listen(function (JobProcessing $event) use (&$wakes) {
            $wakes += (int) ($event->job->resolveName() === WakeDomains::class);
            $this->assertLessThan(20, $wakes);
        });

        CloudDomains::fake();
        $domains = array_map(fn (string $name) => $this->team()->addCustomDomain("{$name}.example.com"), ['a', 'b', 'c']);

        foreach ($domains as $domain) {
            $this->assertSame(DomainState::PendingDns, $domain->refresh()->state);
        }

        // All of them are due at once.
        $this->travel(20)->minutes();
        $this->artisan('cloud-domains:sync')->assertSuccessful();
        $this->assertSame(['00:25:20'], Domain::query()->get()->map(fn (Domain $domain) => $domain->next_check_at?->toTimeString())->unique()->all());

        $domains[0]->remove();
        $this->assertModelMissing($domains[0]);
        $this->assertGreaterThan(0, $wakes);
    }

    private function assertUnavailable(callable $callback): void
    {
        try {
            $callback();
        } catch (HostnameUnavailable) {
            $this->addToAssertionCount(1);

            return;
        }

        $this->fail('The hostname was available.');
    }
}
