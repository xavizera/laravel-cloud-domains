<?php

namespace Xavizera\CloudDomains\Events;

use Illuminate\Contracts\Events\ShouldDispatchAfterCommit;

/**
 * A domain was removed and its hostname is free again. Its row no longer exists.
 */
final readonly class DomainRemoved implements ShouldDispatchAfterCommit
{
    public function __construct(
        public string $id,
        public string $hostname,
        public string $ownerType,
        public int|string $ownerId,
    ) {}
}
