<?php

namespace Xavizera\CloudDomains\Exceptions;

use InvalidArgumentException;

final class InvalidHostname extends InvalidArgumentException implements CloudDomainsException
{
    /**
     * @param  string  $reason  One of "invalid_hostname" or "reserved_hostname".
     */
    private function __construct(string $message, public readonly string $reason)
    {
        parent::__construct($message);
    }

    public static function invalid(): self
    {
        return new self('This is not a valid domain name.', 'invalid_hostname');
    }

    public static function reserved(): self
    {
        return new self('This domain name is reserved.', 'reserved_hostname');
    }
}
