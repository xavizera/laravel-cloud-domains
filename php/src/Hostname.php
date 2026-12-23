<?php

namespace Xavizera\CloudDomains;

use Xavizera\CloudDomains\Exceptions\InvalidHostname;

/**
 * @internal
 */
final class Hostname
{
    private const MAX_LENGTH = 253;

    /**
     * Normalize a hostname that a customer entered, and check every name that its options cover.
     *
     * @param  list<string>  $reserved
     *
     * @throws InvalidHostname
     */
    public static function parse(string $hostname, array $reserved = [], DomainOptions $options = new DomainOptions): string
    {
        $normalized = self::normalize($hostname) ?? throw InvalidHostname::invalid();
        $names = [$normalized];

        if ($options->wwwRedirect !== null) {
            if (str_starts_with($normalized, 'www.') || strlen($normalized) + 4 > self::MAX_LENGTH) {
                throw InvalidHostname::invalid();
            }

            $names[] = 'www.'.$normalized;
        }

        foreach ($reserved as $pattern) {
            $pattern = strtolower(trim($pattern));

            $isWildcard = str_starts_with($pattern, '*.');

            foreach ($names as $name) {
                if ($name === $pattern || ($isWildcard && str_ends_with($name, substr($pattern, 1)))) {
                    throw InvalidHostname::reserved();
                }
            }

            // A customer's wildcard would cover what is reserved below it.
            if ($options->wildcard && str_ends_with($isWildcard ? substr($pattern, 1) : $pattern, '.'.$normalized)) {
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

        if (strlen($hostname) > self::MAX_LENGTH) {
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
