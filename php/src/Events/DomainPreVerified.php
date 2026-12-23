<?php

namespace Xavizera\CloudDomains\Events;

use Illuminate\Contracts\Events\ShouldDispatchAfterCommit;
use Illuminate\Queue\SerializesModels;
use Xavizera\CloudDomains\Domain;

/**
 * A zero downtime domain is verified, so its customer can switch their DNS. It already resolves.
 */
final class DomainPreVerified implements ShouldDispatchAfterCommit
{
    use SerializesModels;

    public function __construct(public Domain $domain) {}
}
