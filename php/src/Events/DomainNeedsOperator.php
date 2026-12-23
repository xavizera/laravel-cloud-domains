<?php

namespace Xavizera\CloudDomains\Events;

use Illuminate\Contracts\Events\ShouldDispatchAfterCommit;
use Illuminate\Queue\SerializesModels;
use Xavizera\CloudDomains\Domain;

/**
 * A domain can't continue until you, the application's operator, fix a problem. Never show it to customers.
 */
final class DomainNeedsOperator implements ShouldDispatchAfterCommit
{
    use SerializesModels;

    public function __construct(public Domain $domain) {}
}
