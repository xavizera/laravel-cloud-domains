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
    public function a_domain_goes_from_claim_to_removal(): void
    {
        $fake = CloudDomains::fake();
        Event::fake([DomainActivated::class, DomainDeactivated::class, DomainRemoved::class]);

        $team = $this->team();
        $domain = $team->addCustomDomain('Portal.Example.com');

        $this->assertSame('portal.example.com', $domain->hostname);
        $this->assertSame(DomainState::AwaitingOwnership, $domain->state);
        $this->assertSame([
            ['type' => 'TXT', 'name' => '_tenant-verify.portal.example.com', 'value' => $domain->token, 'purpose' => 'ownership'],
        ], array_map(fn ($record) => $record->toArray(), $domain->dnsRecords()));
        $this->assertTrue($team->customDomains->first()->is($domain));

        $fake->verifyOwnership($domain);

        $this->assertTrue($domain->isVerified());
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
    public function an_expired_claim_never_passes_on_its_token(): void
    {
        $team = $this->team();
        $old = $team->addCustomDomain('portal.example.com');

        $this->travel(48)->hours();

        $new = $team->addCustomDomain('portal.example.com');

        $this->assertNotSame($old->id, $new->id);
        $this->assertNotSame($old->token, $new->token);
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

        CloudDomains::fake()->verifyOwnership($domain = $this->team()->addCustomDomain('portal.example.com'));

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
        $domain->verify();

        $payload = (string) DB::table('jobs')->value('payload');

        $this->assertStringContainsString($domain->id, $payload);
        $this->assertStringNotContainsString($domain->token, $payload);
        $this->assertStringNotContainsString('secret-api-token', $payload);

        $domain->forceFill(['operator_error' => OperatorError::Unauthorized]);

        $this->assertStringNotContainsString($domain->token, (string) json_encode($domain));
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
    public function a_missing_environment_is_reported_when_adding(): void
    {
        config(['cloud-domains.environment' => null]);

        $this->expectException(MissingConfiguration::class);

        $this->team()->addCustomDomain('portal.example.com');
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
    public function only_the_first_owner_to_prove_a_hostname_gets_it(): void
    {
        $fake = CloudDomains::fake();
        $first = $this->team()->addCustomDomain('portal.example.com');
        $second = $this->team()->addCustomDomain('portal.example.com');

        $fake->verifyOwnership($second);
        $fake->verifyOwnership($first);

        $this->assertTrue($second->isVerified());
        $this->assertFalse($first->isVerified());
        $this->assertSame(DomainReason::HostnameUnavailable, $first->reason);

        $this->expectException(HostnameUnavailable::class);
        $this->team()->addCustomDomain('portal.example.com');
    }
}
