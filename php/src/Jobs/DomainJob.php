<?php

namespace Xavizera\CloudDomains\Jobs;

use DateTimeInterface;
use Illuminate\Bus\Queueable;
use Illuminate\Contracts\Queue\ShouldBeUniqueUntilProcessing;
use Illuminate\Contracts\Queue\ShouldQueue;
use Illuminate\Foundation\Bus\Dispatchable;
use Illuminate\Queue\InteractsWithQueue;
use Illuminate\Queue\Middleware\WithoutOverlapping;

/**
 * Locks only avoid repeated work here. DomainLifecycle keeps concurrent jobs correct without them,
 * and the next wake or sync picks up any job that is lost.
 *
 * @internal
 */
abstract class DomainJob implements ShouldBeUniqueUntilProcessing, ShouldQueue
{
    use Dispatchable, InteractsWithQueue, Queueable;

    // Below the 90 seconds after which Laravel's default queues hand a job to another worker.
    public int $timeout = 80;

    public int $maxExceptions = 1;

    public int $uniqueFor = 300;

    public function __construct()
    {
        $this->onConnection(config('cloud-domains.queue.connection'));
        $this->onQueue(config('cloud-domains.queue.name'));
    }

    abstract public function uniqueId(): string;

    public function retryUntil(): DateTimeInterface
    {
        return now()->addMinutes(5);
    }

    /**
     * @return list<object>
     */
    public function middleware(): array
    {
        return [
            (new WithoutOverlapping($this->uniqueId()))->releaseAfter(5)->expireAfter(180),
        ];
    }
}
