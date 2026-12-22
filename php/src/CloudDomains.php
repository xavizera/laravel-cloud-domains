<?php

namespace Xavizera\CloudDomains;

use Illuminate\Support\Facades\Facade;
use Xavizera\CloudDomains\Testing\CloudDomainsFake;

/**
 * @method static Domain|null resolve(string $hostname)
 * @method static Domain add(\Illuminate\Database\Eloquent\Model $owner, string $hostname)
 *
 * @see DomainManager
 */
final class CloudDomains extends Facade
{
    /**
     * Replace DNS and Laravel Cloud with fakes, so tests need no network or credentials.
     */
    public static function fake(): CloudDomainsFake
    {
        return CloudDomainsFake::install(self::getFacadeApplication() ?? app());
    }

    protected static function getFacadeAccessor(): string
    {
        return DomainManager::class;
    }
}
