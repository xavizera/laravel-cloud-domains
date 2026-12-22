<?php

namespace Xavizera\CloudDomains\Events;

use Illuminate\Contracts\Events\ShouldDispatchAfterCommit;
use Illuminate\Queue\SerializesModels;
use Xavizera\CloudDomains\Domain;

/**
 * A domain couldn't be connected, or an active domain is no longer ready.
 */
final class DomainNeedsAttention implements ShouldDispatchAfterCommit
{
    use SerializesModels;

    public function __construct(public Domain $domain) {}
}
