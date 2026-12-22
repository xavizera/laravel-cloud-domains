<?php

namespace Xavizera\CloudDomains\Dns;

/**
 * @internal
 */
final class SystemDnsResolver implements DnsResolver
{
    public function txt(string $name): array
    {
        // The trailing dot keeps the system from trying its own search domains.
        $records = @dns_get_record($name.'.', DNS_TXT);

        if ($records === false) {
            return [];
        }

        return array_values(array_filter(array_column($records, 'txt'), is_string(...)));
    }
}
