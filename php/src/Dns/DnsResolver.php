<?php

namespace Xavizera\CloudDomains\Dns;

interface DnsResolver
{
    /**
     * Get the values of a name's TXT records, or an empty list if there are none or the lookup fails.
     *
     * @return list<string>
     */
    public function txt(string $name): array;
}
