<?php

namespace Xavizera\CloudDomains\Jobs;

use DateTimeInterface;
use Illuminate\Bus\Queueable;
use Illuminate\Contracts\Queue\ShouldBeUnique;
use Illuminate\Contracts\Queue\ShouldQueue;
use Illuminate\Foundation\Bus\Dispatchable;
use Illuminate\Queue\InteractsWithQueue;
use Illuminate\Support\Carbon;
use Xavizera\CloudDomains\Domain;
use Xavizera\CloudDomains\DomainLifecycle;

/**
 * Queues the checks that are due at the start of a minute.
 *
 * It holds its lock until it finishes. A connection that ignores delays would otherwise run it inside itself.
 *
 * @internal
 */
final class WakeDomains implements ShouldBeUnique, ShouldQueue
{
    use Dispatchable, InteractsWithQueue, Queueable;

    // The longest delay that Amazon SQS accepts.
    private const MAX_DELAY = 15 * 60;

    public int $timeout = 80;

    public int $tries = 3;

    public int $backoff = 10;

    // Longer than the longest delay and every try together.
    public int $uniqueFor = 20 * 60;

    /**
     * @param  int  $minute  The Unix time at which the minute starts.
     */
    public function __construct(public readonly int $minute)
    {
        $this->onConnection(config('cloud-domains.queue.connection'));
        $this->onQueue(config('cloud-domains.queue.name'));
    }

    /**
     * Queue a wake for a check that is due at the given time, unless that is too far away for a delayed job.
     */
    public static function arm(DateTimeInterface $due): void
    {
        // Take the lock after the commit too, so a transaction that rolls back can't hide another one's wake.
        (new Domain)->getConnection()->afterCommit(function () use ($due) {
            $now = Carbon::now()->getTimestamp();
            $minute = 60 * max((int) ceil($due->getTimestamp() / 60), intdiv($now, 60) + 1);

            // Some queues round delays, so a second more keeps the wake from running early.
            $runAt = $minute + 1;

            if ($runAt - $now <= self::MAX_DELAY) {
                self::dispatch($minute)->delay(Carbon::createFromTimestamp($runAt));
            }
        });
    }

    public function handle(DomainLifecycle $lifecycle): void
    {
        if ($lifecycle->dispatchDue()) {
            self::arm(Carbon::now());
        }
    }

    public function uniqueId(): string
    {
        return (string) $this->minute;
    }
}
