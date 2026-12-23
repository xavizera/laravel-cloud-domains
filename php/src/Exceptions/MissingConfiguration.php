<?php

namespace Xavizera\CloudDomains\Exceptions;

use Illuminate\Contracts\Config\Repository;
use LogicException;

final class MissingConfiguration extends LogicException implements CloudDomainsException
{
    /**
     * Stop if a setting is missing, and name only those that are.
     *
     * @internal
     *
     * @throws self
     */
    public static function check(Repository $config): void
    {
        $missing = array_keys(array_filter([
            'LARAVEL_CLOUD_API_TOKEN' => blank($config->get('cloud-domains.token')),
            'LARAVEL_CLOUD_ENVIRONMENT_ID' => blank($config->get('cloud-domains.environment')),
        ]));

        if ($missing !== []) {
            throw new self('Set '.implode(' and ', $missing).'.');
        }
    }

    public static function token(): self
    {
        return new self('Set LARAVEL_CLOUD_API_TOKEN.');
    }
}
