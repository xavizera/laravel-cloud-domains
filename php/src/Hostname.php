<?php

namespace Xavizera\CloudDomains;

use Xavizera\CloudDomains\Exceptions\InvalidHostname;

/**
 * @internal
 */
final class Hostname
{
    public const CHALLENGE_PREFIX = '_tenant-verify.';

    private const MAX_LENGTH = 253;

    /**
     * Normalize a hostname that a customer entered.
     *
     * @param  list<string>  $reserved
     *
     * @throws InvalidHostname
     */
    public static function parse(string $hostname, array $reserved = []): string
    {
        $normalized = self::normalize($hostname) ?? throw InvalidHostname::invalid();

        foreach ($reserved as $pattern) {
            $pattern = strtolower(trim($pattern));

            if ($normalized === $pattern || (str_starts_with($pattern, '*.') && str_ends_with($normalized, substr($pattern, 1)))) {
                throw InvalidHostname::reserved();
            }
        }

        return $normalized;
    }

    /**
     * Normalize a hostname, or return null if it can't be a customer's domain.
     */
    public static function normalize(string $hostname): ?string
    {
        $hostname = strtolower(trim($hostname));

        if (str_ends_with($hostname, '.')) {
            $hostname = substr($hostname, 0, -1);
        }

        if (strlen(self::CHALLENGE_PREFIX.$hostname) > self::MAX_LENGTH) {
            return null;
        }

        $labels = explode('.', $hostname);

        foreach ($labels as $label) {
            if (preg_match('/\A[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\z/', $label) !== 1) {
                return null;
            }
        }

        // The last label of an IPv4 address is a number, and no top-level domain is.
        return count($labels) < 2 || ctype_digit(end($labels)) ? null : $hostname;
    }
}
