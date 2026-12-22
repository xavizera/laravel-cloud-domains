<?php

namespace Xavizera\CloudDomains\Events;

use Illuminate\Contracts\Events\ShouldDispatchAfterCommit;
use Illuminate\Queue\SerializesModels;
use Xavizera\CloudDomains\Domain;

/**
 * An active domain stopped resolving because it is being removed.
 */
final class DomainDeactivated implements ShouldDispatchAfterCommit
{
    use SerializesModels;

    public function __construct(public Domain $domain) {}
}
