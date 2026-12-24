<?php

namespace Xavizera\CloudDomains\Tests;

use Closure;
use Illuminate\Http\Client\Request;
use Illuminate\Support\Facades\DB;
use Illuminate\Support\Facades\Event;
use Illuminate\Support\Facades\Http;
use PHPUnit\Framework\Attributes\Test;
use PHPUnit\Framework\Attributes\TestWith;
use ReflectionMethod;
use Throwable;
use Xavizera\CloudDomains\Domain;
use Xavizera\CloudDomains\DomainLifecycle;
use Xavizera\CloudDomains\DomainOptions;
use Xavizera\CloudDomains\Enums\DomainReason;
use Xavizera\CloudDomains\Enums\DomainState;
use Xavizera\CloudDomains\Enums\OperatorError;
use Xavizera\CloudDomains\Enums\WwwRedirect;
use Xavizera\CloudDomains\Events\DomainActivated;
use Xavizera\CloudDomains\Events\DomainDeactivated;
use Xavizera\CloudDomains\Events\DomainNeedsAttention;
use Xavizera\CloudDomains\Events\DomainNeedsOperator;
use Xavizera\CloudDomains\Exceptions\HostnameUnavailable;

final class ConcurrencyTest extends TestCase
{
    private const WORKERS = 8;

    #[Test]
    public function a_removal_during_the_create_request_wins(): void
    {
        $domain = $this->team()->addCustomDomain('portal.example.com');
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
        $domain = $this->team()->addCustomDomain('portal.example.com');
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
    public function an_old_poll_does_not_report_the_same_loss_of_readiness_twice(): void
    {
        $domain = $this->team()->addCustomDomain('portal.example.com');
        $domain->update(['state' => DomainState::Active, 'cloud_id' => self::fixture('cloud/domain-verified.json')['data']['id']]);

        Event::fake([DomainNeedsAttention::class]);
        Http::fake(function () use ($domain) {
            $domain->update(['reason' => DomainReason::NotReady]);

            return Http::response(self::fixture('cloud/list-origin-lost.json'));
        });

        $this->lifecycle()->poll();

        Event::assertNotDispatched(DomainNeedsAttention::class);
    }

    #[Test]
    public function an_old_poll_compares_an_operator_error_with_the_one_stored(): void
    {
        $domain = $this->team()->addCustomDomain('portal.example.com');
        $domain->update(['state' => DomainState::Active, 'cloud_id' => 'domain-1']);
        $meanwhile = OperatorError::Unauthorized;

        Event::fake([DomainNeedsOperator::class]);
        Http::fake(function () use ($domain, &$meanwhile) {
            Domain::query()->findOrFail($domain->id)->update(['operator_error' => $meanwhile]);

            return Http::response(status: 401);
        });

        $this->lifecycle()->poll();

        Event::assertNotDispatched(DomainNeedsOperator::class);

        // The poll reads "unauthorized", but the error is cleared before it writes that again.
        $domain->refresh()->update(['next_check_at' => now()]);
        $meanwhile = null;
        $this->lifecycle()->poll();

        Event::assertDispatchedTimes(DomainNeedsOperator::class, 1);
    }

    #[Test]
    public function the_operator_event_comes_last_and_only_after_the_commit(): void
    {
        $domain = $this->team()->addCustomDomain('portal.example.com');
        $events = [];
        Event::listen('Xavizera\\CloudDomains\\Events\\*', function (string $event) use (&$events) {
            $events[] = $event;
        });
        $update = fn () => (new ReflectionMethod(DomainLifecycle::class, 'update'))->invoke(
            $this->lifecycle(),
            $domain->refresh(),
            ['operator_error' => OperatorError::Unauthorized],
            [DomainDeactivated::class, DomainNeedsAttention::class],
        );

        DB::beginTransaction();
        $this->assertTrue($update());
        $this->assertSame([], $events);
        DB::rollBack();

        $this->assertSame([], $events);

        $this->assertTrue($update());
        $this->assertSame([DomainDeactivated::class, DomainNeedsAttention::class, DomainNeedsOperator::class], $events);
    }

    #[Test]
    public function a_readiness_change_does_not_hide_a_confirmed_deletion(): void
    {
        $domain = $this->team()->addCustomDomain('portal.example.com');
        $domain->update(['state' => DomainState::Active, 'cloud_id' => 'domain-1']);
        Event::fake([DomainDeactivated::class, DomainNeedsAttention::class]);
        Http::fake([
            '*/domains/domain-1' => function () use ($domain) {
                $domain->update(['reason' => DomainReason::NotReady]);

                return Http::response(status: 404);
            },
            '*' => Http::response(['data' => []]),
        ]);

        $this->lifecycle()->poll();

        $this->assertSame(DomainState::NeedsAttention, $domain->refresh()->state);
        $this->assertSame(DomainReason::SetupFailed, $domain->reason);
        Event::assertDispatchedTimes(DomainDeactivated::class, 1);
        Event::assertDispatchedTimes(DomainNeedsAttention::class, 1);
    }

    #[Test]
    public function an_old_poll_cannot_touch_a_restarted_setup(): void
    {
        $id = self::fixture('cloud/domain-failed.json')['data']['id'];
        $domain = $this->team()->addCustomDomain('portal.example.com');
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

        $stale = $this->team()->addCustomDomain('portal.example.com');
        Domain::query()->whereKey($stale->id)->delete();

        $new = $this->team()->addCustomDomain($stale->hostname);
        $before = $new->refresh()->getAttributes();

        $this->lifecycle()->process($stale);

        $this->assertSame($before, $new->refresh()->getAttributes());
        Http::assertNothingSent();
    }

    #[Test]
    public function parallel_owners_get_a_hostname_only_once(): void
    {
        $teams = array_map(fn () => $this->team(), range(1, self::WORKERS));

        $this->parallel(function (int $worker) use ($teams) {
            try {
                $domain = $teams[$worker]->addCustomDomain('portal.example.com');

                $this->assertEquals($teams[$worker]->id, $domain->owner_id);
            } catch (HostnameUnavailable) {
                DB::table('teams')->where('id', $teams[$worker]->id)->update(['name' => 'refused']);
            }
        });

        $this->assertSame(1, Domain::query()->count());
        $this->assertSame(1, DB::table('jobs')->where('payload', 'like', '%ProcessDomain%')->count());
        $this->assertCount(1, $this->wakes());
        $this->assertSame(self::WORKERS - 1, DB::table('teams')->where('name', 'refused')->count());
        $this->assertNull(DB::table('teams')->where('id', Domain::query()->value('owner_id'))->value('name'));
    }

    /**
     * Half of the owners add a domain that covers the name which the other half adds.
     */
    #[Test]
    #[TestWith([true])]
    #[TestWith([false])]
    public function parallel_owners_never_get_domains_that_overlap(bool $wildcard): void
    {
        $teams = array_map(fn () => $this->team(), range(1, self::WORKERS));
        $covering = $wildcard ? new DomainOptions(wildcard: true) : new DomainOptions(wwwRedirect: WwwRedirect::WwwToRoot);

        $this->parallel(function (int $worker) use ($teams, $covering) {
            try {
                $worker % 2 === 0
                    ? $teams[$worker]->addCustomDomain('example.com', $covering)
                    : $teams[$worker]->addCustomDomain('www.example.com');
            } catch (HostnameUnavailable) {
                //
            }
        });

        $this->assertSame(1, Domain::query()->count());
    }

    #[Test]
    public function parallel_owners_can_add_different_hostnames(): void
    {
        $teams = array_map(fn () => $this->team(), range(1, self::WORKERS));

        $this->parallel(function (int $worker) use ($teams) {
            for ($i = 0; $i < 10; $i++) {
                $teams[$worker]->addCustomDomain("tenant{$worker}-{$i}.example", new DomainOptions(wildcard: $i % 2 === 0));
            }
        });

        $this->assertSame(self::WORKERS * 10, Domain::query()->count());
    }

    #[Test]
    public function parallel_requests_make_one_domain_per_owner(): void
    {
        $team = $this->team();

        $this->parallel(fn () => $team->addCustomDomain('portal.example.com'));

        $this->assertSame(1, Domain::query()->count());
    }

    /**
     * On MySQL, a transaction keeps reading rows as they were when it started.
     */
    #[Test]
    public function a_removal_inside_a_transaction_sees_other_changes(): void
    {
        $this->needsAnotherConnection();
        $domain = $this->team()->addCustomDomain('portal.example.com');

        if (DB::getDriverName() === 'mariadb') {
            // MariaDB can refuse to lock a changed row. MySQL never does.
            DB::statement('set session innodb_snapshot_isolation = off');
        }

        DB::transaction(function () use ($domain) {
            Domain::query()->findOrFail($domain->id);
            DB::connection('other')->table('cloud_domains')->where('id', $domain->id)->update(['state' => 'active']);

            $domain->remove();
        });

        DB::purge('other');
        $this->assertSame(DomainState::Removing, $domain->refresh()->state);
    }

    /**
     * The search below a wildcard reads every hostname. It must not lock the rows that jobs change.
     */
    #[Test]
    public function adding_a_wildcard_does_not_block_unrelated_domains(): void
    {
        $this->needsAnotherConnection();
        $domain = $this->team()->addCustomDomain('portal.example.com');
        DB::connection('other')->statement(DB::getDriverName() === 'pgsql' ? "set lock_timeout = '1s'" : 'set session innodb_lock_wait_timeout = 1');

        DB::transaction(function () use ($domain) {
            $this->team()->addCustomDomain('example.org', new DomainOptions(wildcard: true));

            DB::connection('other')->table('cloud_domains')->where('id', $domain->id)->update(['state' => 'removing']);
        });

        DB::purge('other');
        $this->assertSame(DomainState::Removing, $domain->refresh()->state);
    }

    /**
     * On MySQL, a transaction keeps reading rows as they were when it started.
     */
    #[Test]
    public function an_add_inside_a_transaction_sees_other_domains(): void
    {
        $this->needsAnotherConnection();
        [$first, $second] = [$this->team(), $this->team()];

        if (DB::getDriverName() === 'mariadb') {
            // MariaDB can refuse to lock a changed row. MySQL never does.
            DB::statement('set session innodb_snapshot_isolation = off');
        }

        DB::transaction(function () use ($first, $second) {
            $this->assertSame(0, Domain::query()->count());

            config(['cloud-domains.database' => 'other']);
            $first->addCustomDomain('example.com', new DomainOptions(wildcard: true));
            config(['cloud-domains.database' => null]);

            try {
                $second->addCustomDomain('shop.example.com');
                $this->fail('The hostname was available.');
            } catch (HostnameUnavailable) {
                //
            }
        });

        DB::purge('other');
        $this->assertSame(1, Domain::query()->count());
    }

    private function needsAnotherConnection(): void
    {
        if (DB::getDriverName() === 'sqlite') {
            $this->markTestSkipped('Needs MySQL, MariaDB or PostgreSQL.');
        }

        // Models save through the connection's name, so a copy of the first one's name would use that one.
        config(['database.connections.other' => [...DB::connection()->getConfig(), 'name' => 'other']]);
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
                posix_kill(posix_getpid(), $failed ? SIGABRT : SIGKILL);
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
