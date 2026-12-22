<?php

namespace Xavizera\CloudDomains\Jobs;

use Xavizera\CloudDomains\Domain;
use Xavizera\CloudDomains\DomainLifecycle;

/**
 * @internal
 */
final class RefreshDomain extends DomainJob
{
    public function __construct(public readonly string $domainId)
    {
        parent::__construct();
    }

    public function handle(DomainLifecycle $lifecycle): void
    {
        $domain = Domain::query()->find($this->domainId);

        if ($domain) {
            $lifecycle->refresh($domain);
        }
    }

    public function uniqueId(): string
    {
        return $this->domainId;
    }
}
