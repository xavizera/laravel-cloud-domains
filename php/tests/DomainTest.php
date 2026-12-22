<?php

namespace Xavizera\CloudDomains\Tests;

use Illuminate\Console\Scheduling\Schedule;
use Illuminate\Http\Client\Request;
use Illuminate\Support\Facades\DB;
use Illuminate\Support\Facades\Event;
use Illuminate\Support\Facades\Http;
use Illuminate\Support\Facades\Route;
use PHPUnit\Framework\Attributes\DataProvider;
use PHPUnit\Framework\Attributes\Test;
use Xavizera\CloudDomains\Cloud\Action;
use Xavizera\CloudDomains\Cloud\CloudClient;
use Xavizera\CloudDomains\CloudDomains;
use Xavizera\CloudDomains\Domain;
use Xavizera\CloudDomains\DomainLifecycle;
use Xavizera\CloudDomains\Enums\DomainReason;
use Xavizera\CloudDomains\Enums\DomainState;
use Xavizera\CloudDomains\Enums\OperatorError;
use Xavizera\CloudDomains\Events\DomainActivated;
use Xavizera\CloudDomains\Events\DomainDeactivated;
use Xavizera\CloudDomains\Events\DomainRemoved;
use Xavizera\CloudDomains\Exceptions\HostnameUnavailable;
use Xavizera\CloudDomains\Exceptions\InvalidHostname;
use Xavizera\CloudDomains\Exceptions\MissingConfiguration;
use Xavizera\CloudDomains\Http\Middleware\ResolveCustomDomain;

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
    public function cleaning_up_failed_setups_keeps_previously_active_domains(): void
    {
        $fake = CloudDomains::fake();
        $team = $this->team();
        $failed = $fake->fail($team->addCustomDomain('failed.example.com'));
        $retried = $fake->fail($team->addCustomDomain('retried.example.com'));
        $active = $fake->activate($team->addCustomDomain('portal.example.com'));
        $this->app->make(CloudClient::class)->delete((string) $active->cloud_id);

        $this->travel(1)->day();
        $this->app->make(DomainLifecycle::class)->poll();
        $this->assertSame(DomainState::NeedsAttention, $active->refresh()->state);

        $this->travel(8)->days();
        $eligible = Domain::query()
            ->where('state', DomainState::NeedsAttention)
            ->whereNull('activated_at')
            ->where('updated_at', '<', now()->subWeek());

        foreach ((clone $eligible)->select('id')->lazyById() as $candidate) {
            if ($candidate->is($retried)) {
                $retried->verify();
                $fake->activate($retried);
            }

            $candidate->getConnection()->transaction(function () use ($eligible, $candidate) {
                (clone $eligible)->lockForUpdate()->find($candidate->id)?->remove();
            }, attempts: 3);
        }

        $this->assertSame(DomainState::Removing, $failed->refresh()->state);
        $this->assertSame(DomainState::Active, $retried->refresh()->state);
        $this->assertSame(DomainState::NeedsAttention, $active->refresh()->state);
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

    #[Test]
    public function the_create_request_matches_the_specification(): void
    {
        Http::fake(['*' => Http::response(self::fixture('cloud/domain-pending.json'))]);

        $this->app->make(CloudClient::class)->create('env-1', 'portal.example.com', 'claim-1');

        Http::assertSent(function (Request $request) {
            $this->assertSame('https://cloud.laravel.com/api/environments/env-1/domains', $request->url());
            $this->assertSame(['claim-1'], $request->header('Idempotency-Key'));
            $this->assertSame(['Bearer secret-api-token'], $request->header('Authorization'));
            $this->assertSame([
                'name' => 'portal.example.com',
                'www_redirect' => null,
                'wildcard_enabled' => false,
                'allow_downtime' => true,
                'cloudflare_strategy' => 'none',
                'verification_method' => 'real_time',
            ], $request->data());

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
        $this->assertSame(Action::Retry, $client->create('env-1', 'portal.example.com', 'key')->action);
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
    }

    #[Test]
    public function the_sync_runs_every_minute_and_needs_configuration(): void
    {
        $events = collect($this->app->make(Schedule::class)->events())
            ->filter(fn ($event) => str_contains((string) $event->command, 'cloud-domains:sync'));

        $this->assertSame(['* * * * *'], $events->pluck('expression')->values()->all());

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
        $domain = $this->team()->addCustomDomain('portal.example.com');

        $this->artisan('cloud-domains:status')->assertSuccessful();

        $domain->update(['operator_error' => OperatorError::Unauthorized]);

        $this->artisan('cloud-domains:status')
            ->expectsOutputToContain('portal.example.com')
            ->doesntExpectOutputToContain('secret-api-token')
            ->assertFailed();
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
