<?php

namespace Xavizera\CloudDomains\Jobs;

use Xavizera\CloudDomains\DomainLifecycle;

/**
 * @internal
 */
final class PollDomains extends DomainJob
{
    public function handle(DomainLifecycle $lifecycle): void
    {
        $lifecycle->poll();
    }

    public function uniqueId(): string
    {
        return 'all';
    }
}
