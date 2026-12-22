<?php

namespace Xavizera\CloudDomains\Tests;

use Closure;
use Illuminate\Http\Client\Request;
use Illuminate\Support\Facades\DB;
use Illuminate\Support\Facades\Event;
use Illuminate\Support\Facades\Http;
use PHPUnit\Framework\Attributes\Test;
use Throwable;
use Xavizera\CloudDomains\Dns\DnsResolver;
use Xavizera\CloudDomains\Domain;
use Xavizera\CloudDomains\DomainLifecycle;
use Xavizera\CloudDomains\Enums\DomainReason;
use Xavizera\CloudDomains\Enums\DomainState;
use Xavizera\CloudDomains\Events\DomainActivated;
use Xavizera\CloudDomains\Testing\FakeDnsResolver;

final class ConcurrencyTest extends TestCase
{
    private const WORKERS = 8;

    #[Test]
    public function a_removal_during_the_create_request_wins(): void
    {
        $domain = $this->proven();
        $requests = [];

        Http::fake(function (Request $request) use ($domain, &$requests) {
            $requests[] = [$request->method(), $request->header('Idempotency-Key')[0] ?? null];

            if (count($requests) === 1) {
                Domain::query()->findOrFail($domain->id)->remove();
            }

            return $request->method() === 'DELETE'
                ? Http::response(status: 204)
                : Http::response(self::fixture('cloud/domain-pending.json'));
        });

        $this->lifecycle()->process($domain);

        $domain = Domain::query()->findOrFail($domain->id);
        $this->assertSame([DomainState::Removing, null], [$domain->state, $domain->cloud_id]);

        $this->work();

        $key = $domain->id.'-1';
        $this->assertSame([['POST', $key], ['POST', $key], ['DELETE', null]], $requests);
        $this->assertModelMissing($domain);
    }

    #[Test]
    public function a_removal_during_a_poll_wins(): void
    {
        $domain = $this->proven();
        $domain->update(['state' => DomainState::PendingDns, 'cloud_id' => self::fixture('cloud/domain-verified.json')['data']['id']]);

        Event::fake([DomainActivated::class]);
        Http::fake(function () use ($domain) {
            Domain::query()->findOrFail($domain->id)->remove();

            return Http::response(self::fixture('cloud/list-verified.json'));
        });

        $this->lifecycle()->poll();

        $this->assertSame(DomainState::Removing, $domain->refresh()->state);
        Event::assertNotDispatched(DomainActivated::class);
    }

    #[Test]
    public function an_old_poll_cannot_touch_a_restarted_setup(): void
    {
        $id = self::fixture('cloud/domain-failed.json')['data']['id'];
        $domain = $this->proven();
        $domain->update(['state' => DomainState::PendingDns, 'cloud_id' => $id]);

        Http::fake(function () use ($domain) {
            Domain::query()->whereKey($domain->id)->update(['attempt' => 2, 'cloud_id' => 'new']);

            return Http::response(self::fixture('cloud/list-failed.json'));
        });

        $this->lifecycle()->poll();

        $domain->refresh();
        $this->assertSame([DomainState::PendingDns, null, 2], [$domain->state, $domain->reason, $domain->attempt]);
    }

    #[Test]
    public function a_stale_job_cannot_touch_a_new_claim(): void
    {
        Http::fake(['*' => Http::response(self::fixture('cloud/domain-pending.json'))]);

        $stale = $this->proven();
        Domain::query()->whereKey($stale->id)->delete();

        $new = $this->team()->addCustomDomain($stale->hostname);
        $before = $new->refresh()->getAttributes();

        $this->lifecycle()->process($stale);

        $this->assertSame($before, $new->refresh()->getAttributes());
        Http::assertNothingSent();
    }

    #[Test]
    public function parallel_workers_prove_a_hostname_only_once(): void
    {
        $domains = [];

        for ($i = 0; $i < self::WORKERS; $i++) {
            $domains[] = $this->team()->addCustomDomain('portal.example.com');
        }

        $this->parallel(function (int $worker) use ($domains) {
            $dns = new FakeDnsResolver;
            $dns->records[$domains[$worker]->challengeName()] = [$domains[$worker]->token];
            $this->app->instance(DnsResolver::class, $dns);

            Http::fake(['*' => Http::response(status: 503)]);

            $this->lifecycle()->process($domains[$worker]);
        });

        $this->assertSame(1, Domain::query()->where('state', DomainState::Provisioning)->whereNotNull('proven_hostname')->count());
        $this->assertSame(self::WORKERS - 1, Domain::query()
            ->where('state', DomainState::AwaitingOwnership)
            ->where('reason', DomainReason::HostnameUnavailable)
            ->count());
    }

    #[Test]
    public function parallel_requests_make_one_claim_per_owner(): void
    {
        $team = $this->team();

        $this->parallel(fn () => $team->addCustomDomain('portal.example.com'));

        $this->assertSame(1, Domain::query()->count());
    }

    private function proven(): Domain
    {
        $domain = $this->team()->addCustomDomain('portal.example.com');
        $domain->update(['state' => DomainState::Provisioning, 'proven_hostname' => $domain->hostname]);

        return $domain;
    }

    private function lifecycle(): DomainLifecycle
    {
        return $this->app->make(DomainLifecycle::class);
    }

    /**
     * Run the callback in several processes that start together.
     */
    private function parallel(Closure $callback): void
    {
        if (DB::connection()->getDriverName() === 'sqlite' || ! function_exists('pcntl_fork')) {
            $this->markTestSkipped('Needs MySQL, MariaDB or PostgreSQL, and pcntl.');
        }

        DB::disconnect();

        $start = microtime(true) + 0.3;
        $children = [];

        for ($worker = 0; $worker < self::WORKERS; $worker++) {
            $pid = pcntl_fork();

            if ($pid === 0) {
                $failed = 0;

                try {
                    DB::reconnect();
                    usleep((int) max(0, ($start - microtime(true)) * 1_000_000));
                    $callback($worker);
                } catch (Throwable $e) {
                    fwrite(STDERR, $e::class.': '.$e->getMessage().PHP_EOL);
                    $failed = 1;
                }

                // Leave without running PHPUnit's shutdown code in the child.
                DB::disconnect();
                posix_kill(posix_getpid(), $failed ? SIGTERM : SIGKILL);
            }

            $children[] = $pid;
        }

        $signals = [];

        foreach ($children as $pid) {
            pcntl_waitpid($pid, $status);
            $signals[] = pcntl_wtermsig($status);
        }

        DB::reconnect();

        $this->assertSame(array_fill(0, self::WORKERS, SIGKILL), $signals, 'A worker failed.');
    }
}
