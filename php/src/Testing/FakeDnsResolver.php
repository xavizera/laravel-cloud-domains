<?php

namespace Xavizera\CloudDomains\Testing;

use Xavizera\CloudDomains\Dns\DnsResolver;

/**
 * @internal
 */
final class FakeDnsResolver implements DnsResolver
{
    /** @var array<string, list<string>> */
    public array $records = [];

    public function txt(string $name): array
    {
        return $this->records[$name] ?? [];
    }
}
