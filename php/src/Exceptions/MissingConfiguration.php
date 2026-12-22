<?php

namespace Xavizera\CloudDomains\Exceptions;

use LogicException;

final class MissingConfiguration extends LogicException implements CloudDomainsException
{
    public static function token(): self
    {
        return new self('Set LARAVEL_CLOUD_API_TOKEN to a Laravel Cloud API token.');
    }

    public static function environment(): self
    {
        return new self('Set LARAVEL_CLOUD_ENVIRONMENT_ID to the ID of your Laravel Cloud environment.');
    }
}
